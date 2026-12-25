//! A site can have a space that it always opens in.
//!
//! When an address of such a site is asked for in another space, it is opened over there instead, and
//! the island says so, with a way back. What a page, a script or an extension starts by itself is only
//! offered: nothing may reach into another space without the user. And what comes from a page is opened
//! as a link from a foreign site, so that the logins that sites keep for themselves (`SameSite=Strict`)
//! stay out of it.

use std::time::Instant;

use slint::ComponentHandle;

use super::strip::{Tab, TabId};
use super::{App, on_ui_thread};
use crate::cef_engine::view::ViewId;
use crate::services::host_of;
use crate::sites::{self, site_of};
use crate::spaces::{FIRST, SpaceId};
use crate::ui::{Popover, SpaceNotice, Spaces};

/// What the button in the island is about.
pub(super) struct Moved {
    url: String,
    /// Where it was asked for, and in which tab, if there is one.
    from: SpaceId,
    origin: Option<TabId>,
    /// Where it belongs.
    to: SpaceId,
    /// The tab over there. None if it was not opened.
    tab: Option<TabId>,
    by_page: bool,
}

/// An address that somebody else than the user wants to open and that belongs in another space. It
/// waits at the tab it was asked for in, until the user looks there.
pub(super) struct Offer {
    url: String,
    to: SpaceId,
    who: &'static str,
}

const EXTENSION: &str = "An extension";

impl App {
    /// The space `url` has to open in, if that is not `space`. `current` is the page it is asked for on.
    fn other_space(&self, url: &str, space: SpaceId, current: &str) -> Option<SpaceId> {
        self.services.sites.other_space(url, space, current)
    }

    /// The user asked for `url` in a tab. True if it was opened elsewhere.
    pub(super) fn opens_elsewhere(&self, tab: TabId, url: &str) -> bool {
        let found = {
            let strip = self.strip.borrow();
            strip.get(tab).map(|t| t.url.clone()).zip(strip.space_of(tab))
        };
        let Some((current, from)) = found else { return false };
        let Some(to) = self.other_space(url, from, &current).filter(|_| !self.is_app()) else { return false };
        self.open_over_there(Moved { url: url.into(), from, origin: Some(tab), to, tab: None, by_page: false }, true);
        true
    }

    /// The user asked for `url` in a new tab. True if it was opened elsewhere.
    pub(super) fn opens_new_elsewhere(&self, url: &str, foreground: bool) -> bool {
        let from = self.space();
        let Some(to) = self.other_space(url, from, "").filter(|_| !self.is_app()) else { return false };
        self.open_over_there(Moved { url: url.into(), from, origin: None, to, tab: None, by_page: false }, foreground);
        true
    }

    /// The user opens in a new tab what a page names. True if it was opened elsewhere.
    pub(super) fn link_opens_elsewhere(&self, view: ViewId, url: &str, foreground: bool) -> bool {
        let Some(to) = self.belongs_elsewhere(view, url) else { return false };
        self.page_leads_elsewhere(view, url.into(), to, true, Some(foreground));
        true
    }

    pub(super) fn open_from_page(&self, view: ViewId, url: &str, foreground: bool) {
        if !self.link_opens_elsewhere(view, url, foreground) {
            self.open_tab_from(view, url, foreground);
        }
    }

    /// The other space that `url` belongs in, if it is asked for by the page in `view`.
    fn belongs_elsewhere(&self, view: ViewId, url: &str) -> Option<SpaceId> {
        let current = self.strip.borrow_mut().by_view(view).map(|t| t.url.clone()).unwrap_or_default();
        self.other_space(url, self.space_of(view), &current)
    }

