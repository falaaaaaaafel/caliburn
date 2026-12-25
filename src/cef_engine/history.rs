//! A page's back stack: where "Back" may lead.
//!
//! Every browser starts on an empty document, so the content bridge is in place before the first real
//! one. In most tabs that entry is pruned as soon as the document commits (`View::drop_placeholder`).
//!
//! The home screen is no page, Caliburn draws it itself. In a tab that began there, the empty document
//! at the bottom of the stack stands for it: its address is [`home`], and whoever comes back to it is
//! at the home screen again. The address holds a secret of this run, so that no page can go there.

use std::sync::{Arc, LazyLock, Mutex};

use cef::*;

use super::text;
use super::view::lock;

/// The placeholder a browser is created on.
pub const BLANK: &str = "about:blank";

static HOME: LazyLock<String> = LazyLock::new(|| {
    use aes_gcm::aead::rand_core::RngCore;
    let mut secret = [0u8; 16];
    aes_gcm::aead::OsRng.fill_bytes(&mut secret);
    format!("{BLANK}#{}", secret.iter().map(|b| format!("{b:02x}")).collect::<String>())
});

/// The address that stands for the home screen.
pub fn home() -> &'static str {
    &HOME
}

/// `urls` is the whole stack, oldest first; `current` indexes the shown entry.
fn leads_somewhere(urls: &[String], current: usize) -> bool {
    let Some(previous) = current.checked_sub(1).and_then(|i| urls.get(i)) else { return false };
    let at_home = urls.get(current).is_some_and(|url| url == home());
    // Whoever left a warning for the home screen is not led back into it.
    let warning = ["caliburn://certerror/", "caliburn://insecure/"].iter().any(|page| previous.starts_with(page));
    !(at_home && (previous == BLANK || previous == home() || warning))
}

#[derive(Default)]
struct Stack {
    urls: Vec<String>,
    current: Option<usize>,
}

wrap_navigation_entry_visitor! {
    struct Collect {
        stack: Arc<Mutex<Stack>>,
    }

    impl NavigationEntryVisitor {
        fn visit(&self, entry: Option<&mut NavigationEntry>, current: i32, _index: i32, _total: i32) -> i32 {
            let mut stack = lock(&self.stack);
            if current == 1 {
                stack.current = Some(stack.urls.len());
            }
            stack.urls.push(entry.map(|e| text(e.url())).unwrap_or_default());
            1
        }
    }
}

/// Chromium's answer, narrowed by the rules above. CEF's UI thread only.
pub fn can_go_back(browser: &Browser) -> bool {
    if browser.can_go_back() != 1 {
        return false;
    }
    let Some(host) = browser.host() else { return false };
    let stack = Arc::new(Mutex::new(Stack::default()));
    host.navigation_entries(Some(&mut Collect::new(stack.clone())), 0);
    let stack = lock(&stack);
    // Without the entries, Chromium's answer stands.
    stack.current.is_none_or(|current| leads_somewhere(&stack.urls, current))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "https://example.com/";

    /// What Chromium's controller does with the calls Caliburn makes.
    struct Model {
        urls: Vec<String>,
        current: usize,
    }

    impl Model {
        fn open(url: &str, from_home: bool) -> Self {
            let mut model = Self { urls: vec![if from_home { home() } else { BLANK }.into()], current: 0 };
            if url != home() {
                model.load(url);
            }
            if !from_home {
                // `Page.resetNavigationHistory`
                model.urls = vec![model.urls[model.current].clone()];
                model.current = 0;
            }
            model
        }
        fn load(&mut self, url: &str) {
            self.urls.truncate(self.current + 1);
            self.urls.push(url.into());
            self.current += 1;
        }
        fn back(&mut self) {
            if self.can_go_back() {
                self.current -= 1;
            }
        }
        fn can_go_back(&self) -> bool {
            leads_somewhere(&self.urls, self.current)
        }
        fn here(&self) -> &str {
            &self.urls[self.current]
        }
    }

    #[test]
    fn a_page_opened_at_home_leads_back_home_and_no_further() {
        let mut tab = Model::open(SITE, true);
        assert!(tab.can_go_back());
        tab.back();
        assert_eq!(tab.here(), home());
        assert!(!tab.can_go_back());
        tab.back();
        assert_eq!(tab.here(), home());
    }

    #[test]
    fn a_page_opened_from_a_link_has_nothing_behind_it() {
        let mut tab = Model::open(SITE, false);
        assert!(!tab.can_go_back());
        // The home button.
        tab.load(home());
        assert!(tab.can_go_back(), "back to the page");
        tab.back();
        assert_eq!(tab.here(), SITE);
    }

    #[test]
    fn the_home_screen_ignores_blank_and_repeated_entries() {
        let can_go_back = |urls: &[&str]| {
            let urls: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
            leads_somewhere(&urls, urls.len() - 1)
        };
        assert!(!can_go_back(&[BLANK, home()]));
        assert!(!can_go_back(&[home(), home()]));
        assert!(!can_go_back(&[home()]));
        assert!(!can_go_back(&[SITE, "caliburn://certerror/?id=1", home()]));
        assert!(can_go_back(&[SITE, home()]));
        assert!(can_go_back(&[home(), SITE]));
    }

    #[test]
    fn the_address_of_home_cannot_be_guessed() {
        assert!(home().starts_with("about:blank#") && home().len() == 12 + 32);
        assert_ne!(home(), BLANK);
    }
}
