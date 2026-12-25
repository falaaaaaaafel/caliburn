//! The icons on the home screen: a rounded tile with the site's own icon.
//!
//! Icons come in all shapes. One that fills its square is cut to the tile's shape, any other lies on
//! a plate that suits it, so that a row of them looks like one family.

use std::path::Path;

use image::RgbaImage;
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::system::{favicons, pictures};

type Picture = SharedPixelBuffer<Rgba8Pixel>;

/// Twice as many pixels as the tile has at the usual size, with room around it for the shadow.
const SIDE: u32 = 160;
/// How much of that the tile itself is. `HomeIcon` in `ui/home.slint` counts on it.
pub const PART: f32 = 0.8;

/// How far a point is outside of the tile (or, below zero, inside), in pixels of the picture. The
/// corners are those of the home screens people know: a little squarer than a circle.
fn outside(x: f32, y: f32, half: f32) -> f32 {
    let corner = half * 0.56;
    let (dx, dy) = (x.abs() - (half - corner), y.abs() - (half - corner));
    if dx > 0.0 && dy > 0.0 { (dx.powf(2.5) + dy.powf(2.5)).powf(0.4) - corner } else { dx.max(dy) - corner }
}

pub fn stored(dir: &Path, host: &str) -> Option<RgbaImage> {
    pictures::decode(&favicons::cached_bytes(dir, host)?)
}

/// Does it reach into its corners' surroundings, so that it can be the whole tile?
fn fills_its_square(icon: &RgbaImage) -> bool {
    let (width, height) = icon.dimensions();
    if width.min(height) < 57 || width.abs_diff(height) * 20 > width {
        return false;
    }
    // The middles of the edges, and near the corners. Round and cut icons are see-through there.
    let near = |part: f32, side: u32| ((side - 1) as f32 * part) as u32;
    [(0.5, 0.01), (0.5, 0.99), (0.01, 0.5), (0.99, 0.5), (0.07, 0.07), (0.93, 0.07), (0.07, 0.93), (0.93, 0.93)]
        .iter()
        .all(|(x, y)| icon.get_pixel(near(*x, width), near(*y, height)).0[3] > 245)
}

/// White, or dark if the icon could not be seen on white.
fn plate_for(icon: &RgbaImage) -> [f32; 3] {
    let (mut light, mut weight) = (0.0f64, 0.0f64);
    for pixel in icon.pixels() {
        let [r, g, b, a] = pixel.0.map(f64::from);
        light += (0.2126 * r + 0.7152 * g + 0.0722 * b) * a;
        weight += a;
    }
    if weight > 0.0 && light / weight > 226.0 { [44.0, 44.0, 50.0] } else { [255.0; 3] }
}

/// The average colour around the edge of an icon that fills its square.
fn rim(icon: &RgbaImage) -> [f32; 3] {
    let (width, height) = icon.dimensions();
    let edge = (0..width).flat_map(|x| [(x, 0), (x, height - 1)]).chain((0..height).flat_map(|y| [(0, y), (width - 1, y)]));
    let (mut sum, mut count) = ([0.0; 3], 0.0);
    for (x, y) in edge {
        (0..3).for_each(|k| sum[k] += f32::from(icon.get_pixel(x, y).0[k]));
        count += 1.0;
    }
    sum.map(|v| v / count)
}

pub struct Tile {
    pub picture: Picture,
    /// What the tile goes on with when it grows.
    pub colour: (u8, u8, u8),
}

/// The tile for an icon, or with `None` an empty one of that colour, for a letter.
pub fn draw(icon: Option<&RgbaImage>, colour: (u8, u8, u8)) -> Tile {
    let half = SIDE as f32 * PART / 2.0;
    let side = (half * 2.0).round() as u32;
    let full = icon.filter(|icon| fills_its_square(icon));
    let plate = match icon {
        Some(icon) => plate_for(icon),
        None => [f32::from(colour.0), f32::from(colour.1), f32::from(colour.2)],
    };
    // A small icon is not blown up into a blur: at most three times.
    let shown = match (full, icon) {
        (Some(icon), _) => Some(image::imageops::resize(icon, side, side, image::imageops::FilterType::CatmullRom)),
        (None, Some(icon)) => {
            let (width, height) = (icon.width().max(1) as f32, icon.height().max(1) as f32);
            let scale = (side as f32 * 0.62 / width.max(height)).min(3.0);
            let (width, height) = ((width * scale).round().max(1.0) as u32, (height * scale).round().max(1.0) as u32);
            Some(image::imageops::resize(icon, width, height, image::imageops::FilterType::CatmullRom))
        }
        _ => None,
    };
    let mut out = Picture::new(SIDE, SIDE);
    let middle = SIDE as f32 / 2.0;
    for (index, pixel) in out.make_mut_slice().iter_mut().enumerate() {
        let (column, row) = (index as u32 % SIDE, index as u32 / SIDE);
        let (x, y) = (column as f32 + 0.5 - middle, row as f32 + 0.5 - middle);
        let inside = (0.5 - outside(x, y, half)).clamp(0.0, 1.0);
        let shade = 0.26 * (1.0 - (outside(x, y - 3.0, half - 1.0) / 13.0).clamp(0.0, 1.0)).powi(2);
        let mut rgb = plate;
        if let Some(icon) = &shown {
            let (left, top) = ((SIDE as i32 - icon.width() as i32) / 2, (SIDE as i32 - icon.height() as i32) / 2);
            let (x, y) = (column as i32 - left, row as i32 - top);
            if x >= 0 && y >= 0 && x < icon.width() as i32 && y < icon.height() as i32 {
                let [r, g, b, a] = icon.get_pixel(x as u32, y as u32).0.map(f32::from);
                let part = a / 255.0;
                rgb = [plate[0] + (r - plate[0]) * part, plate[1] + (g - plate[1]) * part, plate[2] + (b - plate[2]) * part];
            }
        }
        // The tile over its shadow, which is black.
        let alpha = inside + (1.0 - inside) * shade;
        let [r, g, b] = rgb.map(|v| if alpha > 0.0 { (v * inside / alpha).clamp(0.0, 255.0) as u8 } else { 0 });
        *pixel = Rgba8Pixel { r, g, b, a: (alpha * 255.0 + 0.5) as u8 };
    }
    let [r, g, b] = full.map_or(plate, rim).map(|v| (v + 0.5) as u8);
    Tile { picture: out, colour: (r, g, b) }
}

