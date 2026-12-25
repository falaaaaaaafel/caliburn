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
    /// The page's own colour, and how much of it is in the glass.
    pub tint: [f32; 3],
    pub tinted: f32,
    /// How much of the glass is a plain plate, bright or dark: enough for its text to stay readable.
    pub hold: f32,
    /// The bar's own glass is as thick as a sheet's: it holds a lot of text.
    pub thick: f32,
}

impl Scene {
    /// What comes through the glass of what is behind it. `glass.frag` does the same.
    fn body(&self, behind: [f32; 3], hold: f32) -> [f32; 3] {
        let grey = luminance(behind[0], behind[1], behind[2]);
        std::array::from_fn(|k| {
            let lively = mix(grey + (behind[k] - grey) * 1.55, self.tint[k], self.tinted);
            let body = mix(lively * 0.40 + 0.58, lively * 0.45 + 0.05, self.dark);
            mix(body, mix(0.965, [0.085, 0.085, 0.10][k], self.dark), hold)
        })
    }

    /// How much plate the text needs over what was seen, if the glass is dark or not.
    fn needed_hold(&self, seen: &Seen, dark: bool) -> f32 {
        let scene = Self { dark: f32::from(u8::from(dark)), ..self.clone() };
        let (behind, ink) = if dark { (seen.brightest, 1.0) } else { (seen.darkest, INK_ON_BRIGHT) };
        let steps = (0..=10).map(|step| step as f32 / 10.0);
        steps.into_iter().find(|hold| contrast(relative_luminance(scene.body(behind, *hold)), ink) >= ENOUGH).unwrap_or(1.0)
    }
}

/// The contrast that the text on the glass has at least. WCAG asks for 4.5.
const ENOUGH: f32 = 4.9;
/// The relative luminance of `#101014`.
const INK_ON_BRIGHT: f32 = 0.0052;

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// As WCAG counts it.
pub fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn relative_luminance([r, g, b]: [f32; 3]) -> f32 {
    let linear = |v: f32| if v <= 0.04045 { v.max(0.0) / 12.92 } else { ((v.min(1.0) + 0.055) / 1.055).powf(2.4) };
    luminance(linear(r), linear(g), linear(b))
}

/// What is behind the glass, where it carries text.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seen {
    average: f32,
    darkest: [f32; 3],
    brightest: [f32; 3],
}

impl Seen {
    fn of(colours: impl Iterator<Item = [f32; 3]>) -> Option<Self> {
        let light = |c: &[f32; 3]| luminance(c[0], c[1], c[2]);
        let (mut sum, mut count) = (0.0, 0);
        let mut ends: Option<([f32; 3], [f32; 3])> = None;
        for colour in colours {
            sum += light(&colour);
            count += 1;
            let (darkest, brightest) = ends.unwrap_or((colour, colour));
            ends = Some((if light(&colour) < light(&darkest) { colour } else { darkest }, if light(&colour) > light(&brightest) { colour } else { brightest }));
        }
        ends.map(|(darkest, brightest)| Self { average: sum / count as f32, darkest, brightest })
    }
}

/// The colours of a page that the window around it takes on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Of its upper edge.
    pub edge: [f32; 3],
    /// Its liveliest colour.
    pub tint: [f32; 3],
}

impl Palette {
    /// From pixels spread over the page, and some along its upper edge.
    fn of(edge: &[[u8; 4]], page: &[[u8; 4]]) -> Self {
        let average = |weigh: &dyn Fn(&[u8; 4]) -> f32, pixels: &[[u8; 4]]| {
            let (mut sum, mut all) = ([0.0; 3], 0.0);
            for pixel in pixels {
                let weight = weigh(pixel);
                all += weight;
                (0..3).for_each(|k| sum[k] += f32::from(pixel[k]) / 255.0 * weight);
            }
            sum.map(|v| if all > 0.0 { v / all } else { 0.5 })
        };
        // The livelier a pixel, the more it counts; on a grey page they all count the same.
        let life = |p: &[u8; 4]| (f32::from(p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2])) / 255.0).powf(1.5) + 0.002;
        Self { edge: average(&|_| 1.0, edge), tint: average(&life, page) }
    }
}

