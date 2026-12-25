//! Tab icons: the cached icon of an origin, fetching the one a page advertises
//! (see `system::tab_icons`), and keeping the tab's icon state in step.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use image::RgbaImage;
use slint::{Rgba8Pixel, SharedPixelBuffer};

use super::{App, on_view};
use crate::cef_engine::{self, ViewId};
use crate::services;
use crate::storage::db::now;
use crate::system::{favicons, tab_icons};

/// A stored icon is looked up again after this long.
const FRESH_SECS: i64 = 7 * 24 * 3600;
/// Time allowed for one candidate, on top of the client's own timeouts.
const ATTEMPT: Duration = Duration::from_secs(12);

/// Origins whose stored icon is being renewed in the background.
static RENEWING: std::sync::LazyLock<Mutex<HashSet<String>>> = std::sync::LazyLock::new(Mutex::default);

/// What a navigation does to the icon of the tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IconPlan {
    /// Same origin: the icon on the tab stays (single-page apps never advertise it again).
    Keep,
    /// Another origin whose icon is known: show it at once.
    Cached,
    /// Another origin, nothing known: the globe until the page's icon arrives.
    Reset,
}

pub(super) fn icon_plan(before: &str, after: &str, cached: bool) -> IconPlan {
    let origin = tab_icons::origin_of(after);
    if origin.is_some() && origin == tab_icons::origin_of(before) {
        IconPlan::Keep
    } else if cached {
        IconPlan::Cached
    } else {
        IconPlan::Reset
    }
}

pub(super) fn is_stale(fetched_at: i64, now: i64) -> bool {
    now - fetched_at >= FRESH_SECS
}

/// Forget the icons of sites that nothing in this profile names any more: they tell where the user has been.
pub fn forget_icons() -> anyhow::Result<()> {
    let hosts = services::db().forget_favicons()?;
    let dir = favicons::cache_dir();
    hosts.iter().for_each(|host| favicons::forget(&dir, host));
    super::on_every_window(|app| app.tab_icons.borrow_mut().clear());
    Ok(())
}

fn image_of(rgba: &[u8]) -> Option<slint::Image> {
    let size = tab_icons::SIZE;
    (rgba.len() == (size * size * 4) as usize).then(|| slint::Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, size, size)))
}

impl App {
    /// The icon kept for the origin of `url`: in memory, else from the database.
    pub(super) fn stored_tab_icon(&self, url: &str) -> Option<slint::Image> {
        let origin = tab_icons::origin_of(url)?;
        if let Some(icon) = self.tab_icons.borrow().get(&origin) {
            return Some(icon.clone());
        }
        let stored = services::db().favicon(&origin).ok().flatten()?;
        let icon = image_of(&stored.rgba)?;
        self.tab_icons.borrow_mut().insert(origin, icon.clone());
        Some(icon)
    }

    /// A tab moved to another origin with a known icon: look it up again if it is old.
    pub(super) fn renew_stale_icon(&self, view: ViewId, url: &str) {
        let Some(origin) = tab_icons::origin_of(url) else { return };
        let host = services::host_of(url);
        if !RENEWING.lock().unwrap_or_else(|e| e.into_inner()).insert(origin.clone()) {
            return;
        }
        services::get().runtime.spawn(async move {
            let stored = services::db().favicon(&origin).ok().flatten();
            if let Some(stored) = stored.filter(|s| is_stale(s.fetched_at, now())) {
                // A failed attempt keeps the old icon; it is tried again at the next visit.
                if let Ok(Ok(rgba)) = tokio::time::timeout(ATTEMPT, tab_icons::fetch(&stored.icon_url, &host)).await {
                    drop(services::db().put_favicon(&origin, &stored.icon_url, &rgba));
                    let origin = origin.clone();
                    on_view(view, move |app| app.icon_ready(view, &origin, &rgba));
                }
            }
            RENEWING.lock().unwrap_or_else(|e| e.into_inner()).remove(&origin);
        });
    }

    /// The page advertised its icons.
    pub(super) fn favicon_urls(&self, view: ViewId, urls: &[String]) {
        let (ranked, vector) = (tab_icons::rank_icon_urls(urls), tab_icons::vector_icon(urls));
        if !ranked.is_empty() || vector.is_some() {
            self.request_icon(view, ranked, vector);
        }
    }

    /// A page that finished loading without advertising an icon gets `/favicon.ico`.
    pub(super) fn icon_fallback(&self, view: ViewId) {
        let mut candidate = None;
        self.tab_of(view, |t| {
            if t.icon.is_none() && t.icon_url.is_none() {
                candidate = tab_icons::origin_of(&t.url).map(|o| format!("{o}/favicon.ico"));
            }
        });
        if let Some(url) = candidate {
            self.request_icon(view, vec![url], None);
        }
    }

