//! Pages that can only be reached without encryption.
//!
//! Caliburn asks every public site for https. Where that fails it does not fall back in silence:
//! `caliburn://insecure/?url=…&why=…` says so, and only the user can go on. The answer counts for
//! that host until Caliburn is closed (see `sites::Sites::allow_http`).

/// Why https did not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// No answer, or a connection that broke.
    Failed,
    /// There is a certificate, and it is not good.
    Certificate,
    /// The server sent the visitor back to http.
    SentBack,
    /// A form is about to be sent, which cannot be repeated somewhere else.
    Form,
}

impl Why {
    fn name(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Certificate => "certificate",
            Self::SentBack => "sent-back",
            Self::Form => "form",
        }
    }
}

/// Errors that say nothing about https: http would fail the same way, and Chromium's own page
/// explains them better. The numbers are Chromium's `net::Error`.
pub fn is_general(code: i32) -> bool {
    // Stopped; file or download; no such name; offline; no route; blocked by the user or a filter.
    matches!(code, -3 | -22..=-20 | -105 | -106 | -109 | -137)
}

const PAGE: &str = "caliburn://insecure/";

pub fn page_address(url: &str, why: Why) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("url", url).append_pair("why", why.name()).finish();
    format!("{PAGE}?{query}")
}

/// The http address a `caliburn://insecure/` page is about.
pub fn parse_page_address(address: &str) -> Option<String> {
    address.strip_prefix(PAGE)?;
    super::pages::query(address, "url").filter(|url| is_plain(url))
}

/// Only ever go on to a plain http address, whatever the page was opened with.
pub fn is_plain(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "http" && u.host_str().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_stands_for_an_http_address_and_nothing_else() {
        let page = page_address("http://old.example/a?b=c&d#e", Why::Certificate);
        assert_eq!(parse_page_address(&page).as_deref(), Some("http://old.example/a?b=c&d#e"));
        assert_eq!(super::super::pages::query(&page, "why").as_deref(), Some("certificate"));
        for bad in ["https://a.example/", "javascript:alert(1)", "caliburn://settings/", "file:///etc/passwd", ""] {
            assert_eq!(parse_page_address(&page_address(bad, Why::Failed)), None, "{bad}");
        }
        assert_eq!(parse_page_address("https://caliburn.example/?url=http://a.example/"), None);
    }

    #[test]
    fn being_offline_is_not_the_sites_fault() {
        assert!(is_general(-106) && is_general(-105) && is_general(-3));
        // Refused, reset, timed out, protocol error.
        assert!([-102, -101, -118, -107].iter().all(|code| !is_general(*code)));
    }
}
