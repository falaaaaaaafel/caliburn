//! What the user decided for individual sites, and the https upgrade.
//!
//! The table is kept in memory because CEF's IO thread asks for it on every
//! request. Choices Chromium enforces itself (cookies, notifications …) are
//! handed to its content settings.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use cef::*;

use crate::cef_engine::contexts;
use crate::config::Config;
use crate::services::{db, host_of};
use crate::spaces::SpaceId;
use crate::storage::db::Database;

pub const SHIELD: &str = "shield";
pub const ZOOM: &str = "zoom";
pub const CAMERA: &str = "camera";
pub const MICROPHONE: &str = "microphone";
pub const POPUPS: &str = "popups";
pub const COOKIES: &str = "cookies";
pub const NOTIFICATIONS: &str = "notifications";
pub const LOCATION: &str = "location";
pub const JAVASCRIPT: &str = "javascript";
/// "yes" = the user knows this site, although its name looks like another one's.
pub const GENUINE: &str = "genuine";
/// "allow" = always at full speed, "block" = always strict; nothing = Caliburn decides.
pub const TRUST: &str = "trust";
pub const NO_PASSWORDS: &str = "never_save_passwords";
/// The number of the space a site always opens in. Kept for the whole site ([`site_of`]).
pub const SPACE: &str = "space";

/// Permissions shown in the site popover.
pub const PERMISSIONS: [(&str, &str); 7] = [
    (COOKIES, "Cookies"),
    (JAVASCRIPT, "JavaScript"),
    (CAMERA, "Camera"),
    (MICROPHONE, "Microphone"),
    (LOCATION, "Location"),
    (NOTIFICATIONS, "Notifications"),
    (POPUPS, "Pop-ups and redirects"),
];

/// What a page asks for when it wants to record, as Chromium's `cef_media_access_permission_types_t` bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recording(pub u32);

impl Recording {
    pub fn microphone(self) -> bool {
        self.0 & 1 != 0
    }
    pub fn camera(self) -> bool {
        self.0 & 2 != 0
    }
    /// The sound of the whole computer.
    pub fn sound(self) -> bool {
        self.0 & 4 != 0
    }
    /// The picture of the whole screen.
    pub fn screen(self) -> bool {
        self.0 & 8 != 0
    }
    /// Only the camera and the microphone. An answer for the screen counts once and is never kept: what is
    /// on it changes, and so does what a page may see of it. The same goes for bits this version does not know.
    pub fn can_be_remembered(self) -> bool {
        self.0 != 0 && self.0 & !0b11 == 0
    }

    /// What is being recorded, if there is a picture, a sound or both, and `allowed` was allowed.
    pub fn seen(allowed: Self, picture: bool, sound: bool) -> Self {
        let part = |on: bool, bits: u32, otherwise: u32| match allowed.0 & bits {
            _ if !on => 0,
            0 => otherwise,
            known => known,
        };
        Self(part(picture, 0b1010, 0b0010) | part(sound, 0b0101, 0b0001))
    }

    /// The same in a sentence.
    pub fn sentence(self) -> String {
        let used: Vec<&str> = [(self.camera(), "the camera"), (self.microphone(), "the microphone"), (self.screen(), "your screen"), (self.sound(), "this computer's sound")]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect();
        match used.split_last() {
            None => String::new(),
            Some((one, [])) => format!("Uses {one}"),
            Some((last, others)) => format!("Uses {} and {last}", others.join(", ")),
        }
    }
}

type Table = HashMap<String, HashMap<String, String>>;

#[derive(Default)]
pub struct Sites {
    table: RwLock<Table>,
    /// Sites that may open in a space although they have another one, until Caliburn is closed.
    staying: Mutex<HashSet<(SpaceId, String)>>,
    /// Hosts whose https version failed in this session.
    http_only: Mutex<HashSet<String>>,
    /// Sites and extensions that run at full speed, as last told to Chromium (addresses).
    trusted: Mutex<HashSet<String>>,
}

/// The part of a host name that has one owner: `www.a.co.uk` → `a.co.uk`, `me.github.io` as it is.
/// That is also what Chromium keeps in a process of its own.
pub fn site_of(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    psl::domain_str(&host).map(str::to_string).unwrap_or(host)
}

