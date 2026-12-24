//! The glass that Caliburn's controls are made of.
//!
//! Slint draws the page, then a picture made here, then text and icons. The picture holds up to four
//! rounded shapes that flow into each other when they come close, showing the page behind them bent
//! and blurred. Only the part of the page behind the shapes is ever touched, and only when it, the
//! shapes or the colours changed; nothing is drawn while nothing moves.
//!
//! With OpenGL that is `gpu.rs`. Without it, `cpu.rs` draws the same shapes without the lens.

mod cpu;
mod gpu;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::cef_engine::surface::Frame;

/// How much of the effect the computer gets to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    /// Blur, and a rim that bends the light.
    Full,
    /// Blur alone.
    Simple,
}

/// A rounded rectangle, in pixels from the window's top left. Without a width it is not there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
}

impl Shape {
    fn is_there(&self) -> bool {
        self.width > 0.5 && self.height > 0.5
    }
}

/// What the picture has to show. Two equal ones over the same page give the same picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// Back and forward, the address, the rest; then the sheet.
    pub shapes: [Shape; 4],
    pub scale: f32,
    /// From 0, bright glass, to 1, dark glass.
    pub dark: f32,
    /// The theme's surface: tints sheets, and is behind everything where there is no page.
    pub surface: [f32; 3],
    /// From 0, the page is behind the bar, to 1, only the surface is.
    pub veil: f32,
    /// While one page makes room for another: how far the old one is from its place, and the new one.
    pub turn: Option<[[f32; 2]; 2]>,
    pub detail: Detail,
}

/// A page and where it is in the window, in pixels.
#[derive(Clone)]
struct Page {
    frame: Frame,
    x: f32,
    y: f32,
}

/// The pages behind the stage while the old one makes room for the new one, from left to right.
fn turned(turn: [[f32; 2]; 2], mut old: Page, mut new: Page, stage: Stage) -> Vec<Page> {
    for (page, [x, y]) in [&mut old, &mut new].into_iter().zip(turn) {
        page.x += x;
        page.y += y;
    }
    if turn[0][0] != turn[1][0] {
        return if old.x < new.x { vec![old, new] } else { vec![new, old] };
    }
    // One lies on the other: the one that is still or already lower than its place is on top.
    let (top, under) = if turn[1][1] > 0.0 { (new, old) } else { (old, new) };
    vec![if top.y < stage.y as f32 { top } else { under }]
}

/// The part of the window the picture covers, in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stage {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// Room for the shadow around the shapes.
const MARGIN: f32 = 30.0;
/// The picture grows in steps of this, so that a moving shape does not need a new one every time.
const STEP: i32 = 64;

impl Stage {
    fn around(scene: &Scene) -> Option<Self> {
        let there = || scene.shapes.iter().filter(|s| s.is_there());
        there().next()?;
        let margin = MARGIN * scene.scale;
        let left = there().map(|s| s.x).fold(f32::MAX, f32::min) - margin;
        let top = there().map(|s| s.y).fold(f32::MAX, f32::min) - margin;
        let right = there().map(|s| s.x + s.width).fold(f32::MIN, f32::max) + margin;
        let bottom = there().map(|s| s.y + s.height).fold(f32::MIN, f32::max) + margin;
        let (x, y) = (left.floor() as i32, top.floor() as i32);
        let size = |from: i32, to: f32| (to.ceil() as i32 - from).clamp(1, 8192).div_euclid(STEP) * STEP + STEP;
        Some(Self { x, y, width: size(x, right), height: size(y, bottom) })
    }
}

