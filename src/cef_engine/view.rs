//! One web page: a windowless CEF browser, its frames and its content bridge.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use cef::*;
use serde_json::{Value, json};

use super::client::{EngineEvent, CaliburnClient};
use super::surface::Surface;
use super::{FRAME_RATE, cdp, contexts, emit, hardware_usable, history, on_ui};
use crate::sites::Recording;
use crate::spaces::SpaceId;

pub type ViewId = u32;

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Pages whose browser exists; shutdown waits for it to empty.
static LIVE: (Mutex<Vec<View>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());

/// Close every page and wait until CEF has released them; call before `cef::shutdown()`.
pub fn close_all() {
    let views = lock(&LIVE.0).clone();
    for view in views {
        view.close();
    }
    let live = lock(&LIVE.0);
    let _ = LIVE.1.wait_timeout_while(live, std::time::Duration::from_secs(5), |l| !l.is_empty());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    Tab,
    /// The pop-up of an extension's toolbar button.
    ExtensionPopup,
}

pub struct Inner {
    pub id: ViewId,
    pub kind: ViewKind,
    /// Whose logins the page uses. For good: a page cannot go from one space to another.
    pub space: SpaceId,
    pub surface: Surface,
    /// The open `<select>` list, drawn above the page.
    pub popup: Surface,
    pub popup_rect: Mutex<Option<Rect>>,
    /// The part of the page that changed since the window last took a frame, in its pixels.
    pub painted: Mutex<Option<Rect>>,
    pub browser: Mutex<Option<Browser>>,
    /// Address of the main frame, readable from CEF's IO thread.
    pub url: Mutex<String>,
    pub cdp: cdp::Channel,
    pub blocked: AtomicU32,
    /// The http address an automatic https upgrade started from.
    pub upgraded_from: Mutex<Option<String>>,
    /// The https address whose certificate error already opened the page about http.
    pub undone_upgrade: Mutex<Option<String>>,
    /// The address Chromium's own error page is about to be shown for.
    pub failed: Mutex<Option<String>>,
    pub hardware: bool,
    /// The window that shows the page.
    window: AtomicU32,
    /// A `Frame` event is already on its way to the UI.
    pub frame_pending: AtomicBool,
    /// A drag that started inside the page and that Caliburn plays through itself.
    pub dragging: Mutex<Option<DragData>>,
    /// The left button is down, as far as Chromium has been told (written on the CEF UI thread).
    pub left_down: AtomicBool,
    /// The last click or key press in the page.
    pub touched: Mutex<Option<Instant>>,
    /// The downloads that Chromium runs for this page, by its own numbers. They end with the page.
    pub downloading: Mutex<HashSet<u32>>,
    /// What the page records right now, as the bits of `Recording`. Written by Chromium's report alone.
    pub records: AtomicU32,
    /// What it was allowed to record since it last recorded nothing, and which hosts were.
    pub may_record: Mutex<(u32, HashSet<String>)>,
    /// The page took the last drag position as a target.
    pub drag_accepted: AtomicBool,
    width: AtomicI32,
    height: AtomicI32,
    scale: AtomicU32,
    start_url: Mutex<Option<String>>,
    /// The blank entry below the first address is still in the back stack.
    placeholder: AtomicBool,
    /// The empty document the browser starts on is the home screen; see [`history`].
    from_home: bool,
    /// When the user asked for the address that is on its way.
    asked: Mutex<Option<Instant>>,
    /// The first address comes from a page of another space.
    outside: AtomicBool,
    /// A document of its own has arrived.
    arrived: AtomicBool,
    /// The document that is shown has painted something of its own.
    drawn: AtomicBool,
    closed: AtomicBool,
}

/// Cheap handle; clones refer to the same page. Every call is safe from any thread.
#[derive(Clone)]
pub struct View(Arc<Inner>);

impl std::ops::Deref for View {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The smallest rectangle around all of them.
pub fn around(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().filter(|r| r.width > 0 && r.height > 0).reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect { x, y, width: (a.x + a.width).max(b.x + b.width) - x, height: (a.y + a.height).max(b.y + b.height) - y }
    })
}

/// How a page begins.
#[derive(Debug, Clone, Copy, Default)]
pub struct Start<'a> {
    pub url: &'a str,
    /// Back leads to the home screen.
    pub from_home: bool,
    /// The user asked for it now, so what it leads to may bring another space to the front.
    pub asked: bool,
    /// The address comes from a page of another space.
    pub outside: bool,
}

/// How long after the user has asked for an address its redirects count as asked for, too.
const ASKED: Duration = Duration::from_secs(30);

