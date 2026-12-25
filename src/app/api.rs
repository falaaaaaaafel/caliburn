//! `caliburn://<page>/api/<call>`: what Caliburn's own pages can ask for.
//!
//! Runs on a worker thread; the caller was already checked (see `cef_engine::pages`).

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zeroize::Zeroize;

use super::{App, apps, bookmarks::bookmarks_changed, on_every_window, on_ui_thread, open_app_window, passwords, scripts};
use crate::adblock::LISTS;
use crate::cef_engine::{certs, contexts, insecure, nss, pages::Response, widevine};
use crate::config::{self, SEARCH_ENGINES};
use crate::extensions::catalog::CATALOG;
use crate::extensions::userscripts::meta::Kind;
use crate::extensions::userscripts::store;
use crate::importer::{self, Wanted};
use crate::profiles::{self, backup};
use crate::services::{self, db};
use crate::spaces::SpaceId;
use crate::storage::db::{format_relative, now};
use crate::system::{desktop, updater};
use crate::vault::Locked;
use crate::vault::auth::Refused;

/// The calls each page needs, and no others.
fn may_call(page: &str, call: &str, body: &Value) -> bool {
    let calls: &[&str] = match page {
        "certerror" => &["certerror", "certerror/continue"],
        "insecure" => &["insecure/continue"],
        "history" => &["history", "history/delete", "settings/clear"],
        "bookmarks" => &["bookmarks", "bookmarks/save", "bookmarks/delete"],
        "downloads" => &["downloads", "downloads/act", "downloads/clear"],
        "extensions" => &["extensions", "extensions/act", "scripts/act", "scripts/save", "scripts/source"],
        "reader" => &["reader"],
        "welcome" => &["settings", "settings/default-browser", "import/sources", "import/run"],
        "passwords" => &[
            "open", "passwords", "passwords/settings", "passwords/copy-username", "passwords/add", "passwords/lock", "passwords/reveal",
            "passwords/copy", "passwords/edit", "passwords/save", "passwords/delete",
        ],
        // Not the passwords themselves: those have a page of their own.
        "settings" => {
            return ["settings", "apps", "backup", "certificates", "import", "profiles", "sites"].contains(&call.split('/').next().unwrap_or_default())
                || ["open", "passwords", "passwords/manage", "passwords/master", "passwords/settings"].contains(&call);
        }
        _ => &[],
    };
    // Two pages keep a few settings of their own.
    let own_settings = call == "settings/change"
        && matches!(page, "reader" | "extensions")
        && body.as_object().is_some_and(|sections| !sections.is_empty() && sections.keys().all(|section| section == page));
    calls.contains(&call) || own_settings
}

/// `space` is the one the page is in.
pub fn answer(space: SpaceId, page: &str, call: &str, body: &[u8]) -> Response {
    let body = Body::parse(body);
    if !may_call(page, call, &body.0) {
        return Response::error(403, "This page may not do that.");
    }
    match handle(space, call, &body.0) {
        Ok(value) => Response::json(&value),
        Err(err) if err.is::<Locked>() => Response::error(423, "Your passwords are locked."),
        Err(err) if let Some(refused) = err.downcast_ref::<Refused>().copied() => {
            Response { status: 401, ..Response::json(&json!({ "error": refused.to_string(), "need": refused.need(), "wait": passwords::master_wait(refused) })) }
        }
        Err(err) => Response::error(400, &format!("{err:#}")),
    }
}

/// What a page sent. It can hold passwords, so it is wiped when it is no longer needed.
struct Body(Value);

impl Drop for Body {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn wipe(value: &mut Value) {
    match value {
        Value::String(text) => text.zeroize(),
        Value::Array(list) => list.iter_mut().for_each(wipe),
        Value::Object(map) => map.values_mut().for_each(wipe),
        _ => {}
    }
}

impl Body {
    fn parse(bytes: &[u8]) -> Self {
        Self(if bytes.is_empty() { Value::Null } else { serde_json::from_slice(bytes).unwrap_or(Value::Null) })
    }
}

pub(super) fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or_default()
}

pub(super) fn id(body: &Value) -> Result<i64> {
    body["id"].as_i64().context("no id given")
}