/// A finished picture and its place in the window, in pixels.
pub struct Picture {
    pub image: slint::Image,
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub struct Glass {
    pages: RefCell<[Option<Page>; 2]>,
    /// The page that makes room for the first one.
    leaving: RefCell<Option<Page>>,
    /// Counts the frames of the pages.
    serial: Cell<u64>,
    painter: RefCell<Option<gpu::Painter>>,
    drawn: RefCell<Option<(u64, Scene)>>,
    drawn_at: Cell<Option<Instant>>,
    /// Where the last picture is.
    stage: Cell<Option<Stage>>,
    /// `None`: no glass at all.
    pub detail: Cell<Option<Detail>>,
    /// Another look is on its way.
    pub waiting: Rc<Cell<bool>>,
    /// Asks for looks where the renderer does not.
    pub clock: slint::Timer,
    brightness: RefCell<Brightness>,
}

impl Glass {
    /// Slint's OpenGL context is current and stays the same until [`Self::tear_down`].
    pub fn set_up(&self, api: &slint::GraphicsAPI) {
        let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else { return };
        match gpu::Painter::new(get_proc_address) {
            Ok(painter) => *self.painter.borrow_mut() = Some(painter),
            Err(err) => eprintln!("caliburn: glass is drawn without OpenGL: {err}"),
        }
    }

    /// The context is about to go, and is current for the last time.
    pub fn tear_down(&self) {
        self.painter.borrow_mut().take();
        self.drawn.borrow_mut().take();
    }

    /// The newest frame of a pane, where the pane is, and the part of the frame that is new, as
    /// x, y, width and height (`None`: all of it). A video further up is no reason to draw glass.
    pub fn set_page(&self, pane: usize, page: Option<(Frame, f32, f32)>, painted: Option<[f32; 4]>) {
        let mut pages = self.pages.borrow_mut();
        let Some(slot) = pages.get_mut(pane) else { return };
        let page = page.map(|(frame, x, y)| Page { frame, x, y });
        let same_place = match (slot.as_ref(), page.as_ref()) {
            (Some(old), Some(new)) => (old.x, old.y, old.frame.size()) == (new.x, new.y, new.frame.size()),
            (None, None) => return,
            _ => false,
        };
        let seen = match (self.stage.get(), painted, page.as_ref()) {
            (Some(stage), Some([x, y, width, height]), Some(page)) if same_place => {
                let (left, top, pad) = (page.x + x, page.y + y, gpu::PAD as f32);
                left < (stage.x + stage.width) as f32 + pad
                    && left + width > stage.x as f32 - pad
                    && top < (stage.y + stage.height) as f32 + pad
                    && top + height > stage.y as f32 - pad
            }
            _ => true,
        };
        *slot = page;
        if seen {
            self.serial.set(self.serial.get() + 1);
        }
    }

    /// The page in the first pane is about to make room for another one.
    pub fn page_leaves(&self) {
        *self.leaving.borrow_mut() = self.pages.borrow()[0].clone();
    }

    pub fn page_has_left(&self) {
        self.leaving.borrow_mut().take();
    }

    /// Is the graphics card a real one? Drawing with the processor is slow enough without a lens.
    pub fn best_detail(&self) -> Detail {
        if self.painter.borrow().as_ref().is_some_and(|p| p.is_hardware) { Detail::Full } else { Detail::Simple }
    }

    /// The picture for `scene`, unless it is the one from last time.
    pub fn draw(&self, scene: &Scene) -> Option<Picture> {
        let serial = self.serial.get();
        // Behind a veil the page makes no difference.
        let veiled = scene.veil >= 1.0;
        let measure = !veiled && self.brightness.borrow().is_due(serial);
        let (page_is_new, scene_is_new) = match &*self.drawn.borrow() {
            Some((old, drawn)) => (*old != serial, drawn != scene),
            None => (true, true),
        };
        if !scene_is_new && !measure && (veiled || !page_is_new || self.rest(scene).is_some()) {
            return None;
        }
        let stage = Stage::around(scene)?;
        let pages = self.pages.borrow();
        let mut shown: Vec<Page> = pages.iter().flatten().cloned().collect();
        if let (Some(turn), Some(old), Some(new)) = (scene.turn, self.leaving.borrow().clone(), pages[0].clone()) {
            shown = turned(turn, old, new, stage);
        }
        let shown: Vec<&Page> = shown.iter().collect();
        let textures = shown.iter().all(|p| matches!(p.frame, Frame::Texture { .. }));
        let mut painter = self.painter.borrow_mut();
        let (image, brightness) = match painter.as_mut().filter(|_| textures) {
            Some(painter) => painter.draw(scene, stage, &shown, measure)?,
            None => cpu::draw(scene, stage, &shown),
        };
        // Without OpenGL it is known anyway.
        if measure || brightness.is_some() {
            self.brightness.borrow_mut().note(brightness, serial);
        }
        *self.drawn.borrow_mut() = Some((serial, scene.clone()));
        self.drawn_at.set(Some(Instant::now()));
        self.stage.set(Some(stage));
        Some(Picture { image, x: stage.x, y: stage.y })
    }

