//! What Chromium reports.

use std::sync::atomic::Ordering;
use std::time::Duration;

use cef::*;

use super::favicon::{IconPlan, icon_plan};
use super::strip::{Certificate, Cover, Tab, TabId};
use super::{App, NEW_TAB, later, on_view, relaunched, windows};
use crate::cef_engine::{EngineEvent, View, ViewId, certs, history};
use crate::services;
use crate::spaces::SpaceId;
use crate::system::tab_icons;

/// Entry point for `cef_engine::emit`; runs on the UI thread.
pub fn on_engine_event(event: EngineEvent) {
    match event {
        EngineEvent::Relaunched { args, app, space } => relaunched(args, app, space),
        EngineEvent::DownloadsChanged => windows::all().iter().for_each(|w| windows::enter(w, App::refresh_downloads)),
        EngineEvent::HardwareFailed => windows::all().iter().for_each(|w| windows::enter(w, App::use_software_frames)),
        event => {
            if let Some(window) = event.view().and_then(windows::owner).or_else(windows::main) {
                windows::enter(&window, |app| app.engine_event(event));
            }
        }
    }
}

pub(super) fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

impl App {
    /// Change the tab showing `view`; false if there is none (any more).
    pub(super) fn tab_of(&self, view: ViewId, f: impl FnOnce(&mut Tab)) -> Option<TabId> {
        let mut strip = self.strip.borrow_mut();
        let tab = strip.by_view(view)?;
        f(tab);
        Some(tab.id)
    }

    /// The space of a page. Without it, the one in front.
    pub(super) fn space_of(&self, view: ViewId) -> SpaceId {
        let mut strip = self.strip.borrow_mut();
        let space = strip.by_view(view).and_then(|t| t.view.as_ref().map(|v| v.space));
        space.unwrap_or_else(|| strip.space())
    }

    fn engine_event(&self, event: EngineEvent) {
        match event {
            EngineEvent::Frame { view } => {
                let popup = self.popup.borrow().clone();
                if let Some(v) = self.views().into_iter().chain(popup).find(|v| v.id == view) {
                    v.frame_pending.store(false, Ordering::Release);
                }
                self.frame(view);
            }
            EngineEvent::Created { view } => self.created(view),
            EngineEvent::Closed { view } => self.closed(view),
            EngineEvent::Crashed { view } => {
                crate::hid::bridge::context_gone(view, None);
                self.tab_of(view, |t| {
                    t.crashed = true;
                    t.loading = false;
                });
                self.sync();
            }
            EngineEvent::Address { view, url } => self.address_changed(view, &url),
            EngineEvent::Title { view, title } => {
                let mut url = String::new();
                let space = self.space_of(view);
                // The empty document that stands for the home screen has a title, too.
                self.tab_of(view, |t| {
                    if !t.is_home() && !t.is_opening() {
                        t.title.clone_from(&title);
                        url.clone_from(&t.url);
                    }
                });
                if is_web(&url) && !title.is_empty() {
                    self.write(move |db| drop(db.update_title(space, &url, &title)));
                }
                self.sync();
            }
            EngineEvent::Loading { view, loading, back, forward } => {
                self.tab_of(view, |t| {
                    (t.loading, t.back, t.forward) = (loading && !t.is_home(), back, forward);
                    if loading {
                        t.progress = 0.0;
                        t.crashed = false;
                    }
                });
                if !loading {
                    self.load_ended(view);
                    // Most pages have advertised an icon by now; the rest get /favicon.ico.
                    later(Duration::from_millis(1500), move |app| app.icon_fallback(view));
                }
                self.sync_tabs();
                self.sync_page();
            }
            EngineEvent::History { view, back, forward } => {
                self.tab_of(view, |t| (t.back, t.forward) = (back, forward));
                self.sync_tabs();
                self.sync_page();
            }
            EngineEvent::Progress { view, progress } => {
                self.tab_of(view, |t| t.progress = progress as f32);
                if self.active_view().is_some_and(|v| v.id == view) {
                    self.shell().set_progress(progress as f32);
                    self.shell().set_blocked(self.active_view().map_or(0, |v| v.blocked.load(Ordering::Relaxed)) as i32);
                }
            }
            EngineEvent::Loaded { view, url, status } => {
                self.loaded(view, &url, status);
                self.look_at_bottom(view);
                // Most of what such a page draws at the bottom, it draws after it was loaded.
                later(Duration::from_millis(1500), move |app| app.look_at_bottom(view));
            }
            EngineEvent::Scrolled { view, y } => self.scrolled(view, y),
            EngineEvent::FaviconUrls { view, urls } => self.favicon_urls(view, &urls),
            EngineEvent::Status { view, text } => {
                self.tab_of(view, |t| t.status.clone_from(&text));
                if self.active_view().is_some_and(|v| v.id == view) {
                    self.shell().set_status(text.into());
                }
            }
            EngineEvent::Tooltip { view, text } => {
                let (x, y) = self.input.borrow().pointer;
                let Some((left, top)) = self.active_view().filter(|v| v.id == view).map(|_| self.page_origin()) else { return };
                let shell = self.shell();
                shell.set_tooltip_x(left + x);
                shell.set_tooltip_y(top + y);
                shell.set_tooltip(text.into());
            }
            EngineEvent::Cursor { view, cursor } => {
                self.tab_of(view, |t| t.cursor = cursor);
                self.sync_page();
            }
            EngineEvent::Fullscreen { view, on } => {
                self.tab_of(view, |t| t.fullscreen = on);
                self.set_fullscreen(on || self.input.borrow().fullscreen);
                if on {
                    self.toast("Press Esc to leave full screen.");
                }
                self.sync_page();
            }
            EngineEvent::AutoResize { view, width, height } => self.popup_resized(view, width, height),
            EngineEvent::Found { view, count, current } => {
                if self.active_view().is_some_and(|v| v.id == view) {
                    self.shell().set_find_total(count);
                    self.shell().set_find_current(current);
                }
            }
            EngineEvent::Menu { view, context } => self.open_page_menu(view, *context),
            EngineEvent::Ask { view, question } => self.ask(view, question),
            EngineEvent::Unask { view } => self.forget_prompts(view),
            EngineEvent::Popup { opener, popup, foreground } => {
                let opener = self.tab_of(opener, |_| {});
                let tab = Tab { opener, view: Some(popup), loading: true, ..Tab::new("about:blank") };
                self.add_tab(tab, foreground);
            }
            EngineEvent::PopupBlocked { view, url } => {
                self.tab_of(view, |t| t.blocked_popup = Some(url));
                self.sync_page();
            }
            EngineEvent::OpenTab { opener, url, foreground } => self.open_tab_from(opener, &url, foreground),
            EngineEvent::Elsewhere { view, url, space, asked, tab } => self.page_leads_elsewhere(view, url, space, asked, tab),
            EngineEvent::InstallScript { url } => self.install_script(&url),
            EngineEvent::OpenExternal { view, url } => self.ask_external(view, &url),
            EngineEvent::Recording { .. } => self.sync_recordings(),
            EngineEvent::Ime { view, x, y, width, height } => {
                if self.keyboard_view().is_some_and(|v| v.id == view) {
                    self.place_input_method(x, y, width, height);
                }
            }
            // Handled before a window is chosen.
            EngineEvent::HardwareFailed | EngineEvent::DownloadsChanged | EngineEvent::Relaunched { .. } => {}
        }
    }