/// What is left of a tile's colour when it fills the window: a hint, so that nothing flashes before the
/// page is there.
pub fn settled(colour: (u8, u8, u8), dark: bool) -> (u8, u8, u8) {
    let (ground, part) = if dark { ([20.0, 20.0, 25.0], 0.2) } else { ([246.0, 246.0, 249.0], 0.14) };
    let [r, g, b] = [(colour.0, ground[0]), (colour.1, ground[1]), (colour.2, ground[2])]
        .map(|(own, ground): (u8, f32)| (ground + (f32::from(own) - ground) * part + 0.5) as u8);
    (r, g, b)
}

/// Colours for sites without an icon, dark enough for a white letter. Always the same for a site.
pub fn colour_of(host: &str) -> (u8, u8, u8) {
    const COLOURS: [(u8, u8, u8); 8] =
        [(0x2f, 0x6f, 0xd6), (0x7a, 0x55, 0xd1), (0xb0, 0x3f, 0x8c), (0xc2, 0x45, 0x3a), (0x9a, 0x62, 0x10), (0x2c, 0x7d, 0x46), (0x0f, 0x79, 0x80), (0x5a, 0x66, 0x7a)];
    let sum = host.bytes().fold(7u32, |sum, b| sum.wrapping_mul(31).wrapping_add(u32::from(b)));
    COLOURS[(sum >> 3) as usize % COLOURS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::glass::{contrast, relative_luminance};

    fn at(tile: &Tile, x: f32, y: f32) -> Rgba8Pixel {
        tile.picture.as_slice()[((y * SIDE as f32) as u32 * SIDE + (x * SIDE as f32) as u32) as usize]
    }

    #[test]
    fn an_icon_that_fills_its_square_becomes_the_tile() {
        let blue = RgbaImage::from_pixel(180, 180, image::Rgba([10, 20, 200, 255]));
        let tile = draw(Some(&blue), (0, 0, 0));
        assert_eq!((at(&tile, 0.5, 0.13).b, at(&tile, 0.5, 0.13).a), (200, 255), "up to its edge");
        assert!(at(&tile, 0.11, 0.11).a < 80, "with round corners");
        assert_eq!(at(&tile, 0.005, 0.005).a, 0);
        assert_eq!(tile.colour, (10, 20, 200), "it goes on with the colour of its edge");
    }

    #[test]
    fn any_other_icon_lies_on_a_plate() {
        let round = |colour: [u8; 3]| {
            RgbaImage::from_fn(64, 64, |x, y| {
                let far = (x as f32 - 31.5).hypot(y as f32 - 31.5);
                image::Rgba([colour[0], colour[1], colour[2], if far < 31.0 { 255 } else { 0 }])
            })
        };
        let red = draw(Some(&round([200, 0, 0])), (0, 0, 0));
        assert_eq!((at(&red, 0.5, 0.5).r, at(&red, 0.5, 0.5).g), (200, 0));
        assert_eq!(at(&red, 0.5, 0.13), Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 });
        assert_eq!(red.colour, (255, 255, 255));
        let white = draw(Some(&round([255; 3])), (0, 0, 0));
        assert!(at(&white, 0.5, 0.13).r < 60, "white cannot be seen on white");
        // Too small to be a whole tile.
        let small = draw(Some(&RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 255]))), (0, 0, 0));
        assert_eq!((at(&small, 0.5, 0.5).r, at(&small, 0.5, 0.25).r), (0, 255));
    }

    #[test]
    fn a_white_letter_can_be_read_on_every_colour() {
        let mut seen = std::collections::HashSet::new();
        for n in 0..200 {
            let (r, g, b) = colour_of(&format!("site{n}.example"));
            seen.insert((r, g, b));
            assert!(contrast(1.0, relative_luminance([r, g, b].map(|v| f32::from(v) / 255.0))) >= 4.5, "{r} {g} {b}");
        }
        assert_eq!(seen.len(), 8);
    }

    #[test]
    fn a_tile_that_fills_the_window_does_not_flash() {
        let light = |(r, g, b): (u8, u8, u8)| relative_luminance([r, g, b].map(|v| f32::from(v) / 255.0));
        for colour in [(255, 255, 255), (0, 0, 0), (0xc2, 0x45, 0x3a)] {
            assert!(light(settled(colour, true)) < 0.06, "{colour:?}");
            assert!(light(settled(colour, false)) > 0.6, "{colour:?}");
        }
    }
}
