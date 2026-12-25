//! Installed Chromium extensions.
//!
//! CEF has no API to load extensions any more; Caliburn uses the browser-level
//! DevTools command `Extensions.loadUnpacked` over its private pipe. Loads do
//! not outlive the process, so every enabled extension is loaded again at
//! start (its stored data is kept by Chromium). Disabling goes through a tiny
//! helper extension, because unloading over DevTools would erase that data.
//!
//! What is installed is one list for the whole profile. But an extension runs in
//! each space on its own, with its own storage, and knows only the tabs there:
//! to it, the other spaces do not exist.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};

use super::crx::{self, Info};
use crate::cef_engine::{View, ViewId, cdp, contexts, pipe};
use crate::services::{self, db};
use crate::spaces::{SpaceId, own_key};
use crate::storage::browser_db::ChromeExtensionRecord;
use crate::storage::db::now;

pub const HELPER_ID: &str = "oeebhpgpnhnggafakcghhgagkjdccnhn";
const HELPER_FILES: [(&str, &str); 3] = [
    ("manifest.json", include_str!("helper/manifest.json")),
    ("host.html", include_str!("helper/host.html")),
    ("host.js", include_str!("helper/host.js")),
];
const STORE: &str = "https://clients2.google.com/service/update2/crx";
const MAX_PACKAGE: usize = 256 << 20;
/// Which version of [`crx::shim_mark`] the background scripts of a space were registered with.
pub const WORKERS: &str = "extension-workers";
/// For tabs Chromium has not numbered (yet).
const UNKNOWN_TAB: i64 = 1 << 30;

/// A tab as extensions see it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TabInfo {
    pub view: ViewId,
    pub url: String,
    pub title: String,
    pub active: bool,
    pub pinned: bool,
    pub muted: bool,
    pub audible: bool,
    pub loading: bool,
    pub sleeping: bool,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub record: ChromeExtensionRecord,
    pub info: Info,
    pub error: Option<String>,
    /// What it is in the space that was asked about.
    pub here: Here,
}

/// An extension in one space.
#[derive(Debug, Clone, Default)]
pub struct Here {
    pub loaded: bool,
    pub badge: String,
    /// `action.setPopup`: `Some("")` means "no pop-up".
    popup: Option<String>,
    listens: HashSet<String>,
    error: Option<String>,
}

/// What belongs to one space whose extensions were started.
#[derive(Default)]
struct Room {
    helper: Option<View>,
    here: HashMap<String, Here>,
    tabs: Vec<TabInfo>,
    /// `(view, Chromium's tab number)`.
    numbers: Vec<(ViewId, i64)>,
}

impl Room {
    fn number(&self, view: ViewId) -> i64 {
        self.numbers.iter().find(|(v, _)| *v == view).map_or(UNKNOWN_TAB + i64::from(view), |(_, n)| *n)
    }
}

impl Entry {
    pub fn popup_url(&self) -> Option<String> {
        let page = self.here.popup.clone().or_else(|| self.info.popup.clone()).filter(|p| !p.is_empty())?;
        Some(self.url(&page))
    }

    pub fn url(&self, page: &str) -> String {
        format!("chrome-extension://{}/{}", self.record.id, page.trim_start_matches('/'))
    }
}

/// For `caliburn://extensions`.
#[derive(Debug, Serialize)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
    pub pinned: bool,
    pub unpacked: bool,
    pub options: bool,
    pub icon: Option<String>,
    pub permissions: Vec<String>,
    pub error: Option<String>,
}

pub struct Manager {
    dir: PathBuf,
    entries: Mutex<Vec<Entry>>,
    rooms: Mutex<HashMap<SpaceId, Room>>,
    listed: Once,
    /// Installs, updates and removals one at a time.
    work: tokio::sync::Mutex<()>,
}

fn load(space: SpaceId, dir: &Path) -> Result<String> {
    let reply = contexts::in_space(space, || pipe::call("Extensions.loadUnpacked", json!({ "path": dir })))?;
    Ok(reply["id"].as_str().context("Chromium did not load the extension")?.to_string())
}

async fn evaluate(view: &View, code: String) -> Result<Value> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let params = json!({ "expression": code, "awaitPromise": true, "returnByValue": true });
    cdp::call(view, None, "Runtime.evaluate", params, move |reply| drop(tx.send(reply)));
    let reply = tokio::time::timeout(Duration::from_secs(10), rx).await.context("no answer")??.map_err(anyhow::Error::msg)?;
    if let Some(error) = reply.get("exceptionDetails") {
        bail!("{}", error.pointer("/exception/description").and_then(Value::as_str).unwrap_or("the helper failed"));
    }
    Ok(reply.pointer("/result/value").cloned().unwrap_or(Value::Null))
}