fn field<T: DeserializeOwned>(body: &Value, key: &str) -> Result<T> {
    serde_json::from_value(body[key].clone()).with_context(|| format!("bad value for {key}"))
}

pub(super) fn web_address(url: &str) -> Result<String> {
    let parsed = url::Url::parse(url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
    parsed.map(String::from).context("Enter a web address, like https://example.com.")
}

/// Wait for something asynchronous; allowed because this is a blocking thread.
pub(super) fn wait<T>(work: impl Future<Output = T>) -> T {
    services::get().runtime.block_on(work)
}

fn handle(space: SpaceId, call: &str, body: &Value) -> Result<Value> {
    let services = services::get();
    let done = Ok(json!({}));
    match call {
        // ---------------- Certificate errors ----------------
        "certerror" => match certs::refused(id(body)? as u64, text(body, "url")) {
            Some(refused) => Ok(serde_json::to_value(refused)?),
            None => Ok(json!({ "gone": true })),
        },
        "certerror/continue" => match certs::allow(id(body)? as u64, text(body, "url")) {
            Some(url) => Ok(json!({ "url": url })),
            None => bail!("Caliburn cannot continue to this site."),
        },

        // ---------------- Sites without encryption ----------------
        "insecure/continue" => {
            let url = text(body, "url");
            if !insecure::is_plain(url) {
                bail!("Caliburn cannot continue to this address.");
            }
            services.sites.allow_http(url);
            Ok(json!({ "url": url }))
        }

        // ---------------- General ----------------
        "open" => {
            let (url, active) = (text(body, "url").to_string(), body["background"] != true);
            if !["http://", "https://", "caliburn://"].iter().any(|s| url.starts_with(s)) {
                bail!("This address cannot be opened.");
            }
            on_ui_thread(move |app| app.open_tab(&url, active));
            done
        }
        "settings" => settings(),
        "settings/spaces" => Ok(json!({ "here": services.spaces.get(space).map(|s| s.name), "several": services.spaces.all().len() > 1 })),
        "settings/change" => {
            let new = services.config().patched(body).context("These settings are not valid.")?;
            services.set_config(new)?;
            settings()
        }
        "settings/download-folder" => {
            let start = services.config().downloads.download_dir.clone();
            let folder = wait(rfd::AsyncFileDialog::new().set_title("Download folder").set_directory(start).pick_folder());
            if let Some(folder) = folder {
                services.update_config(|c| c.downloads.download_dir = folder.path().to_path_buf());
            }
            settings()
        }
        "settings/default-browser" => {
            desktop::make_default_browser()?;
            settings()
        }
        "settings/update-lists" => {
            let changed = wait(services.adblock.update(true))?;
            services.adblock.rebuild(&services.config().privacy)?;
            Ok(json!({ "changed": changed }))
        }
        "settings/check-updates" => Ok(json!({ "version": wait(updater::check())?, "page": updater::RELEASES_PAGE })),
        "settings/clear" => clear(space, body),
        // ---------------- Certificate authorities ----------------
        "certificates" => {
            let nss = nss::Nss::user()?;
            let status = nss.status();
            // Without certutil there is nothing to list; the page shows what to install.
            let list = if status.available { nss.list()? } else { Vec::new() };
            Ok(json!({ "status": status, "certificates": list, "trust": nss::TRUST }))
        }
        "certificates/install-tool" => {
            nss::install_certutil()?;
            done
        }
        "certificates/import" => {
            let file = wait(
                rfd::AsyncFileDialog::new()
                    .set_title("Import certificate")
                    .add_filter("Certificates", &["crt", "pem", "cer"])
                    .pick_file(),
            );
            let Some(file) = file else { return Ok(json!({ "canceled": true })) };
            let added = nss::Nss::user()?.import(file.path())?;
            Ok(json!({ "added": added }))
        }
        "certificates/remove" => {
            nss::Nss::user()?.remove(text(body, "nickname"))?;
            done
        }
        "sites" => {
            let rows = db().site_settings()?;
            let named = |key: &str, value: String| match value.parse().ok().and_then(|id| services.spaces.get(id)) {
                Some(space) if key == crate::sites::SPACE => space.name,
                _ => value,
            };
            Ok(rows.into_iter().map(|(host, key, value)| json!({ "host": host, "value": named(&key, value), "key": key })).collect())
        }
        "sites/set" => {
            services.sites.set(text(body, "host"), text(body, "key"), body["value"].as_str());
            on_every_window(App::sync);
            done
        }

        // ---------------- Import, profiles, backup ----------------
        "import/sources" => Ok(serde_json::to_value(importer::detect())?),
        "import/run" => {
            let wanted: Wanted = field(body, "wanted")?;
            let source = importer::detect().into_iter().find(|s| s.id == text(body, "id")).context("The browser was not found.")?;
            let harvest = importer::harvest(&source, wanted);
            let mut report = importer::store(harvest, space, &db(), &services.vault)?;
            let tabs = std::mem::take(&mut report.tabs);
            let count = tabs.len();
            on_ui_thread(move |app| {
                app.add_imported_tabs(space, tabs);
            });
            bookmarks_changed();
            let mut value = serde_json::to_value(&report)?;
            value["tabs"] = count.into();
            Ok(value)
        }
        "profiles" => profile_list(),
        "profiles/create" => {
            let name = text(body, "name").trim();
            if name.is_empty() {
                bail!("Give the profile a name.");
            }
            services.profiles.create(name, text(body, "avatar"), text(body, "color"))?;
            on_every_window(App::refresh_profile);
            profile_list()
        }
        "profiles/update" => {
            let name = text(body, "name").trim();
            if name.is_empty() {
                bail!("Give the profile a name.");
            }
            services.profiles.update(text(body, "id"), name, text(body, "avatar"), text(body, "color"))?;
            on_every_window(App::refresh_profile);
            profile_list()
        }
        "profiles/avatar" => {
            let id = text(body, "id");
            let picked = wait(
                rfd::AsyncFileDialog::new()
                    .set_title("Choose a profile picture")
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                    .set_directory(dirs::picture_dir().unwrap_or_default())
                    .pick_file(),
            );
            if let Some(file) = picked {
                services.profiles.set_avatar_from(id, file.path())?;
                on_every_window(App::refresh_profile);
            }
            profile_list()
        }
        "profiles/avatar-reset" => {
            services.profiles.reset_avatar(text(body, "id"))?;
            on_every_window(App::refresh_profile);
            profile_list()
        }
        "profiles/delete" => {
            let id = text(body, "id");
            if id == services.profile_id {
                bail!("This profile is open here. Delete it from another one.");
            }
            services.profiles.delete(id)?;
            on_every_window(App::refresh_profile);
            profile_list()
        }
        "profiles/open" => {
            profiles::launch(text(body, "id"))?;
            done
        }
        "backup/export" => {
            let password = text(body, "password");
            if password.chars().count() < 8 {
                bail!("Use a password with at least 8 characters.");
            }
            // The file holds every password, under one that was just made up. Without any there is nothing to guard.
            let has_logins = !services.vault.accounts(&db(), None)?.is_empty();
            if has_logins {
                passwords::require_once(body)?;
            }
            let profile = services.profile();
            let name = format!("{}.caliburn-backup", crate::downloads::safe_name(&profile.name));
            let file = wait(rfd::AsyncFileDialog::new().set_title("Export profile").set_file_name(name).save_file());
            let Some(file) = file else { return Ok(json!({ "canceled": true })) };
            backup::export(&profile, &services.dir, &db(), &services.vault, password, file.path())?;
            Ok(json!({ "path": file.path() }))
        }
        "backup/import" => {
            let file =
                wait(rfd::AsyncFileDialog::new().set_title("Import profile").add_filter("Caliburn backup", &["caliburn-backup"]).pick_file());
            let Some(file) = file else { return Ok(json!({ "canceled": true })) };
            let profile = backup::import(&services.profiles, text(body, "password"), &std::fs::read(file.path())?)?;
            on_every_window(App::refresh_profile);
            Ok(json!({ "id": profile.id, "name": profile.name }))
        }

        // ---------------- Installed apps ----------------
        "apps" => app_list(),
        "apps/open" => {
            let app = find_app(body)?;
            if app.profile == services.profile_id {
                on_ui_thread(move |_| open_app_window(&app.url, app.space));
            } else {
                let exe = updater::current_exe_path().context("cannot find the Caliburn executable")?;
                std::process::Command::new(exe)
                    .args([format!("--app={}", app.url), format!("--profile={}", app.profile), format!("--space={}", app.space)])
                    .stdin(std::process::Stdio::null())
                    .spawn()
                    .context("the app cannot be started")?;
            }
            done
        }
        "apps/uninstall" => {
            let data = dirs::data_dir().context("there is no data folder")?;
            crate::webapps::uninstall(&data, &find_app(body)?.id)?;
            desktop::refresh_caches(&data);
            on_every_window(|app| {
                apps::forget_installed();
                app.sync_page();
            });
            app_list()
        }

        // ---------------- Passwords ----------------
        _ if call == "passwords" || call.starts_with("passwords/") => passwords::handle(call, body),

        // ---------------- History and bookmarks ----------------
        "history" => {
            let rows = db().list_history(space, text(body, "query"), body["limit"].as_u64().unwrap_or(200).min(5000) as usize)?;
            Ok(rows
                .into_iter()
                .map(|h| {
                    json!({ "id": h.id, "url": h.url, "title": h.title, "visits": h.visit_count,
                            "at": h.last_visited_at, "when": format_relative(h.last_visited_at) })
                })
                .collect())
        }
        "history/delete" => {
            db().delete_history(space, id(body)?)?;
            done
        }
        "bookmarks" => {
            let rows = db().list_bookmarks(text(body, "query"))?;
            Ok(rows.into_iter().map(|b| json!({ "id": b.id, "folder": b.folder, "title": b.title, "url": b.url, "at": b.created_at })).collect())
        }
        "bookmarks/save" => {
            let url = web_address(text(body, "url"))?;
            let title = Some(text(body, "title").trim()).filter(|t| !t.is_empty()).unwrap_or(&url);
            let folder = Some(text(body, "folder").trim()).filter(|f| !f.is_empty()).unwrap_or(crate::storage::db::BOOKMARKS_BAR);
            match body["id"].as_i64() {
                Some(id) => db().update_bookmark(id, title, &url, folder)?,
                None => drop(db().add_bookmark(title, &url, folder)?),
            }
            bookmarks_changed();
            done
        }
        "bookmarks/delete" => {
            db().delete_bookmark(id(body)?)?;
            bookmarks_changed();
            done
        }

        // ---------------- Downloads ----------------
        "downloads" => {
            let rows = services.downloads.rows(500);
            Ok(rows
                .iter()
                .map(|r| {
                    json!({ "id": r.id, "name": r.name, "url": r.url, "path": r.path, "state": r.state, "progress": r.progress(),
                            "detail": r.detail(), "exists": r.exists, "when": format_relative(r.started_at), "speed": r.speed,
                            "threads": r.threads, "sha256": r.sha256, "check": r.check })
                })
                .collect())
        }
        "downloads/act" => {
            let id = id(body)?;
            let path = || -> Result<PathBuf> {
                services.downloads.find(id).map(|r| r.path).context("The download is not in the list.")
            };
            match text(body, "what") {
                "pause" => services.downloads.pause(id),
                "resume" => services.downloads.resume(id),
                "cancel" => services.downloads.cancel(id),
                "open" => desktop::open_path(&path()?),
                "folder" => wait(desktop::show_in_folder(&path()?)),
                "retry" => {
                    if !services.downloads.retry(id) {
                        services.downloads.url(id).context("The download is not in the list.")?;
                        on_ui_thread(move |app| app.download_again(id));
                    }
                }
                "verify" => services.downloads.verify(id, text(body, "expected")),
                "remove" => services.downloads.forget(id)?,
                other => bail!("unknown action {other:?}"),
            }
            on_every_window(App::refresh_downloads);
            done
        }
        "downloads/clear" => {
            services.downloads.forget_since(0)?;
            on_every_window(App::refresh_downloads);
            done
        }

        // ---------------- Extensions and scripts ----------------
        "extensions" => Ok(json!({
            "installed": services.extensions.rows(space).into_iter().map(|r| json!({
                "id": r.id, "name": r.name, "version": r.version, "description": r.description, "enabled": r.enabled,
                "pinned": r.pinned, "unpacked": r.unpacked, "options": r.options, "icon": r.icon,
                "permissions": r.permissions, "error": r.error,
            })).collect::<Vec<_>>(),
            "catalog": CATALOG,
            "scripts": script_list(),
            "config": services.config().extensions,
        })),
        "extensions/act" => {
            let manager = &services.extensions;
            let id = text(body, "id");
            match text(body, "what") {
                "install" => wait(manager.install(id))?,
                "remove" => wait(manager.remove(id))?,
                "enable" => wait(manager.set_enabled(id, body["on"] == true))?,
                "pin" => {
                    manager.set_pinned(id, body["on"] == true)?;
                    on_ui_thread(App::extensions_changed);
                }
                "options" => {
                    let entry = manager.get(space, id).context("The extension is not installed.")?;
                    let page = entry.info.options.as_ref().context("This extension has no options.")?;
                    let url = entry.url(page);
                    on_ui_thread(move |app| app.open_tab_in(space, &url, true));
                }
                "update" => wait(manager.update_all()),
                "load-unpacked" => {
                    if !services.config().extensions.developer_mode {
                        bail!("Turn on developer mode first.");
                    }
                    let folder = wait(rfd::AsyncFileDialog::new().set_title("Load an unpacked extension").pick_folder());
                    if let Some(folder) = folder {
                        wait(manager.install_unpacked(folder.path().to_path_buf()))?;
                    }
                }
                other => bail!("unknown action {other:?}"),
            }
            handle(space, "extensions", &Value::Null)
        }
        "scripts/act" => {
            script_action(body)?;
            handle(space, "extensions", &Value::Null)
        }
        "scripts/source" => {
            let store = services.userscripts.store();
            match body["id"].as_i64() {
                Some(id) => {
                    let item = store.get(id).context("The item no longer exists.")?;
                    let values = db().count_extension_values(id)?;
                    Ok(json!({ "source": item.source, "settings": item.settings, "vars": item.meta.vars, "values": values }))
                }
                None => Ok(json!({ "source": store::template(Kind::parse(text(body, "kind")), None) })),
            }
        }
        "scripts/save" => {
            let id = wait(scripts::save(body["id"].as_i64(), false, text(body, "source"), ""))?;
            Ok(json!({ "id": id }))
        }

        // ---------------- Reader ----------------
        "reader" => Ok(serde_json::to_value(&services.config().reader)?),
        _ => Err(anyhow!("unknown call {call:?}")),
    }
}

fn settings() -> Result<Value> {
    let services = services::get();
    let config = services.config();
    Ok(json!({
        "config": *config,
        "engines": SEARCH_ENGINES.iter().map(|(name, url)| json!({ "name": name, "url": url })).collect::<Vec<_>>(),
        "engine": config.search_engine_index(),
        "accents": config::ACCENT_SWATCHES,
        "zooms": config::ZOOM_LEVELS,
        "lists": LISTS.iter().map(|l| json!({ "id": l.id, "title": l.title, "on": l.enabled(&config.privacy) })).collect::<Vec<_>>(),
        "blocked": services.adblock.total_blocked(),
        "default": desktop::is_default_browser(),
        "version": updater::CURRENT_VERSION,
        "chromium": format!("{}.{}.{}", cef::sys::CHROME_VERSION_MAJOR, cef::sys::CHROME_VERSION_MINOR, cef::sys::CHROME_VERSION_BUILD),
        "data": services.dir,
        "widevine": widevine_status(&config.engine.widevine_path),
    }))
}

/// `active` is what Chromium was given at this start, `found` what the next one would get.
fn widevine_status(custom: &str) -> Value {
    let user_data = services::get().dir.join("chromium");
    json!({
        "active": widevine::registered(),
        "found": widevine::find(custom, &user_data),
        "badPath": !custom.is_empty() && widevine::find(custom, &user_data).is_none_or(|cdm| !cdm.path.starts_with(custom)),
    })
}

fn installed_apps() -> Vec<crate::webapps::WebApp> {
    dirs::data_dir().map(|d| crate::webapps::list(&d)).unwrap_or_default()
}

fn find_app(body: &Value) -> Result<crate::webapps::WebApp> {
    installed_apps().into_iter().find(|a| a.id == text(body, "id")).context("The app is not installed.")
}

fn app_list() -> Result<Value> {
    let services = services::get();
    let data = dirs::data_dir().unwrap_or_default();
    let apps: Vec<Value> = installed_apps()
        .into_iter()
        .map(|a| {
            let icon = std::fs::read(crate::webapps::icon_path(&data, &a.id))
                .ok()
                .map(|b| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(b)));
            let profile = services.profiles.get(&a.profile).map(|p| p.name).unwrap_or_else(|| a.profile.clone());
            json!({ "id": a.id, "name": a.name, "url": a.url, "profile": profile, "icon": icon })
        })
        .collect();
    Ok(json!({ "apps": apps }))
}