    /// A page asked for `url`, which belongs in `to`; it did not open. `asked`: the user clicked, or began
    /// what has led there. `tab`: it was to be a new tab, in front or not.
    pub(super) fn page_leads_elsewhere(&self, view: ViewId, url: String, to: SpaceId, asked: bool, tab: Option<bool>) {
        let origin = self.strip.borrow_mut().by_view(view).map(|t| t.id);
        // Only what is looked at may bring another space to the front.
        let seen = self.shown.borrow().contains(&view) || self.popup.borrow().as_ref().is_some_and(|popup| popup.id == view);
        if !asked || !seen {
            return self.offer(origin, url, to, "This page");
        }
        let (from, foreground) = (self.space_of(view), tab.unwrap_or(true));
        if !self.is_app() {
            return self.open_over_there(Moved { url, from, origin, to, tab: None, by_page: true }, foreground);
        }
        on_ui_thread(move |_| {
            super::in_browser(|browser| {
                if foreground {
                    browser.raise();
                }
                browser.open_over_there(Moved { url, from, origin: None, to, tab: None, by_page: true }, foreground);
            });
        });
    }

    // ---------------- Asked for by somebody else ----------------

    /// An extension opens `url` in a new tab of a space.
    pub fn extension_opens(&self, space: SpaceId, url: &str, active: bool) {
        let Some(to) = self.other_space(url, space, "") else { return self.open_tab_in(space, url, active) };
        let front = self.strip.borrow().sides().find(|(of, ..)| *of == space).map(|(.., front)| front);
        self.offer(front, url.into(), to, EXTENSION);
    }

    /// An extension leads a tab to `url`. True if it does not go there.
    pub(super) fn extension_leads_elsewhere(&self, tab: TabId, url: &str) -> bool {
        let found = {
            let strip = self.strip.borrow();
            strip.get(tab).map(|t| t.url.clone()).zip(strip.space_of(tab))
        };
        let Some(to) = found.and_then(|(current, space)| self.other_space(url, space, &current)) else { return false };
        self.offer(Some(tab), url.into(), to, EXTENSION);
        true
    }

    /// A userscript opens `url` in a new tab.
    pub fn script_opens(&self, view: ViewId, url: &str) {
        let Some(to) = self.belongs_elsewhere(view, url) else { return self.open_tab_from(view, url, true) };
        let tab = self.strip.borrow_mut().by_view(view).map(|t| t.id);
        self.offer(tab, url.into(), to, "A script");
    }

    /// Let the user decide. Who tries again and again is heard once in a tab, until the user leads it
    /// elsewhere. The window of an app has no place for it.
    fn offer(&self, tab: Option<TabId>, url: String, to: SpaceId, who: &'static str) {
        if self.is_app() {
            return;
        }
        {
            let mut strip = self.strip.borrow_mut();
            let Some(tab) = tab.and_then(|id| strip.get_mut(id)) else { return };
            if !tab.offered.insert(site_of(&host_of(&url))) {
                return;
            }
            tab.offer = Some(Offer { url, to, who });
        }
        self.show_waiting();
    }

    /// Show what waits at the tab in front, but not over something else that is open or asked.
    pub(super) fn show_waiting(&self) {
        let shell = self.shell();
        if shell.get_popover() != Popover::None || shell.get_alarm().visible || self.modal() || self.cards.is_open() {
            return;
        }
        let (origin, offer) = {
            let mut strip = self.strip.borrow_mut();
            let id = strip.active;
            (id, strip.get_mut(id).and_then(|tab| tab.offer.take()))
        };
        let Some(Offer { url, to, who }) = offer else { return };
        let Some(space) = self.services.spaces.get(to) else { return };
        let notice = SpaceNotice {
            title: format!("{who} wants to open {}", site_of(&host_of(&url))).into(),
            text: format!("That site has its place in {}.", space.name).into(),
            action: format!("Open it in {}", space.name).into(),
            ..Default::default()
        };
        self.tell_moved(Moved { url, from: self.space(), origin: Some(origin), to, tab: None, by_page: true }, notice);
    }

