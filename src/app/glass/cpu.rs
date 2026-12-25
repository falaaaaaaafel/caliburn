//! Glass drawn by the processor: blur, tint, rim and shadow, like `glass.frag` without the lens.
//!
//! The page behind is first shrunk to an eighth, which is most of the blur and leaves very little to do.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::{Page, Palette, Scene, Seen, Shape, Stage, mix};
use crate::cef_engine::surface::Frame;

const SHRINK: i32 = 8;

/// The page behind the stage, an eighth of its size and a bit larger on every side.
struct Backdrop {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 3]>,
}

impl Backdrop {
    fn of(stage: Stage, pages: &[&Page], empty: [f32; 3]) -> Self {
        let (width, height) = ((stage.width / SHRINK + 3) as usize, (stage.height / SHRINK + 3) as usize);
        let mut pixels = Vec::with_capacity(width * height);
        for row in 0..height as i32 {
            for column in 0..width as i32 {
                // One cell more on the left and at the top.
                let (x, y) = (stage.x + (column - 1) * SHRINK, stage.y + (row - 1) * SHRINK);
                // The pane further right counts from where it starts.
                let page = pages.iter().rev().find(|p| p.left <= (x + SHRINK / 2) as f32).or(pages.first());
                pixels.push(page.and_then(|p| average(p, x, y)).unwrap_or(empty));
            }
        }
        let mut backdrop = Self { width, height, pixels };
        backdrop.blur();
        backdrop.blur();
        backdrop
    }

    /// Each cell becomes the average of itself and its neighbours.
    fn blur(&mut self) {
        for (step, count, lines) in [(1, self.width, self.height), (self.width, self.height, self.width)] {
            let next_line = if step == 1 { self.width } else { 1 };
            let mut line = vec![[0.0; 3]; count];
            for start in (0..lines).map(|l| l * next_line) {
                for (i, cell) in line.iter_mut().enumerate() {
                    *cell = self.pixels[start + i * step];
                }
                for i in 0..count {
                    let (a, b, c) = (line[i.saturating_sub(1)], line[i], line[(i + 1).min(count - 1)]);
                    self.pixels[start + i * step] = std::array::from_fn(|k| (a[k] + 2.0 * b[k] + c[k]) / 4.0);
                }
            }
        }
    }

    /// The colour behind a pixel of the stage.
    fn at(&self, x: i32, y: i32) -> [f32; 3] {
        let place = |v: i32| (v as f32 + 0.5) / SHRINK as f32 + 0.5;
        let (x, y) = (place(x), place(y));
        let (column, row) = (x as usize, y as usize);
        let (fx, fy) = (x - column as f32, y - row as f32);
        let cell = |c: usize, r: usize| self.pixels[r.min(self.height - 1) * self.width + c.min(self.width - 1)];
        let (a, b, c, d) = (cell(column, row), cell(column + 1, row), cell(column, row + 1), cell(column + 1, row + 1));
        std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
    }
}

/// The average colour of the cell at (x, y) of the window. Beyond its edges a page goes on as it ends.
fn average(page: &Page, x: i32, y: i32) -> Option<[f32; 3]> {
    let Frame::Pixels(buffer) = &page.frame else { return None };
    let (width, height) = (buffer.width() as i32, buffer.height() as i32);
    if width == 0 || height == 0 {
        return None;
    }
    let pixels = buffer.as_slice();
    if page.wallpaper {
        // A cell is about one of its pixels.
        let at = |v: i32, start: f32, shown: f32, pixels: i32| ((v as f32 + SHRINK as f32 / 2.0 - start) / shown.max(1.0) * pixels as f32) as i32;
        let (column, row) = (at(x, page.x, page.width, width), at(y, page.y, page.height, height));
        let pixel = pixels[(row.clamp(0, height - 1) * width + column.clamp(0, width - 1)) as usize];
        return Some([pixel.r, pixel.g, pixel.b].map(|v| f32::from(v) / 255.0));
    }
    let (x, y) = (x - page.x.round() as i32, y - page.y.round() as i32);
    let mut sum = [0u32; 3];
    // Every second pixel of every second row will do.
    for row in (0..SHRINK).step_by(2) {
        let line = ((y + row).clamp(0, height - 1) * width) as usize;
        for column in (0..SHRINK).step_by(2) {
            let pixel = pixels[line + (x + column).clamp(0, width - 1) as usize];
            sum[0] += u32::from(pixel.r);
            sum[1] += u32::from(pixel.g);
            sum[2] += u32::from(pixel.b);
        }
    }
    let count = (SHRINK / 2 * SHRINK / 2 * 255) as f32;
    Some(sum.map(|s| s as f32 / count))
}