fn profile_list() -> Result<Value> {
    let services = services::get();
    let list: Vec<Value> = services
        .profiles
        .list()
        .into_iter()
        .map(|p| {
            json!({ "current": p.id == services.profile_id, "open": services.profiles.in_use(&p.id), "default": p.id == profiles::DEFAULT_ID,
                    "id": p.id, "name": p.name, "avatar": p.avatar, "color": p.color,
                    "image": services.profiles.avatar_data_url(&p.id) })
        })
        .collect();
    Ok(json!({ "profiles": list, "avatars": profiles::AVATARS, "colors": profiles::COLORS }))
}

/// What Caliburn and the sites have stored: in the space `here`, or in all of them.
fn clear(here: SpaceId, body: &Value) -> Result<Value> {
    let only_here = body["here"] == true;
    let spaces = || if only_here { vec![here] } else { services::get().spaces.all().iter().map(|s| s.id).collect() };
    let hours = body["hours"].as_i64().unwrap_or(0);
    let since = if hours > 0 { now() - hours * 3600 } else { 0 };
    if body["history"] == true {
        db().clear_history(only_here.then_some(here), since)?;
        crate::app::forget_icons()?;
    }
    if body["downloads"] == true {
        services::get().downloads.forget_since(since)?;
    }
    if body["cookies"] == true {
        contexts::sign_out(spaces());
    }
    if body["cache"] == true {
        contexts::clear_cache(spaces());
    }
    Ok(json!({}))
}