async fn ask(helper: &View, call: &str) -> Result<Value> {
    for _ in 0..50 {
        if evaluate(helper, "typeof caliburn === 'object'".into()).await.is_ok_and(|v| v == true) {
            return evaluate(helper, format!("caliburn.{call}")).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("the extension helper is not ready")
}

fn entry_for(record: ChromeExtensionRecord) -> Entry {
    match crx::info(Path::new(&record.dir)) {
        Ok(info) => Entry { record, info, error: None, here: Here::default() },
        Err(err) => Entry { info: Info { name: record.name.clone(), ..Info::default() }, record, error: Some(format!("{err:#}")), here: Here::default() },
    }
}

fn data_url(path: &Path) -> Option<String> {
    use base64::Engine as _;
    let bytes = std::fs::read(path).ok().filter(|b| b.len() < 512 << 10)?;
    let mime = crate::system::favicons::sniff(&bytes)?.0;
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

impl Manager {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, entries: Mutex::default(), rooms: Mutex::default(), listed: Once::new(), work: tokio::sync::Mutex::new(()) }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lock order: the entries before the rooms.
    fn rooms(&self) -> MutexGuard<'_, HashMap<SpaceId, Room>> {
        self.rooms.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, id: &str, f: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.lock().iter_mut().find(|e| e.record.id == id) {
            f(entry);
        }
        crate::app::on_ui_thread(|app| app.extensions_changed());
    }

    fn change_here(&self, space: SpaceId, id: &str, f: impl FnOnce(&mut Here)) {
        if let Some(room) = self.rooms().get_mut(&space) {
            f(room.here.entry(id.to_string()).or_default());
        }
        crate::app::on_ui_thread(|app| app.extensions_changed());
    }

    /// What is installed, and how it is in this space.
    pub fn entries(&self, space: SpaceId) -> Vec<Entry> {
        let mut entries = self.lock().clone();
        if let Some(room) = self.rooms().get(&space) {
            for entry in &mut entries {
                entry.here = room.here.get(&entry.record.id).cloned().unwrap_or_default();
            }
        }
        entries
    }

    pub fn get(&self, space: SpaceId, id: &str) -> Option<Entry> {
        self.entries(space).into_iter().find(|e| e.record.id == id)
    }

    fn listed(&self, id: &str) -> Option<Entry> {
        self.lock().iter().find(|e| e.record.id == id).cloned()
    }

    /// Everything that is installed or about to be, and Caliburn's helper.
    pub fn ids(&self) -> HashSet<String> {
        let mut ids: HashSet<String> = self.lock().iter().map(|e| e.record.id.clone()).collect();
        ids.extend(db().chrome_extensions().unwrap_or_default().into_iter().map(|r| r.id));
        ids.insert(HELPER_ID.into());
        ids
    }

    pub fn rows(&self, space: SpaceId) -> Vec<Row> {
        self.entries(space)
            .into_iter()
            .map(|e| Row {
                permissions: crx::describe(&e.info),
                icon: e.info.icon.as_deref().and_then(data_url),
                options: e.info.options.is_some(),
                unpacked: e.record.source == "unpacked",
                id: e.record.id,
                name: e.record.name,
                version: e.record.version,
                description: e.record.description,
                enabled: e.record.enabled,
                pinned: e.record.pinned,
                error: e.error.or(e.here.error),
            })
            .collect()
    }

    /// Read what is installed. Once, before the first is loaded.
    fn list(&self) {
        self.listed.call_once(|| {
            self.clean_up();
            let records = db().chrome_extensions().unwrap_or_default();
            for record in records {
                // Only what Caliburn itself unpacked; a developer's folder is left as it is.
                if record.source == "store"
                    && let Err(err) = crx::refresh(Path::new(&record.dir))
                {
                    eprintln!("caliburn: {} was not brought up to date: {err:#}", record.name);
                }
                self.put(entry_for(record));
            }
        });
    }

    /// Whether there is anything to start in this space.
    pub fn wanted_in(&self, space: SpaceId) -> bool {
        let allowed = services::get().spaces.get(space).is_some_and(|s| s.extensions);
        allowed && !pipe::is_closed() && db().chrome_extensions().is_ok_and(|all| !all.is_empty())
    }

    /// Load what is installed into a space. Blocking; before the space's first page.
    pub fn start(&'static self, space: SpaceId) {
        self.list();
        if let Err(err) = self.ensure_helper(space) {
            eprintln!("caliburn: the extension helper did not start: {err:#}");
        }
        for entry in self.entries(space).into_iter().filter(|e| e.record.enabled && e.error.is_none()) {
            self.load_here(space, &entry);
        }
        let awake = services::get().runtime.block_on(async {
            self.wake(space).await?;
            self.renew_workers(space).await
        });
        if let Err(err) = awake {
            eprintln!("caliburn: extensions may still run an old background script: {err:#}");
        }
        self.number_tabs(space);
        crate::app::on_ui_thread(|app| app.extensions_changed());
    }

    fn load_here(&self, space: SpaceId, entry: &Entry) -> Option<String> {
        let error = load(space, Path::new(&entry.record.dir)).err().map(|err| format!("{err:#}"));
        if let Some(room) = self.rooms().get_mut(&space) {
            let here = room.here.entry(entry.record.id.clone()).or_default();
            here.loaded = error.is_none();
            here.error = error.clone();
        }
        error
    }

    /// The spaces whose extensions run.
    fn started(&self) -> Vec<SpaceId> {
        self.rooms().iter().filter(|(_, room)| room.helper.is_some()).map(|(space, _)| *space).collect()
    }

    /// List an extension. Before it is loaded: its worker calls the bridge as soon as it starts, and an
    /// unknown caller is turned away. The user chose it, so its code runs at full speed.
    fn put(&self, entry: Entry) {
        let mut entries = self.lock();
        match entries.iter_mut().find(|e| e.record.id == entry.record.id) {
            Some(listed) => *listed = entry,
            None => entries.push(entry),
        }
        drop(entries);
        if let Some(services) = services::try_get() {
            services.sites.trust_changed();
        }
    }

    /// Close the helper pages before the engine shuts down.
    pub fn stop(&self) {
        let rooms = std::mem::take(&mut *self.rooms());
        rooms.into_values().filter_map(|room| room.helper).for_each(|view| view.close());
    }

    /// The space is deleted, or wants no extensions any more. What they stored there goes with it.
    pub fn stop_in(&'static self, space: SpaceId) {
        let Some(room) = self.rooms().remove(&space) else { return };
        services::get().runtime.spawn(async move {
            let Some(helper) = room.helper else { return };
            for id in room.here.into_iter().filter(|(_, here)| here.loaded).map(|(id, _)| id) {
                if let Err(err) = ask(&helper, &format!("setEnabled({}, false)", json!(id))).await {
                    eprintln!("caliburn: an extension did not stop: {err:#}");
                }
            }
            helper.close();
            crate::app::on_ui_thread(|app| app.extensions_changed());
        });
    }

    fn ensure_helper(&self, space: SpaceId) -> Result<()> {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        if self.rooms().get(&space).is_some_and(|room| room.helper.is_some()) {
            return Ok(());
        }
        let dir = self.dir.join("caliburn-helper");
        std::fs::create_dir_all(&dir)?;
        for (name, text) in HELPER_FILES {
            std::fs::write(dir.join(name), text)?;
        }
        let id = load(space, &dir)?;
        if id != HELPER_ID {
            bail!("unexpected helper id {id}");
        }
        let view = View::out_of_sight(space, &format!("chrome-extension://{HELPER_ID}/host.html"));
        self.rooms().entry(space).or_default().helper = Some(view);
        Ok(())
    }

    /// Chromium remembers in every space that an extension was switched off there.
    async fn wake(&self, space: SpaceId) -> Result<()> {
        let loaded: Vec<String> = self.entries(space).into_iter().filter(|e| e.here.loaded).map(|e| e.record.id).collect();
        if !loaded.is_empty() {
            self.ask_helper(space, format!("wake({})", json!(loaded))).await?;
        }
        Ok(())
    }

    /// Chromium keeps a service worker's script and security policy from when it
    /// was registered. Switching the extension off and on registers it anew and
    /// keeps its data. Needed once in each space after Caliburn's own part in it changed.
    async fn renew_workers(&self, space: SpaceId) -> Result<()> {
        let (key, now) = (own_key(WORKERS, space), crx::shim_mark());
        if db().setting(&key)?.is_some_and(|known| known == now) {
            return Ok(());
        }
        let loaded: Vec<String> = self.entries(space).into_iter().filter(|e| e.here.loaded && e.record.source == "store").map(|e| e.record.id).collect();
        for on in [false, true] {
            for id in &loaded {
                self.ask_helper(space, format!("setEnabled({}, {on})", json!(id))).await?;
            }
            if !on && !loaded.is_empty() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        db().set_setting(&key, &now)
    }

    /// Call a function of a space's helper page.
    async fn ask_helper(&self, space: SpaceId, call: String) -> Result<Value> {
        let view = self.rooms().get(&space).and_then(|room| room.helper.clone()).context("the extension helper is not running")?;
        ask(&view, &call).await
    }

    // ---------------- Installing ----------------

    /// Install from the Chrome Web Store, after asking the user.
    pub async fn install(&'static self, id: &str) -> Result<()> {
        if !crx::valid_id(id) {
            bail!("this is not an extension address");
        }
        let _one = self.work.lock().await;
        if self.listed(id).is_some_and(|e| e.error.is_none()) {
            bail!("it is already installed");
        }
        let file = download(&format!("{STORE}?response=redirect&prodversion={}&acceptformat=crx3&x=id%3D{id}%26uc", chromium_version())).await?;
        let staged = self.stage(id, file).await?;
        let info = crx::info(&staged)?;
        if !crate::app::confirm_extension(&info).await {
            let _ = std::fs::remove_dir_all(&staged);
            return Ok(());
        }
        let target = self.place(id, &info.version, &staged)?;
        self.finish(id, "store", target, info).await
    }

    /// Check and unpack a download into a temporary folder.
    async fn stage(&self, id: &str, file: Vec<u8>) -> Result<PathBuf> {
        let unique: String = crate::vault::random::<6>()?.iter().map(|b| format!("{b:02x}")).collect();
        let (staged, id) = (self.dir.join(format!("staging-{unique}")), id.to_string());
        tokio::task::spawn_blocking(move || {
            let unpacked = crx::open(&file, &id)
                .and_then(|p| crx::unpack(p.zip, &staged).map(|()| p))
                .and_then(|p| crx::adapt(&staged, &p.public_key));
            match unpacked {
                Ok(()) => Ok(staged),
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&staged);
                    Err(err)
                }
            }
        })
        .await?
    }

    fn place(&self, id: &str, version: &str, staged: &Path) -> Result<PathBuf> {
        let version: String = version.chars().filter(|c| c.is_ascii_digit() || *c == '.').take(40).collect();
        let target = self.dir.join(id).join(if version.is_empty() { "0" } else { &version });
        if target.exists() {
            std::fs::remove_dir_all(&target)?;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(staged, &target)?;
        Ok(target)
    }

    async fn finish(&'static self, id: &str, source: &str, dir: PathBuf, info: Info) -> Result<()> {
        let record = ChromeExtensionRecord {
            id: id.into(),
            name: info.name.clone(),
            version: info.version.clone(),
            description: info.description.clone(),
            dir: dir.to_string_lossy().into(),
            source: source.into(),
            enabled: true,
            pinned: true,
            installed_at: now(),
        };
        let before = self.listed(id);
        self.put(Entry { record: record.clone(), info, error: None, here: Here::default() });
        let name = record.name.clone();
        if pipe::is_closed() {
            // The first one. Chromium was started without the means to run any.
            db().put_chrome_extension(&record)?;
            crate::app::on_ui_thread(move |app| {
                app.extensions_changed();
                app.toast(&format!("{name} was added. It starts the next time you open Caliburn."));
            });
            return Ok(());
        }
        let owned = id.to_string();
        let error = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            let spaces = services::get().spaces.all();
            for space in contexts::open_spaces().into_iter().filter(|id| spaces.iter().any(|s| s.id == *id && s.extensions)) {
                self.ensure_helper(space)?;
                if let Some(entry) = self.get(space, &owned)
                    && let Some(error) = self.load_here(space, &entry)
                {
                    return Ok(Some(error));
                }
            }
            Ok(None)
        })
        .await?
        .unwrap_or_else(|err| Some(format!("{err:#}")));
        if let Some(error) = error {
            // It must not run where the list does not name it. What it has stored goes at the end.
            self.switch_off(id).await;
            match before {
                Some(old) => self.put(old),
                None => self.lock().retain(|e| e.record.id != id),
            }
            bail!("{error}");
        }
        db().put_chrome_extension(&record)?;
        for space in self.started() {
            // It stays off where an earlier attempt switched it off.
            self.ask_helper(space, format!("setEnabled({}, true)", json!(id))).await?;
            self.wake(space).await?;
            self.number_tabs(space);
        }
        crate::app::on_ui_thread(move |app| {
            app.extensions_changed();
            app.toast(&format!("{name} was added. Reload open pages to use it there."));
        });
        Ok(())
    }

    /// Developer mode: load a folder as it is.
    pub async fn install_unpacked(&'static self, dir: PathBuf) -> Result<()> {
        let _one = self.work.lock().await;
        let info = crx::info(&dir)?;
        if !crate::app::confirm_extension(&info).await {
            return Ok(());
        }
        self.finish(&crx::unpacked_id(&dir)?, "unpacked", dir, info).await
    }

    pub async fn set_enabled(&'static self, id: &str, enabled: bool) -> Result<()> {
        let _one = self.work.lock().await;
        let pinned = self.listed(id).context("the extension is not installed")?.record.pinned;
        // Spaces that are not open go by the list when they are.
        if enabled {
            for space in self.started() {
                if let Err(err) = self.enable_in(space, id).await {
                    // In all of them or in none.
                    self.switch_off(id).await;
                    return Err(err);
                }
            }
        } else {
            self.switch_off(id).await;
        }
        db().set_chrome_extension_flags(id, enabled, pinned)?;
        self.change(id, |e| {
            e.record.enabled = enabled;
            e.error = None;
        });
        Ok(())
    }

    async fn enable_in(&'static self, space: SpaceId, id: &str) -> Result<()> {
        let Some(entry) = self.get(space, id) else { return Ok(()) };
        if entry.here.loaded {
            return self.ask_helper(space, format!("setEnabled({}, true)", json!(id))).await.map(drop);
        }
        if let Some(error) = tokio::task::spawn_blocking(move || self.load_here(space, &entry)).await? {
            bail!("{error}");
        }
        self.wake(space).await
    }

    /// Switch it off in every space where it runs, also if one of them does not answer.
    async fn switch_off(&self, id: &str) {
        for space in self.started() {
            if self.get(space, id).is_some_and(|entry| entry.here.loaded)
                && let Err(err) = self.ask_helper(space, format!("setEnabled({}, false)", json!(id))).await
            {
                eprintln!("caliburn: an extension did not stop: {err:#}");
            }
        }
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        let entry = self.listed(id).context("the extension is not installed")?;
        db().set_chrome_extension_flags(id, entry.record.enabled, pinned)?;
        self.change(id, |e| e.record.pinned = pinned);
        Ok(())
    }

    /// Remove the extension, its data and (for store extensions) its files.
    pub async fn remove(&'static self, id: &str) -> Result<()> {
        let _one = self.work.lock().await;
        self.listed(id).context("the extension is not installed")?;
        // In a space that is closed its data goes when Caliburn is closed or started, see `contexts::tidy`.
        for space in self.started() {
            let Some(entry) = self.get(space, id).filter(|e| e.error.is_none()) else { continue };
            if !entry.here.loaded {
                // Chromium only erases the data of extensions it knows.
                let entry = entry.clone();
                if let Some(error) = tokio::task::spawn_blocking(move || self.load_here(space, &entry)).await? {
                    bail!("{error}");
                }
            }
            if let Err(err) = self.forget_uninstall_url(space, &entry).await {
                eprintln!("caliburn: {} may open a page as it goes: {err:#}", entry.record.name);
            }
            let owned = id.to_string();
            tokio::task::spawn_blocking(move || contexts::in_space(space, || pipe::call("Extensions.uninstall", json!({ "id": owned })))).await??;
            if let Some(room) = self.rooms().get_mut(&space) {
                room.here.remove(id);
            }
        }
        db().delete_chrome_extension(id)?;
        self.lock().retain(|e| e.record.id != id);
        let folder = self.dir.join(id);
        if folder.exists() {
            let _ = std::fs::remove_dir_all(folder);
        }
        crate::app::on_ui_thread(|app| app.extensions_changed());
        Ok(())
    }

    /// Clear `runtime.setUninstallURL`. Chromium would open that page in a window
    /// of its own, outside Caliburn. Only the extension itself may clear it, so one
    /// of its files is opened out of sight: the manifest, which runs no code.
    async fn forget_uninstall_url(&'static self, space: SpaceId, entry: &Entry) -> Result<()> {
        // A disabled extension's files cannot be opened, yet its page would be.
        // Switched on whatever Caliburn believes: Chromium can disable one itself.
        self.ask_helper(space, format!("setEnabled({}, true)", json!(entry.record.id))).await?;
        let url = entry.url("manifest.json");
        let view = View::out_of_sight(space, &url);
        let ready = "location.protocol === 'chrome-extension:' && typeof chrome?.runtime?.setUninstallURL === 'function'";
        let mut result = Err(anyhow::anyhow!("its page did not open"));
        for attempt in 1..=50 {
            // One asked for while the extension was still switching on is refused for good.
            if attempt % 10 == 0 {
                view.load(&url);
            }
            if evaluate(&view, ready.into()).await.is_ok_and(|v| v == true) {
                result = evaluate(&view, "chrome.runtime.setUninstallURL('').then(() => true)".into()).await.map(drop);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        view.close();
        result
    }

    /// Bring store extensions up to date. New versions start with the next
    /// launch of Caliburn, so nothing changes under an open page.
    pub async fn update_all(&'static self) {
        // From the database: it already names versions that start next time.
        let installed = db().chrome_extensions().unwrap_or_default();
        for record in installed.into_iter().filter(|r| r.source == "store") {
            if let Err(err) = self.update(&record).await {
                eprintln!("caliburn: {} was not updated: {err:#}", record.name);
            }
        }
    }

    async fn update(&'static self, old: &ChromeExtensionRecord) -> Result<()> {
        let (id, have) = (old.id.as_str(), old.version.as_str());
        let query = format!(
            "{STORE}?response=updatecheck&prodversion={}&acceptformat=crx3&x=id%3D{id}%26v%3D{have}%26uc",
            chromium_version()
        );
        let answer = download(&query).await?;
        let Some((version, url)) = update_in(&String::from_utf8_lossy(&answer)) else { return Ok(()) };
        if !super::userscripts::store::version_newer(&version, have) {
            return Ok(());
        }
        let _one = self.work.lock().await;
        let staged = self.stage(id, download(&url).await?).await?;
        let info = crx::info(&staged)?;
        if !crx::additions(&crx::info(Path::new(&old.dir))?, &info).is_empty() {
            // Asking for more than before needs the user's consent again.
            if !crate::app::confirm_extension(&info).await {
                let _ = std::fs::remove_dir_all(&staged);
                return Ok(());
            }
        }
        let dir = self.place(id, &info.version, &staged)?;
        let record = ChromeExtensionRecord {
            name: info.name.clone(),
            version: info.version.clone(),
            description: info.description.clone(),
            dir: dir.to_string_lossy().into(),
            ..old.clone()
        };
        db().put_chrome_extension(&record)?;
        Ok(())
    }

    /// Delete folders of versions that are no longer used.
    fn clean_up(&self) {
        let used: HashSet<PathBuf> = db().chrome_extensions().unwrap_or_default().into_iter().map(|r| r.dir.into()).collect();
        for folder in std::fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()) {
            let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with("staging-") {
                let _ = std::fs::remove_dir_all(&folder);
            } else if crx::valid_id(&name) {
                for version in std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.path()) {
                    if !used.contains(&version) {
                        let _ = std::fs::remove_dir_all(version);
                    }
                }
            }
        }
    }

    // ---------------- Tabs, buttons and events ----------------

    /// The page an extension means, if it is in the extension's space.
    pub fn view_of(&self, space: SpaceId, tab: i64) -> Option<ViewId> {
        let rooms = self.rooms();
        let room = rooms.get(&space)?;
        room.tabs.iter().map(|t| t.view).find(|v| room.number(*v) == tab)
    }

    /// `tabs.Tab` objects of a space, with addresses only where the extension may see them.
    pub fn tabs_for(&self, space: SpaceId, entry: &Entry) -> Vec<Value> {
        let rooms = self.rooms();
        let Some(room) = rooms.get(&space) else { return Vec::new() };
        room.tabs.iter().enumerate().map(|(index, tab)| describe_tab(room, entry, tab, index)).collect()
    }

    /// The tabs of a space changed: remember them and tell its extensions that listen.
    pub fn set_tabs(&'static self, space: SpaceId, new: Vec<TabInfo>) {
        let entries = self.entries(space);
        let (events, unnumbered) = {
            let mut rooms = self.rooms();
            let room = rooms.entry(space).or_default();
            if room.tabs == new {
                return;
            }
            let old = std::mem::replace(&mut room.tabs, new);
            let listeners = entries.iter().filter(|e| e.here.loaded && !e.here.listens.is_empty());
            let events: Vec<_> = listeners.map(|entry| (entry.record.id.clone(), events(room, entry, &old))).collect();
            (events, room.helper.is_some() && room.tabs.iter().any(|t| room.number(t.view) >= UNKNOWN_TAB))
        };
        if unnumbered {
            self.number_tabs(space);
        }
        for (id, events) in events {
            for (event, args) in events {
                self.send(space, &id, event, args);
            }
        }
    }

    fn send(&'static self, space: SpaceId, id: &str, event: &'static str, args: Value) {
        let call = format!("send({}, {}, {args})", json!(id), json!(event));
        services::get().runtime.spawn(async move {
            if let Err(err) = self.ask_helper(space, call).await {
                eprintln!("caliburn: an extension was not told about a tab: {err:#}");
            }
        });
    }

    /// The toolbar button of an extension without a pop-up was clicked.
    pub fn click(&'static self, space: SpaceId, id: &str) {
        let Some(entry) = self.get(space, id) else { return };
        let tab = self.tabs_for(space, &entry).into_iter().find(|t| t["active"] == true);
        self.send(space, id, "clicked", json!([tab]));
    }

    /// Learn Chromium's number for each open page of a space.
    fn number_tabs(&'static self, space: SpaceId) {
        services::get().runtime.spawn(async move {
            // Let pages that are just opening register first.
            tokio::time::sleep(Duration::from_millis(400)).await;
            let Ok(Value::Object(targets)) = self.ask_helper(space, "tabs()".into()).await else { return };
            let views = crate::app::tab_views().await;
            let mut numbers = Vec::new();
            for view in views.into_iter().filter(|v| v.space == space) {
                let (tx, rx) = tokio::sync::oneshot::channel();
                cdp::call(&view, None, "Target.getTargetInfo", json!({}), move |reply| drop(tx.send(reply)));
                let Ok(Ok(Ok(reply))) = tokio::time::timeout(Duration::from_secs(5), rx).await else { continue };
                let number = reply.pointer("/targetInfo/targetId").and_then(Value::as_str).and_then(|t| targets.get(t)?.as_i64());
                if let Some(number) = number {
                    numbers.push((view.id, number));
                }
            }
            if let Some(room) = self.rooms().get_mut(&space) {
                room.numbers = numbers;
            }
        });
    }

    pub(super) fn listen(&self, space: SpaceId, id: &str, event: &str) {
        if ["clicked", "activated", "updated", "created", "removed"].contains(&event)
            && let Some(room) = self.rooms().get_mut(&space)
        {
            room.here.entry(id.to_string()).or_default().listens.insert(event.to_string());
        }
    }

    /// `action.setBadgeText` / `setPopup`.
    pub(super) fn set_action(&self, space: SpaceId, id: &str, name: &str, details: &Value) {
        match name {
            "setBadgeText" => {
                let text: String = details["text"].as_str().unwrap_or_default().chars().take(4).collect();
                self.change_here(space, id, |e| e.badge = text);
            }
            "setPopup" => {
                let own = format!("chrome-extension://{id}/");
                let page = details["popup"].as_str().unwrap_or_default();
                let page = page.strip_prefix(&own).unwrap_or(page).to_string();
                if !page.contains("://") {
                    self.change_here(space, id, |e| e.popup = Some(page));
                }
            }
            _ => {}
        }
    }
}

