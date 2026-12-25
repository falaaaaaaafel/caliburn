//! Icons for the tab strip: Caliburn's own logo on `caliburn://` pages, and the
//! favicon a web page advertises, fetched by Caliburn, decoded and normalised to
//! 32x32 RGBA.
//!
//! Only the pure pieces live here (URL choice, decoding, the fetch); the tab
//! state and the SQLite cache are in `app` and `storage::favicon_db`.

use std::io::Cursor;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits, RgbaImage};

/// Edge of the stored icon, in pixels.
pub const SIZE: u32 = 32;
/// Largest icon file Caliburn downloads.
pub const MAX_BYTES: usize = 512 * 1024;
const MAX_DIMENSION: u32 = 4096;
const TIMEOUT: Duration = Duration::from_secs(8);
/// Candidates tried per page before giving up.
pub const MAX_ATTEMPTS: usize = 3;

/// Tabs on Caliburn's own pages show the Caliburn logo.
pub fn is_internal(url: &str) -> bool {
    const SCHEME: &str = "caliburn://";
    url.get(..SCHEME.len()).is_some_and(|s| s.eq_ignore_ascii_case(SCHEME))
}

/// `scheme://host[:port]` of an http(s) page: the key of the icon cache.
pub fn origin_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin().ascii_serialization())
}

/// How good an advertised icon URL looks for a 32px tab icon; `None` if it cannot be used.
fn score(url: &str) -> Option<i32> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("data:") {
        return (lower.starts_with("data:image/") && !lower.starts_with("data:image/svg")).then_some(2);
    }
    let parsed = url::Url::parse(&lower).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let path = parsed.path();
    let ext = path.rsplit('.').next().filter(|e| !e.contains('/')).unwrap_or("");
    let mut score = match ext {
        "svg" | "svgz" => return None, // Not decodable here.
        "png" | "ico" | "webp" => 30,
        "jpg" | "jpeg" => 20,
        "gif" | "bmp" => return None,
        _ => 10,
    };
    // A size in the name ("favicon-32x32.png", "icon-48.png") steers towards ~32-64px.
    let digits: Vec<u32> = path.split(|c: char| !c.is_ascii_digit()).filter_map(|d| d.parse().ok()).collect();
    if let Some(&edge) = digits.iter().filter(|&&d| (8..=1024).contains(&d)).max() {
        score += match edge {
            32..=64 => 8,
            16..=31 => 4,
            65..=128 => 2,
            _ => 0,
        };
    }
    Some(score)
}

/// The advertised icon URLs a page offers, best first, unusable ones dropped.
pub fn rank_icon_urls(urls: &[String]) -> Vec<String> {
    let mut ranked: Vec<(i32, usize, &String)> =
        urls.iter().enumerate().filter_map(|(order, u)| Some((score(u)?, order, u))).collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<String> = Vec::new();
    for (_, _, url) in ranked {
        if !out.contains(url) {
            out.push(url.clone());
        }
    }
    out
}

/// The first icon a page advertises as an SVG. Only Chromium draws it; see `cef_engine/icon.rs`.
pub fn vector_icon(urls: &[String]) -> Option<String> {
    let is_vector = |url: &&String| {
        let lower = url.to_ascii_lowercase();
        lower.starts_with("data:image/svg") || url::Url::parse(&lower).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.path().ends_with(".svg"))
    };
    urls.iter().find(is_vector).cloned()
}