    /// Simple glass over a video follows it slowly, to save power. How long until its next turn?
    fn rest(&self, scene: &Scene) -> Option<Duration> {
        let since = self.drawn_at.get()?.elapsed();
        (scene.detail == Detail::Simple).then(|| SIMPLE_EVERY.checked_sub(since)).flatten()
    }

    /// Something of the page was left for later: how much later?
    pub fn unfinished(&self, scene: &Scene) -> Option<Duration> {
        let serial = self.serial.get();
        Stage::around(scene).filter(|_| scene.veil < 1.0)?;
        if self.drawn.borrow().as_ref().is_some_and(|(drawn, _)| *drawn != serial) {
            return Some(self.rest(scene).unwrap_or_default());
        }
        self.brightness.borrow().due_in(serial)
    }

    /// Should the glass be dark, with bright text on it?
    pub fn wants_dark(&self) -> Option<bool> {
        self.brightness.borrow().dark
    }
}

const SIMPLE_EVERY: Duration = Duration::from_millis(66);

/// How bright the page behind the glass is. Reading it back makes the processor wait for the graphics
/// card, so that happens a few times a second at most.
#[derive(Default)]
struct Brightness {
    dark: Option<bool>,
    seen: Option<u64>,
    at: Option<Instant>,
}

const LOOK_EVERY: Duration = Duration::from_millis(250);

impl Brightness {
    /// How long until the newest frame may be looked at; `None` if it was.
    fn due_in(&self, serial: u64) -> Option<Duration> {
        (self.seen != Some(serial)).then(|| self.at.map_or(Duration::ZERO, |at| LOOK_EVERY.saturating_sub(at.elapsed())))
    }

    fn is_due(&self, serial: u64) -> bool {
        self.due_in(serial) == Some(Duration::ZERO)
    }

