//! Host-system integration.

pub mod activation;
pub mod clipboard;
pub mod desktop;
pub mod favicons;
pub mod file_drag;
pub mod net;
pub mod notifications;
pub mod polkit;
pub mod tab_icons;
pub mod updater;
pub mod weather;

use std::path::Path;

/// The time zone's name, like `Asia/Jakarta`.
pub fn time_zone() -> Option<String> {
    let zone = std::env::var("TZ").ok().map(|zone| zone.trim_start_matches(':').to_string()).filter(|zone| zone.contains('/'));
    zone.or_else(|| zone_of(&std::fs::read_link("/etc/localtime").ok()?))
}

fn zone_of(link: &Path) -> Option<String> {
    Some(link.to_str()?.rsplit_once("zoneinfo/")?.1.to_string()).filter(|zone| !zone.is_empty())
}

#[cfg(test)]
#[test]
fn the_zone_is_named_by_the_link() {
    assert_eq!(zone_of(Path::new("../usr/share/zoneinfo/Asia/Jakarta")).as_deref(), Some("Asia/Jakarta"));
    assert_eq!(zone_of(Path::new("/usr/share/zoneinfo/America/Argentina/Buenos_Aires")).as_deref(), Some("America/Argentina/Buenos_Aires"));
    assert_eq!(zone_of(Path::new("/etc/somewhere")), None);
}

fn client_builder(timeout: std::time::Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(concat!("Caliburn/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(timeout)
}

/// An HTTP client for addresses Caliburn or the user chose. For those that a page chose, see [`net`].
pub(crate) fn plain_client(timeout: std::time::Duration) -> anyhow::Result<reqwest::Client> {
    use anyhow::Context as _;
    client_builder(timeout).redirect(reqwest::redirect::Policy::limited(5)).build().context("failed to build HTTP client")
}

/// True when running inside a Flatpak sandbox.
pub fn in_flatpak() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// Open a URL with the desktop's default handler (`mailto:`, `magnet:` …).
pub fn open_external(url: &str) {
    let opener = if in_flatpak() { "flatpak-spawn" } else { "xdg-open" };
    let mut cmd = std::process::Command::new(opener);
    if in_flatpak() {
        cmd.args(["--host", "xdg-open"]);
    }
    if let Err(err) = cmd
        .arg(url)
        .env_remove("CHROME_DESKTOP")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        eprintln!("caliburn: could not open {url}: {err}");
    }
}
