//! Site icons for the home screen and the bookmarks.
//!
//! Icons are fetched from the sites themselves (a host the user visited or
//! added: its home page, then `/favicon.ico`), never from a third-party
//! favicon service. What comes is unpacked once (`pictures`) and cached as a PNG
//! of Caliburn's own in `~/.cache/caliburn/favicons/<host>.png`. A `<host>.none`
//! marker records that there is nothing (better), so it is retried only after a
//! week. Only public host names are fetched: IP addresses and `localhost` get the
//! letter badge, so a page cannot make Caliburn probe the local network.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use image::RgbaImage;
use regex::Regex;

use super::pictures;

const PAGE_LIMIT: usize = 256 * 1024;
const ICON_LIMIT: usize = 128 * 1024;
const RETRY_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
const TIMEOUT: Duration = Duration::from_secs(8);
/// The longer side of an icon in the cache at most, and what makes it sharp on the home screen.
const LARGEST: u32 = 256;
const LARGE: u32 = 57;
/// For the bookmarks.
const BOOKMARK: u32 = 32;

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".cache")).join("caliburn").join("favicons")
}

/// Host names worth fetching an icon for: DNS names only, safe as a file name.
pub fn fetchable_host(host: &str) -> bool {
    let ok_chars = !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    ok_chars
        && host.parse::<std::net::IpAddr>().is_err()
        && !host.starts_with('.')
        && !host.contains("..")
        && !host.ends_with(".local")
        && !host.ends_with(".localhost")
        && !host.ends_with(".internal")
}

/// `(MIME type, file extension)` of a supported icon image, from its bytes.
pub fn sniff(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0, 0, 1, 0]) {
        Some(("image/x-icon", "ico"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_lowercase();
        (head.contains("<svg") && !head.contains("<html")).then_some(("image/svg+xml", "svg"))
    }
}

fn path_of(dir: &Path, host: &str) -> Option<PathBuf> {
    fetchable_host(host).then(|| dir.join(format!("{host}.png")))
}

/// The cached icon of `host`, a PNG.
pub fn cached_bytes(dir: &Path, host: &str) -> Option<Vec<u8>> {
    std::fs::read(path_of(dir, host)?).ok()
}

/// How wide or high the cached icon is, whichever is more.
fn cached_side(dir: &Path, host: &str) -> Option<u32> {
    let (width, height) = image::ImageReader::open(path_of(dir, host)?).ok()?.into_dimensions().ok()?;
    Some(width.max(height))
}

fn keep(dir: &Path, host: &str, png: &[u8]) -> Result<()> {
    let Some(path) = path_of(dir, host) else { return Ok(()) };
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{host}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, png)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Keep an icon that came with a page, unless there is a larger one of its site.
pub fn store(dir: &Path, host: &str, icon: &RgbaImage) -> Result<()> {
    if cached_side(dir, host).is_some_and(|side| side > icon.width().max(icon.height())) {
        return Ok(());
    }
    keep(dir, host, &pictures::to_png(icon).context("the icon cannot be packed")?)
}

/// Forget what is kept of a host.
pub fn forget(dir: &Path, host: &str) {
    if let Some(path) = path_of(dir, host) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(dir.join(format!("{host}.none")));
    }
}

/// The cached icon for the bookmarks.
pub fn image(dir: &Path, host: &str) -> Option<slint::Image> {
    Some(pictures::to_slint(&pictures::within(pictures::decode(&cached_bytes(dir, host)?)?, BOOKMARK)))
}

/// Should a fetch for `host` be started? Not if there is a large icon, or was no better one recently.
pub fn needs_fetch(dir: &Path, host: &str) -> bool {
    if !fetchable_host(host) || cached_side(dir, host).is_some_and(|side| side >= LARGE) {
        return false;
    }
    let marker = dir.join(format!("{host}.none"));
    match std::fs::metadata(&marker).and_then(|m| m.modified()) {
        Ok(at) => SystemTime::now().duration_since(at).map(|age| age > RETRY_AFTER).unwrap_or(false),
        Err(_) => true,
    }
}