    /// `None`: there was nothing to look at.
    fn note(&mut self, brightness: Option<f32>, serial: u64) {
        (self.seen, self.at) = (Some(serial), Some(Instant::now()));
        let Some(brightness) = brightness else { return };
        // Two limits, so that a page in between does not make the glass flicker.
        self.dark = match self.dark {
            Some(true) => Some(brightness < 0.60),
            Some(false) => Some(brightness < 0.40),
            None => Some(brightness < 0.50),
        };
    }
}

fn luminance(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn scene() -> Scene {
        let none = Shape::default();
        let pill = Shape { x: 100.0, y: 200.0, width: 300.0, height: 48.0, radius: 24.0 };
        Scene { shapes: [none, pill, none, none], scale: 1.0, dark: 1.0, surface: [0.1; 3], veil: 0.0, turn: None, detail: Detail::Simple }
    }

    #[test]
    fn the_stage_holds_every_shape_and_its_shadow() {
        let mut scene = scene();
        let stage = Stage::around(&scene).unwrap();
        assert_eq!((stage.x, stage.y), (70, 170));
        assert!(stage.width >= 360 && stage.height >= 108 && stage.width % STEP == 0 && stage.height % STEP == 0);
        scene.shapes[3] = Shape { x: 380.0, y: 10.0, width: 200.0, height: 180.0, radius: 20.0 };
        let stage = Stage::around(&scene).unwrap();
        assert_eq!((stage.x, stage.y), (70, -20));
        assert!(stage.x + stage.width >= 610 && stage.y + stage.height >= 278);
        scene.shapes = Default::default();
        assert_eq!(Stage::around(&scene), None);
    }

    #[test]
    fn the_glass_shows_the_page_that_is_behind_it_on_the_way() {
        let page = |width| Page { frame: Frame::Pixels(slint::SharedPixelBuffer::new(width, 1)), x: 0.0, y: 40.0 };
        let stage = Stage { x: 0, y: 700, width: 100, height: 60 };
        let behind = |turn| turned(turn, page(1), page(2), stage).iter().map(|p| (p.frame.size().0, p.x, p.y)).collect::<Vec<_>>();
        // Side by side, to either side: both, from left to right.
        assert_eq!(behind([[-300.0, 0.0], [700.0, 0.0]]), [(1, -300.0, 40.0), (2, 700.0, 40.0)]);
        assert_eq!(behind([[300.0, 0.0], [-700.0, 0.0]]), [(2, -700.0, 40.0), (1, 300.0, 40.0)]);
        // The new one rises: only from the moment it reaches the glass.
        assert_eq!(behind([[0.0, 0.0], [0.0, 720.0]]), [(1, 0.0, 40.0)]);
        assert_eq!(behind([[0.0, 0.0], [0.0, 500.0]]), [(2, 0.0, 540.0)]);
        // The old one falls: until it is below.
        assert_eq!(behind([[0.0, 0.0], [0.0, 0.0]]), [(1, 0.0, 40.0)]);
        assert_eq!(behind([[0.0, 720.0], [0.0, 0.0]]), [(2, 0.0, 40.0)]);
    }

    #[test]
    fn brightness_near_the_limit_does_not_flicker() {
        let mut b = Brightness::default();
        b.note(Some(0.9), 1);
        assert_eq!(b.dark, Some(false));
        b.note(Some(0.45), 2);
        assert_eq!(b.dark, Some(false));
        b.note(Some(0.35), 3);
        assert_eq!(b.dark, Some(true));
        b.note(Some(0.55), 4);
        assert_eq!(b.dark, Some(true));
        assert!(!b.is_due(4) && !b.is_due(5), "just looked");
        b.at = Instant::now().checked_sub(LOOK_EVERY);
        assert!(!b.is_due(4) && b.is_due(5));
    }

    #[test]
    fn the_same_scene_over_the_same_page_is_not_drawn_twice() {
        let glass = Glass::default();
        assert!(glass.draw(&scene()).is_some());
        assert!(glass.draw(&scene()).is_none());
        let page = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(640, 480);
        glass.set_page(0, Some((Frame::Pixels(page), 0.0, 0.0)), None);
        // Simple glass takes its time, but does not forget.
        assert!(glass.draw(&scene()).is_none());
        std::thread::sleep(glass.unfinished(&scene()).unwrap());
        assert!(glass.draw(&scene()).is_some());
        assert!(glass.draw(&scene()).is_none());
        assert!(glass.draw(&Scene { dark: 0.5, ..scene() }).is_some());
        assert_eq!(glass.unfinished(&Scene { dark: 0.5, ..scene() }), None);
        // Behind a veil it may change as it likes.
        let veiled = Scene { veil: 1.0, ..scene() };
        assert!(glass.draw(&veiled).is_some());
        glass.set_page(0, None, None);
        assert!(glass.draw(&veiled).is_none() && glass.unfinished(&veiled).is_none());
        assert!(glass.draw(&scene()).is_some());
    }

    #[test]
    fn what_changes_elsewhere_on_the_page_is_no_reason_to_draw() {
        let glass = Glass::default();
        let frame = || Some((Frame::Pixels(slint::SharedPixelBuffer::new(640, 480)), 0.0, 0.0));
        glass.set_page(0, frame(), None);
        assert!(glass.draw(&scene()).is_some());
        let before = glass.serial.get();
        glass.set_page(0, frame(), Some([0.0, 0.0, 640.0, 100.0]));
        assert_eq!(glass.serial.get(), before, "a video at the top");
        glass.set_page(0, frame(), Some([500.0, 230.0, 10.0, 10.0]));
        assert_eq!(glass.serial.get(), before + 1, "close enough to show through");
        glass.set_page(0, Some((Frame::Pixels(slint::SharedPixelBuffer::new(640, 400)), 0.0, 0.0)), Some([0.0, 0.0, 640.0, 10.0]));
        assert_eq!(glass.serial.get(), before + 2, "another size");
    }
}
