//! Opening, closing, showing, splitting and sleeping tabs.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};

use super::strip::{self, Cover, SavedTab, Tab, TabId};
use super::{App, Closed, NEW_TAB, address, in_browser, later, on_view};
use crate::cef_engine::view::{Geometry, lock};
use crate::cef_engine::{View, ViewId, history};
use crate::config::Tabs;
use crate::services;
use crate::spaces::SpaceId;
use crate::system::memory::{Memory, Room};
use crate::ui::{Frame, Popover, TabDrag, Turn};

const CLOSED_LIMIT: usize = 30;
/// A page that does not answer "may I close you?" is closed anyway.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(1500);
/// A page that has begun but paints nothing is shown after this time all the same.
const PAINT_PATIENCE: Duration = Duration::from_millis(900);
/// How long a load that brought no page may still turn into one: a warning, a second try.
const SECOND_TRY: Duration = Duration::from_millis(500);
/// True if a form on the page holds something the user typed.
const HAS_INPUT: &str = "Array.from(document.querySelectorAll('input,textarea')).some(e => \
    (/^(text|search|email|url|tel|number|password|)$/.test(e.type) || e.tagName === 'TEXTAREA') && e.value !== e.defaultValue) \
    || !!document.querySelector('[contenteditable=true]:focus')";

/// How often tabs are looked at. Pages fill a small memory within seconds.
fn sleep_round() -> Duration {
    Duration::from_secs(if room() == Room::Plenty { 10 } else { 2 })
}

/// Is there room for tabs that nobody looks at?
fn room() -> Room {
    Memory::now().map_or(Room::Plenty, Memory::room)
}

fn idle_for_sleep(tab: &Tab, settings: &Tabs, room: Room) -> bool {
    let chosen = Duration::from_secs(u64::from(settings.tab_sleep_timeout_minutes) * 60);
    let still = !tab.closing && (!tab.loading || room == Room::Short);
    settings.tab_sleep_enabled && !tab.pinned && still && tab.last_used.elapsed() > room.rest_after(chosen)
}

/// A call, music or a download must not end because nobody looks at the page.
fn is_busy(view: &View) -> bool {
    view.records.load(Ordering::Relaxed) != 0 || !lock(&view.downloading).is_empty() || services::get().media.is_audible(view.id)
}

impl App {
    fn geometry(&self, surface: usize) -> Geometry {
        let (width, height) = self.sizes.get()[surface.min(2)];
        Geometry { width: width.round() as i32, height: height.round() as i32, scale: self.ui.window().scale_factor() }
    }

    fn surface_of(&self, view: ViewId) -> Option<usize> {
        if self.popup.borrow().as_ref().is_some_and(|p| p.id == view) {
            return Some(2);
        }
        let strip = self.strip.borrow();
        strip.panes().iter().position(|id| strip.get(*id).is_some_and(|t| t.view.as_ref().is_some_and(|v| v.id == view)))
    }

    /// The page that is seen there and gets what the pointer does.
    pub(super) fn view_at(&self, surface: usize) -> Option<View> {
        self.page_at(surface).filter(|_| self.cover_of(surface) == Cover::None)
    }

    /// The page that belongs there, even if something covers it.
    fn page_at(&self, surface: usize) -> Option<View> {
        if surface == 2 {
            return self.popup.borrow().clone();
        }
        let strip = self.strip.borrow();
        strip.panes().get(surface).and_then(|id| strip.get(*id)).filter(|t| !t.is_home()).and_then(|t| t.view.clone())
    }

    pub(super) fn cover_of(&self, surface: usize) -> Cover {
        let strip = self.strip.borrow();
        strip.panes().get(surface).filter(|_| surface < 2).and_then(|id| strip.get(*id)).map_or(Cover::None, |t| t.cover)
    }

    /// The home screen is what is seen there.
    pub(super) fn shows_home(&self, surface: usize) -> bool {
        let strip = self.strip.borrow();
        strip.panes().get(surface).and_then(|id| strip.get(*id)).is_some_and(Tab::shows_home)
    }

    /// The window (or the divider) changed a surface's size.
    pub(super) fn resized(&self, surface: usize, width: f32, height: f32) {
        if width < 1.0 || height < 1.0 || surface > 2 {
            return;
        }
        let mut sizes = self.sizes.get();
        sizes[surface] = (width, height);
        self.sizes.set(sizes);
        if surface < 2
            && let Some(view) = self.page_at(surface)
        {
            view.set_geometry(self.geometry(surface));
        }
    }

    pub(super) fn scale_changed(&self) {
        for surface in 0..3 {
            if let Some(view) = self.page_at(surface) {
                view.set_geometry(self.geometry(surface));
            }
        }
    }