    fn created(&self, view: ViewId) {
        let Some(v) = self.views().into_iter().find(|v| v.id == view) else {
            if self.popup.borrow().as_ref().is_some_and(|p| p.id == view) {
                self.give_focus();
            }
            return;
        };
        let mut muted = false;
        let id = self.tab_of(view, |t| muted = t.muted);
        if muted {
            v.set_muted(true);
        }
        if let Some(id) = id {
            self.apply_zoom(id);
        }
        if self.shown.borrow().contains(&view) {
            self.give_focus();
        } else {
            v.set_visible(false);
        }
    }

    fn closed(&self, view: ViewId) {
        if self.popup.borrow().as_ref().is_some_and(|p| p.id == view) {
            // The pop-up called window.close().
            self.close_popover();
            return;
        }
        self.cancel_offer(view);
        if let Some(id) = self.tab_of(view, |t| t.crashed = true) {
            self.drop_tab(id);
        }
    }

    fn address_changed(&self, view: ViewId, url: &str) {
        if url == history::home() {
            super::passwords::page_shown(view, NEW_TAB);
            return self.came_home(view);
        }
        // Forward from the home screen, or something in the page went on by itself.
        let mut leaves = false;
        self.tab_of(view, |t| {
            leaves = t.is_home();
            if leaves {
                (t.cover, t.loading) = (Cover::Home, true);
            }
        });
        self.page_began(view);
        super::passwords::page_shown(view, url);
        if self.active_view().is_some_and(|v| v.id == view) {
            self.whole_bar();
        }
        let mut before = String::new();
        let mut loading = false;
        let icon = self.icon_of(url);
        let mut plan = IconPlan::Keep;
        let host = services::host_of(url);
        let imitates = self.services.sites.imitated(&host).filter(|_| is_web(url)).map(|real| (host, real));
        let Some(id) = self.tab_of(view, |t| {
            before = std::mem::replace(&mut t.url, url.to_string());
            t.imitates = imitates;
            if services::host_of(&before) != services::host_of(url) {
                // Another page is not to blame for it.
                t.offer = None;
            }
            loading = t.loading;
            // The icon only changes with the origin; a single-page app keeps its own.
            plan = icon_plan(&before, url, icon.is_some());
            match plan {
                IconPlan::Keep => {}
                IconPlan::Cached => (t.icon_pending, t.icon_url, t.icon) = (false, None, icon),
                IconPlan::Reset => (t.icon_pending, t.icon_url, t.icon) = (is_web(url), None, None),
            }
            if services::host_of(&before) != services::host_of(url) {
                t.title.clear();
                t.blocked_popup = None;
            }
            if before != url {
                t.readable = false;
            }
            if tab_icons::origin_of(&before) != tab_icons::origin_of(url) {
                t.manifest = false;
                // Another port is another server, with a certificate of its own.
                t.certificate = None;
            }
        }) else {
            return;
        };
        // An "install as app" offer is about the site it was opened on.
        if tab_icons::origin_of(&before) != tab_icons::origin_of(url) {
            self.cancel_offer(view);
        }
        match plan {
            IconPlan::Cached => self.renew_stale_icon(view, url),
            // A single-page app may never load or advertise anything: ask for /favicon.ico.
            IconPlan::Reset if is_web(url) => later(Duration::from_millis(1500), move |app| app.icon_fallback(view)),
            _ => {}
        }
        if services::host_of(&before) != services::host_of(url) {
            self.logins.borrow_mut().remove(&view);
            self.services.userscripts.forget(view);
        }
        self.apply_zoom(id);
        // Pages that change their address without loading (single-page apps).
        if !loading && before != url && is_web(url) {
            let (url, title) = (url.to_string(), self.strip.borrow().get(id).map(|t| t.title.clone()).unwrap_or_default());
            let space = self.space_of(view);
            self.write(move |db| drop(db.record_visit(space, &url, &title)));
        }
        self.refresh_bookmarked();
        if leaves {
            self.show_panes();
        }
        self.sync();
    }