/// A page and where it is in the window, in pixels.
#[derive(Clone)]
struct Page {
    frame: Frame,
    x: f32,
    y: f32,
    /// How large its picture is shown.
    width: f32,
    height: f32,
    /// Where its pane starts. The wallpaper of the home screen reaches beyond that.
    left: f32,
    top: f32,
    wallpaper: bool,
}

impl Page {
    fn new(frame: Frame, x: f32, y: f32) -> Self {
        let (width, height) = frame.size();
        Self { frame, x, y, width: width as f32, height: height as f32, left: x, top: y, wallpaper: false }
    }

    /// The wallpaper fills `wall` (x, y, width, height), as `image-fit: cover` does it.
    fn wallpaper(frame: Frame, left: f32, top: f32, wall: [f32; 4]) -> Self {
        let mut page = Self { wallpaper: true, ..Self::new(frame, left, top) };
        page.hang(wall);
        page
    }

    fn hang(&mut self, [x, y, width, height]: [f32; 4]) {
        let (w, h) = self.frame.size();
        let scale = (width / w.max(1) as f32).max(height / h.max(1) as f32);
        (self.width, self.height) = (w as f32 * scale, h as f32 * scale);
        (self.x, self.y) = (x + (width - self.width) / 2.0, y + (height - self.height) / 2.0);
    }

    fn move_by(&mut self, x: f32, y: f32) {
        (self.x, self.left) = (self.x + x, self.left + x);
        (self.y, self.top) = (self.y + y, self.top + y);
    }

    /// May the graphics card have it? The wallpaper is small, and the same for a long time.
    fn is_texture(&self) -> bool {
        self.wallpaper || matches!(self.frame, Frame::Texture { .. })
    }
}

/// The pages behind the stage while the old one makes room for the new one, from left to right.
fn turned(turn: [[f32; 2]; 2], mut old: Page, mut new: Page, stage: Stage) -> Vec<Page> {
    for (page, [x, y]) in [&mut old, &mut new].into_iter().zip(turn) {
        page.move_by(x, y);
    }
    if turn[0][0] != turn[1][0] {
        return if old.left < new.left { vec![old, new] } else { vec![new, old] };
    }
    // One lies on the other: the one that is still or already lower than its place is on top.
    let (top, under) = if turn[1][1] > 0.0 { (new, old) } else { (old, new) };
    vec![if top.top < stage.y as f32 { top } else { under }]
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

/// The two pieces of glass in a window. Each has a picture of its own, so what moves at the top
/// is no reason to draw the bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The address bar and the sheets that grow out of it.
    Bar,
    /// The tabs at the top.
    Island,
}

/// What is remembered of one piece of glass.
#[derive(Default)]
struct Piece {
    /// Counts the changes of the pages that show through it.
    serial: Cell<u64>,
    drawn: RefCell<Option<(u64, Scene)>>,
    drawn_at: Cell<Option<Instant>>,
    /// Where the last picture is.
    stage: Cell<Option<Stage>>,
    brightness: RefCell<Brightness>,
}

impl Piece {
    /// Simple glass over a video follows it slowly, to save power. How long until its next turn?
    fn rest(&self, scene: &Scene) -> Option<Duration> {
        let since = self.drawn_at.get()?.elapsed();
        (scene.detail == Detail::Simple).then(|| SIMPLE_EVERY.checked_sub(since)).flatten()
    }

    fn page_changed(&self) {
        self.serial.set(self.serial.get() + 1);
    }
}

