//! A window's controller. Lives on the Slint thread; other threads reach it
//! through [`on_ui_thread`] and [`on_view`] (see `windows`).
//!
//! Rule for the `RefCell`s: borrow, copy out what is needed, release, and only
//! then talk to the UI or to another part of the app.

pub mod address;
pub mod api;
mod apps;
mod bar;
pub mod bookmarks;
mod capture;
mod cards;
mod commands;
mod engine_events;
mod extensions;
mod favicon;
pub mod file_drag;
mod glass;
mod hid;
mod home;
mod input;
mod island;
pub mod internal;
mod logins;
mod menus;
mod omnibox;
pub mod passwords;
mod prompts;
mod scripts;
mod stitch;
mod strip;
mod tab_rows;
mod tabs;
mod window_state;
mod windows;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use slint::private_unstable_api::re_exports::MouseCursorInner;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::cef_engine::{View, ViewId, cdp, surface};
use crate::config::{Config, TabLayout, ThemeMode};
use crate::extensions::manager::TabInfo;
use crate::services::{self, Services};
use crate::system::tab_icons;
use crate::storage::db::Database;
use crate::ui::{AppWindow, Frame, LinkRow, Pane, Popover, Shell, TabRow, Theme};
use crate::webapps::WebApp;

pub use engine_events::on_engine_event;
pub use extensions::confirm_extension;
pub use windows::{on_every_window, on_ui_thread, on_view};
use windows::later;
use strip::{Strip, Tab, TabId};

pub const NEW_TAB: &str = "caliburn://newtab/";
const SESSION_KEY: &str = "session";
const SPLIT_KEY: &str = "split_ratio";
/// How long the first pages wait for extensions, so that they are covered by them.
const EXTENSION_WAIT: Duration = Duration::from_secs(3);
/// How long a change of full screen gets before the next one is asked for: a round trip to
/// the window system and a frame, and a little more for a compositor that animates.
const FULLSCREEN_SETTLE: Duration = Duration::from_millis(250);

thread_local! {
    /// Installed extensions are running; windows opened later need not wait.
    static EXTENSIONS_READY: Cell<bool> = const { Cell::new(false) };
    static NEXT_WINDOW: Cell<u32> = const { Cell::new(1) };
}

type Write = Box<dyn FnOnce(&Database) + Send>;

/// A tab that was closed and can be brought back.
struct Closed {
    tab: strip::SavedTab,
    index: usize,
}

/// What a toast's button does.
type ToastAction = Box<dyn FnOnce(&App)>;

pub struct App {
    id: u32,
    /// Set for the window of an installed app.
    app: Option<WebApp>,
    picker: RefCell<Option<hid::Picking>>,
    offer: RefCell<apps::Offer>,
    dialog_number: Cell<u32>,
    ui: AppWindow,
    services: &'static Services,
    strip: RefCell<Strip>,
    /// Tabs whose rows are still opening or closing on screen.
    entering: RefCell<HashSet<TabId>>,
    leaving: RefCell<HashSet<TabId>>,
    rows: Rc<VecModel<TabRow>>,
    panes: Rc<VecModel<Pane>>,
    /// The bookmarks bar's pills.
    bookmarks: Rc<VecModel<LinkRow>>,
    /// The download popover's rows, changed in place so that typing in one survives progress.
    download_rows: Rc<VecModel<crate::ui::DownloadRow>>,
    /// The bookmark in the bar's dialog; `None` while adding one.
    editing_bookmark: Cell<Option<i64>>,
    /// Files being dragged over the window from outside.
    file_drag: RefCell<file_drag::State>,
    /// Frames of the two panes and of the extension pop-up.
    frames: Rc<VecModel<Frame>>,
    /// Logical sizes of the same three surfaces.
    sizes: Cell<[(f32, f32); 3]>,
    /// Views currently told that they are visible.
    shown: RefCell<Vec<ViewId>>,
    popup: RefCell<Option<View>>,
    input: RefCell<input::Input>,
    prompts: RefCell<prompts::Prompts>,
    calm: prompts::Calm,
    menu_target: RefCell<menus::Target>,
    editing_group: Cell<strip::GroupId>,
    closed: RefCell<Vec<Closed>>,
    suggestions: RefCell<omnibox::Suggestions>,
    cards: cards::Cards,
    /// What the first pane shows, and what it showed before for as long as that is still in sight:
    /// a picture on the screen needs its page's textures.
    last_view: RefCell<Option<surface::Surface>>,
    turned: RefCell<VecDeque<Option<surface::Surface>>>,
    glass: Rc<glass::Glass>,
    home: home::Desk,
    reading: Cell<bar::Reading>,
    /// When the page in front was last asked what it has at the bottom.
    asked_bottom: Cell<Option<std::time::Instant>>,
    logins: RefCell<HashMap<ViewId, logins::Offer>>,
    to_save: RefCell<Option<logins::ToSave>>,
    toast_action: RefCell<Option<ToastAction>>,
    toast_number: Cell<u32>,
    icons: RefCell<HashMap<String, Option<slint::Image>>>,
    /// Tab icons by origin, from the database or the page.
    tab_icons: RefCell<HashMap<String, slint::Image>>,
    extension_icons: RefCell<HashMap<String, slint::Image>>,
    system_dark: Cell<Option<bool>>,
    update: RefCell<Option<String>>,
    gl_ready: Cell<bool>,
    extensions_ready: Cell<bool>,
    ready: Cell<bool>,
    /// The window was compared with the screen.
    fitted: Cell<bool>,
    session_pending: Cell<bool>,
    quitting: Cell<bool>,
    /// Addresses from the command line or another start, until pages can be opened.
    waiting_urls: RefCell<Vec<String>>,
    /// Restarted by every resize: the geometry is saved once the window settles.
    geometry_timer: slint::Timer,
    /// What the window should be: in full screen or not. Asked of the window system one
    /// change at a time, see `set_fullscreen`.
    fullscreen_goal: Cell<bool>,
    /// What the window system was last asked for.
    fullscreen_asked: Cell<bool>,
    /// A change is on its way: the window system has not answered yet.
    fullscreen_settling: Cell<bool>,
    fullscreen_timer: slint::Timer,
    /// Small writes that must not make the window wait for the database.
    writer: mpsc::Sender<Write>,
}