    /// Put the newest frame of `view` on the screen.
    pub(super) fn draw(&self, view: &View, surface: usize) {
        let cover = self.cover_of(surface);
        if cover != Cover::None {
            return self.draw_without_page(surface, cover == Cover::Icon);
        }
        let scale = self.ui.window().scale_factor();
        let mut out = Frame::default();
        let newest = view.surface.frame();
        if surface == 0 {
            *self.last_view.borrow_mut() = Some(view.surface.clone());
        }
        let painted = lock(&view.painted).take();
        self.glass_page(surface, newest.clone(), painted);
        if let Some(frame) = newest {
            out.page = frame.image();
            let size = out.page.size();
            (out.width, out.height) = (size.width as f32 / scale, size.height as f32 / scale);
            self.is_awake();
        } else if let Some(picture) = self.picture_while_waking(view.id) {
            // The page comes back as it was, only less sharp, until it has loaded.
            let size = picture.size();
            out.width = self.sizes.get()[surface].0;
            out.height = out.width * size.height as f32 / size.width as f32;
            out.page = picture;
        }
        let rect = crate::cef_engine::view::lock(&view.popup_rect).clone();
        if let (Some(rect), Some(frame)) = (rect, view.popup.frame()) {
            out.has_popup = true;
            out.popup = frame.image();
            (out.popup_x, out.popup_y) = (rect.x as f32, rect.y as f32);
            (out.popup_width, out.popup_height) = (rect.width as f32, rect.height as f32);
        }
        self.frames.set_row_data(surface, out);
    }

    pub(super) fn frame(&self, id: ViewId) {
        let Some(surface) = self.surface_of(id) else { return };
        if let Some(view) = self.page_at(surface) {
            self.uncover(surface, &view);
            self.draw(&view, surface);
        }
    }

    /// The pane shows the home screen or, if `icon`, one of its icons.
    fn draw_without_page(&self, surface: usize, icon: bool) {
        self.frames.set_row_data(surface, Frame::default());
        if surface == 0 {
            self.last_view.borrow_mut().take();
        }
        self.glass_home(surface, icon);
    }

    /// Show the page as soon as it has something to show.
    fn uncover(&self, surface: usize, view: &View) {
        let cover = self.cover_of(surface);
        let mut committed = None;
        self.tab_of(view.id, |t| committed = t.committed);
        let Some(committed) = committed.filter(|_| cover != Cover::None && view.surface.frame().is_some()) else { return };
        let waited = committed.elapsed();
        if !view.has_drawn() && waited < PAINT_PATIENCE {
            let id = view.id;
            return later(PAINT_PATIENCE - waited, move |app| app.frame(id));
        }
        // The icon is still growing; `turn` looks again when it is done.
        if cover == Cover::Icon && !self.turned.borrow().is_empty() {
            return;
        }
        self.tab_of(view.id, |t| (t.cover, t.committed) = (Cover::None, None));
        self.sync_page();
    }

    /// The page of a covered tab has begun to replace what was there.
    pub(super) fn page_began(&self, view: ViewId) {
        let mut begins = false;
        self.tab_of(view, |t| {
            begins = t.is_opening();
            if begins {
                t.committed = Some(Instant::now());
            }
        });
        if begins {
            later(PAINT_PATIENCE, move |app| app.frame(view));
        }
    }

    /// A load has ended. Without a page (a download, another program, a click on Stop) the home screen is
    /// what stays.
    pub(super) fn load_ended(&self, view: ViewId) {
        let mut waits = false;
        self.tab_of(view, |t| waits = t.is_opening());
        if !waits {
            return;
        }
        later(SECOND_TRY, move |app| {
            let mut left = false;
            app.tab_of(view, |t| {
                left = t.is_opening() && !t.loading;
                if left {
                    t.go_home();
                }
            });
            if left {
                app.show_panes();
                app.sync();
            }
        });
    }

