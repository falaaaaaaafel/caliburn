//! The wall between spaces: to Chromium each space is a profile with a folder of its own.
//!
//! The first space is the profile Chromium starts with. The others are opened when they are first
//! needed, because each one costs memory, and stay open until Caliburn is closed: Chromium gives a
//! profile back only then. Two things happen before the first page of a space opens: the space learns
//! all rules (`Sites::teach`), and its extensions start. What changes later is told to every open one.
//!
//! Everything here runs on CEF's UI thread, or sends itself there.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use cef::*;
use serde_json::Value as Json;

use super::view::lock;
use super::{on_ui, pages, text};
use crate::services;
use crate::spaces::{self, FIRST, Space, SpaceId, folder};

/// How long the first pages of a space wait for its extensions, so that they are covered by them.
const EXTENSION_WAIT: Duration = Duration::from_secs(3);

type Job = Box<dyn FnOnce(&mut RequestContext) + Send>;

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Stage {
    /// Chromium reads its folder.
    Opening,
    /// It knows the rules.
    Ruled,
    /// Its extensions are on their way.
    Starting,
    Ready,
}

struct Open {
    context: RequestContext,
    stage: Stage,
    /// What waits for the rules, and what waits for the extensions, too.
    early: Vec<Job>,
    pages: Vec<Job>,
}

impl Open {
    fn new(context: RequestContext, stage: Stage) -> Self {
        Self { context, stage, early: Vec::new(), pages: Vec::new() }
    }
}

static OPEN: Mutex<Option<HashMap<SpaceId, Open>>> = Mutex::new(None);

// Belongs to one space, and answers the requests that come from no page of it, such as those of an
// extension's service worker.
wrap_request_context_handler! {
    struct SpaceRequests {
        space: SpaceId,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _request_context: Option<&mut RequestContext>) {
            let space = self.space;
            // Not in here: the one who opened it may not have stored it yet.
            on_ui(move || ready(space));
        }

        fn resource_request_handler(
            &self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>,
            _is_navigation: i32, _is_download: i32, request_initiator: Option<&CefString>, _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            pages::bridge_requests(self.space, request, request_initiator)
        }
    }
}

// CEF calls this when it has cleared something. It does so without looking whether there is anything to
// call, and crashes if there is not.
wrap_completion_callback! {
    struct Cleared;

    impl CompletionCallback {}
}

/// Chromium runs, and with it the first space.
pub(super) fn start(chromium: &Path) {
    if let Some(services) = services::try_get() {
        let all = services.spaces.all();
        spaces::sweep(chromium, &all);
        let others: Vec<Space> = all.into_iter().filter(|s| s.id != FIRST).collect();
        tidy(chromium, &others, &services.extensions.ids());
    }
    let Some(mut global) = request_context_get_global_context() else { return };
    pages::register(FIRST, &global);
    // The global context cannot be given a handler. CEF asks the one of a context that shares its storage.
    let shared = request_context_cef_create_context_shared(Some(&mut global), Some(&mut SpaceRequests::new(FIRST)));
    if shared.is_none() {
        eprintln!("caliburn: extensions cannot reach Caliburn from the background");
    }
    lock(&OPEN).get_or_insert_default().insert(FIRST, Open::new(shared.unwrap_or(global), Stage::Ruled));
}

/// Chromium has read the folder of a space.
fn ready(space: SpaceId) {
    let opening = |open: &&Open| open.stage == Stage::Opening;
    let context = lock(&OPEN).as_ref().and_then(|open| open.get(&space)).filter(opening).map(|o| o.context.clone());
    let Some(mut context) = context else { return };
    pages::register(space, &context);
    if let Some(services) = services::try_get() {
        services.sites.teach(&context, &services.config());
    }
    let (early, pages) = {
        let mut open = lock(&OPEN);
        let Some(open) = open.as_mut().and_then(|o| o.get_mut(&space)) else { return };
        open.stage = Stage::Ruled;
        (std::mem::take(&mut open.early), !open.pages.is_empty())
    };
    early.into_iter().for_each(|job| job(&mut context));
    if pages {
        start_extensions(space);
    }
}

fn start_extensions(space: SpaceId) {
    {
        let mut open = lock(&OPEN);
        let Some(open) = open.as_mut().and_then(|o| o.get_mut(&space)).filter(|o| o.stage == Stage::Ruled) else { return };
        open.stage = Stage::Starting;
    }
    let services = services::get();
    if !services.extensions.wanted_in(space) {
        return let_pages_in(space);
    }
    services.runtime.spawn_blocking(move || {
        services.extensions.start(space);
        on_ui(move || let_pages_in(space));
    });
    services.runtime.spawn(async move {
        tokio::time::sleep(EXTENSION_WAIT).await;
        on_ui(move || let_pages_in(space));
    });
}