fn largest_dimension(sizes: &str) -> u32 {
    if sizes.trim().eq_ignore_ascii_case("any") {
        return 64;
    }
    sizes
        .split_whitespace()
        .filter_map(|s| s.to_ascii_lowercase().split_once('x').and_then(|(w, h)| Some(w.parse::<u32>().ok()?.max(h.parse::<u32>().ok()?))))
        .max()
        .unwrap_or(0)
}

/// Icon URLs a page declares, best first: sizes up to 256, the largest of them first.
pub fn icon_candidates(html: &str, base: &url::Url) -> Vec<url::Url> {
    let tag = Regex::new(r"(?is)<link\b[^>]*>").expect("valid regex");
    let attr = Regex::new(r#"(?is)([a-z][a-z0-9-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).expect("valid regex");
    let mut found: Vec<(u32, usize, url::Url)> = Vec::new();
    for (order, m) in tag.find_iter(html).enumerate() {
        let (mut rel, mut href, mut sizes) = (String::new(), String::new(), String::new());
        for cap in attr.captures_iter(m.as_str()) {
            let value = cap.get(2).or(cap.get(3)).or(cap.get(4)).map_or("", |v| v.as_str()).to_string();
            match cap[1].to_ascii_lowercase().as_str() {
                "rel" => rel = value.to_ascii_lowercase(),
                "href" => href = value,
                "sizes" => sizes = value,
                _ => {}
            }
        }
        let is_icon = rel.split_whitespace().any(|r| r == "icon" || r == "apple-touch-icon");
        if !is_icon || href.trim().is_empty() {
            continue;
        }
        let Ok(url) = base.join(href.trim()) else { continue };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let size = largest_dimension(&sizes);
        let score = if size == 0 { 16 } else if size > 256 { 1 } else { size };
        found.push((score, order, url));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut urls: Vec<url::Url> = Vec::new();
    for (_, _, url) in found {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

async fn read_limited(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > limit {
            body.truncate(limit);
            break;
        }
    }
    Ok(body)
}

/// Download the icon of `host` into `dir` (or record that there is none).
pub async fn fetch(dir: &Path, host: &str) -> Result<()> {
    if !fetchable_host(host) {
        bail!("not a public host name");
    }
    let _ = std::fs::create_dir_all(dir);
    let found = download(host).await;
    let marker = dir.join(format!("{host}.none"));
    match &found {
        Ok((side, png)) => {
            if *side >= LARGE {
                let _ = std::fs::remove_file(marker);
            } else {
                let _ = std::fs::write(marker, b"");
            }
            if cached_side(dir, host).is_none_or(|known| known < *side) {
                keep(dir, host, png)?;
            }
        }
        Err(_) => {
            let _ = std::fs::write(marker, b"");
        }
    }
    found.map(|_| ())
}

/// The best icon of `host`: its longer side and the PNG.
async fn download(host: &str) -> Result<(u32, Vec<u8>)> {
    let client = super::net::public_client(TIMEOUT)?;
    let home = url::Url::parse(&format!("https://{host}/"))?;
    let mut candidates = Vec::new();
    if let Ok(response) = client.get(home.clone()).send().await
        && response.status().is_success() {
            let base = response.url().clone();
            if let Ok(bytes) = read_limited(response, PAGE_LIMIT).await {
                candidates = icon_candidates(&String::from_utf8_lossy(&bytes), &base);
            }
        }
    candidates.push(home.join("/favicon.ico")?);
    for url in candidates.into_iter().filter(super::net::is_public).take(4) {
        let Ok(response) = client.get(url).send().await else { continue };
        if !response.status().is_success() || response.content_length().is_some_and(|n| n as usize > ICON_LIMIT) {
            continue;
        }
        let Ok(bytes) = read_limited(response, ICON_LIMIT + 1).await else { continue };
        if bytes.len() > ICON_LIMIT {
            continue;
        }
        let unpacked = tokio::task::spawn_blocking(move || {
            let icon = pictures::within(pictures::decode(&bytes)?, LARGEST);
            Some((icon.width().max(icon.height()), pictures::to_png(&icon)?))
        });
        if let Ok(Some(icon)) = unpacked.await {
            return Ok(icon);
        }
    }
    Err(anyhow!("{host} has no usable icon"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> url::Url {
        url::Url::parse("https://example.com/app/index.html").unwrap()
    }

    #[test]
    fn declared_icons_are_ranked_and_resolved() {
        let html = r#"<head><link rel="stylesheet" href="/s.css">
            <LINK REL="shortcut icon" HREF="/favicon-16.png" sizes="16x16">
            <link rel='icon' href='icons/32.png' sizes='32x32'>
            <link rel="apple-touch-icon" href="//cdn.example.com/touch.png" sizes="180x180">
            <link rel="icon" href="/huge.png" sizes="512x512">
            <link rel="mask-icon" href="/mask.svg">
            <link rel="icon" href="data:image/png;base64,AAAA">
            <link rel="icon" href="/plain.ico"></head>"#;
        let urls: Vec<String> = icon_candidates(html, &base()).iter().map(|u| u.to_string()).collect();
        assert_eq!(
            urls,
            [
                "https://cdn.example.com/touch.png",
                "https://example.com/app/icons/32.png",
                "https://example.com/favicon-16.png",
                "https://example.com/plain.ico",
                "https://example.com/huge.png",
            ]
        );
        assert!(icon_candidates("<p>no links</p>", &base()).is_empty());
    }

    #[test]
    fn icon_bytes_are_sniffed() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n....").unwrap().1, "png");
        assert_eq!(sniff(&[0, 0, 1, 0, 1, 0]).unwrap().1, "ico");
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]).unwrap().1, "jpg");
        assert_eq!(sniff(b"GIF89a....").unwrap().1, "gif");
        assert_eq!(sniff(b"RIFF\x10\0\0\0WEBPVP8 ").unwrap().1, "webp");
        assert_eq!(sniff(b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap().1, "svg");
        assert_eq!(sniff(b"<html><body>not found <svg></body>"), None, "an HTML error page is not an icon");
        assert_eq!(sniff(b"hello"), None);
    }

    #[test]
    fn only_public_dns_names_are_fetched() {
        assert!(fetchable_host("github.com"));
        assert!(fetchable_host("xn--bcher-kva.example"));
        for bad in ["localhost", "127.0.0.1", "192.168.1.1", "a/b.com", "a..com", "", "printer.local", "nas.internal", "../etc"] {
            assert!(!fetchable_host(bad), "{bad}");
        }
    }

    #[test]
    fn cache_lookup_and_retry_rules() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(needs_fetch(d, "a.test"));
        assert_eq!(cached_bytes(d, "a.test"), None);

        let icon = |side: u32| RgbaImage::new(side, side);
        store(d, "a.test", &icon(32)).unwrap();
        assert_eq!(cached_side(d, "a.test"), Some(32));
        assert!(needs_fetch(d, "a.test"), "small on the home screen");
        store(d, "a.test", &icon(180)).unwrap();
        assert!(!needs_fetch(d, "a.test"));
        store(d, "a.test", &icon(32)).unwrap();
        assert_eq!(cached_side(d, "a.test"), Some(180), "a tab's small icon does not take the place of a large one");
        assert!(cached_bytes(d, "a.test").unwrap().starts_with(b"\x89PNG"));
        store(d, "../a.test", &icon(32)).unwrap();
        assert!(!d.parent().unwrap().join("a.test.png").exists());

        std::fs::write(d.join("b.test.none"), b"").unwrap();
        assert!(!needs_fetch(d, "b.test"), "a recent failure is not retried");
        let old = SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
        std::fs::File::options().write(true).open(d.join("b.test.none")).unwrap().set_modified(old).unwrap();
        assert!(needs_fetch(d, "b.test"), "a week-old failure is retried");
    }

    #[test]
    fn size_limits_use_the_largest_declared_edge() {
        assert_eq!(largest_dimension("16x16 32x32"), 32);
        assert_eq!(largest_dimension("any"), 64);
        assert_eq!(largest_dimension("bogus"), 0);
    }
}