fn script_list() -> Vec<Value> {
    let store = services::get().userscripts.store();
    store
        .items
        .iter()
        .map(|e| {
            json!({ "id": e.id, "kind": e.kind.as_str(), "name": e.meta.display_name(), "version": e.meta.version, "enabled": e.enabled,
                    "description": e.meta.description, "sites": e.site_summary(), "error": e.error, "source_url": e.source_url,
                    "updates": store::update_sources(e).is_some() })
        })
        .collect()
}

fn script_action(body: &Value) -> Result<()> {
    let services = services::get();
    match text(body, "what") {
        "enable" => services.userscripts.store().set_enabled(&db(), id(body)?, body["on"] == true)?,
        "remove" => services.userscripts.store().remove(&db(), id(body)?)?,
        "clear-values" => db().clear_extension_values(id(body)?)?,
        "reload" => services.userscripts.store().reload_from_disk(&db(), id(body)?)?,
        "settings" => {
            let new: store::ExtSettings = field(body, "settings")?;
            services.userscripts.store().update_settings(&db(), id(body)?, |s| *s = new)?;
        }
        "install" => {
            wait(scripts::install(&web_address(text(body, "url"))?))?;
        }
        "update" => {
            let source = {
                let store = services.userscripts.store();
                let item = store.get(id(body)?).context("The item no longer exists.")?;
                store::update_sources(item).context("It does not say where updates come from.")?.1
            };
            wait(scripts::install(&source))?;
        }
        other => bail!("unknown action {other:?}"),
    }
    scripts::changed();
    Ok(())
}

