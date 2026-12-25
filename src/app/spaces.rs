//! Going from space to space, and what each one had open the last time.
//!
//! The tabs of all spaces are in the strip; those of the space in front are what the window is about.
//! A page of another space goes on: it may play music, and it may use the camera, which the island
//! tells at any time. But nothing that such a page or an extension does brings its space to the front.
//! Only the user does that.

use std::sync::atomic::Ordering;
use std::time::Duration;

use slint::{ComponentHandle, Model};

use super::prompts::Spec;
use super::strip::{Session, Tab, TabId};
use super::{App, NEW_TAB, later, model, on_ui_thread, windows};
use crate::cef_engine::contexts;
use crate::services::{self, Services};
use crate::spaces::{self, COLORS, FIRST, MOST, SYMBOLS, SpaceId, own_key};
use crate::ui::{Popover, SpaceRow, Spaces};

/// The setting with the space that was in front last.
const LAST: &str = "space";
const SESSION: &str = "session";

/// How far the cards are pulled when they go on by themselves, in logical pixels.
const PULLED_ENOUGH: f32 = 110.0;
const CARDS_OUT: Duration = Duration::from_millis(150);

/// Where there is nothing more the cards give way a little, and less the further they are pulled.
fn give(pulled: f32) -> f32 {
    60.0 * pulled / (pulled + 160.0)
}

pub(super) fn color(hex: &str) -> slint::Color {
    let (r, g, b) = crate::config::parse_hex_color(hex).unwrap_or_default();
    slint::Color::from_rgb_u8(r, g, b)
}

pub(super) fn last_used(services: &Services) -> SpaceId {
    let last = services::db().setting(LAST).ok().flatten().and_then(|id| id.parse().ok());
    last.filter(|id| services.spaces.exists(*id)).unwrap_or(FIRST)
}

impl App {
    /// Bring a space to the front as it was left.
    pub(super) fn enter_space(&self, space: SpaceId) {
        self.go_to(space, None);
    }

    /// The same, with one of its tabs in front.
    pub(super) fn go_to(&self, space: SpaceId, tab: Option<TabId>) {
        let from = self.space();
        // A question of the window itself is about what is in front now.
        if space == from || self.is_app() || self.window_asks() || !self.services.spaces.exists(space) {
            return;
        }
        self.close_find();
        self.whole_bar();
        if self.shell().get_popover() != Popover::None {
            self.close_popover();
        }
        if self.ui.get_omnibox_focused() {
            self.ui.invoke_focus_page();
        }
        self.shell().set_tooltip("".into());
        if self.turn(i32::from(self.lies_before(space, from))) {
            self.take_wallpaper_along();
        }
        self.leave_home_screen();
        {
            let mut strip = self.strip.borrow_mut();
            strip.enter(space);
            if let Some(tab) = tab.filter(|tab| strip.index(*tab).is_some()) {
                strip.active = tab;
            }
            if strip.active_tab().is_none() {
                strip.active = strip.insert_in(space, Tab::new(NEW_TAB));
            }
        }
        self.entering.borrow_mut().clear();
        self.leaving.borrow_mut().clear();
        self.shell().set_tab_filter("".into());
        self.show_panes();
        self.sync();
        self.extensions_changed();
        self.next_prompt();
        self.show_waiting();
        later(Duration::ZERO, App::sync_page);
        contexts::warm(space);
        self.write(move |db| drop(db.set_setting(LAST, &space.to_string())));
    }

    /// Whether a space comes earlier in the list than another.
    fn lies_before(&self, space: SpaceId, other: SpaceId) -> bool {
        let place = |id| self.services.spaces.all().iter().position(|s| s.id == id);
        place(space) < place(other)
    }

    // ---------------- The list of them ----------------

    /// Tell the window which spaces there are.
    pub(super) fn sync_spaces(&self) {
        if self.is_app() {
            return;
        }
        let all = self.services.spaces.all();
        let rows: Vec<SpaceRow> = {
            let strip = self.strip.borrow();
            let row = |space: spaces::Space| {
                let tabs = strip.sides().find(|(id, ..)| *id == space.id).map_or(&[][..], |(_, tabs, _)| tabs);
                SpaceRow {
                    id: space.id as i32,
                    name: space.name.as_str().into(),
                    color: color(space.color()),
                    symbol: space.symbol as i32,
                    tabs: tabs.len() as i32,
                    here: space.id == strip.space(),
                    records: tabs.iter().filter_map(|t| t.view.as_ref()).any(|view| view.records.load(Ordering::Relaxed) != 0),
                }
            };
            all.into_iter().map(row).collect()
        };
        let ui = self.ui.global::<Spaces>();
        let old = ui.get_rows();
        if old.row_count() == rows.len() && old.iter().zip(&rows).all(|(a, b)| a == *b) {
            return;
        }
        ui.set_several(rows.len() > 1);
        ui.set_full(rows.len() >= MOST);
        if let Some(at) = rows.iter().position(|r| r.here) {
            ui.set_at(at as i32);
            ui.set_here(rows[at].clone());
        }
        ui.set_rows(model(rows));
    }