    /// Make the panes show their tabs, waking them if needed, and hide the rest.
    pub(super) fn show_panes(&self) {
        if !self.ready.get() || self.quitting.get() {
            return;
        }
        let panes = self.strip.borrow().panes();
        let mut visible = Vec::new();
        for (surface, id) in panes.iter().enumerate() {
            let geometry = self.geometry(surface);
            let (existing, home) = self.strip.borrow().get(*id).map(|t| (t.view.clone(), t.is_home())).unwrap_or_default();
            if home {
                if let Some(tab) = self.strip.borrow_mut().get_mut(*id) {
                    tab.last_used = Instant::now();
                }
                self.draw_without_page(surface, false);
                continue;
            }
            let view = match existing {
                Some(view) => {
                    view.set_geometry(geometry);
                    view
                }
                None => {
                    let mut strip = self.strip.borrow_mut();
                    let space = strip.space();
                    let Some(tab) = strip.get_mut(*id) else { continue };
                    tab.open(space, geometry, self.id)
                }
            };
            if let Some(tab) = self.strip.borrow_mut().get_mut(*id) {
                tab.last_used = Instant::now();
            }
            if !self.shown.borrow().contains(&view.id) {
                view.set_visible(true);
            }
            self.draw(&view, surface);
            visible.push(view.id);
        }
        for surface in panes.len()..2 {
            self.frames.set_row_data(surface, Frame::default());
            self.glass_page(surface, None, None);
        }
        let hidden: Vec<ViewId> = self.shown.borrow().iter().filter(|v| !visible.contains(v)).copied().collect();
        for view in self.views().iter().filter(|v| hidden.contains(&v.id)) {
            // Not in the condition: the tabs would stay borrowed until its end.
            let tab = self.strip.borrow_mut().by_view(view.id).map(|t| t.id);
            if let Some(tab) = tab {
                self.take_picture(tab);
            }
            view.set_focus(false);
            view.set_visible(false);
        }
        // There is one grown icon at a time. A tab that comes back later shows the home screen.
        for tab in self.strip.borrow_mut().all_mut().filter(|t| t.cover == Cover::Icon && !panes.contains(&t.id)) {
            tab.cover = Cover::Home;
        }
        *self.shown.borrow_mut() = visible;
        self.check_picker();
        self.give_focus();
    }

    /// Tell Chromium which page has the keyboard.
    pub(super) fn give_focus(&self) {
        let focused = self.ui.get_page_focused() && self.input.borrow().window_focused;
        let target = self.keyboard_view().map(|v| v.id);
        let popup = self.popup.borrow().clone();
        for view in self.views().iter().chain(popup.iter()) {
            if Some(view.id) == target {
                view.set_focus(focused);
            } else if self.shown.borrow().contains(&view.id) {
                view.set_focus(false);
            }
        }
    }

    // ---------------- Opening ----------------

    /// Open what was typed, dropped or passed on the command line.
    pub(super) fn open_typed(&self, input: &str) {
        let config = self.services.config();
        if let Some(url) = address::resolve(input, &config.general.search_engine_url) {
            self.open_tab(&url, true);
        }
    }

    /// The user wants `url` in a new tab.
    pub fn open_tab(&self, url: &str, active: bool) {
        if !self.opens_new_elsewhere(url, active) {
            self.add_tab(Tab { asked: true, ..Tab::new(url) }, active);
        }
    }

    pub fn open_tab_from(&self, opener: ViewId, url: &str, foreground: bool) {
        let opener = self.strip.borrow_mut().by_view(opener).map(|t| t.id);
        self.add_tab(Tab { opener, ..Tab::new(url) }, foreground);
    }

    /// For whoever is not the user: an extension, a page out of sight. It does not change the space in front.
    pub fn open_tab_in(&self, space: SpaceId, url: &str, active: bool) {
        self.add_tab_at(Tab::new(url), active, Some(space), None);
    }

    pub(super) fn add_tab_in(&self, space: SpaceId, tab: Tab, active: bool) -> TabId {
        self.add_tab_at(tab, active, Some(space), None)
    }

    /// Open it in a space, and go there.
    pub(super) fn show_in(&self, space: SpaceId, url: &str) {
        let id = self.add_tab_at(Tab::new(url), true, Some(space), None);
        self.select(id);
    }

    /// The tab goes to the space of its page or its opener, else to the one in front.
    pub(super) fn add_tab(&self, tab: Tab, active: bool) -> TabId {
        self.add_tab_at(tab, active, None, None)
    }

    /// `at` puts the tab there instead of next to its opener or at the end.
    fn add_tab_at(&self, mut tab: Tab, active: bool, space: Option<SpaceId>, at: Option<usize>) -> TabId {
        // An app window has one page; everything else opens in the browser, with the same logins.
        if self.is_app() && !self.strip.borrow().tabs.is_empty() {
            tab.opener = None;
            let space = self.space();
            let id = in_browser(|browser| {
                if let Some(view) = &tab.view {
                    view.move_to(browser.id);
                }
                let id = browser.add_tab_at(tab, active, Some(space), None);
                if active {
                    browser.select(id);
                    browser.raise();
                }
                id
            });
            return id.unwrap_or_default();
        }
        if tab.icon.is_none() {
            tab.icon = self.icon_of(&tab.url);
        }
        let sleeping = tab.view.is_none();
        let (id, space) = {
            let mut strip = self.strip.borrow_mut();
            let id = match space {
                Some(space) => strip.insert_in(space, tab),
                None => strip.insert(tab),
            };
            let space = strip.space_of(id).unwrap_or_else(|| strip.space());
            if let Some(at) = at {
                strip.within(space, |strip| strip.move_to(id, at));
            }
            (id, space)
        };
        if space != self.space() {
            self.strip.borrow_mut().within(space, |strip| {
                if active || strip.active_tab().is_none() {
                    strip.active = id;
                }
            });
            if sleeping && self.ready.get() && room() != Room::Short {
                self.load_in_background(id);
            }
            self.sync();
            return id;
        }
        self.animate_open(id);
        if active || self.strip.borrow().active_tab().is_none() {
            self.select(id);
        } else {
            // Where there is no room it loads once somebody looks at it.
            if sleeping && self.ready.get() && room() != Room::Short {
                self.load_in_background(id);
            }
            self.sync();
        }
        id
    }