#[derive(Default)]
pub struct Glass {
    pages: RefCell<[Option<Page>; 2]>,
    /// The page that makes room for the first one.
    leaving: RefCell<Option<Page>>,
    pieces: [Piece; 2],
    painter: RefCell<Option<gpu::Painter>>,
    /// Counts all changes of the pages.
    frames: Cell<u64>,
    colours: RefCell<Colours>,
    /// `None`: no glass at all.
    pub detail: Cell<Option<Detail>>,
    /// Another look is on its way.
    pub waiting: Rc<Cell<bool>>,
    /// Asks for looks where the renderer does not.
    pub clock: slint::Timer,
    /// Where the panes were when their pages were set.
    origin: Cell<(f32, f32)>,
    /// Where the home screen's wallpaper is: x, y, width and height.
    wall: Cell<[f32; 4]>,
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
        self.pieces.iter().for_each(|piece| *piece.drawn.borrow_mut() = None);
    }

    /// The newest frame of a pane, where the pane is, and the part of the frame that is new, as
    /// x, y, width and height (`None`: all of it). A video further up is no reason to draw glass.
    pub fn set_page(&self, pane: usize, page: Option<(Frame, f32, f32)>, painted: Option<[f32; 4]>) {
        self.put(pane, page.map(|(frame, x, y)| Page::new(frame, x, y)), painted);
    }

    /// The pane that starts at (`left`, `top`) shows the home screen, or one of its icons growing: `picture`.
    pub fn set_wallpaper(&self, pane: usize, picture: Frame, left: f32, top: f32) {
        self.put(pane, Some(Page::wallpaper(picture, left, top, self.wall.get())), None);
    }

    /// The wallpaper is there now. It stays when the strip above the pages goes.
    pub fn wall_is_at(&self, wall: [f32; 4]) {
        if self.wall.replace(wall) == wall {
            return;
        }
        let mut pages = self.pages.borrow_mut();
        let papers = pages.iter_mut().flatten().filter(|p| p.wallpaper).map(|p| p.hang(wall)).count();
        if papers > 0 {
            self.pieces.iter().for_each(Piece::page_changed);
            self.frames.set(self.frames.get() + 1);
        }
    }

    fn put(&self, pane: usize, page: Option<Page>, painted: Option<[f32; 4]>) {
        let mut pages = self.pages.borrow_mut();
        let Some(slot) = pages.get_mut(pane) else { return };
        let same_place = match (slot.as_ref(), page.as_ref()) {
            (Some(old), Some(new)) => (old.x, old.y, old.frame.size()) == (new.x, new.y, new.frame.size()),
            (None, None) => return,
            _ => false,
        };
        let shows_through = |piece: &&Piece| match (piece.stage.get(), painted, page.as_ref()) {
            (Some(stage), Some([x, y, width, height]), Some(page)) if same_place => {
                let (left, top, pad) = (page.x + x, page.y + y, gpu::PAD as f32);
                left < (stage.x + stage.width) as f32 + pad
                    && left + width > stage.x as f32 - pad
                    && top < (stage.y + stage.height) as f32 + pad
                    && top + height > stage.y as f32 - pad
            }
            _ => true,
        };
        self.pieces.iter().filter(shows_through).for_each(Piece::page_changed);
        self.frames.set(self.frames.get() + 1);
        *slot = page;
    }

    /// The panes start at (x, y) of the window now. They glide when the strip above them goes.
    pub fn panes_are_at(&self, x: f32, y: f32) {
        let old = self.origin.replace((x, y));
        if old == (x, y) {
            return;
        }
        for page in self.pages.borrow_mut().iter_mut().flatten() {
            let at = (page.x, page.y);
            page.move_by(x - old.0, y - old.1);
            if page.wallpaper {
                (page.x, page.y) = at;
            }
        }
        self.pieces.iter().for_each(Piece::page_changed);
    }

    /// The page in the first pane is about to make room for another one.
    pub fn page_leaves(&self) {
        *self.leaving.borrow_mut() = self.pages.borrow()[0].clone();
        // The next one is looked at as soon as it is there.
        self.pieces.iter().for_each(|piece| piece.brightness.borrow_mut().look.at = None);
        self.colours.borrow_mut().at = None;
    }

    pub fn page_has_left(&self) {
        if self.leaving.borrow_mut().take().is_some() {
            // What was seen on the way was still the old page in part, and a home screen does not change again.
            self.pieces.iter().for_each(Piece::page_changed);
            self.frames.set(self.frames.get() + 1);
        }
    }

    /// Is the graphics card a real one? Drawing with the processor is slow enough without a lens.
    pub fn best_detail(&self) -> Detail {
        if self.painter.borrow().as_ref().is_some_and(|p| p.is_hardware) { Detail::Full } else { Detail::Simple }
    }

    /// The picture for `scene`, unless it is the one from last time.
    pub fn draw(&self, part: Part, scene: &Scene) -> Option<Picture> {
        let piece = &self.pieces[part as usize];
        let serial = piece.serial.get();
        // Behind a veil the page makes no difference.
        let veiled = scene.veil >= 1.0;
        let measure = !veiled && {
            let brightness = piece.brightness.borrow();
            // What is behind the glass changes while pages turn, even if the pages do not.
            brightness.is_due(serial) || scene.turn.is_some() && brightness.look.is_old()
        };
        let (page_is_new, scene_is_new) = match &*piece.drawn.borrow() {
            Some((old, drawn)) => (*old != serial, drawn != scene),
            None => (true, true),
        };
        if !scene_is_new && !measure && (veiled || !page_is_new || piece.rest(scene).is_some()) {
            return None;
        }
        let stage = Stage::around(scene)?;
        let pages = self.pages.borrow();
        let mut shown: Vec<Page> = pages.iter().flatten().cloned().collect();
        if let (Some(turn), Some(old), Some(new)) = (scene.turn, self.leaving.borrow().clone(), pages[0].clone()) {
            shown = turned(turn, old, new, stage);
        }
        let shown: Vec<&Page> = shown.iter().collect();
        let textures = shown.iter().all(|p| p.is_texture());
        let mut painter = self.painter.borrow_mut();
        let (image, seen) = match painter.as_mut().filter(|_| textures) {
            Some(painter) => painter.draw(part, scene, stage, &shown, measure)?,
            None => cpu::draw(scene, stage, &shown),
        };
        // Without OpenGL it is known anyway.
        if measure || seen.is_some() {
            piece.brightness.borrow_mut().note(seen, serial);
        }
        *piece.drawn.borrow_mut() = Some((serial, scene.clone()));
        piece.drawn_at.set(Some(Instant::now()));
        piece.stage.set(Some(stage));
        Some(Picture { image, x: stage.x, y: stage.y })
    }

    /// Something of the page was left for later: how much later?
    pub fn unfinished(&self, part: Part, scene: &Scene) -> Option<Duration> {
        let piece = &self.pieces[part as usize];
        let serial = piece.serial.get();
        Stage::around(scene).filter(|_| scene.veil < 1.0)?;
        if piece.drawn.borrow().as_ref().is_some_and(|(drawn, _)| *drawn != serial) {
            return Some(piece.rest(scene).unwrap_or_default());
        }
        piece.brightness.borrow().look.due_in(serial)
    }

    /// Should the glass be dark, with bright text on it?
    pub fn wants_dark(&self, part: Part) -> Option<bool> {
        self.pieces[part as usize].brightness.borrow().dark
    }

    /// How much plate the text on the glass needs over what was seen last.
    pub fn wants_hold(&self, part: Part, scene: &Scene) -> f32 {
        let brightness = self.pieces[part as usize].brightness.borrow();
        match (&brightness.seen, brightness.dark) {
            (Some(seen), Some(dark)) => scene.needed_hold(seen, dark),
            _ => 0.0,
        }
    }

    /// The colours of the page in the first pane, as it was a moment ago at most. `None` until there is one.
    pub fn palette(&self) -> Option<Palette> {
        let page = self.pages.borrow()[0].clone();
        let due = self.colours_due() == Some(Duration::ZERO);
        let mut colours = self.colours.borrow_mut();
        match page {
            None => colours.palette = None,
            Some(page) if due => {
                let seen = match page.frame {
                    Frame::Pixels(_) => cpu::palette(&page),
                    Frame::Texture { .. } => self.painter.borrow_mut().as_mut().and_then(|p| p.palette(&page)),
                };
                *colours = Colours { palette: seen.or(colours.palette), seen: self.changes(), at: Some(Instant::now()) };
            }
            Some(_) => {}
        }
        colours.palette
    }

    /// How often the page has changed near its upper edge, and at all.
    fn changes(&self) -> (u64, u64) {
        (self.pieces[Part::Island as usize].serial.get(), self.frames.get())
    }

    /// How long until the colours are looked at again, if there is something new to see.
    pub fn colours_due(&self) -> Option<Duration> {
        self.pages.borrow()[0].as_ref()?;
        self.colours.borrow().due_in(self.changes())
    }
}