    pub(super) fn connect_spaces(&self) {
        let ui = self.ui.global::<Spaces>();
        ui.set_colors(model(COLORS.iter().map(|c| color(c)).collect()));
        let id = self.id;
        ui.on_enter(move |space| windows::on_window(id, move |app| app.choose_space(space as SpaceId)));
        ui.on_edit(move |space| windows::on_window(id, move |app| app.edit_space(space as SpaceId)));
        ui.on_keep(move || windows::on_window(id, App::keep_space));
        ui.on_act(move || windows::on_window(id, App::act_on_moved));
        ui.on_assign(move |space| windows::on_window(id, move |app| app.assign_site(space as SpaceId)));
        ui.on_remove(move |space| windows::on_window(id, move |app| app.ask_delete_space(space as SpaceId)));
    }

    /// The island turns into the list of spaces, or back. `ringed`: show where the keyboard is.
    pub(super) fn show_spaces(&self, ringed: bool) {
        if !self.is_app() && self.toggle_popover(Popover::Spaces) {
            self.ui.global::<Spaces>().set_editing(-1);
            self.sync_spaces();
            self.ui.invoke_focus_spaces(ringed);
        }
    }

    /// One was clicked in the list or over the cards.
    fn choose_space(&self, space: SpaceId) {
        if self.shell().get_popover() == Popover::Spaces {
            self.close_popover();
        }
        if self.cards.is_open() { self.turn_cards_to(space) } else { self.enter_space(space) }
    }

    /// Fill in the form, for a new space if `id` is 0.
    fn edit_space(&self, id: SpaceId) {
        let ui = self.ui.global::<Spaces>();
        let all = self.services.spaces.all();
        let free = |most: usize, of: fn(&spaces::Space) -> u32| (0..most as u32).find(|n| !all.iter().any(|s| of(s) == *n)).unwrap_or_default();
        let shown = all.iter().find(|s| s.id == id).cloned().unwrap_or_else(|| spaces::Space {
            id: 0,
            name: String::new(),
            color: free(COLORS.len(), |s| s.color),
            symbol: free(SYMBOLS as usize, |s| s.symbol),
            extensions: true,
        });
        ui.set_name(shown.name.into());
        ui.set_color(shown.color as i32);
        ui.set_symbol(shown.symbol as i32);
        ui.set_extensions(shown.extensions);
        ui.set_error("".into());
        ui.set_editing(shown.id as i32);
        if self.shell().get_popover() != Popover::Spaces {
            self.open_popover(Popover::Spaces);
        }
    }

    /// From the form back to the list. False if there is no form.
    pub(super) fn leave_space_form(&self) -> bool {
        let ui = self.ui.global::<Spaces>();
        let filled = ui.get_editing() >= 0;
        if filled {
            ui.set_editing(-1);
            self.ui.invoke_focus_spaces(true);
        }
        filled
    }

    fn keep_space(&self) {
        let ui = self.ui.global::<Spaces>();
        let id = ui.get_editing();
        if id < 0 {
            return;
        }
        let (name, extensions) = (ui.get_name(), ui.get_extensions());
        let (color, symbol) = (ui.get_color() as u32, ui.get_symbol() as u32);
        if id == 0 {
            match self.services.spaces.create(&name, color, symbol, extensions) {
                Ok(space) => {
                    self.sync_spaces();
                    self.choose_space(space.id);
                }
                Err(err) => ui.set_error(format!("{err:#}").into()),
            }
            return;
        }
        let id = id as SpaceId;
        let before = self.services.spaces.get(id).map(|s| s.extensions);
        let changed = self.services.spaces.change(id, |space| {
            space.name = name.into();
            (space.color, space.symbol, space.extensions) = (color, symbol, extensions);
        });
        if let Err(err) = changed {
            return ui.set_error(format!("{err:#}").into());
        }
        ui.set_editing(-1);
        self.sync_spaces();
        self.home_look_changed();
        self.ui.invoke_focus_spaces(false);
        if before != Some(extensions) {
            contexts::let_extensions(id, extensions);
            self.toast(if extensions { "Extensions run in this space. Reload its pages to see them there." } else { "Extensions no longer run in this space." });
        }
    }