fn let_pages_in(space: SpaceId) {
    let (mut context, pages) = {
        let mut open = lock(&OPEN);
        let Some(open) = open.as_mut().and_then(|o| o.get_mut(&space)) else { return };
        open.stage = Stage::Ready;
        (open.context.clone(), std::mem::take(&mut open.pages))
    };
    pages.into_iter().for_each(|job| job(&mut context));
}

/// Run `f` with a space's storage, which is opened if it is not, before its extensions run.
/// Never runs for a space that is gone.
pub fn with(space: SpaceId, f: impl FnOnce(&mut RequestContext) + Send + 'static) {
    on_ui(move || when(space, Stage::Ruled, Box::new(f)));
}

/// The same for a page: its extensions run, or had their time.
pub fn for_page(space: SpaceId, f: impl FnOnce(&mut RequestContext) + Send + 'static) {
    on_ui(move || when(space, Stage::Ready, Box::new(f)));
}

fn when(space: SpaceId, stage: Stage, job: Job) {
    // A deleted one stays open until the end, but nothing is opened in it any more.
    if services::try_get().is_some_and(|s| !s.spaces.exists(space)) {
        return;
    }
    let known = lock(&OPEN).as_ref().map(|open| open.contains_key(&space));
    match known {
        // Before the start, or after the end.
        None => return,
        Some(true) => {}
        Some(false) => {
            if !open(space) {
                return;
            }
        }
    }
    let mut context = {
        let mut all = lock(&OPEN);
        let Some(open) = all.as_mut().and_then(|o| o.get_mut(&space)) else { return };
        if open.stage < stage {
            if stage == Stage::Ready { &mut open.pages } else { &mut open.early }.push(job);
            drop(all);
            return if stage == Stage::Ready { start_extensions(space) };
        }
        open.context.clone()
    };
    job(&mut context);
}

fn open(space: SpaceId) -> bool {
    let Some(services) = services::try_get().filter(|s| s.spaces.exists(space)) else { return false };
    let path = services.dir.join("chromium").join(folder(space));
    let settings = RequestContextSettings { cache_path: path.to_string_lossy().as_ref().into(), persist_session_cookies: 1, ..Default::default() };
    let context = request_context_create_context(Some(&settings), Some(&mut SpaceRequests::new(space)));
    // Without a folder of its own it would forget its logins, or worse, share them.
    let Some(context) = context.filter(|c| text(c.cache_path()) == path.to_string_lossy()) else {
        crate::app::notify_error("The space could not be opened.".into());
        return false;
    };
    if let Some(open) = lock(&OPEN).as_mut() {
        open.insert(space, Open::new(context, Stage::Opening));
    }
    true
}

/// The spaces that are open, however far.
pub fn open_spaces() -> Vec<SpaceId> {
    lock(&OPEN).iter().flat_map(HashMap::keys).copied().collect()
}

/// Open a space before its first page asks for it.
pub fn warm(space: SpaceId) {
    for_page(space, |_| {});
}

/// The user lets extensions into a space, or wants none there any more. One that is not open learns it
/// when it opens.
pub fn let_extensions(space: SpaceId, allowed: bool) {
    let extensions = &services::get().extensions;
    if !allowed {
        extensions.stop_in(space);
    } else if lock(&OPEN).as_ref().and_then(|open| open.get(&space)).is_some_and(|o| o.stage == Stage::Ready) && extensions.wanted_in(space) {
        services::get().runtime.spawn_blocking(move || extensions.start(space));
    }
}

/// The commands that load and remove extensions name no space: they act on the profile that Chromium
/// used last, by its own record. Not on CEF's UI thread.
pub fn in_space<T>(space: SpaceId, f: impl FnOnce() -> Result<T>) -> Result<T> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = lock(&TURN);
    use_last(space)?;
    let result = f();
    use_last(FIRST)?;
    result
}

fn use_last(space: SpaceId) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    with(space, move |_| {
        let name = "profile.last_used".into();
        let set = || {
            let mut value = value_create()?;
            value.set_string(Some(&folder(space).as_str().into()));
            // CEF refuses the call unless `error` points at a real string.
            let mut error = CefString::from("");
            let state = preference_manager_get_global()?;
            (state.set_preference(Some(&name), Some(&mut value), Some(&mut error)) == 1
                && state.preference(Some(&name)).is_some_and(|v| text(v.string()) == folder(space)))
            .then_some(())
        };
        let _ = tx.send(set().is_some());
    });
    let done = rx.recv_timeout(Duration::from_secs(20)).context("the space did not open")?;
    ensure!(done, "Chromium does not let an extension into this space");
    Ok(())
}