/// Window geometry a view starts with.
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub width: i32,
    pub height: i32,
    pub scale: f32,
}

impl View {
    fn allocate(kind: ViewKind, space: SpaceId, geometry: Geometry, window: u32, start_url: Option<String>, from_home: bool) -> Self {
        Self(Arc::new(Inner {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            kind,
            space,
            surface: Surface::for_window(window),
            popup: Surface::for_window(window),
            popup_rect: Mutex::default(),
            painted: Mutex::default(),
            browser: Mutex::default(),
            url: Mutex::new(start_url.clone().unwrap_or_default()),
            cdp: cdp::Channel::default(),
            blocked: AtomicU32::new(0),
            upgraded_from: Mutex::default(),
            undone_upgrade: Mutex::default(),
            failed: Mutex::default(),
            hardware: hardware_usable(window),
            window: AtomicU32::new(window),
            frame_pending: AtomicBool::new(false),
            dragging: Mutex::default(),
            left_down: AtomicBool::new(false),
            touched: Mutex::default(),
            downloading: Mutex::default(),
            records: AtomicU32::new(0),
            may_record: Mutex::default(),
            drag_accepted: AtomicBool::new(false),
            width: AtomicI32::new(geometry.width.max(1)),
            height: AtomicI32::new(geometry.height.max(1)),
            scale: AtomicU32::new(geometry.scale.to_bits()),
            start_url: Mutex::new(start_url),
            placeholder: AtomicBool::new(false),
            from_home,
            asked: Mutex::default(),
            outside: AtomicBool::new(false),
            arrived: AtomicBool::new(false),
            drawn: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }))
    }

    /// Open a page. Nothing is loaded until the content bridge is in place, so
    /// even the first document runs with it.
    pub fn open(kind: ViewKind, space: SpaceId, start: Start, geometry: Geometry, window: u32) -> Self {
        let view = Self::allocate(kind, space, geometry, window, Some(start.url.to_string()), start.from_home);
        view.outside.store(start.outside, Ordering::Relaxed);
        if start.asked {
            *lock(&view.asked) = Some(Instant::now());
        }
        let created = view.clone();
        contexts::for_page(space, move |context| created.create(context));
        view
    }

    /// A page of Caliburn's own that nobody sees. It is what starts the extensions, so it does not wait for them.
    pub fn out_of_sight(space: SpaceId, url: &str) -> Self {
        let geometry = Geometry { width: 1, height: 1, scale: 1.0 };
        let view = Self::allocate(ViewKind::ExtensionPopup, space, geometry, 0, Some(url.to_string()), false);
        let created = view.clone();
        contexts::with(space, move |context| created.create(context));
        view.set_visible(false);
        view
    }

    fn create(&self, context: &mut RequestContext) {
        let ok = browser_host_create_browser(
            Some(&self.window_info()),
            Some(&mut CaliburnClient::new(self.clone())),
            Some(&if self.from_home { history::home() } else { history::BLANK }.into()),
            Some(&browser_settings()),
            None,
            Some(context),
        );
        if ok != 1 {
            emit(EngineEvent::Closed { view: self.id });
        }
    }

    /// The view of a window a page is opening (`window.open`); CEF creates its browser.
    pub fn for_popup(opener: &View) -> Self {
        Self::allocate(ViewKind::Tab, opener.space, opener.geometry(), opener.window.load(Ordering::Relaxed), None, false)
    }

    /// Show the page in another window from the next frame on.
    pub fn move_to(&self, window: u32) {
        self.window.store(window, Ordering::Relaxed);
        self.surface.set_window(window);
        self.popup.set_window(window);
    }

    pub fn window_info(&self) -> WindowInfo {
        WindowInfo {
            windowless_rendering_enabled: 1,
            shared_texture_enabled: i32::from(self.hardware),
            runtime_style: RuntimeStyle::ALLOY,
            ..Default::default()
        }
    }

    pub fn geometry(&self) -> Geometry {
        Geometry {
            width: self.width.load(Ordering::Relaxed),
            height: self.height.load(Ordering::Relaxed),
            scale: f32::from_bits(self.scale.load(Ordering::Relaxed)),
        }
    }

    /// CEF created the browser. Called from inside `on_after_created`, so it only
    /// stores the handle; everything that talks to the browser runs afterwards.
    pub(super) fn attached(&self, browser: &Browser) {
        *lock(&self.browser) = Some(browser.clone());
        lock(&LIVE.0).push(self.clone());
        let view = self.clone();
        on_ui(move || view.start());
    }

