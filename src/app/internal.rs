//! The files behind `caliburn://settings, history, …`. `caliburn://newtab` is none of them: the home screen
//! (`home`) is drawn by Caliburn itself.

use serde_json::json;

use super::capture;
use crate::cef_engine::pages::{self, Response};
use crate::services;
use crate::system::favicons;

const PAGES: [(&str, &str, &str); 10] = [
    ("settings", "Settings", include_str!("../../ui/pages/settings.js")),
    ("history", "History", include_str!("../../ui/pages/history.js")),
    ("bookmarks", "Bookmarks", include_str!("../../ui/pages/bookmarks.js")),
    ("passwords", "Passwords", include_str!("../../ui/pages/passwords.js")),
    ("downloads", "Downloads", include_str!("../../ui/pages/downloads.js")),
    ("extensions", "Extensions", include_str!("../../ui/pages/extensions.js")),
    ("welcome", "Welcome to Caliburn", include_str!("../../ui/pages/welcome.js")),
    ("reader", "Reader", include_str!("../../ui/pages/reader.js")),
    ("certerror", "Your connection is not private", include_str!("../../ui/pages/certerror.js")),
    ("insecure", "No secure connection", include_str!("../../ui/pages/insecure.js")),
];
const COMMON_CSS: &str = include_str!("../../ui/pages/common.css");
const COMMON_JS: &str = include_str!("../../ui/pages/common.js");
const IMPORT_JS: &str = include_str!("../../ui/pages/import.js");
const LOGO: &str = include_str!("../../assets/icons/caliburn.svg");

const HTML: &str = "text/html";
const JS: &str = "text/javascript";

fn shell(name: &str, title: &str, token: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <meta name=\"color-scheme\" content=\"dark light\"><meta name=\"caliburn-token\" content=\"{token}\">\
         <link rel=\"stylesheet\" href=\"/common.css\"><link rel=\"stylesheet\" href=\"/accent.css\"></head>\
         <body class=\"{name}\"><div id=\"app\"></div><script type=\"module\" src=\"/page.js\"></script></body></html>"
    )
}

fn accent_css() -> String {
    let seed = services::get().config().appearance.accent_hex.clone();
    let (light, dark) = crate::palette::from_seed(&seed);
    let (light_surfaces, dark_surfaces) = crate::palette::surfaces_from_seed(&seed);
    let hex = |c: slint::Color| format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue());
    let rules = |a, surfaces: crate::palette::Surfaces, is_light| -> String {
        let accent = |a: &crate::palette::Accent| -> String {
            [
                ("primary", a.primary),
                ("on-primary", a.on_primary),
                ("primary-container", a.primary_container),
                ("on-primary-container", a.on_primary_container),
                ("secondary-container", a.secondary_container),
                ("on-secondary-container", a.on_secondary_container),
            ]
            .map(|(name, color)| format!("--{name}:{};", hex(color)))
            .concat()
        };
        let neutrals: String = surfaces.page_vars(is_light).iter().map(|(name, color)| format!("--{name}:{};", hex(*color))).collect();
        accent(a) + &neutrals
    };
    format!(
        ":root{{{}}}@media (prefers-color-scheme: dark){{:root{{{}}}}}",
        rules(&light, light_surfaces, true),
        rules(&dark, dark_surfaces, false)
    )
}

pub fn page(host: &str, path: &str, url: &str) -> Response {
    let token = &pages::token_for(&services::get().secret, host);
    if path == "icon" {
        return icon_response(&pages::query(url, "host").unwrap_or_default());
    }
    let Some((name, title, script)) = PAGES.iter().find(|(name, ..)| *name == host) else {
        return missing();
    };
    match path {
        "" => Response::new(HTML, shell(name, title, token)),
        "page.js" => Response::new(JS, *script),
        "common.js" => Response::new(JS, COMMON_JS),
        "import.js" => Response::new(JS, IMPORT_JS),
        "common.css" => Response::new("text/css", COMMON_CSS),
        "accent.css" => Response::new("text/css", accent_css()),
        "logo.svg" => Response::new("image/svg+xml", LOGO),
        "article" if host == "reader" => match pages::query(url, "id").and_then(|id| id.parse().ok()).and_then(capture::article) {
            Some(article) => Response::json(&article),
            None => Response::json(&json!({ "gone": true })),
        },
        _ => Response::error(404, "not found"),
    }
}

/// The cached icon of a site.
fn icon_response(host: &str) -> Response {
    let bytes = favicons::cached_bytes(&favicons::cache_dir(), &host.to_ascii_lowercase());
    match bytes.as_deref().and_then(favicons::sniff) {
        Some((mime, _)) => Response::new(mime, bytes.unwrap_or_default()),
        None => Response::error(404, "no icon"),
    }
}

fn missing() -> Response {
    let known: String = std::iter::once("newtab")
        .chain(PAGES.iter().map(|(name, ..)| *name).filter(|n| !["reader", "certerror", "insecure"].contains(n)))
        .map(|name| format!("<li><a href=\"caliburn://{name}/\">caliburn://{name}</a></li>"))
        .collect();
    let mut response = Response::new(HTML, format!("<!DOCTYPE html><meta charset=\"utf-8\"><title>Not found</title><body style=\"font:16px sans-serif;margin:3em\"><h1>There is no such page</h1><ul>{known}</ul>"));
    response.status = 404;
    response
}
