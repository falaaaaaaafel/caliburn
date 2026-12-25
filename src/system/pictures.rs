//! Pictures that others made: the icons of sites, apps and extensions.
//!
//! They are unpacked here, with limits, and never by Slint. Its loaders are for Caliburn's own pictures:
//! an SVG can make them open any file on this computer, or keep them busy for hours. SVGs are left to
//! Chromium and its sandbox (`cef_engine/icon.rs`).

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbaImage};
use slint::{Rgba8Pixel, SharedPixelBuffer};

/// The most pixels a picture may have on either side, and the most bytes it may need.
const MOST_SIDE: u32 = 4096;
const MOST_MEMORY: u64 = 64 << 20;

/// PNG, JPEG, WebP or ICO as pixels.
pub fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MOST_SIDE);
    limits.max_image_height = Some(MOST_SIDE);
    limits.max_alloc = Some(MOST_MEMORY);
    reader.limits(limits);
    reader.decode().ok().map(DynamicImage::into_rgba8).filter(|picture| picture.width() > 0 && picture.height() > 0)
}

pub fn to_png(picture: &RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    picture.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).ok()?;
    Some(out)
}

/// Not larger than `most` on either side, in the same shape.
pub fn within(picture: RgbaImage, most: u32) -> RgbaImage {
    if picture.width().max(picture.height()) <= most {
        return picture;
    }
    DynamicImage::ImageRgba8(picture).resize(most, most, image::imageops::FilterType::CatmullRom).into_rgba8()
}

pub fn to_slint(picture: &RgbaImage) -> slint::Image {
    slint::Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(picture.as_raw(), picture.width(), picture.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_huge_and_drawn_pictures_are_refused() {
        assert!(decode(b"nothing").is_none());
        assert!(decode(b"\x89PNG\r\n\x1a\nbroken").is_none());
        assert!(decode(br#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><image href="/dev/zero" width="9" height="9"/></svg>"#).is_none());
        assert!(decode(&to_png(&RgbaImage::new(5000, 1)).unwrap()).is_none());
        assert_eq!(decode(&to_png(&RgbaImage::new(50, 1)).unwrap()).unwrap().dimensions(), (50, 1));
    }

    #[test]
    fn large_ones_get_smaller_in_their_shape() {
        assert_eq!(within(RgbaImage::new(400, 200), 100).dimensions(), (100, 50));
        assert_eq!(within(RgbaImage::new(40, 20), 100).dimensions(), (40, 20));
    }
}
