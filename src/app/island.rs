//! What the island at the top tells: who records, what is wrong with the page, what has finished.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model};

use super::{App, NEW_TAB, later, model, update_model};
use crate::cef_engine::view::lock;
use crate::cef_engine::{View, ViewId};
use crate::services::host_of;
use crate::sites::{GENUINE, Recording, site_of};
use crate::ui::{Alarm, Popover, RecordingRow};

/// How long a finished download is announced.
const NEWS: Duration = Duration::from_millis(2600);

fn kind(what: Recording) -> i32 {
    if what.screen() {
        3
    } else if what.camera() {
        2
    } else {
        1
    }
}

impl App {
    // ---------------- Tabs ----------------

    /// How many tabs the island shows at rest beside the one in front.
    pub(super) fn neighbours_at_rest(&self) -> usize {
        let window = self.ui.window();
        if (window.size().width as f32) < 560.0 * window.scale_factor() { 2 } else { 4 }
    }

    /// The keyboard goes to the next tab; the island shows for a moment which ones there are.
    pub(super) fn look_around(&self, step: i32) {
        let shell = self.shell();
        shell.set_peeks(shell.get_peeks() + 1);
        self.select_neighbour(step);
    }

    // ---------------- Downloads ----------------

    /// The last running download has ended. A finished one is worth a sign, one that was given up is not.
    pub(super) fn download_ended(&self) {
        if self.services.downloads.rows(1).first().is_none_or(|r| r.state != "completed") {
            return;
        }
        self.shell().set_download_done(true);
        later(NEWS, |app| app.shell().set_download_done(false));
    }

    // ---------------- Camera, microphone, screen ----------------

    /// The sign that a page records. It depends on nothing but what Chromium reports: no setting, no
    /// page and no state of the window takes it away.
    pub(super) fn sync_recordings(&self) {
        let shown = self.strip.borrow().panes();
        let popup = self.popup.borrow().clone();
        let what = |view: &View| Recording(view.records.load(Ordering::Relaxed));
        // Of every space, whichever is in front.
        let mut rows: Vec<RecordingRow> = self
            .strip
            .borrow()
            .all()
            .filter_map(|t| Some((t, t.view.as_ref()?)))
            .filter(|(_, view)| what(view).0 != 0)
            .map(|(t, view)| RecordingRow {
                view: view.id as i32,
                site: Some(host_of(&t.url)).filter(|h| !h.is_empty()).unwrap_or_else(|| t.label()).into(),
                what: what(view).sentence().into(),
                kind: kind(what(view)),
                here: shown.contains(&t.id),
            })
            .collect();
        rows.extend(popup.filter(|v| what(v).0 != 0).map(|view| RecordingRow {
            view: view.id as i32,
            site: "An extension".into(),
            what: what(&view).sentence().into(),
            kind: kind(what(&view)),
            here: true,
        }));
        // The one with the most to hide comes first.
        rows.sort_by_key(|r| -r.kind);
        let shell = self.shell();
        let old = shell.get_recordings();
        if old.row_count() == rows.len() && old.iter().zip(&rows).all(|(a, b)| a == *b) {
            return;
        }
        let none = rows.is_empty();
        match old.as_any().downcast_ref::<slint::VecModel<RecordingRow>>().filter(|_| old.row_count() > 0) {
            Some(old) => update_model(old, rows),
            None => shell.set_recordings(model(rows)),
        }
        if none && shell.get_popover() == Popover::Recording {
            self.close_popover();
        }
    }

    pub(super) fn show_recording(&self, view: ViewId) {
        let tab = self.tab_of(view, |_| {});
        self.close_popover();
        if let Some(tab) = tab {
            self.select(tab);
        }
    }

    /// "Stop". The page is asked nothing, and Chromium has no way to take back a camera that it gave:
    /// the page ends, and starts anew once it is in sight. Its sites must ask again, whatever they
    /// were allowed before.
    pub(super) fn stop_recording(&self, id: ViewId) {
        let popup = self.popup.borrow().clone();
        let Some(view) = self.views().into_iter().chain(popup).find(|v| v.id == id) else { return };
        let mut hosts = lock(&view.may_record).1.clone();
        hosts.insert(host_of(&view.current_url()));
        self.services.sites.ask_again(&hosts);
        self.close_popover();
        if self.tab_of(id, |t| t.view = None).is_none() {
            return;
        }
        self.forget_view(id);
        view.close();
        self.show_panes();
        self.sync();
    }

    // ---------------- Warnings ----------------

    pub(super) fn sync_alarm(&self) {
        let found = self.strip.borrow().active_tab().and_then(|t| t.imitates.clone());
        let alarm = found.map_or_else(Alarm::default, |(host, real)| Alarm {
            visible: true,
            title: format!("This is not {real}").into(),
            text: format!("The address {host} only looks like it. Until you have answered, nothing you type reaches this page.").into(),
            leave: "Leave this site".into(),
            stay: "I know this site".into(),
        });
        let shell = self.shell();
        let before = shell.get_alarm();
        if before == alarm {
            return;
        }
        let (appears, goes) = (alarm.visible && !before.visible, before.visible && !alarm.visible);
        shell.set_alarm(alarm);
        if appears {
            self.calm.disturb(Instant::now());
            self.close_popover();
            self.close_cards();
            self.ui.invoke_focus_tabs();
        }
        if goes {
            later(Duration::ZERO, App::show_waiting);
            self.ui.invoke_focus_page();
        }
    }

    pub(super) fn alarm_answered(&self, leave: bool) {
        let Some((id, host)) = self.strip.borrow().active_tab().and_then(|t| Some((t.id, t.imitates.clone()?.0))) else { return };
        if leave {
            if let Some(tab) = self.strip.borrow_mut().get_mut(id) {
                tab.imitates = None;
            }
            // Or it would come back as a suggestion.
            self.write(move |db| drop(db.forget_host(&host)));
            return self.navigate(id, NEW_TAB);
        }
        if !self.calm.allows(Instant::now()) {
            return;
        }
        self.services.sites.set(&site_of(&host), GENUINE, Some("yes"));
        // Also in the other tabs that show it.
        for tab in self.strip.borrow_mut().all_mut() {
            tab.imitates.take_if(|(other, _)| site_of(other) == site_of(&host));
        }
        self.sync();
    }
}