/// The user's own programs on this computer.
pub fn is_this_computer(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost") || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn content_type(key: &str) -> Option<ContentSettingTypes> {
    Some(match key {
        COOKIES => ContentSettingTypes::COOKIES,
        JAVASCRIPT => ContentSettingTypes::JAVASCRIPT,
        NOTIFICATIONS => ContentSettingTypes::NOTIFICATIONS,
        LOCATION => ContentSettingTypes::GEOLOCATION,
        POPUPS => ContentSettingTypes::POPUPS,
        _ => return None,
    })
}

/// Chromium's own name for a permission that pages ask the user for.
fn answered(key: &str) -> Option<&'static str> {
    match key {
        NOTIFICATIONS => Some("notifications"),
        LOCATION => Some("geolocation"),
        _ => None,
    }
}

fn tell(context: &RequestContext, host: &str, key: &str, value: Option<&str>) {
    let Some(kind) = content_type(key) else { return };
    let value = match value {
        Some("allow") => ContentSettingValues::ALLOW,
        Some("block") => ContentSettingValues::BLOCK,
        _ => ContentSettingValues::DEFAULT,
    };
    for url in [format!("https://{host}/"), format!("http://{host}/")] {
        // Cookies are decided by the cookie's own site, everything else by the page.
        context.set_content_setting(Some(&url.as_str().into()), Some(&url.as_str().into()), kind, value);
    }
}

fn address_of(site: &str) -> String {
    format!("https://{site}/")
}

fn strict() -> bool {
    crate::services::try_get().is_none_or(|s| s.config().privacy.strict_unknown_sites)
}

/// Allow or forbid V8 to turn a site's JavaScript into machine code. That is where most of Chromium's
/// exploited holes are. `None` is every site without a setting of its own.
fn set_compiler(context: &RequestContext, address: Option<&str>, value: ContentSettingValues) {
    let address = address.map(CefString::from);
    for kind in [ContentSettingTypes::JAVASCRIPT_JIT, ContentSettingTypes::JAVASCRIPT_OPTIMIZER] {
        context.set_content_setting(address.as_ref(), address.as_ref(), kind, value);
    }
}

fn general_rules(context: &RequestContext, config: &Config) {
    let set = |name: &str, fill: &dyn Fn(&Value) -> bool| {
        let Some(mut value) = value_create() else { return };
        // CEF refuses the call (returning 0, no message) unless `error` points at a
        // real string, so it must not be `CefString::default()`.
        let mut error = CefString::from("");
        if !fill(&value) || context.set_preference(Some(&name.into()), Some(&mut value), Some(&mut error)) != 1 {
            eprintln!("caliburn: {name} could not be set: {error}");
        }
    };
    // Calls still work, but a page cannot use them to learn the computer's address at home.
    set("webrtc.ip_handling_policy", &|v| v.set_string(Some(&"default_public_interface_only".into())) == 1);
    // 1 = block third-party cookies, 0 = allow.
    set("profile.cookie_controls_mode", &|v| v.set_int(i32::from(config.privacy.block_third_party_cookies)) == 1);
    let compiler = if config.privacy.strict_unknown_sites { ContentSettingValues::BLOCK } else { ContentSettingValues::ALLOW };
    set_compiler(context, None, compiler);
}

impl Sites {
    pub fn load(db: &Database) -> Self {
        let mut table = Table::new();
        for (host, key, value) in db.site_settings().unwrap_or_default() {
            table.entry(host).or_default().insert(key, value);
        }
        Self { table: RwLock::new(table), ..Self::default() }
    }

    /// Tell the first space everything. After the engine started.
    pub fn apply(&'static self, config: &Arc<Config>) {
        *self.trusted.lock().unwrap_or_else(|e| e.into_inner()) = self.known_now();
        let config = config.clone();
        contexts::every(move |context| self.teach(context, &config));
    }