/// Run `f` for the storage of every open space. The others learn everything when they are opened.
pub fn every(f: impl Fn(&RequestContext) + Send + 'static) {
    on_ui(move || {
        let ready: Vec<RequestContext> =
            lock(&OPEN).iter().flat_map(HashMap::values).filter(|o| o.stage != Stage::Opening).map(|o| o.context.clone()).collect();
        ready.iter().for_each(&f);
    });
}

/// Forget every login of these spaces.
pub fn sign_out(spaces: Vec<SpaceId>) {
    each(spaces, |space| match space {
        Ok(context) => {
            if let Some(manager) = context.cookie_manager(None) {
                manager.delete_cookies(None, None, None);
                manager.flush_store(None);
            }
            context.clear_http_auth_credentials(Some(&mut Cleared::new()));
            context.close_all_connections(Some(&mut Cleared::new()));
        }
        Err(folder) => {
            for name in ["Cookies", "Cookies-journal"] {
                let _ = std::fs::remove_file(folder.join(name));
            }
        }
    });
}

pub fn clear_cache(spaces: Vec<SpaceId>) {
    each(spaces, |space| match space {
        Ok(context) => context.clear_http_cache(Some(&mut Cleared::new())),
        Err(folder) => {
            for name in ["Cache", "Code Cache"] {
                let _ = std::fs::remove_dir_all(folder.join(name));
            }
        }
    });
}

/// Run `f` with the storage of each space that is open, and with the folder of each that is not:
/// nobody uses that then, and it stays closed for as long as `f` runs.
fn each(spaces: Vec<SpaceId>, f: impl Fn(Result<&RequestContext, &Path>) + Send + 'static) {
    on_ui(move || {
        let Some(services) = services::try_get() else { return };
        for space in spaces {
            let open = lock(&OPEN).as_ref().and_then(|open| open.get(&space)).map(|o| o.context.clone());
            match &open {
                Some(context) => f(Ok(context)),
                None => f(Err(&services.dir.join("chromium").join(folder(space)))),
            }
        }
    });
}

/// Before `cef::shutdown`, which wants every CEF object released.
pub fn release() {
    // Not while the list is held: letting go of one may ask for it.
    let all = lock(&OPEN).take();
    drop(all);
}

/// What only `Sites` tells Chromium, by Chromium's own names. Not the permissions that a page asks the
/// user for (see `ask_again`): Chromium alone knows the answers.
const RULES: [&str; 5] = ["cookies", "javascript", "javascript_jit", "javascript_optimizer", "popups"];

/// Clean the folders of closed spaces of what removed extensions stored, and of the rules. Chromium
/// writes the rules down, and one that was taken back while a space was closed would come to life again.
/// Without any, the space learns those that count when it opens. The first is never closed while
/// something changes.
pub fn tidy(chromium: &Path, spaces: &[Space], extensions: &HashSet<String>) {
    for space in spaces {
        let folder = chromium.join(folder(space.id));
        if space.id != FIRST {
            rewrite(&folder, without_rules);
        }
        forget_extensions(&folder, extensions);
    }
}

/// The user took back what a site was allowed or refused. Open spaces were told; here the closed ones
/// forget it, with the answers that were given there. `kind`: Chromium's name for it.
pub fn ask_again(host: String, kind: &'static str) {
    let spaces = services::get().spaces.all().iter().map(|s| s.id).collect();
    each(spaces, move |space| {
        if let Err(folder) = space {
            rewrite(folder, |text| without_answer(text, &host, kind));
        }
    });
}

/// Change what Chromium wrote down about a closed space.
fn rewrite(folder: &Path, change: impl Fn(&[u8]) -> Option<Vec<u8>>) {
    let file = folder.join("Preferences");
    let Ok(text) = std::fs::read(&file) else { return };
    // Unreadable: Chromium would begin with new ones, too.
    let cleaned = change(&text).context("unreadable").and_then(|clean| if clean == text { Ok(()) } else { crate::profiles::write_atomic(&file, &clean) });
    if let Err(err) = cleaned {
        eprintln!("caliburn: a space starts with new preferences: {err:#}");
        let _ = std::fs::remove_file(&file);
    }
}

