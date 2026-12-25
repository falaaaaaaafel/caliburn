//! What is behind the home screen, and the glass of the widgets on it.
//!
//! A widget's glass is the wallpaper itself, blurred and tinted once and then shown again under each
//! widget at the place where it lies. So dragging one costs nothing, and the colours are measured
//! here, once: what is written on the glass always has WCAG's 4.5 : 1.

use std::path::Path;

use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::app::glass::{contrast, relative_luminance};
use crate::config::NewTabTheme;

type Picture = SharedPixelBuffer<Rgba8Pixel>;
type Rgb = [f32; 3];

/// Wide enough: there are no details in it.
const WIDTH: u32 = 480;
/// The height as a part of the width: between the two usual kinds of screens.
const SHAPE: f32 = 0.6;
const GLASS_WIDTH: u32 = 96;
/// Of bright and of dark glass, the same as `ink` and `ink-soft` in `ui/homestate.slint`.
const INKS: [Rgb; 2] = [[0.063, 0.063, 0.078], [1.0, 1.0, 1.0]];
pub const SOFT: f32 = 0.74;
const ENOUGH: f32 = 4.6;
/// The most a picture may have to be shown.
const MOST_PIXELS: u64 = 64_000_000;

#[derive(Clone)]
pub struct Wallpaper {
    pub picture: Picture,
    /// Small enough for the graphics card to have it twice: what is behind the address bar and the tabs.
    pub behind: Picture,
    /// The same as seen through the glass of the widgets.
    pub glass: Picture,
    /// Dark: what is written on it is bright.
    pub dark: bool,
    /// The names of the icons cannot be read on the picture itself.
    pub plates: bool,
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(v: f32) -> f32 {
    if v <= 0.0031308 { v.max(0.0) * 12.92 } else { 1.055 * v.min(1.0).powf(1.0 / 2.4) - 0.055 }
}

/// OKLab, where a mixture of two colours has the brightness one expects.
fn to_lab(rgb: Rgb) -> Rgb {
    let [r, g, b] = rgb.map(to_linear);
    let l = (0.41222147 * r + 0.53633254 * g + 0.051445995 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171884 * g + 0.6299787 * b).cbrt();
    [0.21045426 * l + 0.7936178 * m - 0.004072047 * s, 1.9779985 * l - 2.4285922 * m + 0.4505937 * s, 0.025904037 * l + 0.78277177 * m - 0.80867577 * s]
}

fn from_lab([l, a, b]: Rgb) -> Rgb {
    let x = (l + 0.39633778 * a + 0.21580376 * b).powi(3);
    let y = (l - 0.105561346 * a - 0.06385417 * b).powi(3);
    let z = (l - 0.08948418 * a - 1.2914855 * b).powi(3);
    [4.0767417 * x - 3.3077116 * y + 0.23096994 * z, -1.268438 * x + 2.6097574 * y - 0.34131938 * z, -0.0041960863 * x - 0.7034186 * y + 1.7076147 * z]
        .map(from_linear)
}

/// Lightness, liveliness and hue in degrees, as OKLab.
fn lch(lightness: f32, chroma: f32, hue: f32) -> Rgb {
    [lightness, chroma * hue.to_radians().cos(), chroma * hue.to_radians().sin()]
}

/// A soft light: where it is and how far it reaches, both as a part of the picture, and how strong.
struct Glow {
    x: f32,
    y: f32,
    reach: f32,
    strength: f32,
    colour: Rgb,
}

/// The colours of a theme: from top to bottom, then the lights over that.
fn colours(theme: NewTabTheme, accent: Rgb, dark: bool) -> ([Rgb; 2], Vec<Glow>) {
    let [_, a, b] = to_lab(accent);
    let hue = b.atan2(a).to_degrees();
    // A grey accent gives a grey wallpaper.
    let life = (a.hypot(b) / 0.15).min(1.0);
    let glow = |x: f32, y: f32, reach: f32, strength: f32, colour: Rgb| Glow { x, y, reach, strength, colour };
    match theme {
        NewTabTheme::OledBlack => ([[0.0; 3]; 2], Vec::new()),
        NewTabTheme::Midnight => (
            [lch(0.20, 0.055, 272.0), lch(0.13, 0.035, 265.0)],
            vec![
                glow(0.16, 0.05, 0.50, 0.85, lch(0.37, 0.125, 282.0)),
                glow(0.88, 0.24, 0.42, 0.70, lch(0.34, 0.10, 238.0)),
                glow(0.60, 1.05, 0.46, 0.60, lch(0.29, 0.10, 312.0)),
            ],
        ),
        NewTabTheme::ForestSlate => (
            [lch(0.23, 0.022, 175.0), lch(0.16, 0.016, 200.0)],
            vec![
                glow(0.12, 0.10, 0.48, 0.80, lch(0.37, 0.065, 162.0)),
                glow(0.90, 0.85, 0.50, 0.70, lch(0.31, 0.045, 222.0)),
                glow(0.70, 0.00, 0.36, 0.50, lch(0.34, 0.050, 130.0)),
            ],
        ),
        NewTabTheme::TonalGradient if dark => (
            [lch(0.30, 0.10 * life, hue), lch(0.20, 0.07 * life, hue + 30.0)],
            vec![glow(0.10, 0.00, 0.55, 0.85, lch(0.41, 0.15 * life, hue - 18.0)), glow(0.95, 0.95, 0.55, 0.80, lch(0.36, 0.13 * life, hue + 62.0))],
        ),
        NewTabTheme::TonalGradient => (
            [lch(0.88, 0.07 * life, hue), lch(0.80, 0.09 * life, hue + 30.0)],
            vec![glow(0.10, 0.00, 0.55, 0.85, lch(0.93, 0.05 * life, hue - 18.0)), glow(0.95, 0.95, 0.55, 0.80, lch(0.76, 0.11 * life, hue + 62.0))],
        ),
        // The user's picture could not be read.
        _ if dark => (
            [lch(0.21, 0.035 * life, hue), lch(0.145, 0.024 * life, hue + 12.0)],
            vec![
                glow(0.14, 0.02, 0.50, 0.85, lch(0.36, 0.115 * life, hue + 8.0)),
                glow(0.90, 0.20, 0.42, 0.75, lch(0.33, 0.095 * life, hue - 48.0)),
                glow(0.64, 1.02, 0.46, 0.65, lch(0.30, 0.095 * life, hue + 58.0)),
            ],
        ),
        _ => (
            [lch(0.94, 0.022 * life, hue), lch(0.90, 0.030 * life, hue + 12.0)],
            vec![
                glow(0.14, 0.02, 0.50, 0.85, lch(0.86, 0.075 * life, hue + 8.0)),
                glow(0.90, 0.20, 0.42, 0.75, lch(0.89, 0.060 * life, hue - 48.0)),
                glow(0.64, 1.02, 0.46, 0.70, lch(0.84, 0.080 * life, hue + 58.0)),
            ],
        ),
    }
}

/// Smooth colours have steps in eight bits. A little noise, always the same, hides them.
fn noise(x: u32, y: u32, k: u32) -> f32 {
    let mut n = x.wrapping_mul(0x1657_4b57) ^ y.wrapping_mul(0x27d4_eb2f) ^ k.wrapping_mul(0x9e37_79b9);
    n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
    ((n ^ (n >> 13)) & 0xffff) as f32 / 65536.0
}

impl Wallpaper {
    /// One that Caliburn makes itself. `shape` is the height as a part of the width.
    pub fn made(theme: NewTabTheme, accent: (u8, u8, u8), dark: bool) -> Self {
        Self::of(Self::draw(theme, accent, dark, WIDTH))
    }