pub fn notify_error(message: String) {
    eprintln!("caliburn: {message}");
    on_ui_thread(move |app| app.error(&message));
}

/// Every open page.
pub async fn tab_views() -> Vec<View> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _ = slint::invoke_from_event_loop(move || {
        drop(tx.send(windows::all().iter().flat_map(|app| app.views()).collect::<Vec<_>>()));
    });
    rx.await.unwrap_or_default()
}

/// Bring `model` to `new` and touch only the rows that differ.
fn update_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, new: Vec<T>) {
    let count = new.len();
    for (i, row) in new.into_iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == row => {}
            Some(_) => model.set_row_data(i, row),
            None => model.push(row),
        }
    }
    while model.row_count() > count {
        model.remove(model.row_count() - 1);
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn initial(text: &str) -> SharedString {
    text.trim_start_matches("www.").chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "•".into()).into()
}

fn rgb(hex: &str) -> slint::Color {
    crate::config::parse_hex_color(hex).map_or(slint::Color::from_rgb_u8(0x67, 0x50, 0xa4), |(r, g, b)| slint::Color::from_rgb_u8(r, g, b))
}

/// What a new window shows.
pub enum Start {
    /// The full browser, with what was asked for on the command line.
    Browser(Vec<String>),
    /// One site, as an installed app.
    App(String),
}

/// Open a window and show it. The engine must be running.
pub fn create(services: &'static Services, start: Start) -> Result<()> {
    let (urls, app) = match start {
        Start::Browser(urls) => (urls, None),
        Start::App(url) => (Vec::new(), Some(apps::app_for(&url))),
    };
    // Wayland app_id / X11 class, read when the window is made: matches the desktop entry.
    let app_id = app.as_ref().map_or(crate::system::desktop::APP_ID, |a| a.id.as_str());
    slint::set_xdg_app_id(app_id).context("cannot set the application id")?;
    let ui = AppWindow::new()?;
    let (writer, jobs) = mpsc::channel::<Write>();
    std::thread::Builder::new().name("caliburn-db".into()).spawn(move || {
        for job in jobs {
            job(&services::db());
        }
    })?;
    let id = NEXT_WINDOW.get();
    NEXT_WINDOW.set(id + 1);
    let extensions_ready = EXTENSIONS_READY.get() || services.extensions.entries().iter().all(|e| !e.record.enabled);
    let window = Rc::new(App {
        id,
        app,
        picker: RefCell::default(),
        offer: RefCell::default(),
        dialog_number: Cell::new(0),
        ui: ui.clone_strong(),
        services,
        strip: RefCell::default(),
        entering: RefCell::default(),
        leaving: RefCell::default(),
        rows: Rc::default(),
        panes: Rc::default(),
        bookmarks: Rc::default(),
        download_rows: Rc::default(),
        editing_bookmark: Cell::new(None),
        file_drag: RefCell::default(),
        frames: Rc::new(VecModel::from(vec![Frame::default(); 3])),
        sizes: Cell::new([(1280.0, 700.0); 3]),
        shown: RefCell::default(),
        popup: RefCell::default(),
        input: RefCell::default(),
        prompts: RefCell::default(),
        calm: prompts::Calm::default(),
        menu_target: RefCell::default(),
        editing_group: Cell::new(0),
        closed: RefCell::default(),
        suggestions: RefCell::default(),
        cards: cards::Cards::default(),
        last_view: RefCell::default(),
        turned: RefCell::default(),
        glass: Rc::default(),
        home: home::Desk::default(),
        reading: Cell::default(),
        asked_bottom: Cell::default(),
        logins: RefCell::default(),
        to_save: RefCell::default(),
        toast_action: RefCell::default(),
        toast_number: Cell::new(0),
        icons: RefCell::default(),
        tab_icons: RefCell::default(),
        extension_icons: RefCell::default(),
        system_dark: Cell::new(None),
        update: RefCell::default(),
        gl_ready: Cell::new(false),
        extensions_ready: Cell::new(extensions_ready),
        ready: Cell::new(false),
        fitted: Cell::new(false),
        session_pending: Cell::new(false),
        quitting: Cell::new(false),
        waiting_urls: RefCell::new(urls),
        geometry_timer: slint::Timer::default(),
        fullscreen_goal: Cell::new(false),
        fullscreen_asked: Cell::new(false),
        fullscreen_settling: Cell::new(false),
        fullscreen_timer: slint::Timer::default(),
        writer,
    });
    windows::add(window.clone());
    windows::enter(&window, |app| app.set_up())?;
    Ok(())
}

/// Show an app's window, or bring the open one to the front.
pub fn open_app_window(url: &str) {
    if let Some(open) = windows::all().into_iter().find(|a| a.app.as_ref().is_some_and(|a| a.url == url)) {
        windows::enter(&open, App::raise);
        return;
    }
    if let Err(err) = create(services::get(), Start::App(url.to_string())) {
        notify_error(format!("The app could not be opened: {err:#}"));
    }
}

/// Run `f` in the full browser window, opening one if there is none.
fn in_browser<T>(f: impl FnOnce(&App) -> T) -> Option<T> {
    let browser = || windows::all().into_iter().find(|a| !a.is_app());
    if browser().is_none()
        && let Err(err) = create(services::get(), Start::Browser(Vec::new()))
    {
        notify_error(format!("Caliburn's window could not be opened: {err:#}"));
    }
    let browser = browser()?;
    Some(windows::enter(&browser, f))
}

