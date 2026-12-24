//! Addresses made to be mistaken for a site the user knows.
//!
//! All of this happens on the computer: no address is sent to anybody. It looks at how a name is
//! written, not at what the page shows, so it finds `paypa1.com` and `paypal.com.example`, and not a
//! copy of a bank under a name of its own.

use crate::sites::site_of;

/// Letters of other alphabets that look like a Latin one, and digits that stand in for one.
const LOOKS_LIKE: &[(char, &str)] = &[
    ('a', "аɑαàáâãäåāăąǎạảấầẩẫậắằẳẵặ"), ('b', "ЬƄḃḅɓ"), ('c', "сϲçćĉċč"), ('d', "ԁɗďđḍ"), ('e', "3еҽèéêëēĕėęěẹẻẽếềểễệ"), ('f', "ƒḟ"),
    ('g', "ɡցĝğġģǧ"), ('h', "һհĥħḥ"), ('j', "јϳĵ"), ('k', "кκķḳƙ"), ('l', "1iіıɩιӏɪìíîïĩīĭįǐịỉĺļľŀłḷ|"), ('m', "мṃṁ"), ('n', "ոпñńņňṇŋη"),
    ('o', "0оοօòóôõöøōŏőǒọỏốồổỗộơớờởỡợ"), ('p', "рρṗ"), ('q', "ԛգ"), ('r', "гŕŗřṛ"), ('s', "5ѕśŝşšșṣʂ"), ('t', "тτţťŧțṭ"),
    ('u', "υսùúûüũūŭůűųǔụủưứừửữự"), ('v', "νѵṽṿ"), ('w', "ԝωшŵẁẃẅẉ"), ('x', "хχẋ"), ('y', "уүγýÿŷỳỵỷỹ"), ('z', "źżžẓƶ"),
];

/// What a page that only wants a password likes to have in its name.
const BAIT: &[&str] = &[
    "account", "accounts", "auth", "bank", "billing", "confirm", "help", "helpdesk", "id", "login", "logon", "masuk", "pay", "payment", "recover", "recovery",
    "secure", "security", "service", "signin", "sso", "support", "unlock", "update", "verification", "verify", "wallet",
];

/// How a name looks at a glance: `rnicr0soft` and `microsoft` are the same.
fn glance(name: &str) -> String {
    let plain: String = name
        .chars()
        .flat_map(char::to_lowercase)
        // Accents that are characters of their own.
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| LOOKS_LIKE.iter().find(|(_, twins)| twins.contains(c)).map_or(c, |(letter, _)| *letter))
        .collect();
    plain.replace("rn", "m").replace("vv", "w")
}

fn without_doubles(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if !out.ends_with(c) {
            out.push(c);
        }
    }
    out
}

/// Two neighbouring letters have changed places.
fn is_swapped(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len() != b.len() {
        return false;
    }
    let apart: Vec<usize> = (0..a.len()).filter(|i| a[*i] != b[*i]).collect();
    matches!(apart[..], [i, j] if j == i + 1 && a[i] == b[j] && a[j] == b[i])
}

fn first_label(site: &str) -> &str {
    site.split('.').next().unwrap_or_default()
}

/// The site among `known` that `host` passes itself off as. `known` are sites as `site_of` gives them.
pub fn imitated<'a>(host: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let ascii = host.trim_end_matches('.').to_ascii_lowercase();
    if ascii.starts_with('[') || ascii.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let site = site_of(&ascii);
    let written = idna::domain_to_unicode(&site).0;
    let label = first_label(&written);
    let (short, foreign) = (label.chars().count() < 4, !label.is_ascii());
    let look = glance(label);
    let joined = look.replace('-', "");
    let mut found: Vec<&str> = Vec::new();
    for real in known {
        if real == site {
            return None;
        }
        let name = first_label(real);
        if name.is_empty() || name.starts_with("xn--") || real.parse::<std::net::IpAddr>().is_ok() || !real.contains('.') {
            continue;
        }
        // The same name in another country, or with another ending, is mostly the same owner.
        if name == label {
            return None;
        }
        let model = glance(name);
        let alike = (!short || foreign) && (look == model || (name.len() >= 4 && joined == model.replace('-', "")));
        let slip = name.len() >= 6 && (without_doubles(&look) == without_doubles(&model) || is_swapped(label, name));
        let bait = name.len() >= 4 && label.contains('-') && {
            let parts: Vec<&str> = label.split('-').collect();
            parts.iter().any(|p| glance(p) == model) && parts.iter().any(|p| BAIT.contains(p))
        };
        if alike || slip || bait || stands_in_front(&ascii, real) {
            found.push(real);
        }
    }
    found.into_iter().min_by_key(|real| (!real.ends_with(".com"), real.len(), *real))
}

/// `paypal.com.example.net`, `accounts.google.com-login.example`: the known name is there, but it is not
/// what decides who owns the address.
fn stands_in_front(host: &str, real: &str) -> bool {
    host.match_indices(real).any(|(at, _)| {
        let before = at == 0 || host.as_bytes()[at - 1] == b'.';
        before && matches!(host.as_bytes().get(at + real.len()), Some(b'.' | b'-'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: &[&str] = &[
        "paypal.com", "google.com", "microsoft.com", "netflix.com", "github.com", "apple.com", "x.com", "zoom.us", "live.com", "discord.com", "amazon.com", "bca.co.id",
        "klikbca.com", "tokopedia.com",
    ];

    fn check(host: &str) -> Option<&'static str> {
        // As Chromium writes it in the address.
        let ascii = idna::domain_to_ascii(host).unwrap();
        imitated(&ascii, KNOWN.iter().copied())
    }

    #[test]
    fn fakes_are_found() {
        for (host, real) in [
            ("paypa1.com", "paypal.com"),
            ("www.paypai.com", "paypal.com"),
            ("pаypal.com", "paypal.com"), // a Cyrillic а
            ("pay-pal.com", "paypal.com"),
            ("rnicrosoft.com", "microsoft.com"),
            ("micros0ft.net", "microsoft.com"),
            ("gooogle.com", "google.com"),
            ("gogle.com", "google.com"),
            ("goolge.com", "google.com"),
            ("netfllx.com", "netflix.com"),
            ("gìthub.com", "github.com"),
            ("х.com", "x.com"), // a Cyrillic х
            ("paypal-login.com", "paypal.com"),
            ("secure-paypa1.net", "paypal.com"),
            ("klikbca-verify.xyz", "klikbca.com"),
            ("paypal.com.example.net", "paypal.com"),
            ("accounts.google.com-login.example", "google.com"),
            ("t0kopedia.shop", "tokopedia.com"),
        ] {
            assert_eq!(check(host), Some(real), "{host}");
        }
    }

    #[test]
    fn honest_sites_are_left_alone() {
        for host in [
            "paypal.com", "www.paypal.com", "accounts.google.com", "google.co.id", "www.google.com.hk", "amazon.de", "amazon.com.br", "discard.com", "twitchy.com",
            "example.com", "fax.com", "xx.com", "y.com", "zoo.us", "olive.com", "lives.com", "bca.example", "notgoogle.com", "pineapple.com", "apple-pie.com",
            "127.0.0.1", "[::1]", "localhost", "wikipedia.org", "apartment.com", "münchen.de",
        ] {
            assert_eq!(check(host), None, "{host}");
        }
    }
}