    /// The same `width` pixels wide, and [`SHAPE`] times that high.
    pub fn draw(theme: NewTabTheme, accent: (u8, u8, u8), dark: bool, width: u32) -> Picture {
        let accent = [accent.0, accent.1, accent.2].map(|v| f32::from(v) / 255.0);
        let ([top, bottom], glows) = colours(theme, accent, dark);
        let height = (width as f32 * SHAPE).round() as u32;
        let mut picture = Picture::new(width, height);
        for (index, pixel) in picture.make_mut_slice().iter_mut().enumerate() {
            let (column, row) = (index as u32 % width, index as u32 / width);
            let (x, y) = (column as f32 / width as f32, row as f32 / height as f32);
            let mut colour = mix(top, bottom, y * y * (3.0 - 2.0 * y));
            for glow in &glows {
                let far = ((x - glow.x).powi(2) + ((y - glow.y) * 0.72).powi(2)) / (glow.reach * glow.reach);
                colour = mix(colour, glow.colour, glow.strength * (-2.2 * far).exp());
            }
            let rgb = from_lab(colour);
            let value = |k: usize| (rgb[k] * 255.0 + noise(column, row, k as u32)).clamp(0.0, 255.0) as u8;
            // Black is black: such screens are dark then.
            *pixel = if theme == NewTabTheme::OledBlack { Rgba8Pixel { r: 0, g: 0, b: 0, a: 255 } } else { Rgba8Pixel { r: value(0), g: value(1), b: value(2), a: 255 } };
        }
        picture
    }

