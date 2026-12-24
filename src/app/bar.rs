//! The address bar's dealings with the page below it: glass, making itself small, and getting out
//! of the way of what the page has at the bottom.

use std::time::{Duration, Instant};

use slint::{ComponentHandle, Global};

use super::glass::{Detail, Glass, Scene, Shape};
use super::engine_events::is_web;
use super::{App, windows};
use crate::cef_engine::ViewId;
use crate::cef_engine::surface::Frame;
use crate::config::GlassMode;
use crate::ui::{self, AppWindow, GlassShape};

/// Follows the scrolling of the page in front.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    at: f64,
    /// How far it went in the same direction.
    run: f64,
}

impl Reading {
    /// The page is at `y` now. Should the bar be small? `None`: as it is.
    fn went_to(&mut self, y: f64) -> Option<bool> {
        let step = y - self.at;
        self.at = y;
        if y < 8.0 {
            self.run = 0.0;
            return Some(false);
        }
        if step * self.run < 0.0 {
            self.run = 0.0;
        }
        self.run += step;
        // A finger that rests is never quite still, so a little does not count.
        if self.run > 24.0 {
            Some(true)
        } else if self.run < -48.0 {
            Some(false)
        } else {
            None
        }
    }
}

/// How often a page that wants to be asked again is asked.
const ASK_EVERY: Duration = Duration::from_millis(900);

impl App {
    // ---------------- Small while reading ----------------

    pub(super) fn scrolled(&self, view: ViewId, y: f64) {
        if self.active_view().is_none_or(|v| v.id != view) {
            return;
        }
        let mut reading = self.reading.get();
        let small = reading.went_to(y);
        self.reading.set(reading);
        if let Some(small) = small.filter(|_| !self.ui.get_omnibox_focused())
            && self.shell().get_small() != small
        {
            self.shell().set_small(small);
        }
    }

    /// Another page is in front: it starts with the whole bar.
    pub(super) fn whole_bar(&self) {
        self.reading.set(Reading::default());
        self.shell().set_small(false);
    }

    // ---------------- Room at the bottom ----------------

    /// Ask the page whether the bar would cover something of it.
    pub(super) fn look_at_bottom(&self, id: ViewId) {
        let Some(view) = self.views().into_iter().find(|v| v.id == id) else { return };
        if self.is_app() {
            return;
        }
        if !is_web(&view.current_url()) {
            // Caliburn's own pages keep their lower edge free.
            return self.dock(id, false);
        }
        let docked = self.strip.borrow().tabs.iter().any(|t| t.docked && t.view.as_ref().is_some_and(|v| v.id == id));
        let spare = if docked { self.ui.get_dock().ceil() } else { 0.0 };
        let code = include_str!("bottom.js").replace("SPARE", &spare.to_string());
        view.eval_isolated(code, move |answer| {
            if let Some(needs_it) = answer.and_then(|a| a.as_bool()) {
                windows::on_view(id, move |app| app.dock(id, needs_it));
            }
        });
    }

    fn dock(&self, view: ViewId, docked: bool) {
        let mut changed = false;
        self.tab_of(view, |t| {
            changed = t.docked != docked;
            t.docked = docked;
        });
        if changed {
            self.sync_page();
        }
    }

    /// The pointer is over the page. Close to the bar, make sure that it hides nothing that has
    /// appeared since.
    pub(super) fn pointer_near_bar(&self, y: f32) {
        let height = self.ui.window().size().height as f32 / self.ui.window().scale_factor();
        if y < height - 160.0 || self.asked_bottom.get().is_some_and(|at| at.elapsed() < ASK_EVERY) {
            return;
        }
        if let Some(view) = self.active_view() {
            self.asked_bottom.set(Some(Instant::now()));
            self.look_at_bottom(view.id);
        }
    }

    // ---------------- Glass ----------------