    // ---------------- An end to one ----------------

    fn ask_delete_space(&self, id: SpaceId) {
        let Some(space) = self.services.spaces.get(id).filter(|s| s.id != FIRST) else { return };
        let tabs = self.strip.borrow().sides().find(|(of, ..)| *of == id).map_or(0, |(_, tabs, _)| tabs.len());
        let tabs = match tabs {
            0 => "Its".to_string(),
            1 => "Its open tab, its".to_string(),
            more => format!("Its {more} open tabs, its"),
        };
        self.close_popover();
        let spec = Spec {
            title: format!("Delete “{}”?", space.name),
            message: format!("{tabs} logins, history and home screen go for good. Bookmarks, passwords and downloaded files stay."),
            accept: "Delete".into(),
            reject: "Cancel".into(),
            danger: true,
            ..Spec::default()
        };
        self.prompt(None, spec, move |app, answer| {
            if answer.is_some() {
                app.delete_space(id);
            }
        });
    }

    /// The wallpaper of the home screen that goes out of sight goes with it. Its icons do not: what is
    /// drawn there belongs to the space in front.
    fn take_wallpaper_along(&self) {
        let shell = self.shell();
        let mut turn = shell.get_turn();
        if turn.home {
            turn.page = self.ui.global::<crate::ui::Home>().get_wallpaper();
            turn.home = false;
            shell.set_turn(turn);
        }
    }

    fn delete_space(&self, id: SpaceId) {
        if id == FIRST || !self.services.spaces.exists(id) {
            return;
        }
        if self.space() == id {
            self.enter_space(FIRST);
        }
        // Its pages first. They may still be asked what they think of it, but they have no say.
        let tabs = self.strip.borrow_mut().forget(id);
        for view in tabs.into_iter().filter_map(|tab| tab.view) {
            self.forget_view(view.id);
            view.close();
        }
        self.saved_sessions.borrow_mut().remove(&id);
        self.closed.borrow_mut().retain(|closed| closed.space != id);
        self.services.extensions.stop_in(id);
        // Its folder can only go when Chromium has let go of it, which is at the end. The logins go now.
        contexts::sign_out(vec![id]);
        contexts::clear_cache(vec![id]);
        super::apps::uninstall_all_of(id);
        super::on_every_window(move |app| {
            if app.is_app() && app.space() == id {
                app.quit();
            }
        });
        if let Err(err) = super::home::forget_picture(&self.services.dir, id) {
            eprintln!("caliburn: the background of a deleted space was not removed: {err}");
        }
        // After everything that is on its way to be written for it.
        self.write(move |db| {
            let deleted = db.delete_space(id);
            on_ui_thread(move |app| {
                match deleted.and_then(|()| app.services.spaces.reload()) {
                    Ok(()) => app.toast("The space is deleted."),
                    Err(err) => app.error(&format!("The space could not be deleted: {err:#}")),
                }
                app.services.sites.forget_space(id);
                app.services.userscripts.forget_space(id);
                if let Err(err) = super::forget_icons() {
                    eprintln!("caliburn: the icons of a deleted space were not removed: {err:#}");
                }
                app.sync();
            });
        });
    }

    // ---------------- Over the cards ----------------

    /// The cards of this space go out at one side, and those of the next one come in at the other.
    fn turn_cards_to(&self, space: SpaceId) {
        if space == self.space() || self.cards_turning.replace(true) {
            return;
        }
        let ui = self.ui.global::<Spaces>();
        let far = self.ui.window().size().width as f32 / self.ui.window().scale_factor() * 0.34;
        let far = if self.lies_before(space, self.space()) { far } else { -far };
        ui.set_pulling(false);
        ui.set_pull(far);
        later(CARDS_OUT, move |app| {
            let ui = app.ui.global::<Spaces>();
            app.enter_space(space);
            ui.set_pulling(true);
            ui.set_pull(-far);
            // One picture later they are where they come from, and set out.
            later(Duration::from_millis(34), |app| {
                let ui = app.ui.global::<Spaces>();
                ui.set_pulling(false);
                ui.set_pull(0.0);
                app.cards_turning.set(false);
            });
        });
    }