const SIMPLE_EVERY: Duration = Duration::from_millis(66);

/// How bright the page behind the glass is. Reading it back makes the processor wait for the graphics
/// card, so that happens a few times a second at most.
#[derive(Default)]
struct Brightness {
    dark: Option<bool>,
    seen: Option<Seen>,
    look: Look,
}

/// The last time something was read back.
#[derive(Default)]
struct Look {
    serial: Option<u64>,
    at: Option<Instant>,
}

#[derive(Default)]
struct Colours {
    palette: Option<Palette>,
    /// What [`Glass::changes`] was.
    seen: (u64, u64),
    at: Option<Instant>,
}

impl Colours {
    /// What is new far from the upper edge matters less, and is a video as often as not.
    fn due_in(&self, changes: (u64, u64)) -> Option<Duration> {
        let Some(at) = self.at else { return Some(Duration::ZERO) };
        let every = if changes.0 != self.seen.0 { LOOK_EVERY } else { 4 * LOOK_EVERY };
        (changes != self.seen).then(|| every.saturating_sub(at.elapsed()))
    }
}

const LOOK_EVERY: Duration = Duration::from_millis(250);

impl Look {
    /// How long until the newest frame may be looked at; `None` if it was.
    fn due_in(&self, serial: u64) -> Option<Duration> {
        (self.serial != Some(serial)).then(|| self.at.map_or(Duration::ZERO, |at| LOOK_EVERY.saturating_sub(at.elapsed())))
    }