    fn loaded(&self, view: ViewId, url: &str, status: i32) {
        let (mut title, mut scroll) = (String::new(), None);
        if url == history::home() {
            return;
        }
        let Some(id) = self.tab_of(view, |t| {
            title = t.title.clone();
            scroll = t.scroll.take();
        }) else {
            return;
        };
        if is_web(url) && (200..400).contains(&status) {
            let (url, title) = (url.to_string(), title);
            let space = self.space_of(view);
            self.write(move |db| drop(db.record_visit(space, &url, &title)));
        }
        let Some(v) = self.views().into_iter().find(|v| v.id == view) else { return };
        if let Some((x, y)) = scroll {
            v.eval_isolated(format!("scrollTo({x}, {y})"), |_| {});
        }
        if url.starts_with("caliburn://certerror/") {
            self.refused_certificate(id, url);
        } else {
            self.read_certificate(&v, id);
        }
        // A page with a manifest is offered for installing.
        if is_web(url) && !self.is_app() {
            v.eval_isolated("!!document.querySelector('link[rel~=\"manifest\"]')".into(), move |found| {
                let manifest = found == Some(serde_json::Value::Bool(true));
                on_view(view, move |app| {
                    app.tab_of(view, |t| t.manifest = manifest);
                    app.sync_page();
                });
            });
        }
        // Reader mode is offered when the page has an article; content may still be arriving.
        if is_web(url) {
            later(Duration::from_millis(700), move |_| {
                v.eval_isolated("!!(globalThis.__caliburn && globalThis.__caliburn.article())".into(), move |found| {
                    let readable = found == Some(serde_json::Value::Bool(true));
                    on_view(view, move |app| {
                        app.tab_of(view, |t| t.readable = readable);
                        app.sync_page();
                    });
                });
            });
        }
        self.sync();
    }

    fn read_certificate(&self, view: &View, id: TabId) {
        let page = view.id;
        view.with_host(move |_, host| {
            let status = host.visible_navigation_entry().and_then(|e| e.sslstatus());
            let certificate = status.filter(|s| s.is_secure_connection() == 1).and_then(|s| {
                let details = certs::describe(&s.x509_certificate()?);
                let valid = s.cert_status() == CertStatus::NONE;
                // A certificate the user chose to continue to is still a refused one.
                let problem = if valid { String::new() } else { "Chromium does not trust this certificate, and you chose to continue.".into() };
                Some(Certificate { valid, problem, details })
            });
            on_view(page, move |app| {
                if let Some(tab) = app.strip.borrow_mut().get_mut(id) {
                    // The cancelled load of a refused site ends after its warning page has begun.
                    if !tab.url.starts_with("caliburn://certerror/") {
                        tab.certificate = certificate;
                    }
                }
                app.sync_page();
            });
        });
    }

    /// The warning page knows the certificate that was refused; the page itself has none.
    fn refused_certificate(&self, id: TabId, url: &str) {
        let Some((Some(number), original)) = certs::parse_page_address(url) else { return };
        let Some(refused) = certs::refused(number, &original) else { return };
        let certificate = Certificate { valid: false, problem: certs::problem(refused.kind).into(), details: refused.details.unwrap_or_default() };
        if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
            tab.certificate = Some(certificate);
        }
        self.sync_page();
    }

    /// Shared textures do not work here: open every page again without them.
    fn use_software_frames(&self) {
        eprintln!("caliburn: GPU frame sharing is not available here; pages are drawn from memory");
        let views: Vec<View> = self.strip.borrow_mut().all_mut().filter_map(|t| t.view.take()).collect();
        for view in views {
            self.forget_view(view.id);
            view.close();
        }
        self.show_panes();
        self.sync();
    }
}