    /// Two fingers push the cards to the side, by `x`. True if this is a way to another space.
    pub(super) fn pull_cards(&self, x: f32, notched: bool) -> bool {
        let all = self.services.spaces.all();
        if !self.cards.is_open() || self.modal() || all.len() < 2 {
            return false;
        }
        if self.cards_turning.get() {
            return true;
        }
        let at = all.iter().position(|s| s.id == self.space()).unwrap_or_default();
        // To the left comes what lies on the right.
        let next = |x: f32| if x < 0.0 { all.get(at + 1) } else { at.checked_sub(1).and_then(|at| all.get(at)) };
        if notched {
            if let Some(space) = next(x) {
                self.turn_cards_to(space.id);
            }
            return true;
        }
        let pulled = self.cards_pulled.get() + x;
        self.cards_pulled.set(pulled);
        let ui = self.ui.global::<Spaces>();
        let last = next(pulled).is_none();
        if let Some(space) = next(pulled).filter(|_| pulled.abs() > PULLED_ENOUGH) {
            self.cards_pulled.set(0.0);
            self.turn_cards_to(space.id);
            return true;
        }
        ui.set_pulling(true);
        ui.set_pull(if last { pulled.signum() * give(pulled.abs()) } else { pulled });
        // The fingers are off when nothing more comes.
        let turn = self.cards_pulls.get() + 1;
        self.cards_pulls.set(turn);
        later(Duration::from_millis(130), move |app| {
            if app.cards_pulls.get() == turn && !app.cards_turning.get() {
                app.cards_pulled.set(0.0);
                let ui = app.ui.global::<Spaces>();
                ui.set_pulling(false);
                ui.set_pull(0.0);
            }
        });
        true
    }

    // ---------------- What was open ----------------

    /// The tabs of all spaces as they were. The others sleep until somebody looks at them.
    pub(super) fn restore_session(&self) {
        use crate::config::StartupMode;
        let config = self.services.config();
        let restore = config.general.restore_session_on_startup;
        for space in self.services.spaces.all() {
            let saved = services::db().setting(&own_key(SESSION, space.id)).ok().flatten();
            let session = saved.and_then(|s| serde_json::from_str::<Session>(&s).ok()).unwrap_or_default();
            self.strip.borrow_mut().within(space.id, |strip| {
                let active = strip.restore(session.at_startup(restore));
                strip.active = active.filter(|_| restore).unwrap_or_default();
            });
        }
        if self.strip.borrow().active_tab().is_none() && self.waiting_urls.borrow().is_empty() {
            let home = match config.general.startup_mode {
                StartupMode::Custom if !config.general.homepage_url.is_empty() => self.home_url(),
                _ => NEW_TAB.to_string(),
            };
            let mut strip = self.strip.borrow_mut();
            strip.active = strip.insert(Tab::new(&home));
        }
        let urls: Vec<(TabId, String)> = self.strip.borrow().all().map(|t| (t.id, t.url.clone())).collect();
        for (id, url) in urls {
            let icon = self.icon_of(&url);
            if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
                tab.icon = icon;
            }
        }
        self.sync();
    }

    /// Save the open tabs a little later; many changes make one write.
    pub(super) fn session_changed(&self) {
        if !self.is_app() && !self.session_pending.replace(true) {
            later(Duration::from_secs(1), |app| {
                app.session_pending.set(false);
                app.save_session();
            });
        }
    }

    pub(super) fn save_session(&self) {
        if self.is_app() {
            return;
        }
        let sessions: Vec<(SpaceId, String)> = {
            let mut strip = self.strip.borrow_mut();
            let spaces: Vec<SpaceId> = strip.sides().map(|(space, ..)| space).collect();
            let saved = |space| Some((space, serde_json::to_string(&strip.within(space, |strip| strip.save())).ok()?));
            spaces.into_iter().filter_map(saved).collect()
        };
        for (space, json) in sessions {
            if self.saved_sessions.borrow_mut().insert(space, json.clone()).as_ref() == Some(&json) {
                continue;
            }
            self.write(move |db| {
                if let Err(err) = db.set_setting(&own_key(SESSION, space), &json) {
                    eprintln!("caliburn: the open tabs were not saved: {err:#}");
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_the_last_space_the_cards_give_way_only_a_little() {
        assert_eq!(give(0.0), 0.0);
        assert!(give(20.0) > 5.0 && give(400.0) > give(200.0) && give(5000.0) < 60.0);
    }

    #[test]
    fn white_can_be_read_on_the_colour_of_every_space() {
        let part = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        for hex in COLORS {
            let c = color(hex);
            let light = 0.2126 * part(c.red()) + 0.7152 * part(c.green()) + 0.0722 * part(c.blue());
            assert!(1.05 / (light + 0.05) >= 4.5, "{hex}");
        }
    }
}