fn forget_extensions(folder: &Path, installed: &HashSet<String>) {
    for (place, before, after) in [
        ("Local Extension Settings", "", ""),
        ("Sync Extension Settings", "", ""),
        ("Managed Extension Settings", "", ""),
        ("Storage/ext", "", ""),
        ("IndexedDB", "chrome-extension_", "_0.indexeddb.leveldb"),
        ("IndexedDB", "chrome-extension_", "_0.indexeddb.blob"),
    ] {
        for entry in std::fs::read_dir(folder.join(place)).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_prefix(before).and_then(|n| n.strip_suffix(after)).filter(|id| crate::extensions::crx::valid_id(id));
            if id.is_some_and(|id| !installed.contains(id)) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn without_rules(text: &[u8]) -> Option<Vec<u8>> {
    let mut all: Json = serde_json::from_slice(text).ok()?;
    let profile = all.as_object_mut()?.get_mut("profile").and_then(Json::as_object_mut);
    if let Some(profile) = profile {
        if let Some(rules) = profile.get_mut("content_settings").and_then(|c| c.get_mut("exceptions")).and_then(Json::as_object_mut) {
            rules.retain(|name, _| !RULES.contains(&name.as_str()));
        }
        if let Some(defaults) = profile.get_mut("default_content_setting_values").and_then(Json::as_object_mut) {
            defaults.retain(|name, _| !RULES.contains(&name.as_str()));
        }
    }
    serde_json::to_vec(&all).ok()
}

fn without_answer(text: &[u8], host: &str, kind: &str) -> Option<Vec<u8>> {
    let mut all: Json = serde_json::from_slice(text).ok()?;
    let answers = ["profile", "content_settings", "exceptions", kind].iter().try_fold(&mut all, |at, name| at.get_mut(name));
    if let Some(answers) = answers.and_then(Json::as_object_mut) {
        // `https://a.test:443,*`: who asked, and on whose page.
        answers.retain(|sites, _| services::host_of(sites.split(',').next().unwrap_or_default()) != host);
    }
    serde_json::to_vec(&all).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_answer_that_was_taken_back_is_forgotten() {
        let before = serde_json::json!({ "profile": { "content_settings": { "exceptions": {
            "geolocation": { "https://a.test:443,*": { "setting": 1 }, "http://a.test:80,http://a.test:80": { "setting": 2 }, "https://b.a.test:443,*": { "setting": 1 } },
            "notifications": { "https://a.test:443,*": { "setting": 1 } }
        } } } });
        let after: Json = serde_json::from_slice(&without_answer(before.to_string().as_bytes(), "a.test", "geolocation").unwrap()).unwrap();
        assert_eq!(after, serde_json::json!({ "profile": { "content_settings": { "exceptions": {
            "geolocation": { "https://b.a.test:443,*": { "setting": 1 } },
            "notifications": { "https://a.test:443,*": { "setting": 1 } }
        } } } }));
        // The answers of the user outlive the cleaning at the end.
        assert_eq!(without_rules(before.to_string().as_bytes()), serde_json::to_vec(&before).ok());
        for nothing in [&br#"{"profile":{}}"#[..], b"{}"] {
            assert_eq!(without_answer(nothing, "a.test", "geolocation").as_deref(), Some(nothing));
        }
    }

    #[test]
    fn a_closed_space_forgets_its_rules_and_nothing_else() {
        let before = serde_json::json!({
            "profile": {
                "content_settings": { "exceptions": { "javascript_jit": { "https://evil.test,*": { "setting": 1 } }, "media_engagement": { "a": 1 } } },
                "default_content_setting_values": { "javascript_jit": 2, "other": 1 },
                "name": "x"
            },
            "extensions": { "settings": {} }
        });
        let after: Json = serde_json::from_slice(&without_rules(before.to_string().as_bytes()).unwrap()).unwrap();
        assert_eq!(after, serde_json::json!({
            "profile": {
                "content_settings": { "exceptions": { "media_engagement": { "a": 1 } } },
                "default_content_setting_values": { "other": 1 },
                "name": "x"
            },
            "extensions": { "settings": {} }
        }));
        assert_eq!(without_rules(b"{}").as_deref(), Some(b"{}".as_slice()));
        assert_eq!(without_rules(b"not json"), None);
        assert_eq!(without_rules(b"[1]"), None);
    }

    #[test]
    fn a_removed_extension_leaves_no_storage() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, gone) = ("a".repeat(32), "b".repeat(32));
        let made: Vec<_> = [&kept, &gone]
            .iter()
            .flat_map(|id| [format!("Local Extension Settings/{id}"), format!("IndexedDB/chrome-extension_{id}_0.indexeddb.leveldb")])
            .chain(["IndexedDB/https_a.test_0.indexeddb.leveldb".into()])
            .map(|name| dir.path().join(name))
            .collect();
        made.iter().for_each(|path| std::fs::create_dir_all(path).unwrap());
        forget_extensions(dir.path(), &HashSet::from([kept]));
        assert_eq!(made.iter().map(|path| path.exists()).collect::<Vec<_>>(), [true, true, false, false, true]);
    }
}
