//! Everything that extends pages and the browser.
//!
//! * [`manager`]: Chromium extensions from the Chrome Web Store ([`crx`]
//!   packages) or a folder, with the [`bridge`] that gives them Caliburn's tabs.
//! * [`userscripts`]: userscripts and user styles that need no extension.
//! * [`content`]: Caliburn's own script in every page (cosmetic filtering, cookie
//!   banners, saved logins, media, reader, the store's install button).

pub mod bridge;
pub mod catalog;
pub mod content;
pub mod crx;
pub mod manager;
pub mod userscripts;