    /// The first thing done with a fresh browser, outside of CEF's callback.
    fn start(&self) {
        let Some(host) = self.browser().and_then(|b| b.host()) else { return };
        if self.closed.load(Ordering::Relaxed) {
            host.close_browser(1);
            return;
        }
        if self.kind == ViewKind::ExtensionPopup {
            host.set_auto_resize_enabled(1, Some(&Size { width: 25, height: 25 }), Some(&Size { width: 800, height: 600 }));
        }
        let view = self.clone();
        cdp::attach(self, move || {
            // Bound first: `navigate` may ask for the lock again.
            let url = lock(&view.start_url).take();
            if let Some(url) = url.filter(|url| !view.from_home || url != history::home()) {
                view.placeholder.store(!view.from_home && url != history::BLANK, Ordering::Relaxed);
                view.navigate(&url);
            }
        });
    }

    /// It is still on the empty document, and its first address was not asked for yet.
    pub fn is_starting(&self) -> bool {
        lock(&self.start_url).is_some()
    }

    /// CEF is about to destroy the browser. Called from inside `on_before_close`:
    /// releasing handles and observers waits until that callback has returned.
    pub(super) fn detached(&self) {
        let view = self.clone();
        on_ui(move || {
            *lock(&view.browser) = None;
            view.cdp.close();
            {
                let mut live = lock(&LIVE.0);
                live.retain(|v| v.id != view.id);
                LIVE.1.notify_all();
            }
            emit(EngineEvent::Closed { view: view.id });
        });
    }

    pub fn browser(&self) -> Option<Browser> {
        lock(&self.browser).clone()
    }

    /// Run `f` with the browser host on CEF's UI thread.
    pub fn with_host(&self, f: impl FnOnce(&Browser, &BrowserHost) + Send + 'static) {
        let view = self.clone();
        on_ui(move || {
            if let Some(browser) = view.browser()
                && let Some(host) = browser.host()
            {
                f(&browser, &host);
            }
        });
    }

    pub fn with_frame(&self, f: impl FnOnce(&Frame) + Send + 'static) {
        self.with_host(move |browser, _| {
            if let Some(frame) = browser.focused_frame().or_else(|| browser.main_frame()) {
                f(&frame);
            }
        });
    }

    fn navigate(&self, url: &str) {
        let Some(frame) = self.browser().and_then(|b| b.main_frame()) else { return };
        if self.outside.load(Ordering::Relaxed) && url.starts_with("http") {
            // The empty document belongs to nobody. To the site this is a link on a foreign page, while
            // `load_url` would count as typed by the user and come with every cookie.
            let code = format!("location.replace({})", serde_json::Value::from(url));
            frame.execute_java_script(Some(&code.as_str().into()), None, 0);
        } else {
            frame.load_url(Some(&url.into()));
        }
    }

    /// A document that is not the empty one is there.
    pub(super) fn arrived(&self, url: &str) {
        if url != history::BLANK && url != history::home() {
            *lock(&self.asked) = None;
            self.outside.store(false, Ordering::Relaxed);
            self.arrived.store(true, Ordering::Relaxed);
        }
    }

    /// The user asked for what is on its way.
    pub(super) fn is_asked_for(&self) -> bool {
        lock(&self.asked).is_some_and(|at| at.elapsed() < ASKED)
    }

    /// It has never shown a page.
    pub fn is_empty(&self) -> bool {
        !self.arrived.load(Ordering::Relaxed)
    }

    /// The user asks for this address, or, unless `asked`, somebody else does.
    pub fn load_new(&self, url: &str, asked: bool) {
        // Again when it is on its way: until then, the end of the last load would take the mark away.
        let mark = move |view: &Self| *lock(&view.asked) = asked.then(Instant::now);
        mark(self);
        let view = self.clone();
        on_ui(move || mark(&view));
        self.load(url);
    }

    pub fn load(&self, url: &str) {
        {
            // Not created yet: load this instead of the first address.
            let mut start = lock(&self.start_url);
            if start.is_some() {
                *start = Some(url.to_string());
                return;
            }
        }
        let (view, url) = (self.clone(), url.to_string());
        on_ui(move || view.navigate(&url));
    }

    /// A document committed: if it is the first one asked for, forget the
    /// placeholder below it.
    pub(super) fn drop_placeholder(&self, url: &str) {
        if url == history::BLANK || !self.placeholder.swap(false, Ordering::Relaxed) {
            return;
        }
        let view = self.clone();
        cdp::call(self, None, "Page.resetNavigationHistory", json!({}), move |_| {
            // Pruning changes no loading state, so nothing else reports it.
            if let Some(browser) = view.browser() {
                emit(EngineEvent::History {
                    view: view.id,
                    back: history::can_go_back(&browser),
                    forward: browser.can_go_forward() == 1,
                });
            }
        });
    }