    /// Let the row of a tab that is about to appear grow into place.
    fn animate_open(&self, id: TabId) {
        // Nothing to watch before the window is up.
        if !self.ready.get() {
            return;
        }
        self.entering.borrow_mut().insert(id);
        let time = Duration::from_millis(self.shell().get_tab_open_time() as u64);
        later(time, move |app| {
            app.entering.borrow_mut().remove(&id);
            app.sync_tabs();
        });
    }

    /// Keep the row of a closed tab on screen while it shrinks away.
    fn animate_close(&self, id: TabId) {
        self.entering.borrow_mut().remove(&id);
        self.leaving.borrow_mut().insert(id);
        let time = Duration::from_millis(self.shell().get_tab_close_time() as u64);
        later(time, move |app| {
            app.leaving.borrow_mut().remove(&id);
            app.sync_tabs();
        });
    }

    fn load_in_background(&self, id: TabId) {
        let geometry = self.geometry(0);
        let mut strip = self.strip.borrow_mut();
        let Some(space) = strip.space_of(id) else { return };
        if let Some(tab) = strip.get_mut(id).filter(|t| !t.is_home()) {
            tab.open(space, geometry, self.id).set_visible(false);
        }
    }

    pub(super) fn new_tab(&self) {
        self.open_tab(NEW_TAB, true);
        // Once the bar shows the new tab.
        later(Duration::ZERO, |app| app.ui.invoke_focus_omnibox());
    }

    /// Bring a tab to the front.
    pub(super) fn select(&self, id: TabId) {
        self.put_in_front(id);
        self.close_cards();
    }

    /// The same while its card stays a card. A tab of another space comes with that.
    fn put_in_front(&self, id: TabId) {
        let space = self.strip.borrow().space_of(id);
        if let Some(space) = space.filter(|space| *space != self.space()) {
            return self.go_to(space, Some(id));
        }
        self.turn_to(id);
        let changed = {
            let mut strip = self.strip.borrow_mut();
            if strip.index(id).is_none() {
                return;
            }
            std::mem::replace(&mut strip.active, id) != id
        };
        if changed {
            self.close_find();
            self.whole_bar();
            if self.shell().get_popover() != Popover::None {
                self.close_popover();
            }
            if self.ui.get_omnibox_focused() {
                self.ui.invoke_focus_page();
            }
            self.shell().set_tooltip("".into());
        }
        self.show_panes();
        self.sync();
        self.next_prompt();
        self.show_waiting();
        if changed {
            // The bar keeps its text while it has the focus; now it has not.
            later(Duration::ZERO, App::sync_page);
            // The next page is about to need what the last one holds.
            if room() == Room::Short {
                later(Duration::ZERO, App::let_tabs_sleep);
            }
        }
    }

    /// Show the way from the page in front to that of `id`: tabs lie side by side, a new one rises in
    /// front of the others, a closed one falls away.
    fn turn_to(&self, id: TabId) {
        let kind = {
            let strip = self.strip.borrow();
            if strip.active == id || strip.split.is_some_and(|(a, b)| a == id || b == id) {
                return;
            }
            match (strip.index(strip.active), strip.index(id)) {
                _ if self.entering.borrow().contains(&id) => 2,
                (Some(old), Some(new)) => i32::from(new < old),
                // The one in front is closed.
                (None, _) => 3,
                (_, None) => return,
            }
        };
        self.turn(kind);
    }

