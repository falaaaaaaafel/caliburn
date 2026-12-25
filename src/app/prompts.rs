//! Questions to the user: from pages, from Chromium and from Caliburn itself.
//!
//! One is shown at a time. Questions of a page wait until its tab is in front,
//! so a background tab can neither interrupt nor disguise itself.

use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use cef::*;
use zeroize::Zeroizing;

use super::{App, later, model};
use crate::cef_engine::ViewId;
use crate::cef_engine::client::{DialogKind, Question};
use crate::services;
use crate::sites;
use crate::ui::Prompt;

#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub title: String,
    pub message: String,
    pub lines: Vec<String>,
    /// Label and initial text of a text field.
    pub input: Option<(String, String)>,
    /// Label of a password field.
    pub secret: Option<String>,
    pub accept: String,
    pub reject: String,
    pub danger: bool,
    pub remember: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub input: String,
    pub secret: Zeroizing<String>,
}

type Done = Box<dyn FnOnce(&App, Option<Answer>)>;

struct Request {
    view: Option<ViewId>,
    spec: Spec,
    done: Done,
}

/// A page can bring up its question just as the user clicks twice or hammers on Enter for something
/// else. So a yes counts only when nothing has happened for a moment; saying no is always possible.
#[derive(Default)]
pub struct Calm {
    last: Cell<Option<Instant>>,
    /// When the window lost the keyboard.
    left: Cell<Option<Instant>>,
}

impl Calm {
    const MOMENT: Duration = Duration::from_millis(500);
    /// Input methods with a keyboard of their own take the focus away and give it back at once.
    const BLINK: Duration = Duration::from_millis(100);

    /// The question appeared.
    pub fn disturb(&self, now: Instant) {
        self.last.set(Some(now));
    }

    /// A window that lay over the question may have gone between two clicks.
    pub fn focus(&self, focused: bool, now: Instant) {
        if !focused {
            self.left.set(Some(now));
        } else if self.left.take().is_none_or(|left| now.saturating_duration_since(left) >= Self::BLINK) {
            self.disturb(now);
        }
    }

    /// Whether a yes counts. One that comes too soon starts the moment anew.
    pub fn allows(&self, now: Instant) -> bool {
        let calm = self.last.get().is_none_or(|last| now.saturating_duration_since(last) >= Self::MOMENT);
        if !calm {
            self.disturb(now);
        }
        calm
    }
}

#[derive(Default)]
pub struct Prompts {
    waiting: VecDeque<Request>,
    shown: Option<Request>,
}

impl App {
    /// Ask; `done` gets None for "no". It is not called if the page takes the question back.
    pub(super) fn prompt(&self, view: Option<ViewId>, spec: Spec, done: impl FnOnce(&App, Option<Answer>) + 'static) {
        self.prompts.borrow_mut().waiting.push_back(Request { view, spec, done: Box::new(done) });
        self.next_prompt();
    }

    pub(super) fn has_prompt_for(&self, view: ViewId) -> bool {
        let prompts = self.prompts.borrow();
        prompts.shown.iter().chain(&prompts.waiting).any(|r| r.view == Some(view))
    }

    /// A question is open that no page asked.
    pub(super) fn window_asks(&self) -> bool {
        self.prompts.borrow().shown.as_ref().is_some_and(|r| r.view.is_none())
    }

    pub(super) fn next_prompt(&self) {
        let visible: Vec<ViewId> = {
            let strip = self.strip.borrow();
            strip.panes().iter().filter_map(|id| strip.get(*id)?.view.as_ref().map(|v| v.id)).collect()
        };
        let spec = {
            let mut prompts = self.prompts.borrow_mut();
            let may_show = |r: &Request| r.view.is_none_or(|v| visible.contains(&v));
            // A page's question goes away with its tab and comes back with it.
            if let Some(hidden) = prompts.shown.take_if(|r| !may_show(r)) {
                prompts.waiting.push_front(hidden);
                drop(prompts);
                self.hide_prompt();
                return self.next_prompt_later();
            }
            if prompts.shown.is_some() {
                return;
            }
            let Some(index) = prompts.waiting.iter().position(may_show) else { return };
            let request = prompts.waiting.remove(index);
            let spec = request.as_ref().map(|r| r.spec.clone());
            prompts.shown = request;
            spec
        };
        let Some(spec) = spec else { return };
        self.close_popover();
        self.calm.disturb(Instant::now());
        let shell = self.shell();
        let (label, text) = spec.input.clone().unwrap_or_default();
        shell.set_prompt_input(text.into());
        shell.set_prompt_secret("".into());
        shell.set_prompt_remember(spec.remember);
        shell.set_prompt(Prompt {
            visible: true,
            title: spec.title.into(),
            message: spec.message.into(),
            lines: model(spec.lines.iter().map(|l| l.as_str().into()).collect()),
            has_input: spec.input.is_some(),
            input_label: label.into(),
            has_secret: spec.secret.is_some(),
            secret_label: spec.secret.unwrap_or_default().into(),
            accept: spec.accept.into(),
            reject: spec.reject.into(),
            danger: spec.danger,
            has_remember: spec.remember,
        });
    }