    pub fn go_back(&self) {
        self.with_host(|browser, _| {
            if history::can_go_back(browser) {
                browser.go_back();
            }
        });
    }

    pub fn current_url(&self) -> String {
        lock(&self.url).clone()
    }

    pub fn set_geometry(&self, geometry: Geometry) {
        let old = self.geometry();
        self.width.store(geometry.width.max(1), Ordering::Relaxed);
        self.height.store(geometry.height.max(1), Ordering::Relaxed);
        self.scale.store(geometry.scale.to_bits(), Ordering::Relaxed);
        let rescaled = (old.scale - geometry.scale).abs() > f32::EPSILON;
        if rescaled || old.width != geometry.width || old.height != geometry.height {
            self.with_host(move |_, host| {
                if rescaled {
                    host.notify_screen_info_changed();
                }
                host.was_resized();
            });
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.with_host(move |_, host| {
            host.was_hidden(i32::from(!visible));
            if visible {
                host.invalidate(PaintElementType::VIEW);
            }
        });
    }

    /// Give `then` a small picture of the page as it is on the screen now, on another thread.
    pub fn picture(&self, then: impl FnOnce(slint::SharedPixelBuffer<slint::Rgba8Pixel>) + Send + 'static) {
        // Holds the frame, whatever becomes of the page in the meantime.
        let surface = self.surface.clone();
        on_ui(move || {
            if let Some(small) = surface.small() {
                then(small);
            }
        });
    }

    pub fn set_focus(&self, focused: bool) {
        self.with_host(move |_, host| host.set_focus(i32::from(focused)));
    }

    pub fn set_muted(&self, muted: bool) {
        self.with_host(move |_, host| host.set_audio_muted(i32::from(muted)));
    }

    /// `factor` 1.0 = 100 %.
    pub fn set_zoom(&self, factor: f64) {
        self.with_host(move |_, host| host.set_zoom_level(factor.ln() / 1.2f64.ln()));
    }

    pub fn find(&self, text: &str, forward: bool, match_case: bool, next: bool) {
        let text = text.to_string();
        self.with_host(move |_, host| {
            if text.is_empty() {
                host.stop_finding(1);
            } else {
                host.find(Some(&text.as_str().into()), i32::from(forward), i32::from(match_case), i32::from(next));
            }
        });
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.with_host(|_, host| host.close_browser(1));
    }

    /// Close if the page agrees; it may ask first (`beforeunload`).
    pub fn request_close(&self) {
        self.with_host(|_, host| host.close_browser(0));
    }

    /// The page may record this from now on.
    pub fn let_record(&self, what: Recording, host: &str) {
        let mut allowed = lock(&self.may_record);
        allowed.0 |= what.0;
        allowed.1.insert(host.to_string());
    }

    /// Chromium reports what is being recorded, but not whether a picture is the camera's or the
    /// screen's. That is known from what was allowed; whatever is unclear is shown, not left out.
    pub fn recording_changed(&self, picture: bool, sound: bool) {
        let mut allowed = lock(&self.may_record);
        if !picture && !sound {
            *allowed = Default::default();
        }
        let now = Recording::seen(Recording(allowed.0), picture, sound);
        drop(allowed);
        self.records.store(now.0, Ordering::Relaxed);
    }

    /// Did the user just click or type in this page? As long as Chromium itself counts it.
    pub fn just_touched(&self) -> bool {
        lock(&self.touched).is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }

    /// Evaluate in Caliburn's isolated world of the top document. Never with `userGesture`: that marks
    /// the page as just clicked, and it could open windows, play sound and ask for the screen.
    pub fn eval_isolated(&self, code: String, done: impl FnOnce(Option<Value>) + Send + 'static) {
        let Some(context) = self.cdp.main_context() else {
            done(None);
            return;
        };
        let params = json!({
            "expression": code, "contextId": context, "returnByValue": true, "awaitPromise": true
        });
        cdp::call(self, None, "Runtime.evaluate", params, move |reply| {
            done(reply.ok().and_then(|r| r.pointer("/result/value").cloned()));
        });
    }

    pub fn show_dev_tools(&self, inspect: Option<(i32, i32)>) {
        self.with_host(move |_, host| {
            let info = WindowInfo {
                window_name: "Caliburn DevTools".into(),
                bounds: Rect { x: 0, y: 0, width: 1100, height: 760 },
                ..Default::default()
            };
            let point = inspect.map(|(x, y)| Point { x, y });
            host.show_dev_tools(Some(&info), None, None, point.as_ref());
        });
    }

    pub fn toggle_dev_tools(&self) {
        let view = self.clone();
        self.with_host(move |_, host| {
            if host.has_dev_tools() == 1 {
                host.close_dev_tools();
            } else {
                view.show_dev_tools(None);
            }
        });
    }
}

/// How long a new page may take to paint before its blank first frame is shown after all.
const FIRST_PAINT_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// How long a frame of the old colour scheme can still be on its way after the page has drawn one
/// in the new: two display frames, one to composite and one to hand over.
fn scheme_settle() -> std::time::Duration {
    std::time::Duration::from_micros(2_000_000 / FRAME_RATE as u64)
}

impl View {
    /// Tell the UI once; it always draws the newest frame.
    pub fn frame_ready(&self) {
        if !self.frame_pending.swap(true, Ordering::AcqRel) {
            emit(EngineEvent::Frame { view: self.id });
        }
    }