/// Distance to the edge of the shapes; negative inside.
struct Field {
    shapes: [Shape; 4],
    merge: f32,
}

impl Field {
    fn one(shape: &Shape, x: f32, y: f32) -> f32 {
        if !shape.is_there() {
            return 1e5;
        }
        let radius = shape.radius.min(shape.width / 2.0).min(shape.height / 2.0);
        let qx = (x - shape.x - shape.width / 2.0).abs() - shape.width / 2.0 + radius;
        let qy = (y - shape.y - shape.height / 2.0).abs() - shape.height / 2.0 + radius;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
    }

    fn melt(&self, a: f32, b: f32) -> f32 {
        let h = (self.merge - (a - b).abs()).max(0.0) / self.merge;
        a.min(b) - h * h * self.merge * 0.25
    }

    fn bar(&self, x: f32, y: f32) -> f32 {
        self.shapes[..3].iter().fold(1e5, |d, shape| self.melt(d, Self::one(shape, x, y)))
    }

    /// Distance to anything, and to the bar less that to the sheet.
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        let (bar, sheet) = (self.bar(x, y), Self::one(&self.shapes[3], x, y));
        (self.melt(bar, sheet), bar - sheet)
    }
}

/// The colours of a page, from a few hundred of its pixels.
pub fn palette(page: &Page) -> Option<Palette> {
    let Frame::Pixels(buffer) = &page.frame else { return None };
    let (width, height) = (buffer.width() as usize, buffer.height() as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let pixels = buffer.as_slice();
    let grid = |rows: usize, below: usize| -> Vec<[u8; 4]> {
        let cells = (0..rows).flat_map(|row| (0..32).map(move |column| (row, column)));
        cells.map(|(row, column)| pixels[(row * below / rows) * width + column * width / 32]).map(|p| [p.r, p.g, p.b, p.a]).collect()
    };
    Some(Palette::of(&grid(4, height.min(6)), &grid(24, height)))
}

pub fn draw(scene: &Scene, stage: Stage, pages: &[&Page]) -> (Image, Option<Seen>) {
    let backdrop = Backdrop::of(stage, pages, scene.surface);
    let scale = scene.scale;
    let shapes = scene.shapes.map(|s| Shape { x: s.x - stage.x as f32, y: s.y - stage.y as f32, ..s });
    let has_sheet = shapes[3].is_there();
    let field = Field { shapes, merge: super::gpu::MERGE * scale };
    let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(stage.width as u32, stage.height as u32);
    let mut seen = Vec::new();
    for (index, pixel) in picture.make_mut_slice().iter_mut().enumerate() {
        let (column, row) = (index as i32 % stage.width, index as i32 / stage.width);
        let (x, y) = (column as f32 + 0.5, row as f32 + 0.5);
        let (d, towards_sheet) = field.at(x, y);
        if d > 30.0 * scale {
            continue;
        }
        let cover = (0.5 - d).clamp(0.0, 1.0);
        let shade = if cover < 1.0 {
            let under = (field.at(x, y - 4.0 * scale).0.max(0.0) / (24.0 * scale)).min(1.0);
            0.22 * (1.0 - under) * (1.0 - under)
        } else {
            0.0
        };
        if cover == 0.0 {
            pixel.a = (shade * 255.0) as u8;
            continue;
        }
        let page = backdrop.at(column, row);
        let behind = [0, 1, 2].map(|k| page[k] + (scene.surface[k] - page[k]) * scene.veil);
        if column % SHRINK == 0 && row % SHRINK == 0 {
            seen.push(behind);
        }
        let depth = (-d / (15.0 * scale)).clamp(0.0, 1.0);
        let edge = smooth(-1.9 * scale, -0.5 * scale, d);
        let glint = if edge > 0.0 {
            let (nx, ny) = (field.at(x + 1.0, y).0 - field.at(x - 1.0, y).0, field.at(x, y + 1.0).0 - field.at(x, y - 1.0).0);
            let facing = (nx * -0.5 + ny * -0.866) / nx.hypot(ny).max(0.001);
            facing.abs().powi(3) * if facing > 0.0 { 1.0 } else { 0.5 }
        } else {
            0.0
        };
        let shine = edge * (0.07 + 0.50 * glint) * (1.0 - 0.38 * scene.dark) + (1.0 - depth).powi(3) * 0.05;
        let thick = 0.80 * scene.thick.max(if has_sheet { smooth(0.0, 10.0 * scale, towards_sheet) } else { 0.0 });
        let body = scene.body(behind, scene.hold);
        let channel = |k: usize| {
            let body = mix(body[k], scene.surface[k], thick) + shine;
            // `Rgba8Pixel` is not premultiplied, so the shadow under the soft edge is left out of the colour.
            (body.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        };
        *pixel = Rgba8Pixel { r: channel(0), g: channel(1), b: channel(2), a: ((cover + shade * (1.0 - cover)) * 255.0 + 0.5) as u8 };
    }
    (Image::from_rgba8(picture), if pages.is_empty() { None } else { Seen::of(seen.into_iter()) })
}

fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::super::luminance;
    use super::super::tests::scene;
    use super::*;

    fn page(color: Rgba8Pixel) -> Page {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(640, 480);
        buffer.make_mut_slice().fill(color);
        Page::new(Frame::Pixels(buffer), 0.0, 0.0)
    }

    fn pixel(picture: &Image, stage: Stage, x: i32, y: i32) -> Rgba8Pixel {
        let buffer = picture.to_rgba8().unwrap();
        buffer.as_slice()[((y - stage.y) * stage.width + x - stage.x) as usize]
    }

    fn brightness(color: Rgba8Pixel) -> f32 {
        let linear = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        luminance(linear(color.r), linear(color.g), linear(color.b))
    }

    /// As WCAG counts it; it asks for 4.5.
    fn contrast(ground: Rgba8Pixel, text: f32) -> f32 {
        let ground = brightness(ground);
        (ground.max(text) + 0.05) / (ground.min(text) + 0.05)
    }

    #[test]
    fn text_can_be_read_on_every_page() {
        // As far as the page can get before the glass changes sides.
        for (dark, text, greys) in [(1.0, 1.0, [0u8, 60, 153]), (0.0, 0.0, [255, 160, 102])] {
            for grey in greys {
                let scene = Scene { dark, ..scene() };
                let stage = Stage::around(&scene).unwrap();
                let page = page(Rgba8Pixel { r: grey, g: grey, b: grey, a: 255 });
                let (picture, seen) = draw(&scene, stage, &[&page]);
                let middle = pixel(&picture, stage, 250, 224);
                assert_eq!(middle.a, 255);
                assert!(contrast(middle, text) >= 4.5, "{grey} dark={dark}: {middle:?} {}", contrast(middle, text));
                assert!((seen.unwrap().average - f32::from(grey) / 255.0).abs() < 0.02);
            }
        }
    }

    #[test]
    fn a_sheet_keeps_the_theme_readable() {
        // Surface, text and quieter text of the two themes, each over the page that suits it least.
        for (dark, grey, surface, texts) in [
            (0.0, 255, [0x21, 0x1f, 0x26], [[0xe6, 0xe0, 0xe9], [0xca, 0xc4, 0xd0]]),
            (1.0, 0, [0xf3, 0xed, 0xf7], [[0x1d, 0x1b, 0x20], [0x49, 0x45, 0x4f]]),
        ] {
            let mut scene = Scene { dark, surface: surface.map(|v: u8| f32::from(v) / 255.0), ..scene() };
            scene.shapes[3] = Shape { x: 100.0, y: 20.0, width: 300.0, height: 160.0, radius: 24.0 };
            let stage = Stage::around(&scene).unwrap();
            let (picture, _) = draw(&scene, stage, &[&page(Rgba8Pixel { r: grey, g: grey, b: grey, a: 255 })]);
            let ground = pixel(&picture, stage, 250, 100);
            for [r, g, b] in texts {
                let found = contrast(ground, brightness(Rgba8Pixel { r, g, b, a: 255 }));
                assert!(found >= 4.5, "{ground:?} under {r:02x}{g:02x}{b:02x}: {found}");
            }
        }
    }

    #[test]
    fn only_the_shape_is_covered() {
        let scene = scene();
        let stage = Stage::around(&scene).unwrap();
        let (picture, _) = draw(&scene, stage, &[&page(Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 })]);
        assert_eq!(pixel(&picture, stage, 72, 172).a, 0, "the corner of the stage");
        let shadow = pixel(&picture, stage, 250, 256);
        assert!(shadow.a > 10 && shadow.a < 80 && shadow.r == 0, "below the pill: {shadow:?}");
        assert!(pixel(&picture, stage, 101, 201).a < 60, "outside the round corner");
    }

    #[test]
    fn shapes_that_come_close_become_one() {
        let gap = |distance: f32| {
            let mut scene = scene();
            scene.shapes[2] = Shape { x: 400.0 + distance, ..scene.shapes[1] };
            let stage = Stage::around(&scene).unwrap();
            let (picture, _) = draw(&scene, stage, &[]);
            pixel(&picture, stage, (400.0 + distance / 2.0) as i32, 224).a
        };
        assert!(gap(12.0) < 120, "apart: {}", gap(12.0));
        assert_eq!(gap(4.0), 255, "together");
    }
}