    fn open_over_there(&self, mut moved: Moved, foreground: bool) {
        let tab = Tab { outside: moved.by_page, asked: true, ..Tab::new(&moved.url) };
        let id = self.add_tab_in(moved.to, tab, foreground);
        moved.tab = Some(id);
        if let Some(origin) = moved.origin.filter(|_| moved.by_page) {
            self.drop_if_empty(origin, &mut moved);
        }
        if foreground {
            self.select(id);
        }
        let name = |id| self.services.spaces.get(id).map(|s| s.name).unwrap_or_default();
        let notice = SpaceNotice {
            title: format!("{} is open in {}", site_of(&host_of(&moved.url)), name(moved.to)).into(),
            text: "You said that this site always opens there.".into(),
            action: format!("Open it in {} instead", name(moved.from)).into(),
            ..Default::default()
        };
        self.tell_moved(moved, notice);
    }

    /// A tab that was only opened for this address has nothing to show.
    fn drop_if_empty(&self, id: TabId, moved: &mut Moved) {
        let (opening, empty) = {
            let strip = self.strip.borrow();
            let Some(tab) = strip.get(id) else { return };
            (tab.is_opening(), !tab.is_home() && tab.view.as_ref().is_some_and(|view| view.is_empty()))
        };
        if opening {
            // It came from the home screen, and goes back there.
            self.navigate(id, super::NEW_TAB);
        } else if empty {
            moved.origin = None;
            self.drop_tab(id);
        }
    }

    fn tell_moved(&self, moved: Moved, notice: SpaceNotice) {
        let Some(space) = self.services.spaces.get(moved.to) else { return };
        *self.moved.borrow_mut() = Some(moved);
        let ui = self.ui.global::<Spaces>();
        ui.set_notice(SpaceNotice { color: super::spaces::color(space.color()), symbol: space.symbol as i32, ..notice });
        self.calm.disturb(Instant::now());
        self.open_popover(Popover::Moved);
    }

    /// The button in the island: the way back, or the way there.
    pub(super) fn act_on_moved(&self) {
        // Not with a click that was meant for what was there before.
        if !self.calm.allows(Instant::now()) {
            return;
        }
        let Some(moved) = self.moved.borrow_mut().take() else { return };
        self.close_popover();
        let Some(over_there) = moved.tab else { return self.open_over_there(moved, true) };
        // Here after all, until Caliburn is closed.
        self.services.sites.stay(&moved.url, moved.from);
        self.enter_space(moved.from);
        match moved.origin.filter(|id| !moved.by_page && self.strip.borrow().get(*id).is_some()) {
            Some(origin) => {
                self.select(origin);
                self.navigate(origin, &moved.url);
            }
            None => {
                let opener = moved.origin;
                let id = self.add_tab_in(moved.from, Tab { opener, outside: moved.by_page, asked: true, ..Tab::new(&moved.url) }, true);
                self.select(id);
            }
        }
        self.drop_tab(over_there);
    }

    // ---------------- The choice ----------------

    /// The site of the page in front, and the space it belongs to (0: to none).
    pub(super) fn sync_site_space(&self, url: &str) {
        let ui = self.ui.global::<Spaces>();
        let site = site_of(&host_of(url));
        let space = self.services.sites.space_of(&site).unwrap_or_default();
        ui.set_site_space(space as i32);
        ui.set_site(site.into());
    }

    /// From now on the site of the page in front opens in `space`, or, with 0, wherever it is asked for.
    pub(super) fn assign_site(&self, space: SpaceId) {
        let url = self.active_url();
        let site = site_of(&host_of(&url));
        if site.is_empty() || space != 0 && !self.services.spaces.exists(space) {
            return;
        }
        self.services.sites.set(&site, sites::SPACE, (space >= FIRST).then(|| space.to_string()).as_deref());
        self.sync_site_space(&url);
        let here = self.space();
        if let Some(there) = self.services.spaces.get(space).filter(|s| s.id != here) {
            self.toast_with(&format!("From now on {site} opens in {}.", there.name), "Open it there", move |app| {
                let id = app.add_tab_in(space, Tab { outside: true, asked: true, ..Tab::new(&url) }, true);
                app.select(id);
            });
        }
    }
}