    /// Everything a space has to know before it opens a page.
    pub fn teach(&self, context: &RequestContext, config: &Config) {
        for (host, settings) in self.table.read().unwrap_or_else(|e| e.into_inner()).iter() {
            for (key, value) in settings {
                tell(context, host, key, Some(value));
            }
        }
        general_rules(context, config);
        let trusted = self.trusted.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for address in &trusted {
            set_compiler(context, Some(address), ContentSettingValues::ALLOW);
        }
    }

    /// Does this host run at full speed, with every permission to ask for?
    pub fn trusts(&self, host: &str) -> bool {
        let site = site_of(host);
        match self.get(&site, TRUST).as_deref() {
            Some("allow") => true,
            Some("block") => false,
            _ => is_this_computer(host) || !strict() || self.trusted.lock().is_ok_and(|t| t.contains(&address_of(&site))),
        }
    }

    /// Tell Chromium which sites the user knows: those they said so of, those they saved a bookmark or a
    /// login for, and the well-known ones. A page can bring about none of this.
    pub fn trust_changed(&self) {
        let now = self.known_now();
        let mut told = self.trusted.lock().unwrap_or_else(|e| e.into_inner());
        let changes: Vec<(String, bool)> = told.difference(&now).map(|s| (s.clone(), false)).chain(now.difference(&told).map(|s| (s.clone(), true))).collect();
        *told = now;
        drop(told);
        contexts::every(move |context| {
            for (address, trusted) in &changes {
                set_compiler(context, Some(address), if *trusted { ContentSettingValues::ALLOW } else { ContentSettingValues::DEFAULT });
            }
        });
    }

    fn known_now(&self) -> HashSet<String> {
        let (bookmarks, logins) = {
            let db = db();
            (db.list_bookmarks("").unwrap_or_default(), db.credentials(None).unwrap_or_default())
        };
        let known = bookmarks.iter().map(|b| b.url.as_str()).chain(logins.iter().map(|l| l.origin.as_str())).map(host_of);
        let mut now = self.known_sites(known);
        // Also one that is being installed right now.
        now.extend(crate::services::get().extensions.ids().iter().map(|id| format!("chrome-extension://{id}/")));
        now
    }

    /// Addresses of the sites that may run at full speed.
    fn known_sites(&self, hosts: impl Iterator<Item = String>) -> HashSet<String> {
        let table = self.table.read().unwrap_or_else(|e| e.into_inner());
        let said = |site: &str| table.get(site).and_then(|s| s.get(TRUST)).map(String::as_str);
        let mut sites: HashSet<String> = hosts.filter(|h| !h.is_empty()).map(|h| site_of(&h)).collect();
        sites.extend(crate::well_known::WELL_KNOWN.iter().map(|s| s.to_string()));
        sites.extend(table.keys().filter(|site| said(site) == Some("allow")).cloned());
        sites.extend(["localhost", "127.0.0.1", "[::1]"].map(String::from));
        sites.retain(|site| said(site) != Some("block"));
        sites.iter().flat_map(|site| [address_of(site), format!("http://{site}/")]).collect()
    }

    /// The settings that count for every site changed.
    pub fn apply_global(&self, config: &Arc<Config>) {
        let config = config.clone();
        contexts::every(move |context| general_rules(context, &config));
    }

    pub fn get(&self, host: &str, key: &str) -> Option<String> {
        self.table.read().ok()?.get(host)?.get(key).cloned()
    }