    /// Show the way from what is in front now to what is about to be there. `kind`: see `Turn`. False
    /// if there is none to be seen.
    pub(super) fn turn(&self, kind: i32) -> bool {
        let shell = self.shell();
        let time = Duration::from_millis(shell.get_turn_time() as u64);
        let panes = self.panes.row_count();
        if time.is_zero() || panes != 1 || !self.ready.get() || self.cards.is_open() || shell.get_cards() {
            return false;
        }
        let home = self.panes.row_data(0).is_some_and(|p| p.home);
        let turn = match self.frames.row_data(0).filter(|f| f.width > 0.0) {
            _ if home => Turn { kind, home, width: self.sizes.get()[0].0, height: self.sizes.get()[0].1, ..Turn::default() },
            Some(old) => Turn { kind, page: old.page, width: old.width, height: old.height, home },
            None => return false,
        };
        // The page may be gone before its picture is.
        self.turned.borrow_mut().push_back(self.last_view.borrow().clone());
        self.glass.page_leaves();
        shell.set_turn(turn);
        shell.set_turn_side(!shell.get_turn_side());
        later(time + Duration::from_millis(50), |app| {
            let over = {
                let mut turned = app.turned.borrow_mut();
                turned.pop_front();
                turned.is_empty()
            };
            if over {
                app.shell().set_turn(Turn::default());
                app.glass.page_has_left();
                // A page may have been waiting for its icon to be grown.
                if let Some(view) = app.page_at(0).filter(|_| app.cover_of(0) != Cover::None) {
                    app.frame(view.id);
                }
            }
        });
        true
    }

    pub(super) fn select_neighbour(&self, step: i32) {
        let next = self.strip.borrow().neighbour(step);
        if let Some(id) = next {
            self.select(id);
        }
    }

    pub(super) fn select_number(&self, number: usize) {
        let id = {
            let strip = self.strip.borrow();
            if number == 9 { strip.tabs.last() } else { strip.tabs.get(number - 1) }.map(|t| t.id)
        };
        if let Some(id) = id {
            self.select(id);
        }
    }

    /// Load `url` in this tab.
    pub(super) fn navigate(&self, id: TabId, url: &str) {
        self.leave_for(id, url, Cover::Home);
    }

    /// The same; if the tab is at the home screen, `cover` is seen until the page is there.
    pub(super) fn leave_for(&self, id: TabId, url: &str, cover: Cover) {
        if url.starts_with("caliburn://newtab") {
            return self.lead_home(id);
        }
        if !self.opens_elsewhere(id, url) {
            self.leave(id, url, cover, true);
        }
    }

    /// `asked`: by the user.
    fn leave(&self, id: TabId, url: &str, cover: Cover, asked: bool) {
        let icon = self.icon_of(url);
        let (view, from_home) = {
            let mut strip = self.strip.borrow_mut();
            let Some(tab) = strip.get_mut(id) else { return };
            let from_home = tab.is_home() || tab.is_opening();
            if from_home {
                (tab.from_home, tab.cover, tab.committed, tab.loading, tab.progress) = (true, cover, None, true, 0.0);
                (tab.icon_pending, tab.icon) = (icon.is_none() && url.starts_with("http"), icon);
                tab.title.clear();
            }
            tab.url = url.to_string();
            (tab.asked, tab.outside, tab.offer) = (asked, false, None);
            if asked {
                tab.offered.clear();
            }
            tab.crashed = false;
            // What was found out about the last page.
            (tab.readable, tab.manifest, tab.certificate, tab.blocked_popup) = (false, false, None, None);
            (tab.view.clone(), from_home)
        };
        if let Some(view) = &view {
            if from_home {
                // Whatever it showed before the home screen.
                view.surface.clear();
            }
            view.load_new(url, asked);
        }
        if from_home || view.is_none() {
            self.show_panes();
        }
        self.sync();
    }