/// Another `caliburn` was started for this profile.
fn relaunched(mut args: Vec<String>, app: Option<String>) {
    if let Some(url) = app {
        match crate::webapps::app_url(&url) {
            Ok(url) => open_app_window(&url),
            Err(err) => notify_error(format!("{err:#}")),
        }
        return;
    }
    // `--profile name` given apart arrives as a loose argument.
    let profile = services::get().profile();
    if let Some(at) = args.iter().position(|a| *a == profile.id || a.eq_ignore_ascii_case(&profile.name)) {
        args.remove(at);
    }
    let was_open = windows::all().iter().any(|a| !a.is_app());
    in_browser(|browser| {
        if args.is_empty() && was_open {
            browser.new_tab();
        }
        for url in address::from_command_line(args) {
            if browser.ready.get() { browser.open_typed(&url) } else { browser.waiting_urls.borrow_mut().push(url) }
        }
        browser.raise();
    });
}

impl App {
    fn shell(&self) -> Shell<'_> {
        self.ui.global::<Shell>()
    }

    pub(super) fn is_app(&self) -> bool {
        self.app.is_some()
    }

    fn owns(&self, view: ViewId) -> bool {
        self.popup.borrow().as_ref().is_some_and(|p| p.id == view) || self.strip.borrow_mut().by_view(view).is_some()
    }

    /// Whether the page is in front of the person.
    fn is_shown(&self, view: ViewId) -> bool {
        self.shown.borrow().contains(&view)
    }

    /// A dialog that takes the keyboard is open.
    fn modal(&self) -> bool {
        let shell = self.shell();
        shell.get_prompt().visible
            || shell.get_hid_picker().visible
            || shell.get_install().visible
            || shell.get_bookmark_edit().visible
    }

    /// The new window's contents.
    fn set_up(&self) -> Result<()> {
        self.restore_geometry();
        let shell = self.shell();
        shell.set_tabs(self.rows.clone().into());
        shell.set_deck(self.cards.model().into());
        shell.set_panes(self.panes.clone().into());
        shell.set_frames(self.frames.clone().into());
        shell.set_bookmarks(self.bookmarks.clone().into());
        shell.set_downloads(self.download_rows.clone().into());
        if let Some(ratio) = services::db().setting(SPLIT_KEY).ok().flatten().and_then(|r| r.parse::<f32>().ok()) {
            shell.set_split_ratio(ratio.clamp(0.2, 0.8));
        }
        shell.set_vertical_width(self.services.config().appearance.vertical_tabs_width as f32);
        if let Some(app) = &self.app {
            shell.set_app_mode(true);
            shell.set_app_name(app.name.as_str().into());
            let icon = apps::installed_icon(&app.id);
            shell.set_app_has_icon(icon.is_some());
            if let Some(icon) = icon {
                self.ui.set_window_icon(icon.clone());
                shell.set_app_icon(icon);
            }
        }
        self.connect_ui();
        self.connect_home();
        self.apply_config(&self.services.config());
        match &self.app {
            Some(app) => {
                let id = self.strip.borrow_mut().insert(Tab::new(&app.url));
                self.strip.borrow_mut().active = id;
                self.sync();
            }
            None => self.restore_session(),
        }
        self.refresh_bookmarks();
        self.refresh_downloads();
        self.refresh_profile();
        self.watch_system_theme();
        if self.app.is_none() {
            self.check_for_updates();
        }
        let id = self.id;
        let (glass, ui) = (self.glass.clone(), self.ui.as_weak());
        // For work on the animations: how long each frame takes, and how long after the last one it is done.
        let mut frames = std::env::var_os("CALIBURN_FRAMES").map(|_| (Instant::now(), Instant::now()));
        if let Err(err) = self.ui.window().set_rendering_notifier(move |state, api| match state {
            slint::RenderingState::RenderingSetup => {
                surface::init_shared_context(id);
                glass.set_up(api);
                windows::on_window(id, App::graphics_ready);
            }
            slint::RenderingState::BeforeRendering => {
                if let Some((began, _)) = &mut frames {
                    *began = Instant::now();
                }
                if let Some(ui) = ui.upgrade() {
                    bar::draw_glass(&ui, &glass);
                }
            }
            slint::RenderingState::AfterRendering => {
                if let Some((began, last)) = &mut frames {
                    eprintln!("frame {} ms, {} ms after the last", began.elapsed().as_millis(), last.elapsed().as_millis());
                    *last = Instant::now();
                }
            }
            slint::RenderingState::RenderingTeardown => glass.tear_down(),
            _ => {}
        }) {
            eprintln!("caliburn: pages are drawn from memory: {err}");
            surface::init_without_gl(id);
            self.draw_glass_without_gl();
            later(Duration::ZERO, App::graphics_ready);
        }
        self.ui.show()?;
        Ok(())
    }

    fn graphics_ready(&self) {
        self.gl_ready.set(true);
        if !self.extensions_ready.get() {
            later(EXTENSION_WAIT, |app| {
                app.extensions_ready.set(true);
                app.maybe_ready();
            });
        }
        self.maybe_ready();
    }

    /// The installed extensions are running.
    pub fn extensions_started(&self) {
        EXTENSIONS_READY.set(true);
        self.extensions_ready.set(true);
        self.extensions_changed();
        self.maybe_ready();
    }

    fn maybe_ready(&self) {
        if self.ready.get() || !self.gl_ready.get() || !self.extensions_ready.get() {
            return;
        }
        self.ready.set(true);
        for url in self.waiting_urls.take() {
            self.open_typed(&url);
        }
        self.show_panes();
        let start_page = self.strip.borrow().active_tab().is_some_and(Tab::is_home);
        if start_page { self.ui.invoke_focus_omnibox() } else { self.ui.invoke_focus_page() }
        if !self.is_app() {
            self.start_sleep_timer();
        }
    }

    /// Queue a small write to the database.
    fn write(&self, job: impl FnOnce(&Database) + Send + 'static) {
        let _ = self.writer.send(Box::new(job));
    }

    fn views(&self) -> Vec<View> {
        self.strip.borrow().tabs.iter().filter_map(|t| t.view.clone()).collect()
    }

    /// The page in front; none if that is the home screen.
    fn active_view(&self) -> Option<View> {
        self.strip.borrow().active_tab().filter(|t| !t.is_home()).and_then(|t| t.view.clone())
    }

    /// The view the keyboard belongs to.
    fn keyboard_view(&self) -> Option<View> {
        if self.shell().get_popover() == Popover::Extension
            && let Some(popup) = self.popup.borrow().clone()
        {
            return Some(popup);
        }
        self.active_view()
    }

    // ---------------- Appearance ----------------

    fn dark(&self, config: &Config) -> bool {
        match config.appearance.theme_mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => self.system_dark.get().unwrap_or(true),
        }
    }

    fn apply_config(&self, config: &Config) {
        let theme = self.ui.global::<Theme>();
        let dark = self.dark(config);
        theme.set_dark(dark);
        let (light, night) = crate::palette::from_seed(&config.appearance.accent_hex);
        theme.set_light_primary(light.primary);
        theme.set_light_on_primary(light.on_primary);
        theme.set_light_primary_container(light.primary_container);
        theme.set_light_on_primary_container(light.on_primary_container);
        theme.set_light_secondary_container(light.secondary_container);
        theme.set_light_on_secondary_container(light.on_secondary_container);
        theme.set_dark_primary(night.primary);
        theme.set_dark_on_primary(night.on_primary);
        theme.set_dark_primary_container(night.primary_container);
        theme.set_dark_on_primary_container(night.on_primary_container);
        theme.set_dark_secondary_container(night.secondary_container);
        theme.set_dark_on_secondary_container(night.on_secondary_container);
        let (light, night) = crate::palette::surfaces_from_seed(&config.appearance.accent_hex);
        theme.set_light_surface(light.surface);
        theme.set_light_surface_dim(light.surface_dim);
        theme.set_light_surface_container_lowest(light.surface_container_lowest);
        theme.set_light_surface_container_low(light.surface_container_low);
        theme.set_light_surface_container(light.surface_container);
        theme.set_light_surface_container_high(light.surface_container_high);
        theme.set_light_surface_container_highest(light.surface_container_highest);
        theme.set_light_on_surface(light.on_surface);
        theme.set_light_on_surface_variant(light.on_surface_variant);
        theme.set_light_outline(light.outline);
        theme.set_light_outline_variant(light.outline_variant);
        theme.set_dark_surface(night.surface);
        theme.set_dark_surface_dim(night.surface_dim);
        theme.set_dark_surface_container_lowest(night.surface_container_lowest);
        theme.set_dark_surface_container_low(night.surface_container_low);
        theme.set_dark_surface_container(night.surface_container);
        theme.set_dark_surface_container_high(night.surface_container_high);
        theme.set_dark_surface_container_highest(night.surface_container_highest);
        theme.set_dark_on_surface(night.on_surface);
        theme.set_dark_on_surface_variant(night.on_surface_variant);
        theme.set_dark_outline(night.outline);
        theme.set_dark_outline_variant(night.outline_variant);
        cdp::set_dark(dark);
        self.views().iter().for_each(cdp::refresh_color_scheme);

        let shell = self.shell();
        shell.set_vertical(config.appearance.tab_layout == TabLayout::Side);
        shell.set_compact(config.appearance.compact_tabs);
        shell.set_csd(!config.appearance.system_title_bar);
        self.ui.global::<Theme>().set_still(!config.appearance.animations);
        self.choose_glass(config.appearance.glass);
        shell.set_home_button(config.general.show_home_button);
        shell.set_bookmarks_bar(config.general.show_bookmarks_bar);
        self.home_look_changed();
    }

    /// Called after the settings were saved.
    pub fn config_changed(&self, old: &Config) {
        let config = self.services.config();
        self.apply_config(&config);
        if self.ready.get() && !self.is_app() && old.tabs != config.tabs && config.tabs.tab_sleep_enabled {
            self.let_tabs_sleep();
        }
        if old.appearance.default_zoom != config.appearance.default_zoom {
            let ids: Vec<TabId> = self.strip.borrow().tabs.iter().map(|t| t.id).collect();
            ids.into_iter().for_each(|id| self.apply_zoom(id));
        }
        self.sync();
    }

    fn watch_system_theme(&self) {
        let window = self.id;
        self.services.runtime.spawn(async move {
            let apply = move |dark: Option<bool>| {
                windows::on_window(window, move |app| {
                    if app.system_dark.replace(dark) != dark {
                        app.apply_config(&app.services.config());
                    }
                });
            };
            apply(crate::system::desktop::prefers_dark().await);
            if let Err(err) = crate::system::desktop::watch_scheme(apply).await {
                eprintln!("caliburn: the desktop's colour scheme is not followed: {err}");
            }
        });
    }

    fn check_for_updates(&self) {
        self.services.runtime.spawn(async {
            tokio::time::sleep(Duration::from_secs(8)).await;
            if let Ok(Some(version)) = crate::system::updater::check().await {
                on_ui_thread(move |app| {
                    app.shell().set_update(version.as_str().into());
                    *app.update.borrow_mut() = Some(version);
                });
            }
        });
    }

    pub fn refresh_profile(&self) {
        let profile = self.services.profile();
        self.shell().set_profile(menus::profile_row(&self.services.profiles, &profile, true));
        let title = self.window_title();
        self.ui.set_window_title(title);
    }

    fn window_title(&self) -> SharedString {
        if let Some(app) = &self.app {
            return app.name.as_str().into();
        }
        let page = self.strip.borrow().active_tab().map(Tab::label).unwrap_or_default();
        let profiles = self.services.profiles.list().len();
        if profiles > 1 { format!("{page} — {} — Caliburn", self.services.profile().name) } else { format!("{page} — Caliburn") }.into()
    }

    /// Put the window in or out of full screen.
    ///
    /// Not straight through `Window::set_fullscreen`. The window system answers a change
    /// with a configure some frames later, and until then winit still reports the old state;
    /// Slint copies that state back into the window on every resize. A second request in
    /// that time (F11 pressed twice quickly) is therefore undone by the answer to the first,
    /// and the window ends up in full screen with the chrome shown, or out of it with the
    /// chrome hidden, and the next F11 does the opposite of what it should. So one change is
    /// asked for at a time; the latest wish is kept meanwhile and asked for when the
    /// window system has had time to answer.
    pub(super) fn set_fullscreen(&self, on: bool) {
        self.fullscreen_goal.set(on);
        if !self.fullscreen_settling.get() {
            self.ask_fullscreen(false);
        }
    }

    fn ask_fullscreen(&self, retried: bool) {
        let goal = self.fullscreen_goal.get();
        let window = self.ui.window();
        if window.is_fullscreen() == goal {
            return;
        }
        self.fullscreen_asked.set(goal);
        self.fullscreen_settling.set(true);
        window.set_fullscreen(goal);
        let id = self.id;
        self.fullscreen_timer.start(slint::TimerMode::SingleShot, FULLSCREEN_SETTLE, move || {
            windows::with_window(id, move |app| app.fullscreen_settled(retried));
        });
    }

    /// The window system has had its time: ask for what was wished for since, or again for
    /// what a late answer undid (once; a window system that refuses is left alone).
    fn fullscreen_settled(&self, retried: bool) {
        self.fullscreen_settling.set(false);
        let goal = self.fullscreen_goal.get();
        if goal != self.fullscreen_asked.get() {
            self.ask_fullscreen(false);
        } else if self.ui.window().is_fullscreen() != goal && !retried {
            self.ask_fullscreen(true);
        }
    }

    /// Ask the window system to minimise the window.
    ///
    /// Not through Slint's `Window::set_minimized`: that keeps a flag, and on Wayland winit
    /// cannot say whether the window is minimised (`is_minimized()` is always `None`), so
    /// the flag stays set after the first minimise and every later request is dropped as
    /// "no change". winit's own request is sent each time.
    fn minimize(&self) {
        use slint::winit_030::WinitWindowAccessor;
        self.ui.window().with_winit_window(|w| w.set_minimized(true));
    }

    pub fn raise(&self) {
        use slint::winit_030::WinitWindowAccessor;
        self.ui.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
            w.request_user_attention(Some(slint::winit_030::winit::window::UserAttentionType::Informational));
        });
    }

    /// The notification of the page in `view` was clicked: show the page. `token` is what the
    /// notification server gave for it, needed to take the focus on Wayland.
    pub fn come_forward(&self, view: ViewId, token: Option<String>) {
        use slint::winit_030::WinitWindowAccessor;
        if let Some(tab) = self.tab_of(view, |_| ()) {
            self.select(tab);
        }
        let activated = token.and_then(|token| self.ui.window().with_winit_window(|w| crate::system::activation::activate(w, token)));
        // On X11, or without a token.
        if !matches!(activated, Some(Ok(()))) {
            self.raise();
        }
    }

    // ---------------- Messages ----------------

    pub fn toast(&self, message: &str) {
        self.show_toast(message, "", false, None);
    }

    pub fn error(&self, message: &str) {
        self.show_toast(message, "", true, None);
    }

    fn toast_with(&self, message: &str, label: &str, action: impl FnOnce(&App) + 'static) {
        self.show_toast(message, label, false, Some(Box::new(action)));
    }

    fn show_toast(&self, message: &str, label: &str, error: bool, action: Option<ToastAction>) {
        let shell = self.shell();
        shell.set_toast(message.into());
        shell.set_toast_action(label.into());
        shell.set_toast_error(error);
        *self.toast_action.borrow_mut() = action;
        let number = self.toast_number.get().wrapping_add(1);
        self.toast_number.set(number);
        later(Duration::from_secs(if error { 9 } else { 6 }), move |app| {
            if app.toast_number.get() == number {
                app.close_toast();
            }
        });
    }

    fn close_toast(&self) {
        self.shell().set_toast("".into());
        self.toast_action.borrow_mut().take();
    }

    // ---------------- Popovers ----------------

    fn open_popover(&self, popover: Popover) {
        if self.shell().get_popover() == Popover::Extension && popover != Popover::Extension {
            self.close_extension_popup();
        }
        self.shell().set_popover(popover);
    }

    /// Open it, or close it if it is the open one.
    fn toggle_popover(&self, popover: Popover) -> bool {
        if self.shell().get_popover() == popover {
            self.close_popover();
            return false;
        }
        self.open_popover(popover);
        true
    }

    fn close_popover(&self) {
        self.close_extension_popup();
        self.shell().set_popover(Popover::None);
    }

    // ---------------- Session ----------------

    fn restore_session(&self) {
        use crate::config::StartupMode;
        let config = self.services.config();
        let saved = services::db().setting(SESSION_KEY).ok().flatten();
        let session = saved.and_then(|s| serde_json::from_str::<strip::Session>(&s).ok()).unwrap_or_default();
        let restore = config.general.restore_session_on_startup;
        let active = self.strip.borrow_mut().restore(session.at_startup(restore));
        let mut active = active.filter(|_| restore);
        if active.is_none() && self.waiting_urls.borrow().is_empty() {
            let home = match config.general.startup_mode {
                StartupMode::Custom if !config.general.homepage_url.is_empty() => self.home_url(),
                _ => NEW_TAB.to_string(),
            };
            active = Some(self.strip.borrow_mut().insert(Tab::new(&home)));
        }
        if let Some(active) = active {
            self.strip.borrow_mut().active = active;
        }
        let urls: Vec<(TabId, String)> = self.strip.borrow().tabs.iter().map(|t| (t.id, t.url.clone())).collect();
        for (id, url) in urls {
            let icon = self.icon_of(&url);
            if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
                tab.icon = icon;
            }
        }
        self.sync();
    }

    fn home_url(&self) -> String {
        let config = self.services.config();
        address::resolve(&config.general.homepage_url, &config.general.search_engine_url).unwrap_or_else(|| NEW_TAB.into())
    }

    /// Save the open tabs a little later; many changes make one write.
    fn session_changed(&self) {
        if !self.is_app() && !self.session_pending.replace(true) {
            later(Duration::from_secs(1), |app| {
                app.session_pending.set(false);
                app.save_session();
            });
        }
    }

    fn save_session(&self) {
        if self.is_app() {
            return;
        }
        if let Ok(json) = serde_json::to_string(&self.strip.borrow().save()) {
            self.write(move |db| {
                if let Err(err) = db.set_setting(SESSION_KEY, &json) {
                    eprintln!("caliburn: the open tabs were not saved: {err:#}");
                }
            });
        }
    }

    /// Close the window: save, let every page go, then leave the event loop.
    /// Apply the remembered size and maximized state; call before the window is shown.
    fn geometry_key(&self) -> String {
        match &self.app {
            Some(app) => format!("{}:{}", window_state::KEY, app.id),
            None => window_state::KEY.to_string(),
        }
    }

    fn restore_geometry(&self) {
        let stored = services::db().setting(&self.geometry_key()).ok().flatten();
        let state = window_state::WindowState::load(stored.as_deref());
        let window = self.ui.window();
        window.set_size(slint::LogicalSize::new(state.width, state.height));
        if state.maximized {
            window.set_maximized(true);
        }
    }

    /// Make a window that is larger than the screen fit. The screens are known once the window exists.
    fn fit_screen(&self) {
        use slint::winit_030::WinitWindowAccessor;
        let screens = self.ui.window().with_winit_window(|window| {
            let sizes = window.available_monitors().map(|screen| screen.size().to_logical::<f32>(screen.scale_factor()));
            sizes.filter(|size| size.width > 0.0 && size.height > 0.0).map(|size| (size.width, size.height)).collect::<Vec<_>>()
        });
        let window = self.ui.window();
        let size = window.size().to_logical(window.scale_factor());
        let now = window_state::WindowState { width: size.width, height: size.height, maximized: window.is_maximized() };
        if now.maximized || window.is_fullscreen() {
            return;
        }
        if let Some(state) = now.fitted(&screens.unwrap_or_default()) {
            window.set_size(slint::LogicalSize::new(state.width, state.height));
            window.set_maximized(true);
        }
    }

    /// Remember the window's size (only while it is a normal window) and whether it is maximized.
    fn save_geometry(&self) {
        let window = self.ui.window();
        if window.is_fullscreen() {
            return;
        }
        let maximized = window.is_maximized();
        let key = self.geometry_key();
        let stored = services::db().setting(&key).ok().flatten();
        let mut state = window_state::WindowState::load(stored.as_deref());
        state.maximized = maximized;
        if !maximized {
            let size = window.size().to_logical(window.scale_factor());
            state.width = size.width;
            state.height = size.height;
        }
        let json = state.to_json();
        self.write(move |db| drop(db.set_setting(&key, &json)));
    }

    /// A resize or maximize happened: save once things have been quiet for a moment.
    fn geometry_changed(&self) {
        let id = self.id;
        self.geometry_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(600), move || {
            windows::with_window(id, App::save_geometry);
        });
    }

    /// Close this window: save, let its pages go, and leave when it was the last.
    fn quit(&self) {
        if self.quitting.replace(true) {
            return;
        }
        // The browser window's state is the session; `is_app` windows have none.
        self.save_session();
        self.save_home();
        self.save_geometry();
        if !self.is_app() {
            let ratio = self.shell().get_split_ratio();
            self.write(move |db| drop(db.set_setting(SPLIT_KEY, &ratio.to_string())));
        }
        let _ = self.ui.hide();
        self.close_extension_popup();
        let views = self.views();
        let last = windows::all().is_empty();
        if !last {
            views.iter().for_each(|v| self.forget_view(v.id));
            if !self.is_app() {
                self.services.extensions.set_tabs(Vec::new());
            }
        }
        views.iter().for_each(View::close);
        if last {
            self.services.extensions.stop();
        }
        self.leave_when_closed(0);
    }

    fn leave_when_closed(&self, waited: u32) {
        let open = self.views().iter().any(|v| v.browser().is_some());
        if open && waited < 60 {
            later(Duration::from_millis(50), move |app| app.leave_when_closed(waited + 1));
            return;
        }
        // Everything queued before this is written before it runs.
        let (tx, rx) = mpsc::channel();
        self.write(move |_| {
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(Duration::from_secs(5));
        if windows::all().is_empty() {
            let _ = slint::quit_event_loop();
        } else {
            let id = self.id;
            // Not from inside one of this window's own calls.
            slint::Timer::single_shot(Duration::ZERO, move || {
                windows::remove(id);
                surface::forget_window(id);
            });
        }
    }

    // ---------------- UI state ----------------

    /// Bring the whole window in line with the state.
    fn sync(&self) {
        self.sync_tabs();
        self.sync_page();
        self.session_changed();
    }

    /// The strip's rows, or only those that have `filter` in their title or address.
    fn tab_rows(&self, filter: &str) -> Vec<TabRow> {
        let strip = self.strip.borrow();
        let shown = strip.panes();
        let color = |group: Option<i32>| {
            let index = group.and_then(|g| strip.group(g)).map_or(0, |g| g.color);
            let (r, g, b) = strip::GROUP_COLORS[index % strip::GROUP_COLORS.len()];
            slint::Color::from_rgb_u8(r, g, b)
        };
        strip
            .rows(filter)
            .into_iter()
            .filter_map(|row| match row {
                strip::Row::Group(id) => {
                    let group = strip.group(id)?;
                    Some(TabRow {
                        kind: 1,
                        id,
                        title: group.title.as_str().into(),
                        group_color: color(Some(id)),
                        collapsed: group.collapsed,
                        count: strip.tabs.iter().filter(|t| t.group == Some(id)).count() as i32,
                        ..Default::default()
                    })
                }
                strip::Row::Tab(id) => {
                    let tab = strip.get(id)?;
                    let label = tab.label();
                    let host = services::host_of(&tab.url);
                    Some(TabRow {
                        kind: 0,
                        id,
                        initial: initial(if host.is_empty() { &label } else { &host }),
                        title: label.into(),
                        icon: tab.icon.clone().unwrap_or_default(),
                        has_icon: tab.icon.is_some(),
                        internal: tab_icons::is_internal(&tab.url),
                        pending: tab.icon.is_none() && tab.icon_pending,
                        active: id == strip.active,
                        shown: shown.contains(&id),
                        loading: tab.loading,
                        pinned: tab.pinned,
                        muted: tab.muted,
                        audible: tab.view.as_ref().is_some_and(|v| self.services.media.is_audible(v.id)),
                        sleeping: tab.view.is_none() && id != strip.active && !tab.is_home(),
                        grouped: tab.group.is_some(),
                        group_color: color(tab.group),
                        fresh: self.entering.borrow().contains(&id),
                        ..Default::default()
                    })
                }
            })
            .collect()
    }

    fn sync_tabs(&self) {
        let shell = self.shell();
        // While the cards are open the filter is theirs.
        let filter = if shell.get_vertical() && !self.cards.is_open() { shell.get_tab_filter() } else { SharedString::new() };
        let rows = self.tab_rows(&filter);
        let strip = self.strip.borrow();
        shell.set_tab_count(strip.tabs.len() as i32);
        let seats = strip.seats(self.neighbours_at_rest());
        shell.set_unseated(strip.tabs.len().saturating_sub(seats.len()) as i32);
        let infos = strip
            .tabs
            .iter()
            .filter_map(|t| {
                let view = t.view.as_ref()?;
                Some(TabInfo {
                    view: view.id,
                    url: t.url.clone(),
                    title: t.label(),
                    active: t.id == strip.active,
                    pinned: t.pinned,
                    muted: t.muted,
                    audible: self.services.media.is_audible(view.id),
                    loading: t.loading,
                    sleeping: false,
                })
            })
            .collect();
        drop(strip);
        let mut rows = tab_rows::keep_leaving(&self.rows, rows, &self.leaving.borrow());
        for row in &mut rows {
            row.seat = seats.iter().position(|id| *id == row.id && row.kind == 0 && !row.closing).map_or(-1, |at| at as i32);
        }
        if let Some(front) = rows.iter().find(|r| r.active).filter(|r| shell.get_front() != **r) {
            shell.set_front(front.clone());
        }
        shell.set_group_rows(rows.iter().filter(|r| r.kind == 1).count() as i32);
        shell.set_pinned_count(rows.iter().filter(|r| r.pinned && !r.closing).count() as i32);
        shell.set_closing_tabs(rows.iter().filter(|r| r.closing).count() as i32);
        tab_rows::update(&self.rows, rows);
        if self.cards.is_open() {
            self.deal_cards();
        }
        self.count_tabs();
        self.sync_recordings();
        if !self.is_app() {
            self.services.extensions.set_tabs(infos);
        }
    }

    /// The panes and everything in the toolbar that belongs to the page.
    pub fn sync_page(&self) {
        let strip = self.strip.borrow();
        let ids = strip.panes();
        let panes: Vec<Pane> = ids
            .iter()
            .filter_map(|id| strip.get(*id))
            .map(|t| Pane {
                tab: t.id,
                url: address::display(&t.url).into(),
                loading: t.loading,
                can_back: t.back || t.is_opening(),
                can_forward: t.forward,
                crashed: t.crashed,
                docked: t.docked,
                cursor: MouseCursorInner::BuiltIn(t.cursor),
                home: t.shows_home(),
                splash: t.cover == strip::Cover::Icon,
            })
            .collect();
        let focused = ids.iter().position(|id| *id == strip.active).unwrap_or(0) as i32;
        let home = !self.is_app() && panes.len() == 1 && panes[0].home;
        let shell = self.shell();
        if let Some(tab) = strip.active_tab() {
            let shown = address::shown(&tab.url);
            let url = &*shown;
            let web = url.starts_with("http://") || url.starts_with("https://");
            // The warning page stands for a site whose certificate is refused, even before its details arrive.
            // Neither good nor bad until the certificate has been looked at.
            let certificate = tab.certificate.as_ref().map(|c| c.valid);
            let refused = certificate == Some(false) || tab.url.starts_with("caliburn://certerror/");
            let blocked = tab.view.as_ref().map_or(0, |v| v.blocked.load(std::sync::atomic::Ordering::Relaxed));
            let zoom = self.services.sites.zoom(url, self.services.config().appearance.default_zoom);
            if !self.ui.get_omnibox_focused() {
                shell.set_url(address::display(url).into());
            }
            shell.set_place(address::place(url, &tab.title).into());
            shell.set_title(tab.label().into());
            shell.set_web(web);
            shell.set_secure(url.starts_with("https://") && certificate == Some(true) && !refused);
            shell.set_insecure(url.starts_with("http://") && !crate::sites::is_this_computer(&services::host_of(url)) || refused);
            shell.set_refused(refused);
            shell.set_can_back(tab.back || tab.is_opening());
            shell.set_can_forward(tab.forward);
            shell.set_loading(tab.loading);
            shell.set_progress(tab.progress);
            shell.set_zoom((zoom * 100.0).round() as i32);
            shell.set_shield(self.services.sites.shield_on(url));
            shell.set_strict(web && !self.services.sites.trusts(&services::host_of(url)));
            shell.set_blocked(blocked as i32);
            shell.set_popup_blocked(tab.blocked_popup.is_some());
            shell.set_reader(tab.readable || url.starts_with("caliburn://reader/"));
            shell.set_fullscreen(tab.fullscreen || self.input.borrow().fullscreen);
            shell.set_status(tab.status.as_str().into());
            shell.set_has_logins(tab.view.as_ref().is_some_and(|v| self.logins.borrow().contains_key(&v.id)));
            shell.set_installable(tab.manifest && self.can_install(url));
            let devices = tab.view.as_ref().map(|v| crate::hid::bridge::open_devices(v.id).join(", ")).unwrap_or_default();
            shell.set_hid_active(devices.into());
            if self.is_app() {
                let host = services::host_of(url);
                shell.set_app_origin(if host.is_empty() { address::display(url) } else { host }.into());
            }
        }
        drop(strip);
        self.sync_alarm();
        self.home_shown(panes.iter().any(|p| p.home), home);
        update_model(&self.panes, panes);
        shell.set_focused_pane(focused);
        let title = self.window_title();
        if self.ui.get_window_title() != title {
            self.ui.set_window_title(title);
        }
    }

    /// The cached icon of a site.
    fn icon_of(&self, url: &str) -> Option<slint::Image> {
        if let Some(icon) = self.stored_tab_icon(url) {
            return Some(icon);
        }
        let host = services::host_of(url);
        if host.is_empty() {
            return None;
        }
        if let Some(icon) = self.icons.borrow().get(&host) {
            return icon.clone();
        }
        let icon = crate::system::favicons::image(&crate::system::favicons::cache_dir(), &host);
        self.icons.borrow_mut().insert(host, icon.clone());
        icon
    }

    fn refresh_downloads(&self) {
        let (running, progress, speed) = self.services.downloads.summary();
        let shell = self.shell();
        if running == 0 && shell.get_downloads_active() > 0 {
            self.download_ended();
        }
        shell.set_downloads_active(running as i32);
        shell.set_downloads_progress(progress);
        shell.set_downloads_speed(if speed > 0 { format!("{}/s", crate::downloads::bytes(speed)) } else { String::new() }.into());
        self.home_downloads_changed();
        if shell.get_popover() != Popover::Downloads {
            return;
        }
        let shown = &self.download_rows;
        let rows = self.services.downloads.rows(6);
        for (at, r) in rows.iter().enumerate() {
            let row = crate::ui::DownloadRow {
                id: r.id as i32,
                name: r.name.as_str().into(),
                detail: r.detail().into(),
                state: r.state.into(),
                progress: r.progress(),
                threads: r.threads as i32,
                sha256: r.sha256.as_str().into(),
                check: r.check.into(),
            };
            match shown.row_data(at) {
                Some(old) if old == row => {}
                Some(old) if old.id == row.id => shown.set_row_data(at, row),
                // A newer download pushed the others down.
                _ => shown.insert(at, row),
            }
        }
        while shown.row_count() > rows.len() {
            shown.remove(shown.row_count() - 1);
        }
    }

    pub fn media_changed(&self) {
        let media = &self.services.media;
        let shown = self.shell().get_media();
        let rows = media
            .list()
            .into_iter()
            .map(|(view, state)| {
                let pictures = media.art(&state.art).pictures;
                let mut row = crate::ui::MediaRow {
                    view: view as i32,
                    title: state.title.as_str().into(),
                    artist: state.artist.as_str().into(),
                    playing: state.playing,
                    next: state.next,
                    previous: state.previous,
                    position: state.position as f32,
                    duration: state.duration as f32,
                    live: state.live,
                    art: state.art.as_str().into(),
                    has_art: pictures.is_some(),
                    ..Default::default()
                };
                // The images of the last report are kept, so that the renderer does not upload
                // the same pixels on every tick.
                match shown.iter().find(|old| old.has_art && old.art == row.art) {
                    Some(old) => (row.thumb, row.backdrop) = (old.thumb, old.backdrop),
                    None => {
                        if let Some(pictures) = pictures {
                            row.thumb = slint::Image::from_rgba8(pictures.thumb.clone());
                            row.backdrop = slint::Image::from_rgba8(pictures.backdrop.clone());
                        }
                    }
                }
                row
            })
            .collect::<Vec<_>>();
        if rows.is_empty() && self.shell().get_popover() == Popover::Media {
            self.close_popover();
        }
        // Rows are updated in place: replacing the model would rebuild the cards and end a
        // drag on the seek bar.
        let same_players = shown.row_count() == rows.len() && shown.iter().zip(&rows).all(|(a, b)| a.view == b.view);
        if same_players {
            for (at, row) in rows.into_iter().enumerate() {
                if shown.row_data(at).as_ref() != Some(&row) {
                    shown.set_row_data(at, row);
                }
            }
        } else {
            self.shell().set_media(model(rows));
        }
        self.sync_tabs();
    }

    pub fn cookies_rejected(&self, view: ViewId) {
        let active = self.active_view().is_some_and(|v| v.id == view);
        if active {
            self.toast("Cookie banner rejected for you.");
        }
    }

    pub fn refresh_user_content(&self) {
        self.views().iter().for_each(cdp::refresh_user_content);
    }

    /// A script changed its stored values; they are part of what is injected.
    pub fn user_values_changed(&self) {
        self.services.userscripts.rebuild(&self.services.config());
        self.refresh_user_content();
    }
}