impl App {
    /// Tabs of the browser just imported from, asleep until they are looked at.
    fn add_imported_tabs(&self, space: SpaceId, urls: Vec<String>) {
        for url in urls {
            let icon = self.icon_of(&url);
            self.strip.borrow_mut().insert_in(space, super::Tab { icon, ..super::Tab::new(&url) });
        }
        self.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every call in the pages' own sources, and nothing that would let one page act for another.
    #[test]
    fn pages_can_do_their_own_work_and_no_more() {
        let calls = |source: &str| -> Vec<String> {
            let pattern = regex::Regex::new(r#"\b(?:api|guarded|call)\((?:"([a-z/-]+)")"#).unwrap();
            pattern.captures_iter(source).map(|c| c[1].to_string()).collect()
        };
        let import = calls(include_str!("../../ui/pages/import.js"));
        let pages = [
            ("settings", include_str!("../../ui/pages/settings.js")),
            ("history", include_str!("../../ui/pages/history.js")),
            ("bookmarks", include_str!("../../ui/pages/bookmarks.js")),
            ("passwords", include_str!("../../ui/pages/passwords.js")),
            ("downloads", include_str!("../../ui/pages/downloads.js")),
            ("extensions", include_str!("../../ui/pages/extensions.js")),
            ("welcome", include_str!("../../ui/pages/welcome.js")),
            ("reader", include_str!("../../ui/pages/reader.js")),
            ("certerror", include_str!("../../ui/pages/certerror.js")),
            ("insecure", include_str!("../../ui/pages/insecure.js")),
        ];
        let asks = regex::Regex::new(r#"\bask\("([a-z-]+)""#).unwrap();
        for (page, source) in pages {
            let mut wanted = calls(source);
            assert!(!wanted.is_empty(), "{page}");
            if page == "passwords" {
                wanted.extend(asks.captures_iter(source).map(|c| format!("passwords/{}", &c[1])));
            }
            if source.contains("/import.js") {
                wanted.extend(import.clone());
            }
            for call in wanted {
                // The start of a call whose rest is in `asks`.
                if call.ends_with('/') {
                    continue;
                }
                assert!(may_call(page, &call, &json!({ page: {} })), "{page} calls {call}");
            }
        }
        for page in ["reader", "certerror", "insecure", "history", "bookmarks", "downloads", "extensions", "welcome", "settings", "nowhere"] {
            for call in ["passwords/reveal", "passwords/copy", "passwords/edit"] {
                assert!(!may_call(page, call, &Value::Null), "{page} must not reach {call}");
            }
        }
        assert!(!may_call("reader", "settings/change", &json!({ "privacy": { "https_upgrade": false } })));
        assert!(!may_call("extensions", "settings/change", &json!({ "extensions": {}, "privacy": {} })));
        assert!(!may_call("reader", "settings/change", &json!({})));
        assert!(!may_call("insecure", "settings", &Value::Null));
    }

    #[test]
    fn a_password_that_was_sent_is_wiped() {
        let secret = zeroize::Zeroizing::new("SENT ONCE, READ ONCE, AND FORGOTTEN AFTER THAT".to_lowercase());
        // Room for all of it: a buffer that grows would leave a copy behind, and the search would find that one.
        let mut sent = zeroize::Zeroizing::new(Vec::with_capacity(512));
        std::io::Write::write_fmt(&mut *sent, format_args!(r#"{{"id":1,"master":"{0}","list":[{{"password":"{0}"}}]}}"#, *secret)).unwrap();
        let trace = crate::vault::memory::Trace::of(secret.as_bytes());
        let body = Body::parse(&sent);
        assert_eq!(text(&body.0, "master"), *secret);
        drop((sent, secret));
        assert!(trace.is_in_memory(), "the body still has it");
        drop(body);
        assert!(!trace.is_in_memory());
    }

    #[test]
    fn input_is_checked() {
        assert_eq!(web_address(" https://a.test/x ").unwrap(), "https://a.test/x");
        assert!(web_address("javascript:alert(1)").is_err());
        assert!(web_address("a.test").is_err());
        assert!(id(&json!({ "id": "1" })).is_err());
        assert_eq!(id(&json!({ "id": 7 })).unwrap(), 7);
    }
}