fn describe_tab(room: &Room, entry: &Entry, tab: &TabInfo, index: usize) -> Value {
    let has = |p: &str| entry.info.permissions.iter().any(|x| x == p);
    let visible = has("tabs")
        || (tab.active && has("activeTab"))
        || entry.info.hosts.iter().any(|h| {
            h == "<all_urls>"
                || super::userscripts::matcher::pattern_regex(h)
                    .and_then(|r| regex::Regex::new(&r).ok())
                    .is_some_and(|r| r.is_match(&tab.url))
        });
    let mut out = json!({
        "id": room.number(tab.view), "index": index, "windowId": 1, "active": tab.active, "highlighted": tab.active,
        "selected": tab.active, "pinned": tab.pinned, "audible": tab.audible, "discarded": tab.sleeping,
        "autoDiscardable": true, "incognito": false, "groupId": -1, "mutedInfo": { "muted": tab.muted },
        "status": if tab.loading { "loading" } else { "complete" },
    });
    if visible {
        out["url"] = tab.url.as_str().into();
        out["title"] = tab.title.as_str().into();
    }
    out
}

fn events(room: &Room, entry: &Entry, old: &[TabInfo]) -> Vec<(&'static str, Value)> {
    let (new, mut out) = (&room.tabs, Vec::new());
    for (index, tab) in new.iter().enumerate() {
        let id = room.number(tab.view);
        let before = old.iter().find(|t| t.view == tab.view);
        let described = describe_tab(room, entry, tab, index);
        if before.is_none() {
            out.push(("created", json!([described])));
        }
        if tab.active && !before.is_some_and(|b| b.active) {
            out.push(("activated", json!([{ "tabId": id, "windowId": 1 }])));
        }
        if let Some(before) = before {
            let mut change = serde_json::Map::new();
            if before.loading != tab.loading {
                change.insert("status".into(), described["status"].clone());
            }
            for (key, changed) in [("url", before.url != tab.url), ("title", before.title != tab.title)] {
                if changed && let Some(value) = described.get(key) {
                    change.insert(key.into(), value.clone());
                }
            }
            if before.audible != tab.audible {
                change.insert("audible".into(), tab.audible.into());
            }
            if before.pinned != tab.pinned {
                change.insert("pinned".into(), tab.pinned.into());
            }
            if !change.is_empty() {
                out.push(("updated", json!([id, change, described])));
            }
        }
    }
    for tab in old.iter().filter(|t| !new.iter().any(|n| n.view == t.view)) {
        out.push(("removed", json!([room.number(tab.view), { "windowId": 1, "isWindowClosing": false }])));
    }
    out.retain(|(event, _)| entry.here.listens.contains(*event));
    out
}

