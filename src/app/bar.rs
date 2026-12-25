//! The address bar's dealings with the page below it: glass, making itself small, and getting out
//! of the way of what the page has at the bottom.

use std::time::{Duration, Instant};

use slint::{ComponentHandle, Global, Model};

use super::glass::{self, Detail, Glass, Part, Scene, Shape};
use super::engine_events::is_web;
use super::{App, windows};
use crate::cef_engine::ViewId;
use crate::cef_engine::surface::Frame;
use crate::config::GlassMode;
use crate::ui::{self, AppWindow, GlassPicture, GlassShape};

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
        self.glass.panes_are_at(self.ui.get_page_x() * scale, self.ui.get_page_y() * scale);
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
        let glass = ui::Glass::get(&self.ui);
        glass.set_on(detail.is_some());
        glass.set_lively(detail == Some(Detail::Full));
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
    let scale = ui.window().scale_factor();
    glass.panes_are_at(ui.get_page_x() * scale, ui.get_page_y() * scale);
    let home = ui::Home::get(ui);
    glass.wall_is_at([home.get_wall_x(), home.get_wall_y(), home.get_wall_width(), home.get_wall_height()].map(|v| v * scale));
    take_colours(ui, glass);
    let mut wait = glass.colours_due().filter(|_| shows_one_page(ui));
    if let Some(detail) = glass.detail.get() {
        for part in [Part::Bar, Part::Island] {
            let later = draw_part(ui, glass, part, detail);
            wait = wait.into_iter().chain(later).min();
        }
    }
    if let Some(wait) = wait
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

/// Two pages beside each other have no common colours, and an installed app has a header.
fn shows_one_page(ui: &AppWindow) -> bool {
    let shell = ui::Shell::get(ui);
    !shell.get_app_mode() && shell.get_panes().row_count() == 1
}

fn rgb(color: slint::Color) -> [f32; 3] {
    [color.red(), color.green(), color.blue()].map(|v| f32::from(v) / 255.0)
}

fn color([r, g, b]: [f32; 3]) -> slint::Color {
    slint::Color::from_rgb_f32(r, g, b)
}

/// The strip above the page continues it, and the glass is tinted with its colour.
fn take_colours(ui: &AppWindow, glass: &Glass) {
    let colours = ui::PageColors::get(ui);
    let palette = if shows_one_page(ui) { glass.palette() } else { None };
    let known = colours.get_known();
    if known != palette.is_some() {
        colours.set_known(palette.is_some());
    }
    let Some(palette) = palette else { return };
    colours.set_edge(color(palette.edge));
    // A video changes a little all the time: not worth drawing the glass again and again.
    let far = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).any(|(a, b)| (a - b).abs() > 0.03);
    if !known || far(rgb(colours.get_tint()), palette.tint) {
        colours.set_tint(color(palette.tint));
    }
    colours.set_edge_dark(needs_bright_ink(palette.edge, colours.get_edge_dark()));
}

/// White or black text on this colour? Both can be read in the narrow stretch between the limits,
/// so the text stays as it is there.
fn needs_bright_ink(on: [f32; 3], bright_now: bool) -> bool {
    glass::relative_luminance(on) < if bright_now { 0.183 } else { 0.175 }
}

/// Returns when this piece wants to be looked at again.
fn draw_part(ui: &AppWindow, glass: &Glass, part: Part, detail: Detail) -> Option<Duration> {
    let scale = ui.window().scale_factor();
    let shape = |s: GlassShape| Shape { x: s.x * scale, y: s.y * scale, width: s.width * scale, height: s.height * scale, radius: s.radius * scale };
    let (bar, island, colours) = (ui::Glass::get(ui), ui::IslandGlass::get(ui), ui::PageColors::get(ui));
    let theme = ui::Theme::get(ui);
    // Where the strip has a colour of its own, the island lies on that and not on the page.
    let on_strip = if part == Part::Bar || shows_one_page(ui) { 0.0 } else { ui.get_glass_strip() * (1.0 - island.get_thick()) };
    let cards = ui.get_glass_veil();
    let veil = on_strip.max(cards);
    let surface = rgb(if on_strip > cards { theme.get_surface() } else { theme.get_surface_container() });
    let toned = colours.get_toned() * (1.0 - veil);
    let scene = Scene {
        shapes: match part {
            Part::Bar => [ui.get_glass_nav(), ui.get_glass_address(), ui.get_glass_tools(), ui.get_glass_sheet()].map(shape),
            Part::Island => [shape(ui.get_glass_island()), shape(ui.get_glass_drop()), Shape::default(), Shape::default()],
        },
        scale,
        dark: match part {
            Part::Bar => bar.get_dark(),
            Part::Island => island.get_dark(),
        },
        veil,
        turn: ui.get_glass_turning().then(|| {
            [[ui.get_turn_old_x(), ui.get_turn_old_y()], [ui.get_turn_new_x(), ui.get_turn_new_y()]].map(|at| at.map(|v| v * scale))
        }),
        surface,
        detail,
        tint: rgb(colours.get_tone()),
        tinted: toned * if part == Part::Bar { 0.12 } else { 0.24 },
        hold: if part == Part::Bar { bar.get_hold() } else { island.get_hold() },
        thick: if part == Part::Bar { 0.0 } else { island.get_thick() },
    };
    if let Some(picture) = glass.draw(part, &scene) {
        let size = picture.image.size();
        let picture = GlassPicture {
            source: picture.image,
            x: picture.x as f32 / scale,
            y: picture.y as f32 / scale,
            width: size.width as f32 / scale,
            height: size.height as f32 / scale,
        };
        if part == Part::Bar { bar.set_picture(picture) } else { island.set_picture(picture) }
    }
    let dark = glass.wants_dark(part).filter(|_| on_strip < 0.5).unwrap_or_else(|| theme.get_dark());
    let hold = glass.wants_hold(part, &scene) * (1.0 - veil);
    match part {
        Part::Bar => {
            bar.set_dark_behind(dark);
            bar.set_hold_needed(hold);
        }
        Part::Island => {
            island.set_dark_behind(dark);
            island.set_hold_needed(hold);
        }
    }
    glass.unfinished(part, &scene)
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

    #[test]
    fn text_on_the_strip_can_always_be_read() {
        for step in 0..=255u32 {
            let grey = [step as f32 / 255.0; 3];
            for bright_now in [true, false] {
                let ink = if needs_bright_ink(grey, bright_now) { 1.0 } else { 0.0 };
                assert!(glass::contrast(glass::relative_luminance(grey), ink) >= 4.45, "{step} {bright_now}");
            }
            // It never goes back and forth.
            assert_eq!(needs_bright_ink(grey, needs_bright_ink(grey, true)), needs_bright_ink(grey, true));
        }
    }
}