    fn hide_prompt(&self) {
        self.shell().set_prompt(Prompt::default());
        self.ui.invoke_focus_page();
    }

    /// The dialog is created anew for each question, so it has to be gone for a moment.
    fn next_prompt_later(&self) {
        later(Duration::from_millis(30), |app| {
            app.next_prompt();
            app.show_waiting();
        });
    }

    pub(super) fn prompt_answered(&self, yes: bool) {
        if yes && !self.calm.allows(Instant::now()) {
            return;
        }
        let Some(request) = self.prompts.borrow_mut().shown.take() else { return };
        let shell = self.shell();
        let answer = Answer {
            input: shell.get_prompt_input().into(),
            secret: Zeroizing::new(shell.get_prompt_secret().into()),
        };
        shell.set_prompt_secret("".into());
        self.hide_prompt();
        (request.done)(self, yes.then_some(answer));
        self.next_prompt_later();
    }

    /// The page is gone or withdrew its question.
    pub(super) fn forget_prompts(&self, view: ViewId) {
        let shown = {
            let mut prompts = self.prompts.borrow_mut();
            prompts.waiting.retain(|r| r.view != Some(view));
            prompts.shown.take_if(|r| r.view == Some(view)).is_some()
        };
        if shown {
            self.hide_prompt();
            self.next_prompt_later();
        }
    }

    pub(super) fn ask(&self, view: ViewId, question: Question) {
        match question {
            Question::Dialog { kind, origin, message, default, callback } => {
                let site = if origin.is_empty() { "This page".to_string() } else { origin };
                let (title, accept, reject) = match kind {
                    DialogKind::Alert => (format!("{site} says"), "OK", ""),
                    DialogKind::Confirm => (format!("{site} asks"), "OK", "Cancel"),
                    DialogKind::Prompt => (format!("{site} asks"), "OK", "Cancel"),
                    DialogKind::LeavePage => ("Leave this page?".into(), "Leave", "Stay"),
                };
                let input = (kind == DialogKind::Prompt).then(|| (String::new(), default));
                let message = message.chars().take(4000).collect();
                let spec = Spec { title, message, input, accept: accept.into(), reject: reject.into(), ..Default::default() };
                self.prompt(Some(view), spec, move |app, answer| {
                    if kind == DialogKind::LeavePage && answer.is_none() {
                        app.keep_tab(view);
                    }
                    let text = answer.as_ref().map(|a| a.input.clone()).unwrap_or_default();
                    callback.cont(i32::from(answer.is_some()), Some(&text.as_str().into()));
                });
            }
            Question::Permission { origin, what, callback } => {
                let spec = Spec {
                    title: format!("{origin} wants to:"),
                    lines: what.into_iter().map(String::from).collect(),
                    accept: "Allow".into(),
                    reject: "Block".into(),
                    ..Default::default()
                };
                self.prompt(Some(view), spec, move |_, answer| {
                    callback.cont(if answer.is_some() { PermissionRequestResult::ACCEPT } else { PermissionRequestResult::DENY });
                });
            }
            Question::Media { origin, wanted, callback } => {
                let host = services::host_of(&origin);
                let lines: Vec<String> = [
                    (wanted.camera(), "use your camera"),
                    (wanted.microphone(), "use your microphone"),
                    (wanted.screen(), "see everything on your screen, in every window"),
                    (wanted.sound(), "hear every sound this computer plays"),
                ]
                .into_iter()
                .filter(|(asked, _)| *asked)
                .map(|(_, text)| text.to_string())
                .collect();
                if lines.is_empty() {
                    return callback.cancel();
                }
                let remember = wanted.can_be_remembered();
                let spec = Spec {
                    title: format!("{host} wants to:"),
                    lines,
                    accept: "Allow".into(),
                    reject: "Block".into(),
                    danger: !remember,
                    remember,
                    ..Default::default()
                };
                self.prompt(Some(view), spec, move |app, answer| {
                    let allowed = answer.is_some();
                    if remember && app.shell().get_prompt_remember() {
                        let value = Some(if allowed { "allow" } else { "block" });
                        for (wanted, key) in [(wanted.camera(), sites::CAMERA), (wanted.microphone(), sites::MICROPHONE)] {
                            if wanted {
                                app.services.sites.set(&host, key, value);
                            }
                        }
                    }
                    let page = app.views().into_iter().chain(app.popup.borrow().clone()).find(|v| v.id == view);
                    match page.filter(|_| allowed) {
                        Some(page) => {
                            page.let_record(wanted, &host);
                            callback.cont(wanted.0);
                        }
                        // Nobody could tell that a page without a tab records.
                        None => callback.cancel(),
                    }
                });
            }
            Question::Login { host, realm, callback } => {
                let spec = Spec {
                    title: format!("Sign in to {host}"),
                    message: if realm.is_empty() { String::new() } else { format!("The site says: “{}”", realm.chars().take(200).collect::<String>()) },
                    input: Some(("User name".into(), String::new())),
                    secret: Some("Password".into()),
                    accept: "Sign in".into(),
                    reject: "Cancel".into(),
                    ..Default::default()
                };
                self.prompt(Some(view), spec, move |_, answer| match answer {
                    Some(a) => callback.cont(Some(&a.input.as_str().into()), Some(&a.secret.as_str().into())),
                    None => callback.cancel(),
                });
            }
        }
    }