    /// The user's picture, not larger than `widest` and darkened by `dim`.
    pub fn from_file(path: &Path, dim: f32, widest: u32) -> anyhow::Result<Self> {
        let reader = image::ImageReader::open(path)?.with_guessed_format()?;
        let (width, height) = reader.into_dimensions()?;
        anyhow::ensure!(u64::from(width) * u64::from(height) <= MOST_PIXELS, "the picture has too many pixels");
        let picture = image::ImageReader::open(path)?.with_guessed_format()?.decode()?;
        let rgba = if picture.width() > widest || picture.height() > widest {
            picture.resize(widest, widest, image::imageops::FilterType::Triangle).into_rgba8()
        } else {
            picture.into_rgba8()
        };
        let (width, height) = rgba.dimensions();
        let mut out = Picture::new(width, height);
        let keep = 1.0 - dim.clamp(0.0, 1.0);
        for (pixel, from) in out.make_mut_slice().iter_mut().zip(rgba.pixels()) {
            // Where it is transparent, black is behind it.
            let part = keep * f32::from(from.0[3]) / 255.0;
            let [r, g, b] = [from.0[0], from.0[1], from.0[2]].map(|v| (f32::from(v) * part) as u8);
            *pixel = Rgba8Pixel { r, g, b, a: 255 };
        }
        Ok(Self::of(out))
    }