    /// The first of `candidates` that can be used, else `vector`, which Chromium draws.
    fn request_icon(&self, view: ViewId, candidates: Vec<String>, vector: Option<String>) {
        let (mut page, mut shown) = (String::new(), None);
        let Some(first) = candidates.first().or(vector.as_ref()).cloned() else { return };
        self.tab_of(view, |t| {
            page.clone_from(&t.url);
            shown = t.view.clone();
            t.icon_url = Some(first.clone());
            t.icon_pending = t.icon.is_none();
        });
        let Some(origin) = tab_icons::origin_of(&page) else { return };
        let host = services::host_of(&page);
        self.sync_tabs();
        services::get().runtime.spawn(async move {
            let stored = services::db().favicon(&origin).ok().flatten();
            if stored.is_some_and(|s| s.icon_url == first && !is_stale(s.fetched_at, now())) {
                on_view(view, move |app| app.icon_settled(view, &origin));
                return;
            }
            let mut found = None;
            for url in candidates.iter().take(tab_icons::MAX_ATTEMPTS) {
                if let Ok(Ok(rgba)) = tokio::time::timeout(ATTEMPT, tab_icons::fetch(url, &host)).await {
                    let icon = RgbaImage::from_raw(tab_icons::SIZE, tab_icons::SIZE, rgba.clone());
                    found = icon.map(|icon| (url, rgba, icon));
                    break;
                }
            }
            if let (None, Some(url), Some(shown)) = (&found, &vector, &shown)
                && let Some(icon) = cef_engine::icon::draw(shown, url, &page).await
                && let Ok(rgba) = tab_icons::fit(&icon)
            {
                found = Some((url, rgba, icon));
            }
            let Some((url, rgba, icon)) = found else { return on_view(view, move |app| app.icon_settled(view, &origin)) };
            // Under the address that is looked at first the next time.
            if let Err(err) = services::db().put_favicon(&origin, if vector.as_ref() == Some(url) { &first } else { url }, &rgba) {
                eprintln!("caliburn: cannot store the icon of {origin}: {err}");
            }
            // The home screen and bookmarks read the same icon from the file cache.
            drop(tokio::task::spawn_blocking(move || favicons::store(&favicons::cache_dir(), &host, &icon)).await);
            on_view(view, move |app| app.icon_ready(view, &origin, &rgba));
        });
    }

    pub(super) fn icon_ready(&self, view: ViewId, origin: &str, rgba: &[u8]) {
        let Some(icon) = image_of(rgba) else { return };
        self.tab_icons.borrow_mut().insert(origin.to_string(), icon.clone());
        let mut host = None;
        self.tab_of(view, |t| {
            if tab_icons::origin_of(&t.url).as_deref() == Some(origin) {
                t.icon = Some(icon.clone());
                t.icon_pending = false;
                host = Some(services::host_of(&t.url));
            }
        });
        let Some(host) = host else { return };
        let known = self.icons.borrow_mut().insert(host.clone(), Some(icon)).flatten().is_some();
        if !known {
            self.refresh_bookmarks();
            self.icon_is_there(&host);
        }
        self.sync_tabs();
    }

    /// No (new) icon came: stop showing the globe.
    fn icon_settled(&self, view: ViewId, origin: &str) {
        let known = self.stored_tab_icon(&format!("{origin}/"));
        self.tab_of(view, |t| {
            if tab_icons::origin_of(&t.url).as_deref() == Some(origin) {
                t.icon_pending = false;
                if t.icon.is_none() {
                    t.icon = known;
                }
            }
        });
        self.sync_tabs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_origin_keeps_the_icon() {
        // YouTube's single-page navigation never advertises the icon again.
        let home = "https://www.youtube.com/";
        assert_eq!(icon_plan(home, "https://www.youtube.com/watch?v=abc", false), IconPlan::Keep);
        assert_eq!(icon_plan(home, "https://www.youtube.com/@channel/videos#x", true), IconPlan::Keep);
    }

    #[test]
    fn another_origin_uses_the_cache_at_once() {
        let from = "https://www.youtube.com/watch?v=abc";
        assert_eq!(icon_plan(from, "https://music.youtube.com/", true), IconPlan::Cached);
        assert_eq!(icon_plan("about:blank", "https://www.youtube.com/", true), IconPlan::Cached);
        assert_eq!(icon_plan("https://a.test/", "http://a.test/", true), IconPlan::Cached, "scheme is part of the origin");
        assert_eq!(icon_plan("https://a.test/", "https://a.test:8443/", true), IconPlan::Cached, "so is the port");
    }

    #[test]
    fn unknown_origin_falls_back_to_the_globe() {
        assert_eq!(icon_plan("https://a.test/", "https://b.test/", false), IconPlan::Reset);
        assert_eq!(icon_plan("caliburn://newtab/", "caliburn://settings/", false), IconPlan::Reset);
    }

    #[test]
    fn icons_older_than_a_week_are_renewed() {
        assert!(!is_stale(1_000, 1_000 + FRESH_SECS - 1));
        assert!(is_stale(1_000, 1_000 + FRESH_SECS));
    }
}