    pub fn set(&self, host: &str, key: &str, value: Option<&str>) {
        if host.is_empty() {
            return;
        }
        self.remember(host, key, value);
        if let Err(err) = db().set_site_setting(host, key, value) {
            eprintln!("caliburn: a site setting was not saved: {err:#}");
        }
        {
            let (host, key, value) = (host.to_string(), key.to_string(), value.map(str::to_string));
            contexts::every(move |context| tell(context, &host, &key, value.as_deref()));
        }
        if let (None, Some(kind)) = (value, answered(key)) {
            contexts::ask_again(host.to_string(), kind);
        }
        if key == TRUST {
            self.trust_changed();
        }
        if key == SPACE {
            self.staying.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, site)| site != host);
        }
    }

    fn remember(&self, host: &str, key: &str, value: Option<&str>) {
        let mut table = self.table.write().unwrap_or_else(|e| e.into_inner());
        match value {
            Some(value) => drop(table.entry(host.to_string()).or_default().insert(key.into(), value.into())),
            None => {
                if let Some(settings) = table.get_mut(host) {
                    settings.remove(key);
                }
            }
        }
    }

    /// The space a site always opens in.
    pub fn space_of(&self, site: &str) -> Option<SpaceId> {
        let space = self.get(site, SPACE)?.parse().ok()?;
        crate::services::try_get().is_none_or(|s| s.spaces.exists(space)).then_some(space)
    }

    /// The space `url` belongs in, if it is asked for in another one: in `space`, on the page `current`.
    /// A site that is there already stays, and so does one the user wants there after all.
    pub fn other_space(&self, url: &str, space: SpaceId, current: &str) -> Option<SpaceId> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return None;
        }
        let site = site_of(&host_of(url));
        let other = self.space_of(&site).filter(|s| *s != space)?;
        let here = site_of(&host_of(current)) == site || self.staying.lock().unwrap_or_else(|e| e.into_inner()).contains(&(space, site));
        (!here).then_some(other)
    }

    /// Let the site of `url` open in `space` after all, until Caliburn is closed.
    pub fn stay(&self, url: &str, space: SpaceId) {
        self.staying.lock().unwrap_or_else(|e| e.into_inner()).insert((space, site_of(&host_of(url))));
    }

    /// A space was deleted, and with it in the database that sites open there.
    pub fn forget_space(&self, space: SpaceId) {
        let space = space.to_string();
        for settings in self.table.write().unwrap_or_else(|e| e.into_inner()).values_mut() {
            settings.retain(|key, value| key != SPACE || *value != space);
        }
    }

    /// Is blocking on for the page at `url`?
    pub fn shield_on(&self, url: &str) -> bool {
        crate::services::try_get().is_none_or(|s| s.config().privacy.adblock_enabled)
            && self.get(&host_of(url), SHIELD).as_deref() != Some("off")
    }

    pub fn popups_allowed(&self, url: &str) -> bool {
        url.starts_with("caliburn://") || self.get(&host_of(url), POPUPS).as_deref() == Some("allow")
    }

    /// The remembered answer to a camera/microphone request, if there is one for all of it.
    pub fn media_choice(&self, origin: &str, wanted: Recording) -> Option<bool> {
        if !wanted.can_be_remembered() {
            return None;
        }
        let host = host_of(origin);
        let wanted = [(wanted.camera(), CAMERA), (wanted.microphone(), MICROPHONE)];
        let answers: Vec<Option<String>> = wanted.iter().filter(|(w, _)| *w).map(|(_, key)| self.get(&host, key)).collect();
        if answers.iter().any(|a| a.as_deref() == Some("block")) {
            return Some(false);
        }
        (!answers.is_empty() && answers.iter().all(|a| a.as_deref() == Some("allow"))).then_some(true)
    }

    /// The site the user knows that this host could be mistaken for.
    pub fn imitated(&self, host: &str) -> Option<String> {
        let site = site_of(host);
        if host.is_empty() || is_this_computer(host) || self.get(&site, GENUINE).is_some() {
            return None;
        }
        let known = self.trusted.lock().unwrap_or_else(|e| e.into_inner());
        let known = known.iter().filter_map(|address| address.strip_prefix("https://").map(|a| a.trim_end_matches('/')));
        crate::lookalike::imitated(host, known.chain(crate::well_known::OFTEN_FAKED.iter().copied())).map(str::to_string)
    }

    /// These hosts must ask again before they record.
    pub fn ask_again(&self, hosts: &HashSet<String>) {
        for host in hosts {
            for key in [CAMERA, MICROPHONE] {
                if self.get(host, key).as_deref() == Some("allow") {
                    self.set(host, key, None);
                }
            }
        }
    }

    pub fn zoom(&self, url: &str, default: f64) -> f64 {
        self.get(&host_of(url), ZOOM).and_then(|z| z.parse().ok()).filter(|z| (0.25..=5.0).contains(z)).unwrap_or(default)
    }

    /// What to do with an address that may be plain http.
    pub fn without_encryption(&self, url: &str) -> Plain {
        let fixed = || (crate::services::try_get().is_none_or(|s| s.config().privacy.https_upgrade)).then(|| plain(url));
        let allowed = || self.http_only.lock().is_ok_and(|hosts| hosts.contains(&host_of(url)));
        match fixed() {
            None | Some(Plain::Open) => Plain::Open,
            Some(_) if allowed() => Plain::Open,
            Some(other) => other,
        }
    }

    /// The user goes on without encryption, on this host and until Caliburn is closed.
    pub fn allow_http(&self, url: &str) {
        if let Ok(mut hosts) = self.http_only.lock() {
            hosts.insert(host_of(url));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plain {
    /// Not plain http, or not on the public web, or the user said yes.
    Open,
    /// Try this https address first.
    Upgrade(String),
    /// Nothing to try: https lives on another port than the one that was asked for.
    Ask,
}

fn plain(url: &str) -> Plain {
    let Ok(mut parsed) = url::Url::parse(url) else { return Plain::Open };
    // `.test` is for one's own tests, and an onion address is encrypted by the network it is in.
    let own = |host: &str| [".test", ".onion"].iter().any(|s| host.trim_end_matches('.').ends_with(s));
    if parsed.scheme() != "http" || !crate::system::net::is_public(&parsed) || parsed.host_str().is_none_or(own) {
        return Plain::Open;
    }
    if parsed.port().is_some() || parsed.set_scheme("https").is_err() {
        return Plain::Ask;
    }
    Plain::Upgrade(parsed.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_never_left_unnamed() {
        let seen = |allowed, picture, sound| Recording::seen(Recording(allowed), picture, sound);
        assert_eq!(seen(0b11, true, true).sentence(), "Uses the camera and the microphone");
        assert_eq!(seen(0b11, false, true).sentence(), "Uses the microphone");
        assert_eq!(seen(0b1100, true, true).sentence(), "Uses your screen and this computer's sound");
        assert_eq!(seen(0b1111, true, true).sentence(), "Uses the camera, the microphone, your screen and this computer's sound");
        // Chromium reports a picture or a sound that nobody remembers having allowed: it is shown all the same.
        assert!(seen(0, true, false).camera() && seen(0, false, true).microphone() && seen(0b1000, true, true).microphone());
        assert_eq!(seen(0b1111, false, false).sentence(), "");
    }

    #[test]
    fn a_site_opens_in_its_own_space_unless_it_is_there_already() {
        let sites = Sites::default();
        sites.remember("bank.test", SPACE, Some("2"));
        let other = |url: &str, space, current: &str| sites.other_space(url, space, current);
        for url in ["https://bank.test/", "http://bank.test/", "https://www.bank.test/pay?to=1", "https://BANK.test/"] {
            assert_eq!(other(url, 1, "https://news.test/"), Some(2), "{url}");
            assert_eq!(other(url, 1, ""), Some(2), "{url}");
            assert_eq!(other(url, 2, "https://news.test/"), None, "it is where it belongs");
        }
        for url in ["https://news.test/", "https://bank.test.news.test/", "https://mybank.test/", "caliburn://newtab/", "about:blank", "file:///bank.test"] {
            assert_eq!(other(url, 1, ""), None, "{url}");
        }
        // Its own links on a page that is open here do not lead away.
        assert_eq!(other("https://www.bank.test/next", 1, "https://bank.test/"), None);
        sites.stay("https://bank.test/x", 1);
        assert_eq!(other("https://bank.test/", 1, ""), None, "the user wants it here");
        assert_eq!(other("https://bank.test/", 3, ""), Some(2), "but only here");
        sites.forget_space(2);
        assert_eq!(other("https://bank.test/", 3, ""), None);
    }

    #[test]
    fn no_public_site_opens_without_encryption_unasked() {
        assert_eq!(plain("http://example.com/a?b#c"), Plain::Upgrade("https://example.com/a?b#c".into()));
        assert_eq!(plain("http://1.1.1.1/"), Plain::Upgrade("https://1.1.1.1/".into()));
        assert_eq!(plain("http://example.com:8080/"), Plain::Ask);
        for url in ["https://example.com/", "http://localhost/", "http://router.lan/", "http://192.168.1.1/", "http://192.168.1.1:8080/", "http://nas/", "caliburn://newtab/"] {
            assert_eq!(plain(url), Plain::Open, "{url}");
        }
        let sites = Sites::default();
        sites.allow_http("http://example.com/");
        assert_eq!(sites.without_encryption("http://example.com/other"), Plain::Open);
        assert_eq!(sites.without_encryption("http://example.com:8080/"), Plain::Open);
        assert_ne!(sites.without_encryption("http://www.example.com/"), Plain::Open, "another host is another decision");
    }

    #[test]
    fn a_remembered_camera_or_microphone_never_answers_for_the_screen() {
        let sites = Sites::default();
        sites.remember("meet.test", CAMERA, Some("allow"));
        sites.remember("meet.test", MICROPHONE, Some("allow"));
        // 4 = the computer's sound, 8 = the screen, 16 = something newer than this code.
        for bits in [4, 8, 12, 1 | 4, 2 | 8, 0b1111, 16, 0] {
            assert_eq!(sites.media_choice("https://meet.test/", Recording(bits)), None, "{bits}");
            assert!(!Recording(bits).can_be_remembered(), "{bits}");
        }
    }

    #[test]
    fn an_unknown_site_is_strict_until_the_user_makes_it_theirs() {
        let sites = Sites::default();
        let know = |hosts: &[&str]| *sites.trusted.lock().unwrap() = sites.known_sites(hosts.iter().map(|h| h.to_string()));
        know(&["shop.example.co.uk"]);
        assert!(sites.trusts("www.youtube.com") && sites.trusts("accounts.google.com"));
        assert!(sites.trusts("www.example.co.uk"), "a bookmark or a login covers the owner's whole site");
        assert!(!sites.trusts("other.co.uk") && !sites.trusts("co.uk"));
        assert!(!sites.trusts("evil.test") && !sites.trusts("youtube.com.evil.test") && !sites.trusts("youtube-login.com"));
        // Hosts where anybody can have a page are not one site.
        know(&["friend.github.io"]);
        assert!(sites.trusts("friend.github.io") && !sites.trusts("stranger.github.io"));
        assert!(sites.trusts("localhost") && sites.trusts("127.0.0.1") && !sites.trusts("192.168.1.1"));

        sites.remember("youtube.com", TRUST, Some("block"));
        sites.remember("evil.test", TRUST, Some("allow"));
        sites.remember("localhost", TRUST, Some("block"));
        know(&["www.youtube.com"]);
        assert!(!sites.trusts("www.youtube.com"), "the user's word counts more than a bookmark");
        assert!(sites.trusts("a.evil.test"));
        assert!(!sites.trusts("localhost") && !sites.trusted.lock().unwrap().contains("http://localhost/"));
    }

    #[test]
    fn well_known_sites_have_one_owner() {
        for site in crate::well_known::WELL_KNOWN {
            assert_eq!(site_of(&format!("www.{site}")), *site);
        }
    }

    #[test]
    fn choices_are_remembered_per_host() {
        let sites = Sites::default();
        let (mic, cam, both) = (Recording(1), Recording(2), Recording(3));
        assert_eq!(sites.media_choice("https://meet.test/", both), None);
        sites.remember("meet.test", CAMERA, Some("allow"));
        assert_eq!(sites.media_choice("https://meet.test/", cam), Some(true));
        assert_eq!(sites.media_choice("https://meet.test/", both), None, "the microphone was never decided");
        sites.remember("meet.test", MICROPHONE, Some("block"));
        assert_eq!(sites.media_choice("https://meet.test/", both), Some(false));
        assert_eq!(sites.media_choice("https://meet.test/", mic), Some(false));
        sites.remember("meet.test", MICROPHONE, None);
        assert_eq!(sites.get("meet.test", MICROPHONE), None);
        sites.remember("a.test", ZOOM, Some("1.25"));
        assert_eq!((sites.zoom("https://a.test/x", 1.0), sites.zoom("https://b.test/", 0.9)), (1.25, 0.9));
        sites.remember("a.test", ZOOM, Some("900"));
        assert_eq!(sites.zoom("https://a.test/x", 1.0), 1.0);
    }
}