    fn of(picture: Picture) -> Self {
        let (small, width) = shrink(&picture);
        let light = small.iter().map(|c| relative_luminance(*c)).sum::<f32>() / small.len().max(1) as f32;
        let dark = light < 0.18;
        let ink = INKS[usize::from(dark)];
        let plates = small.iter().any(|colour| contrast(relative_luminance(*colour), relative_luminance(ink)) < 4.5);
        let soft = blur(small, width);
        // As much plate as the text needs at the worst spot.
        let hold = (0..=20).map(|step| step as f32 / 20.0).find(|hold| soft.iter().all(|c| is_readable(body(*c, dark, *hold), ink))).unwrap_or(1.0);
        let mut glass = Picture::new(width as u32, (soft.len() / width) as u32);
        for (pixel, colour) in glass.make_mut_slice().iter_mut().zip(&soft) {
            let [r, g, b] = body(*colour, dark, hold).map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            *pixel = Rgba8Pixel { r, g, b, a: 255 };
        }
        let behind = if picture.width().max(picture.height()) <= WIDTH { picture.clone() } else { smaller(&picture) };
        Self { picture, behind, glass, dark, plates }
    }
}

/// At most [`WIDTH`] on either side.
fn smaller(picture: &Picture) -> Picture {
    let (width, height) = (picture.width(), picture.height());
    let step = f64::from(width.max(height)) / f64::from(WIDTH);
    let size = |side: u32| ((f64::from(side) / step).round() as u32).max(1);
    let mut out = Picture::new(size(width), size(height));
    let (columns, pixels) = (out.width() as usize, picture.as_slice());
    for (index, pixel) in out.make_mut_slice().iter_mut().enumerate() {
        // The glass blurs it anyway: one of the many will do.
        let at = |v: usize, most: u32| (((v as f64 + 0.5) * step) as u32).min(most - 1) as usize;
        *pixel = pixels[at(index / columns, height) * width as usize + at(index % columns, width)];
    }
    out
}

fn is_readable(on: Rgb, ink: Rgb) -> bool {
    let ground = relative_luminance(on);
    [ink, mix(on, ink, SOFT)].iter().all(|text| contrast(ground, relative_luminance(*text)) >= ENOUGH)
}

/// The colour that comes through the glass. Close to what `glass::Scene::body` does for the bar.
fn body(behind: Rgb, dark: bool, hold: f32) -> Rgb {
    let grey = behind[0] * 0.2126 + behind[1] * 0.7152 + behind[2] * 0.0722;
    let plate = if dark { [0.085, 0.085, 0.10] } else { [0.965; 3] };
    std::array::from_fn(|k| {
        let lively = grey + (behind[k] - grey) * 1.45;
        let through = if dark { lively * 0.62 + 0.075 } else { lively * 0.40 + 0.58 };
        through + (plate[k] - through) * hold
    })
}

/// The picture, very small, and its width.
fn shrink(picture: &Picture) -> (Vec<Rgb>, usize) {
    let (from_width, from_height) = (picture.width().max(1), picture.height().max(1));
    let width = GLASS_WIDTH.min(from_width);
    let height = (from_height * width / from_width).max(1);
    let pixels = picture.as_slice();
    let mut out = Vec::with_capacity((width * height) as usize);
    for row in 0..height {
        for column in 0..width {
            let (x0, x1) = (column * from_width / width, ((column + 1) * from_width / width).max(column * from_width / width + 1));
            let (y0, y1) = (row * from_height / height, ((row + 1) * from_height / height).max(row * from_height / height + 1));
            let (mut sum, mut count) = ([0u32; 3], 0u32);
            // Every third pixel will do in a large picture.
            for y in (y0..y1).step_by(if y1 - y0 > 6 { 3 } else { 1 }) {
                for x in (x0..x1).step_by(if x1 - x0 > 6 { 3 } else { 1 }) {
                    let pixel = pixels[(y * from_width + x) as usize];
                    sum = [sum[0] + u32::from(pixel.r), sum[1] + u32::from(pixel.g), sum[2] + u32::from(pixel.b)];
                    count += 1;
                }
            }
            out.push(sum.map(|v| v as f32 / (count.max(1) * 255) as f32));
        }
    }
    (out, width as usize)
}

/// Three soft passes in each direction.
fn blur(mut picture: Vec<Rgb>, width: usize) -> Vec<Rgb> {
    let height = picture.len() / width;
    for _ in 0..3 {
        for (step, lines, length) in [(1, height, width), (width, width, height)] {
            let mut line = vec![[0.0; 3]; length];
            for start in 0..lines {
                let at = |i: usize| if step == 1 { start * width + i } else { start + i * width };
                for (i, out) in line.iter_mut().enumerate() {
                    let near = [i.saturating_sub(2), i.saturating_sub(1), i, (i + 1).min(length - 1), (i + 2).min(length - 1)].map(|n| picture[at(n)]);
                    *out = std::array::from_fn(|k| near.iter().map(|c| c[k]).sum::<f32>() / 5.0);
                }
                for (i, colour) in line.iter().enumerate() {
                    picture[at(i)] = *colour;
                }
            }
        }
    }
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colour(pixel: &Rgba8Pixel) -> Rgb {
        [pixel.r, pixel.g, pixel.b].map(|v| f32::from(v) / 255.0)
    }

    fn check(name: &str, wallpaper: &Wallpaper) {
        let ink = INKS[usize::from(wallpaper.dark)];
        for pixel in wallpaper.glass.as_slice() {
            let ground = colour(pixel);
            for text in [ink, mix(ground, ink, SOFT)] {
                let found = contrast(relative_luminance(ground), relative_luminance(text));
                assert!(found >= 4.5, "{name}: {found} on {pixel:?}");
            }
        }
    }

    #[test]
    fn everything_on_every_theme_can_be_read() {
        for theme in NewTabTheme::ALL {
            for accent in [(0x67, 0x50, 0xa4), (0xff, 0x00, 0x00), (0x00, 0xff, 0x00), (0xff, 0xd6, 0x00), (0x80, 0x80, 0x80), (0x00, 0x61, 0xa4)] {
                for dark in [true, false] {
                    let made = Wallpaper::made(theme, accent, dark);
                    let name = format!("{theme:?} {accent:?} dark={dark}");
                    check(&name, &made);
                    assert!(!made.plates, "{name}: the names need plates");
                    let always_dark = matches!(theme, NewTabTheme::OledBlack | NewTabTheme::Midnight | NewTabTheme::ForestSlate);
                    assert_eq!(made.dark, dark || always_dark, "{name}");
                }
            }
        }
    }

    #[test]
    fn a_picture_of_the_user_can_be_read_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.png");
        // Half black, half white: the worst there is.
        image::RgbaImage::from_fn(900, 600, |x, _| image::Rgba(if x < 450 { [0, 0, 0, 255] } else { [255, 255, 255, 255] })).save(&path).unwrap();
        for dim in [0.0, 0.35, 0.85] {
            let wallpaper = Wallpaper::from_file(&path, dim, 400).unwrap();
            assert_eq!((wallpaper.picture.width(), wallpaper.picture.height()), (400, 267));
            check(&format!("dim {dim}"), &wallpaper);
            assert_eq!(wallpaper.plates, dim < 0.8, "dim {dim}");
        }
        // What is behind the glass is small, however large the picture is.
        let large = Wallpaper::from_file(&path, 0.0, 900).unwrap();
        assert_eq!((large.picture.width(), large.behind.width(), large.behind.height()), (900, 480, 320));
        assert!(large.behind.as_slice()[0].r < 5 && large.behind.as_slice()[479].r > 250);
        std::fs::write(&path, "no picture").unwrap();
        assert!(Wallpaper::from_file(&path, 0.0, 400).is_err());
    }

    #[test]
    fn colours_survive_the_way_through_oklab() {
        for colour in [[0.0; 3], [1.0; 3], [0.4, 0.31, 0.64], [0.9, 0.1, 0.2]] {
            let back = from_lab(to_lab(colour));
            assert!(colour.iter().zip(back).all(|(a, b)| (a - b).abs() < 0.004), "{colour:?} {back:?}");
        }
    }
}