    /// The newest frame of a pane, for the glass over it, and the part of it that changed if only
    /// that did.
    pub(super) fn glass_page(&self, pane: usize, frame: Option<Frame>, painted: Option<cef::Rect>) {
        if pane > 1 {
            return;
        }
        let scale = self.ui.window().scale_factor();
        let (x, y) = self.pane_origin(pane);
        let painted = painted.map(|r| [r.x, r.y, r.width, r.height].map(|v| v as f32));
        self.glass.set_page(pane, frame.map(|frame| (frame, x * scale, y * scale)), painted);
    }

    /// How much glass there is to be: what the user wants, or what suits the computer right now.
    pub(super) fn choose_glass(&self, mode: GlassMode) {
        let detail = match mode {
            GlassMode::Off => None,
            GlassMode::Full => Some(Detail::Full),
            GlassMode::Simple => Some(Detail::Simple),
            GlassMode::Auto => Some(if crate::system::on_battery() { Detail::Simple } else { self.glass.best_detail() }),
        };
        ui::Glass::get(&self.ui).set_on(detail.is_some());
        if self.glass.detail.replace(detail) != detail {
            self.ui.window().request_redraw();
        }
    }

    /// Slint's own software renderer says nothing before it draws, so look now and then.
    pub(super) fn draw_glass_without_gl(&self) {
        let (glass, ui) = (self.glass.clone(), self.ui.as_weak());
        self.glass.clock.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
            if let Some(ui) = ui.upgrade() {
                draw_glass(&ui, &glass);
            }
        });
    }
}

/// Just before the window is drawn: bring the glass up to date.
pub fn draw_glass(ui: &AppWindow, glass: &Glass) {
    let Some(detail) = glass.detail.get() else { return };
    let scale = ui.window().scale_factor();
    let shape = |s: GlassShape| Shape { x: s.x * scale, y: s.y * scale, width: s.width * scale, height: s.height * scale, radius: s.radius * scale };
    let look = ui::Glass::get(ui);
    let surface = ui::Theme::get(ui).get_surface_container();
    let scene = Scene {
        shapes: [shape(ui.get_glass_nav()), shape(ui.get_glass_address()), shape(ui.get_glass_tools()), shape(ui.get_glass_sheet())],
        scale,
        dark: look.get_dark(),
        veil: ui.get_glass_veil(),
        turn: ui.get_turning().then(|| {
            [[ui.get_turn_old_x(), ui.get_turn_old_y()], [ui.get_turn_new_x(), ui.get_turn_new_y()]].map(|at| at.map(|v| v * scale))
        }),
        surface: [surface.red(), surface.green(), surface.blue()].map(|v| f32::from(v) / 255.0),
        detail,
    };
    if let Some(picture) = glass.draw(&scene) {
        let size = picture.image.size();
        look.set_picture(picture.image);
        look.set_picture_x(picture.x as f32 / scale);
        look.set_picture_y(picture.y as f32 / scale);
        look.set_picture_width(size.width as f32 / scale);
        look.set_picture_height(size.height as f32 / scale);
    }
    look.set_dark_behind(glass.wants_dark().unwrap_or_else(|| ui::Theme::get(ui).get_dark()));
    if let Some(wait) = glass.unfinished(&scene)
        && !glass.waiting.replace(true)
    {
        let (ui, waiting) = (ui.as_weak(), glass.waiting.clone());
        slint::Timer::single_shot(wait, move || {
            waiting.set(false);
            if let Some(ui) = ui.upgrade() {
                ui.window().request_redraw();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_is_small_while_reading_and_back_on_the_way_up() {
        let mut reading = Reading::default();
        assert_eq!(reading.went_to(10.0), None);
        assert_eq!(reading.went_to(20.0), None, "hardly moved");
        assert_eq!(reading.went_to(60.0), Some(true));
        assert_eq!(reading.went_to(40.0), None, "a little back");
        assert_eq!(reading.went_to(50.0), None);
        assert_eq!(reading.went_to(10.0), None);
        assert_eq!(reading.went_to(400.0), Some(true));
        assert_eq!(reading.went_to(380.0), None);
        assert_eq!(reading.went_to(350.0), Some(false));
        assert_eq!(reading.went_to(900.0), Some(true));
        assert_eq!(reading.went_to(0.0), Some(false), "at the top");
    }
}