    /// A page wants another program to open a link. Only ever with the user's consent.
    pub(super) fn ask_external(&self, view: ViewId, url: &str) {
        let scheme = url.split(':').next().unwrap_or_default().to_string();
        let page = self.strip.borrow_mut().by_view(view).map(|t| services::host_of(&t.url)).unwrap_or_default();
        let spec = Spec {
            title: "Open another program?".into(),
            message: format!("{} wants to open a “{scheme}” link:\n{}", if page.is_empty() { "This page" } else { &page }, url.chars().take(200).collect::<String>()),
            accept: "Open".into(),
            reject: "Cancel".into(),
            ..Default::default()
        };
        let url = url.to_string();
        // With the tab that asked, not with the one in front.
        self.prompt(Some(view), spec, move |_, answer| {
            if answer.is_some() {
                crate::system::open_external(&url);
            }
        });
    }

    pub(super) fn ask_new_profile(&self) {
        let spec = Spec {
            title: "Add a profile".into(),
            message: "A profile has its own tabs, bookmarks, passwords, extensions and sign-ins. It opens in a window of its own.".into(),
            input: Some(("Name, for example Work".into(), String::new())),
            accept: "Create".into(),
            reject: "Cancel".into(),
            ..Default::default()
        };
        self.prompt(None, spec, |app, answer| {
            let Some(answer) = answer else { return };
            let name = answer.input.trim();
            let number = app.services.profiles.list().len();
            let avatar = crate::profiles::AVATARS[number % crate::profiles::AVATARS.len()];
            let color = crate::profiles::COLORS[number % crate::profiles::COLORS.len()];
            let name = if name.is_empty() { format!("Profile {}", number + 1) } else { name.to_string() };
            let created = app.services.profiles.create(&name, avatar, color).and_then(|p| crate::profiles::launch(&p.id));
            if let Err(err) = created {
                app.error(&format!("The profile could not be created: {err:#}"));
            }
            app.refresh_profile();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_needs_a_calm_moment() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let calm = Calm::default();
        calm.disturb(start);
        // Hammering on Enter never gets through, however long it lasts.
        assert!((1..100).all(|stroke| !calm.allows(after(stroke * 120))));
        assert!(!calm.allows(after(99 * 120 + 499)));
        assert!(calm.allows(after(99 * 120 + 499 + 500)));
    }

    #[test]
    fn a_window_that_was_in_front_disturbs() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let calm = Calm::default();
        calm.focus(false, start);
        calm.focus(true, after(3));
        assert!(calm.allows(after(4)), "only another keyboard");
        calm.focus(false, after(1000));
        calm.focus(true, after(3000));
        assert!(!calm.allows(after(3200)));
        assert!(calm.allows(after(3700)));
    }
}