fn chromium_version() -> String {
    format!("{}.0.0.0", cef::sys::CHROME_VERSION_MAJOR)
}

async fn download(url: &str) -> Result<Vec<u8>> {
    if !url.starts_with("https://") {
        bail!("only https downloads are allowed");
    }
    let client = crate::system::plain_client(Duration::from_secs(300))?;
    let mut response = client.get(url).send().await.context("the Chrome Web Store cannot be reached")?.error_for_status()?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        bail!("the Chrome Web Store has no version of this extension for Caliburn");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_PACKAGE {
            bail!("the package is too large");
        }
    }
    Ok(body)
}

/// `(version, address)` in the store's answer to an update check.
fn update_in(xml: &str) -> Option<(String, String)> {
    let tag = xml.split("<updatecheck").nth(1)?.split('>').next()?;
    let attribute = |name: &str| {
        let value = tag.split(&format!(" {name}=")).nth(1)?;
        let quote = value.chars().next()?;
        Some(value[1..].split(quote).next()?.replace("&amp;", "&"))
    };
    Some((attribute("version")?, attribute("codebase")?)).filter(|(_, url)| url.starts_with("https://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(permissions: &[&str], hosts: &[&str], listens: &[&str]) -> Entry {
        let own = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Entry {
            record: ChromeExtensionRecord {
                id: "a".repeat(32), name: "X".into(), version: "1".into(), description: String::new(), dir: String::new(),
                source: "store".into(), enabled: true, pinned: true, installed_at: 0,
            },
            info: Info { permissions: own(permissions), hosts: own(hosts), popup: Some("p.html".into()), ..Info::default() },
            error: None,
            here: Here { loaded: true, listens: own(listens).into_iter().collect(), ..Here::default() },
        }
    }

    fn tab(view: ViewId, url: &str, active: bool) -> TabInfo {
        TabInfo { view, url: url.into(), active, ..TabInfo::default() }
    }

    #[test]
    fn the_helper_manifest_matches_its_id() {
        use base64::Engine as _;
        let manifest: Value = serde_json::from_str(HELPER_FILES[0].1).unwrap();
        let key = base64::engine::general_purpose::STANDARD.decode(manifest["key"].as_str().unwrap()).unwrap();
        assert_eq!(crx::id_of(&key), HELPER_ID);
    }

    #[test]
    fn update_answers_are_read() {
        let xml = r#"<?xml version="1.0"?><gupdate><app appid="x"><updatecheck _esbAllowlist="false" codebase="https://c.test/a.crx?a=1&amp;b=2" status="ok" version="2.1"/></app></gupdate>"#;
        assert_eq!(update_in(xml), Some(("2.1".into(), "https://c.test/a.crx?a=1&b=2".into())));
        assert_eq!(update_in(r#"<gupdate><app><updatecheck status="noupdate"/></app></gupdate>"#), None);
        assert_eq!(update_in(""), None);
    }

    #[test]
    fn addresses_are_only_shown_with_permission() {
        let m = Manager::new(PathBuf::new());
        m.rooms().entry(1).or_default().tabs = vec![tab(1, "https://a.test/", true), tab(2, "https://b.test/", false)];
        let urls = |e: &Entry| m.tabs_for(1, e).iter().map(|t| t["url"].as_str().map(String::from)).collect::<Vec<_>>();
        assert_eq!(urls(&entry(&[], &[], &[])), [None, None]);
        assert_eq!(urls(&entry(&["activeTab"], &[], &[])), [Some("https://a.test/".into()), None]);
        assert_eq!(urls(&entry(&[], &["*://b.test/*"], &[])), [None, Some("https://b.test/".into())]);
        assert!(urls(&entry(&["tabs"], &[], &[])).iter().all(Option::is_some));
    }

    #[test]
    fn an_extension_knows_only_the_tabs_of_its_space() {
        let m = Manager::new(PathBuf::new());
        let room = |view, url: &str| Room { tabs: vec![tab(view, url, true)], numbers: vec![(view, i64::from(view) * 10)], ..Room::default() };
        m.rooms().extend([(1, room(1, "https://a.test/")), (2, room(2, "https://b.test/"))]);
        let all = entry(&["tabs"], &["<all_urls>"], &[]);
        assert_eq!(m.tabs_for(2, &all).iter().map(|t| t["url"].clone()).collect::<Vec<_>>(), ["https://b.test/"]);
        assert_eq!((m.view_of(2, 20), m.view_of(2, 10), m.view_of(1, 20), m.view_of(3, 10)), (Some(2), None, None, None));
        assert!(m.tabs_for(3, &all).is_empty());
    }

    #[test]
    fn events_reach_only_those_who_listen() {
        let old = [tab(1, "https://a.test/", true)];
        let new = vec![tab(1, "https://a.test/x", false), tab(2, "https://b.test/", true)];
        let room = Room { numbers: vec![(1, 11), (2, 12)], tabs: new, ..Room::default() };
        let told = events(&room, &entry(&["tabs"], &[], &["activated", "updated"]), &old);
        assert_eq!(told.iter().map(|(e, _)| *e).collect::<Vec<_>>(), ["updated", "activated"]);
        assert_eq!(told[0].1[1]["url"], "https://a.test/x");
        assert_eq!(told[1].1[0]["tabId"], 12);
        assert!(events(&room, &entry(&["tabs"], &[], &[]), &old).is_empty());
    }

    #[test]
    fn set_popup_wins_over_the_manifest() {
        let mut e = entry(&[], &[], &[]);
        assert!(e.popup_url().unwrap().ends_with("/p.html"));
        e.here.popup = Some(String::new());
        assert_eq!(e.popup_url(), None);
    }
}