/// Decode PNG, ICO, JPEG or WebP and fit it into a transparent 32x32 square: RGBA, 4096 bytes.
pub fn decode_icon(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        bail!("icon is empty or larger than {MAX_BYTES} bytes");
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().context("unreadable icon")?;
    match reader.format() {
        Some(ImageFormat::Png | ImageFormat::Ico | ImageFormat::Jpeg | ImageFormat::WebP) => {}
        other => bail!("unsupported icon format {other:?}"),
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    fit(&reader.decode().context("undecodable icon")?.to_rgba8())
}

/// The picture in a transparent 32x32 square: RGBA, 4096 bytes.
pub fn fit(source: &RgbaImage) -> Result<Vec<u8>> {
    if source.width() == 0 || source.height() == 0 {
        bail!("empty icon");
    }
    let (w, h) = (source.width(), source.height());
    let scale = f64::from(SIZE) / f64::from(w.max(h));
    let (nw, nh) = (((f64::from(w) * scale).round() as u32).clamp(1, SIZE), ((f64::from(h) * scale).round() as u32).clamp(1, SIZE));
    let fitted = if (nw, nh) == (w, h) { source.clone() } else { image::imageops::resize(source, nw, nh, FilterType::Lanczos3) };
    let mut canvas = RgbaImage::new(SIZE, SIZE);
    image::imageops::overlay(&mut canvas, &fitted, i64::from((SIZE - nw) / 2), i64::from((SIZE - nh) / 2));
    Ok(canvas.into_raw())
}

/// May Caliburn fetch `icon` for a page on `page_host`? Public DNS names, or the
/// page's own host, so a public page cannot make Caliburn probe the local network.
fn allowed(icon: &url::Url, page_host: &str) -> bool {
    let Some(host) = icon.host_str().map(str::to_ascii_lowercase) else { return false };
    host == page_host || super::favicons::fetchable_host(&host)
}

/// May the page at `page` be asked to show this icon? The same hosts as for [`fetch`], and no way around https.
pub fn page_may_show(icon: &str, page: &str) -> bool {
    if icon.starts_with("data:image/") {
        return icon.len() <= MAX_BYTES;
    }
    let (Ok(icon), Ok(page)) = (url::Url::parse(icon), url::Url::parse(page)) else { return false };
    let host = page.host_str().unwrap_or_default().to_ascii_lowercase();
    (icon.scheme() == "https" || icon.scheme() == "http" && page.scheme() == "http") && allowed(&icon, &host)
}

/// Download an icon (an http(s) or `data:` URL) and return it as 32x32 RGBA.
pub async fn fetch(icon_url: &str, page_host: &str) -> Result<Vec<u8>> {
    if let Some(rest) = icon_url.strip_prefix("data:") {
        let (meta, data) = rest.split_once(',').context("malformed data URL")?;
        if !meta.ends_with(";base64") {
            bail!("only base64 data URLs are supported");
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).context("bad base64")?;
        return decode_icon(&bytes);
    }
    let parsed = url::Url::parse(icon_url)?;
    if !matches!(parsed.scheme(), "http" | "https") || !allowed(&parsed, page_host) {
        bail!("icon host not allowed");
    }
    // A site in the local network may show an icon of its own; nobody else may fetch from there.
    let client = if super::net::is_public(&parsed) { super::net::public_client(TIMEOUT)? } else { super::plain_client(TIMEOUT)? };
    let mut response = client.get(parsed).send().await?.error_for_status()?;
    if response.content_length().is_some_and(|n| n as usize > MAX_BYTES) {
        bail!("icon too large");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BYTES {
            bail!("icon too large");
        }
    }
    decode_icon(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let image = RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]));
        let mut out = Vec::new();
        image.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn a_vector_is_only_found_for_chromium() {
        let urls = ["https://a.test/icon.png", "https://a.test/Logo.SVG?v=2", "data:image/svg+xml,<svg/>", "file:///x.svg"].map(String::from);
        assert_eq!(vector_icon(&urls).as_deref(), Some("https://a.test/Logo.SVG?v=2"));
        assert_eq!(vector_icon(&urls[2..]).as_deref(), Some("data:image/svg+xml,<svg/>"));
        assert_eq!((vector_icon(&urls[..1]), vector_icon(&urls[3..])), (None, None));
        assert!(!rank_icon_urls(&urls).iter().any(|url| url.to_lowercase().contains("svg")));
    }

    #[test]
    fn a_page_is_only_asked_for_what_it_may_show() {
        let page = "https://a.test/x";
        assert!(page_may_show("https://a.test/i.svg", page) && page_may_show("https://cdn.test/i.svg", page));
        assert!(page_may_show("data:image/svg+xml,<svg/>", page) && !page_may_show("data:text/html,x", page));
        for icon in ["http://a.test/i.svg", "https://192.168.1.1/i.svg", "https://router.local/i.svg", "file:///etc/passwd", "caliburn://settings/x.svg", "about:blank"] {
            assert!(!page_may_show(icon, page), "{icon}");
        }
        assert!(page_may_show("http://localhost:80/i.svg", "http://localhost:80/"));
        assert!(!page_may_show(&format!("data:image/svg+xml,{}", "x".repeat(MAX_BYTES)), page));
    }

    #[test]
    fn caliburn_pages_are_internal() {
        for url in ["caliburn://newtab/", "caliburn://settings", "caliburn://history", "caliburn://bookmarks", "caliburn://passwords", "caliburn://downloads", "caliburn://extensions", "caliburn://welcome", "CALIBURN://Welcome"] {
            assert!(is_internal(url), "{url}");
        }
        for url in ["https://caliburn.example/", "http://example.com/caliburn://", "about:blank", "", "caliburn:/x", "é"] {
            assert!(!is_internal(url), "{url}");
        }
    }

    #[test]
    fn origin_is_scheme_host_port() {
        assert_eq!(origin_of("https://Example.com/a?b#c").as_deref(), Some("https://example.com"));
        assert_eq!(origin_of("http://localhost:8080/x").as_deref(), Some("http://localhost:8080"));
        assert_eq!(origin_of("caliburn://newtab/"), None);
        assert_eq!(origin_of("not a url"), None);
    }

    #[test]
    fn picks_sized_png_over_svg_and_jpeg() {
        let urls: Vec<String> = [
            "https://e.com/icon.svg",
            "https://e.com/photo.jpg",
            "https://e.com/favicon-16x16.png",
            "https://e.com/favicon-32x32.png",
            "https://e.com/apple-touch-icon-512x512.png",
        ]
        .map(String::from)
        .into();
        let ranked = rank_icon_urls(&urls);
        assert_eq!(ranked[0], "https://e.com/favicon-32x32.png");
        assert!(!ranked.iter().any(|u| u.ends_with(".svg")));
        assert!(ranked.iter().position(|u| u.ends_with("16x16.png")) < ranked.iter().position(|u| u.ends_with("photo.jpg")));
    }

    #[test]
    fn ico_and_unknown_extension_are_kept_and_junk_dropped() {
        let urls: Vec<String> =
            ["https://e.com/favicon.ico", "https://e.com/favicon", "ftp://e.com/a.png", "data:image/svg+xml,<svg/>", "javascript:1", "https://e.com/favicon.ico"].map(String::from).into();
        assert_eq!(rank_icon_urls(&urls), ["https://e.com/favicon.ico", "https://e.com/favicon"]);
        assert!(rank_icon_urls(&[]).is_empty());
        assert_eq!(rank_icon_urls(&["data:image/png;base64,AAAA".into()]).len(), 1);
    }

    #[test]
    fn decodes_and_resizes_to_32x32_rgba() {
        for (w, h) in [(64, 64), (16, 16), (180, 180), (48, 24)] {
            let rgba = decode_icon(&png(w, h)).unwrap();
            assert_eq!(rgba.len(), (SIZE * SIZE * 4) as usize, "{w}x{h}");
        }
        // A wide icon is letterboxed: top-left corner transparent, centre opaque.
        let rgba = decode_icon(&png(64, 32)).unwrap();
        assert_eq!(rgba[3], 0);
        let centre = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
        assert_eq!(rgba[centre + 3], 255);
        assert_eq!(&rgba[centre..centre + 3], &[200, 30, 30]);
    }

    #[test]
    fn decodes_ico_jpeg_and_webp() {
        let image = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(32, 32, image::Rgba([10, 120, 200, 255])));
        for format in [ImageFormat::Ico, ImageFormat::Jpeg, ImageFormat::WebP] {
            let mut out = Vec::new();
            let image = if format == ImageFormat::Jpeg { image::DynamicImage::ImageRgb8(image.to_rgb8()) } else { image.clone() };
            image.write_to(&mut Cursor::new(&mut out), format).unwrap();
            assert_eq!(decode_icon(&out).unwrap().len(), 4096, "{format:?}");
        }
    }

    #[test]
    fn rejects_junk_and_oversized_icons() {
        assert!(decode_icon(b"").is_err());
        assert!(decode_icon(b"<html>not an icon</html>").is_err());
        assert!(decode_icon(&vec![0x89; MAX_BYTES + 1]).is_err());
        assert!(decode_icon(&png(4, 4)[..20]).is_err());
    }

    #[test]
    fn png_round_trip_keeps_size() {
        let rgba = decode_icon(&png(32, 32)).unwrap();
        let icon = RgbaImage::from_raw(SIZE, SIZE, rgba.clone()).unwrap();
        assert_eq!(fit(&icon).unwrap(), rgba);
        assert_eq!(decode_icon(&crate::system::pictures::to_png(&icon).unwrap()).unwrap(), rgba);
        assert!(fit(&RgbaImage::new(0, 0)).is_err());
    }

    #[test]
    fn fetch_guards_hosts() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        assert!(rt.block_on(fetch("http://192.168.0.1/favicon.ico", "example.com")).is_err());
        assert!(rt.block_on(fetch("http://127.0.0.1:1/x.png", "example.com")).is_err());
        assert!(rt.block_on(fetch("file:///etc/passwd", "example.com")).is_err());
        let data = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png(8, 8)));
        assert_eq!(rt.block_on(fetch(&data, "example.com")).unwrap().len(), 4096);
    }
}