    /// A navigation to another document has begun (a reload, Back or Forward, a link, an address).
    ///
    /// With a dark colour scheme the page that is being created paints, before it commits, in the
    /// browser's own light one: Chromium only restores the emulated scheme (see
    /// [`cdp::reapply_color_scheme`]) when the page commits, and those frames are real, not blank,
    /// pictures that arrive in front of the dark page. Nothing is shown from now until the commit
    /// ([`View::hold_frame`]), or until it is clear that there will be none
    /// ([`View::navigation_stopped`]), but never for longer than [`FIRST_PAINT_WAIT`].
    pub fn navigation_started(&self) {
        if cdp::is_dark() {
            let epoch = self.surface.hold_navigation();
            self.flush_later(epoch);
        }
    }

    /// The load ended. If the page never committed (a download, a cancelled load), what was held
    /// back since [`View::navigation_started`] is shown now.
    pub fn navigation_stopped(&self) {
        // Nothing of what the user asked for is on its way any more. The page that is there must not have
        // the benefit of it.
        if !self.is_starting() && lock(&self.upgraded_from).is_none() {
            *lock(&self.asked) = None;
        }
        if self.surface.end_navigation() {
            self.frame_ready();
        }
    }

    /// A page was committed: keep showing what is on screen until it has painted (see
    /// [`Surface::hold`]), but not for longer than [`FIRST_PAINT_WAIT`].
    ///
    /// With a dark colour scheme, frames are also kept back until the page has taken the scheme
    /// again. A new document, or one restored from the back/forward cache, starts in the browser's
    /// own (light) scheme and gets the emulated one only when the renderer's main thread gets to it,
    /// so a page that is busy can paint first. [`cdp::reapply_color_scheme`] says when the page has
    /// drawn a frame of the right one; [`scheme_settle`] later the newest frame is the page. In a
    /// light scheme nothing is different, and nothing waits.
    pub fn hold_frame(&self) {
        self.drawn.store(false, Ordering::Relaxed);
        let settle = cdp::is_dark();
        let epoch = self.surface.hold(settle);
        self.flush_later(epoch);
        if settle {
            let view = self.clone();
            cdp::reapply_color_scheme(self, move || {
                crate::services::get().runtime.spawn(async move {
                    tokio::time::sleep(scheme_settle()).await;
                    if view.surface.settle(epoch) {
                        view.frame_ready();
                    }
                });
            });
        }
    }

    /// Whatever the page did, a hold ends after [`FIRST_PAINT_WAIT`].
    fn flush_later(&self, epoch: u64) {
        let view = self.clone();
        crate::services::get().runtime.spawn(async move {
            tokio::time::sleep(FIRST_PAINT_WAIT).await;
            if view.surface.flush(Some(epoch)) {
                view.frame_ready();
            }
        });
    }

    /// The page has painted: what Chromium sent last is the page itself, not a placeholder.
    pub fn release_frame(&self) {
        let first = !self.drawn.swap(true, Ordering::Relaxed);
        if self.surface.release() || first {
            self.frame_ready();
        }
    }

    /// Whether the document has painted something, and not only been white.
    pub fn has_drawn(&self) -> bool {
        self.drawn.load(Ordering::Relaxed)
    }
}

pub fn browser_settings() -> BrowserSettings {
    BrowserSettings { windowless_frame_rate: FRAME_RATE, background_color: 0xffff_ffff, ..Default::default() }
}