    /// Take a tab to the home screen.
    fn lead_home(&self, id: TabId) {
        if self.is_app() {
            // There is none in an app's window, which has nothing but its page.
            return self.close_tab(id);
        }
        let (view, opening, empty) = {
            let strip = self.strip.borrow();
            let Some(tab) = strip.get(id).filter(|t| !t.is_home()) else { return };
            (tab.view.clone(), tab.is_opening(), tab.url.starts_with("about:"))
        };
        match view {
            // An empty page may belong to the page that opened it. It would stay the same page on the way
            // home, and tell the other one the address.
            Some(view) if view.is_starting() || empty && !opening => {
                self.forget_view(view.id);
                view.close();
                if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
                    tab.view = None;
                }
            }
            // Chromium says when it is there; see `came_home`.
            Some(view) if !opening => return view.load(history::home()),
            Some(view) => view.with_host(|browser, _| cef::ImplBrowser::stop_load(browser)),
            None => {}
        }
        if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
            tab.go_home();
        }
        self.show_panes();
        self.sync();
    }

    /// A page made room for the home screen: with Back, the home button or a link.
    pub(super) fn came_home(&self, view: ViewId) {
        let mut from = String::new();
        let Some(id) = self.tab_of(view, |t| {
            from.clone_from(&t.url);
            t.go_home();
        }) else {
            return;
        };
        self.cancel_offer(view);
        self.logins.borrow_mut().remove(&view);
        self.services.userscripts.forget(view);
        if self.strip.borrow().active == id {
            self.whole_bar();
            self.close_find();
            let its_icon = self.aim_at_icon(&from);
            self.turn(if its_icon { 5 } else { 3 });
        }
        self.show_panes();
        // What is on its way out has its own hold on the last frame.
        if let Some(view) = self.views().into_iter().find(|v| v.id == view) {
            view.surface.clear();
        }
        self.refresh_bookmarked();
        self.sync();
    }

    pub(super) fn duplicate(&self, id: TabId) {
        let copy = self.strip.borrow().get(id).map(|t| Tab { opener: Some(id), title: t.title.clone(), icon: t.icon.clone(), ..Tab::new(&t.url) });
        if let Some(tab) = copy {
            self.add_tab(tab, true);
        }
    }

    // ---------------- Closing ----------------

    pub(super) fn close_tab(&self, id: TabId) {
        let view = {
            let mut strip = self.strip.borrow_mut();
            let Some(tab) = strip.get_mut(id) else { return };
            if std::mem::replace(&mut tab.closing, true) {
                // Asked twice: the user means it.
                tab.crashed = true;
            }
            tab.view.clone().filter(|v| !tab.crashed && v.browser().is_some())
        };
        match view {
            None => self.drop_tab(id),
            Some(view) => {
                view.request_close();
                later(CLOSE_TIMEOUT, move |app| {
                    let stuck = app.strip.borrow().get(id).is_some_and(|t| t.closing) && !app.has_prompt_for(view.id);
                    if stuck {
                        app.drop_tab(id);
                    }
                });
            }
        }
    }

    /// The user chose to stay on the page.
    pub(super) fn keep_tab(&self, view: ViewId) {
        if let Some(tab) = self.strip.borrow_mut().by_view(view) {
            tab.closing = false;
        }
    }

    /// Remove a tab; its page is gone or is closed now.
    pub(super) fn drop_tab(&self, id: TabId) {
        let Some(space) = self.strip.borrow().space_of(id) else { return };
        let Some((index, tab, next)) = self.strip.borrow_mut().remove(id) else { return };
        let in_front = space == self.space();
        let last = self.strip.borrow().all().next().is_none();
        let closes_window = last && strip::last_tab_closes_window(self.is_app(), self.services.config().general.close_window_with_last_tab);
        // Before anything below can redraw the strip.
        if in_front && !closes_window && !self.quitting.get() {
            self.animate_close(id);
        }
        if let Some(view) = &tab.view {
            self.forget_view(view.id);
            view.close();
        }
        if !tab.is_home() && tab.url != "about:blank" {
            let saved = tab.saved();
            let mut closed = self.closed.borrow_mut();
            closed.push(Closed { space, tab: saved, index });
            if closed.len() > CLOSED_LIMIT {
                closed.remove(0);
            }
        }
        if self.quitting.get() {
            return;
        }
        let was_active = self.strip.borrow().active == id;
        match next {
            _ if closes_window => self.quit(),
            _ if !in_front => self.sync(),
            None => self.new_tab(),
            Some(next) if was_active => self.put_in_front(next),
            Some(_) => {
                self.show_panes();
                self.sync();
            }
        }
    }

    /// Everything kept for a page that is gone.
    pub(super) fn forget_view(&self, view: ViewId) {
        self.services.media.forget(view);
        self.services.userscripts.forget(view);
        crate::hid::bridge::context_gone(view, None);
        self.logins.borrow_mut().remove(&view);
        super::passwords::page_gone(view);
        self.shown.borrow_mut().retain(|v| *v != view);
        self.forget_prompts(view);
    }

    pub(super) fn close_others(&self, keep: TabId, after_only: bool) {
        let ids: Vec<TabId> = {
            let strip = self.strip.borrow();
            let from = strip.index(keep).unwrap_or(0);
            strip.tabs.iter().enumerate().filter(|(i, t)| t.id != keep && !t.pinned && (!after_only || *i > from)).map(|(_, t)| t.id).collect()
        };
        self.put_in_front(keep);
        ids.into_iter().for_each(|id| self.close_tab(id));
    }

    pub(super) fn reopen_closed(&self) {
        let space = self.space();
        let last = self.closed.borrow().iter().rposition(|closed| closed.space == space);
        match last {
            Some(last) => self.reopen_closed_at(last),
            None => self.toast("There is no closed tab to bring back."),
        }
    }

    /// There is a tab of this space to bring back.
    pub(super) fn has_closed(&self) -> bool {
        let space = self.space();
        self.closed.borrow().iter().any(|closed| closed.space == space)
    }

    pub(super) fn reopen_closed_at(&self, at: usize) {
        let closed = {
            let mut all = self.closed.borrow_mut();
            if at >= all.len() {
                return;
            }
            all.remove(at)
        };
        let SavedTab { url, title, pinned, muted, group, outside } = closed.tab;
        let group = group.filter(|g| self.strip.borrow().group(*g).is_some());
        // Back where it was, before the strip is drawn: only its own row animates.
        self.add_tab_at(Tab { title, pinned, muted, group, outside, ..Tab::new(&url) }, true, Some(closed.space), Some(closed.index));
    }

    // ---------------- Changing ----------------

    pub(super) fn change(&self, id: TabId, f: impl FnOnce(&mut Tab)) {
        {
            let mut strip = self.strip.borrow_mut();
            let Some(space) = strip.space_of(id) else { return };
            strip.within(space, |strip| {
                if let Some(tab) = strip.get_mut(id) {
                    f(tab);
                }
                strip.tidy();
            });
        }
        self.sync();
    }

    pub(super) fn set_muted(&self, id: TabId, muted: bool) {
        let view = self.strip.borrow().get(id).and_then(|t| t.view.clone());
        if let Some(view) = view {
            view.set_muted(muted);
        }
        self.change(id, |t| t.muted = muted);
    }

    pub(super) fn apply_zoom(&self, id: TabId) {
        let target = self.strip.borrow().get(id).and_then(|t| Some((t.view.clone()?, t.url.clone())));
        if let Some((view, url)) = target {
            view.set_zoom(self.services.sites.zoom(&url, self.services.config().appearance.default_zoom));
        }
    }

    /// One step in (+1), out (−1) or back to the default (0).
    pub(super) fn zoom(&self, step: i32) {
        let Some((id, url)) = self.strip.borrow().active_tab().map(|t| (t.id, t.url.clone())) else { return };
        let default = self.services.config().appearance.default_zoom;
        let host = services::host_of(&url);
        let levels = crate::config::ZOOM_LEVELS;
        let current = self.services.sites.zoom(&url, default);
        let wanted = match step {
            0 => default,
            s if s > 0 => levels.into_iter().find(|z| *z > current + 0.001).unwrap_or(current),
            _ => levels.into_iter().rev().find(|z| *z < current - 0.001).unwrap_or(current),
        };
        let value = ((wanted - default).abs() > 0.001).then(|| wanted.to_string());
        self.services.sites.set(&host, crate::sites::ZOOM, value.as_deref());
        self.apply_zoom(id);
        self.sync_page();
    }

    /// Show `id` and the active tab side by side; without a partner, a new tab.
    pub(super) fn split_with(&self, id: Option<TabId>) {
        let active = self.strip.borrow().active;
        let right = match id.filter(|id| *id != active) {
            Some(id) => id,
            None => {
                let new = self.strip.borrow_mut().insert(Tab { opener: Some(active), ..Tab::new(NEW_TAB) });
                self.animate_open(new);
                new
            }
        };
        self.strip.borrow_mut().split = Some((active, right));
        self.select(right);
    }

    pub(super) fn unsplit(&self) {
        self.strip.borrow_mut().split = None;
        self.show_panes();
        self.sync();
    }

    pub(super) fn move_tab(&self, id: TabId, delta: i32) {
        self.strip.borrow_mut().move_row(id, delta);
        self.sync();
        // Only now may the strip drop its drag offsets, or the old order would flash.
        self.ui.global::<TabDrag>().invoke_finish();
    }

    // ---------------- Sleeping ----------------

    pub(super) fn start_sleep_timer(&self) {
        later(sleep_round(), |app| {
            app.let_tabs_sleep();
            app.choose_glass(app.services.config().appearance.glass);
            app.start_sleep_timer();
        });
    }

    pub(super) fn let_tabs_sleep(&self) {
        let config = self.services.config();
        if !config.tabs.tab_sleep_enabled {
            return;
        }
        let (shown, panes, room) = (self.shown.borrow().clone(), self.strip.borrow().panes(), room());
        let tired: Vec<TabId> = self
            .strip
            .borrow()
            .all()
            .filter(|t| idle_for_sleep(t, &config.tabs, room) && !panes.contains(&t.id))
            .filter(|t| t.view.as_ref().is_some_and(|v| !shown.contains(&v.id) && !is_busy(v)))
            .map(|t| t.id)
            .collect();
        tired.into_iter().for_each(|id| self.put_to_sleep(id, false));
    }

    /// Free the memory of a tab. Unless `forced`, a half-filled form keeps it awake.
    pub(super) fn put_to_sleep(&self, id: TabId, forced: bool) {
        let view = self.strip.borrow().get(id).and_then(|t| t.view.clone());
        let Some(view) = view.filter(|v| !self.shown.borrow().contains(&v.id)) else { return };
        let view_id = view.id;
        view.eval_isolated(format!("[{HAS_INPUT}, scrollX, scrollY]"), move |state| {
            on_view(view_id, move |app| {
                let Some(view) = app.strip.borrow().get(id).and_then(|t| t.view.clone()) else { return };
                let state = state.unwrap_or_default();
                // Visibility, audio and the sleep policy may change during the form check.
                if app.shown.borrow().contains(&view_id) || (!forced && (state[0] == true || is_busy(&view))) {
                    return;
                }
                let view = app.strip.borrow_mut().get_mut(id).and_then(|tab| {
                    if tab.view.as_ref()?.id != view_id || (!forced && !idle_for_sleep(tab, &app.services.config().tabs, room())) {
                        return None;
                    }
                    tab.scroll = state[1].as_f64().zip(state[2].as_f64()).filter(|s| *s != (0.0, 0.0));
                    if tab.is_home() {
                        (tab.back, tab.forward) = (false, false);
                    }
                    tab.view.take()
                });
                if let Some(view) = view {
                    app.forget_view(view.id);
                    view.close();
                }
                app.sync();
            });
        });
    }

    // ---------------- Asked for by extensions ----------------

    pub fn change_tab(&self, view: ViewId, url: Option<String>, active: Option<bool>, muted: Option<bool>, pinned: Option<bool>) {
        let Some(id) = self.strip.borrow_mut().by_view(view).map(|t| t.id) else { return };
        // Nobody but the user may bring another space to the front, not even by a detour.
        if let Some(url) = url
            && !self.extension_leads_elsewhere(id, &url)
        {
            self.leave(id, &url, Cover::Home, false);
        }
        if let Some(muted) = muted {
            self.set_muted(id, muted);
        }
        if let Some(pinned) = pinned {
            self.change(id, |t| t.pinned = pinned);
        }
        if active == Some(true) {
            let mut strip = self.strip.borrow_mut();
            match strip.space_of(id) {
                // It comes to the front there, and is seen when the user goes there.
                Some(space) if space != strip.space() => strip.within(space, |strip| strip.active = id),
                _ => {
                    drop(strip);
                    self.select(id);
                }
            }
        }
    }

    pub fn close_view(&self, view: ViewId) {
        let id = self.strip.borrow_mut().by_view(view).map(|t| t.id);
        if let Some(id) = id {
            self.close_tab(id);
        }
    }

    pub fn reload_view(&self, view: ViewId) {
        if let Some(view) = self.views().into_iter().find(|v| v.id == view) {
            view.with_host(|browser, _| cef::ImplBrowser::reload(browser));
        }
    }

    pub fn duplicate_view(&self, view: ViewId) {
        let id = self.strip.borrow_mut().by_view(view).map(|t| t.id);
        if let Some(id) = id {
            self.duplicate(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_sleep_rechecks_live_settings_and_tab_state() {
        let mut tab = Tab::new("https://example.test");
        tab.last_used -= Duration::from_secs(20 * 60);
        let mut settings = Tabs::default();
        assert!(!idle_for_sleep(&tab, &settings, Room::Plenty));
        settings.tab_sleep_timeout_minutes = 15;
        assert!(idle_for_sleep(&tab, &settings, Room::Plenty));
        settings.tab_sleep_enabled = false;
        assert!(!idle_for_sleep(&tab, &settings, Room::Plenty));
        settings.tab_sleep_enabled = true;
        assert!(idle_for_sleep(&tab, &settings, Room::Plenty));
        settings.tab_sleep_timeout_minutes = 60;
        assert!(!idle_for_sleep(&tab, &settings, Room::Plenty));
        settings.tab_sleep_timeout_minutes = 5;
        tab.pinned = true;
        assert!(!idle_for_sleep(&tab, &settings, Room::Plenty));
        tab.pinned = false;
        tab.last_used = Instant::now();
        assert!(!idle_for_sleep(&tab, &settings, Room::Plenty));
        // The same tab, a moment after the user left it, with less and less memory.
        tab.last_used -= Duration::from_secs(10);
        tab.loading = true;
        assert!(!idle_for_sleep(&tab, &settings, Room::Small));
        assert!(idle_for_sleep(&tab, &settings, Room::Short));
        tab.loading = false;
        tab.last_used -= Duration::from_secs(15);
        assert!(idle_for_sleep(&tab, &settings, Room::Small) && !idle_for_sleep(&tab, &settings, Room::Plenty));
        settings.tab_sleep_enabled = false;
        assert!(!idle_for_sleep(&tab, &settings, Room::Short), "the user said no");
    }
}