    fn is_old(&self) -> bool {
        self.at.is_none_or(|at| at.elapsed() >= LOOK_EVERY)
    }

    fn done(&mut self, serial: u64) {
        *self = Self { serial: Some(serial), at: Some(Instant::now()) };
    }
}

impl Brightness {
    fn is_due(&self, serial: u64) -> bool {
        self.look.due_in(serial) == Some(Duration::ZERO)
    }

    /// `None`: there was nothing to look at.
    fn note(&mut self, seen: Option<Seen>, serial: u64) {
        self.look.done(serial);
        let Some(seen) = seen else { return };
        self.seen = Some(seen);
        let brightness = seen.average;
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
        Scene { shapes: [none, pill, none, none], scale: 1.0, dark: 1.0, surface: [0.1; 3], veil: 0.0, turn: None, detail: Detail::Simple, tint: [0.0; 3], tinted: 0.0, hold: 0.0, thick: 0.0 }
    }

    fn grey(v: f32) -> Option<Seen> {
        Seen::of(std::iter::once([v; 3]))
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
        let page = |width| Page::new(Frame::Pixels(slint::SharedPixelBuffer::new(width, 1)), 0.0, 40.0);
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
    fn the_glass_looks_again_when_the_old_page_is_gone() {
        let page = |v: u8| Frame::Pixels(slint::SharedPixelBuffer::clone_from_slice(&[v, v, v, 255].repeat(500 * 300), 500, 300));
        let (glass, still) = (Glass::default(), scene());
        glass.set_page(0, Some((page(255), 0.0, 0.0)), None);
        assert!(glass.draw(Part::Bar, &still).is_some());
        assert_eq!(glass.wants_dark(Part::Bar), Some(false));
        // On the way to a home screen that is dark, and stays as it is.
        glass.page_leaves();
        glass.set_wallpaper(0, page(0), 0.0, 0.0);
        glass.wall_is_at([0.0, 0.0, 500.0, 300.0]);
        glass.draw(Part::Bar, &Scene { turn: Some([[0.0, 0.0], [0.0, 300.0]]), ..scene() });
        std::thread::sleep(LOOK_EVERY);
        glass.page_has_left();
        assert!(glass.unfinished(Part::Bar, &still).is_some());
        glass.draw(Part::Bar, &still);
        assert_eq!((glass.wants_dark(Part::Bar), glass.unfinished(Part::Bar, &still)), (Some(true), None));
    }

    #[test]
    fn brightness_near_the_limit_does_not_flicker() {
        let mut b = Brightness::default();
        b.note(grey(0.9), 1);
        assert_eq!(b.dark, Some(false));
        b.note(grey(0.45), 2);
        assert_eq!(b.dark, Some(false));
        b.note(grey(0.35), 3);
        assert_eq!(b.dark, Some(true));
        b.note(grey(0.55), 4);
        assert_eq!(b.dark, Some(true));
        assert!(!b.is_due(4) && !b.is_due(5), "just looked");
        b.look.at = Instant::now().checked_sub(LOOK_EVERY);
        assert!(!b.is_due(4) && b.is_due(5));
    }

    #[test]
    fn the_same_scene_over_the_same_page_is_not_drawn_twice() {
        let glass = Glass::default();
        assert!(glass.draw(Part::Bar, &scene()).is_some());
        assert!(glass.draw(Part::Bar, &scene()).is_none());
        let page = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(640, 480);
        glass.set_page(0, Some((Frame::Pixels(page), 0.0, 0.0)), None);
        // Simple glass takes its time, but does not forget.
        assert!(glass.draw(Part::Bar, &scene()).is_none());
        std::thread::sleep(glass.unfinished(Part::Bar, &scene()).unwrap());
        assert!(glass.draw(Part::Bar, &scene()).is_some());
        assert!(glass.draw(Part::Bar, &scene()).is_none());
        assert!(glass.draw(Part::Bar, &Scene { dark: 0.5, ..scene() }).is_some());
        assert_eq!(glass.unfinished(Part::Bar, &Scene { dark: 0.5, ..scene() }), None);
        // Behind a veil it may change as it likes.
        let veiled = Scene { veil: 1.0, ..scene() };
        assert!(glass.draw(Part::Bar, &veiled).is_some());
        glass.set_page(0, None, None);
        assert!(glass.draw(Part::Bar, &veiled).is_none() && glass.unfinished(Part::Bar, &veiled).is_none());
        assert!(glass.draw(Part::Bar, &scene()).is_some());
    }

    #[test]
    fn what_changes_elsewhere_on_the_page_is_no_reason_to_draw() {
        let glass = Glass::default();
        let frame = || Some((Frame::Pixels(slint::SharedPixelBuffer::new(640, 480)), 0.0, 0.0));
        glass.set_page(0, frame(), None);
        assert!(glass.draw(Part::Bar, &scene()).is_some());
        let before = glass.pieces[0].serial.get();
        glass.set_page(0, frame(), Some([0.0, 0.0, 640.0, 100.0]));
        assert_eq!(glass.pieces[0].serial.get(), before, "a video at the top");
        glass.set_page(0, frame(), Some([500.0, 230.0, 10.0, 10.0]));
        assert_eq!(glass.pieces[0].serial.get(), before + 1, "close enough to show through");
        glass.set_page(0, Some((Frame::Pixels(slint::SharedPixelBuffer::new(640, 400)), 0.0, 0.0)), Some([0.0, 0.0, 640.0, 10.0]));
        assert_eq!(glass.pieces[0].serial.get(), before + 2, "another size");
        assert_eq!(glass.frames.get(), 4, "but the colours may be different every time");
    }

    #[test]
    fn the_glass_gets_thicker_until_its_text_can_be_read() {
        // Red, green, blue, white and black behind it, tinted with any of them.
        let colours = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0; 3], [0.0; 3], [1.0, 1.0, 0.0]];
        for tint in colours {
            for behind in colours {
                for dark in [true, false] {
                    let scene = Scene { tint, tinted: 0.24, dark: f32::from(u8::from(dark)), ..scene() };
                    // The page is half this colour and half the one the glass is made for.
                    let seen = Seen::of([behind, if dark { [0.0; 3] } else { [1.0; 3] }].into_iter()).unwrap();
                    let hold = scene.needed_hold(&seen, dark);
                    let ink = if dark { 1.0 } else { INK_ON_BRIGHT };
                    let found = contrast(relative_luminance(scene.body(behind, hold)), ink);
                    assert!(found >= 4.5, "{behind:?} tinted {tint:?} dark={dark} hold={hold}: {found}");
                }
            }
        }
        // Where it is readable anyway the glass stays as clear as it is.
        assert_eq!(scene().needed_hold(&grey(0.2).unwrap(), true), 0.0);
    }

    #[test]
    fn the_window_takes_its_colours_from_the_page() {
        let white = [255, 255, 255, 255];
        let mut page = vec![white; 100];
        assert_eq!(Palette::of(&[white; 4], &page), Palette { edge: [1.0; 3], tint: [1.0; 3] });
        // A little red on white is what one remembers of the page.
        page[..5].fill([230, 20, 20, 255]);
        let palette = Palette::of(&[[0, 0, 255, 255]; 4], &page);
        assert_eq!(palette.edge, [0.0, 0.0, 1.0]);
        assert!(palette.tint[0] > 0.85 && palette.tint[1] < 0.25, "{palette:?}");
        assert_eq!(Palette::of(&[], &[]).edge, [0.5; 3]);
    }

    #[test]
    fn pages_that_glide_take_the_glass_with_them() {
        let glass = Glass::default();
        glass.panes_are_at(0.0, 40.0);
        glass.set_page(0, Some((Frame::Pixels(slint::SharedPixelBuffer::new(640, 480)), 0.0, 40.0)), None);
        let before = glass.pieces[0].serial.get();
        glass.panes_are_at(0.0, 40.0);
        assert_eq!(glass.pieces[0].serial.get(), before);
        glass.panes_are_at(0.0, 12.0);
        assert_eq!((glass.pages.borrow()[0].as_ref().unwrap().y, glass.pieces[0].serial.get()), (12.0, before + 1));
    }

    #[test]
    fn the_colours_are_looked_at_when_there_is_something_new() {
        let ago = |quarters: u32| Instant::now().checked_sub(LOOK_EVERY * quarters);
        let mut colours = Colours::default();
        assert_eq!(colours.due_in((0, 0)), Some(Duration::ZERO), "never looked");
        colours.at = ago(1);
        assert_eq!(colours.due_in((0, 0)), None);
        assert_eq!(colours.due_in((1, 1)), Some(Duration::ZERO), "near the edge");
        assert!(colours.due_in((0, 1)).unwrap() > 2 * LOOK_EVERY, "far from it");
        colours.at = ago(4);
        assert_eq!(colours.due_in((0, 1)), Some(Duration::ZERO));
    }
}
