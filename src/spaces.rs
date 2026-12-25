//! Spaces: parts of one window that do not know each other. Each has its own logins, cookies, tabs,
//! history and home screen. Bookmarks, passwords and settings belong to the profile and are the same
//! in all of them; so is the list of downloads, because all files go to one folder.
//!
//! To Chromium a space is a profile of its own (`cef_engine::contexts`): a folder beside the others,
//! with its own processes, and nothing that a page could use to look across.

use std::path::Path;
use std::sync::RwLock;

use anyhow::{Context, Result, bail};

use crate::services::db;
use crate::storage::db::Database;

pub type SpaceId = u32;

/// Always there, and what was there before spaces were. The others are numbered as they come, and a
/// number is never used twice.
pub const FIRST: SpaceId = 1;
/// As many as the island has room for.
pub const MOST: usize = 9;
/// White can be read on each of them.
pub const COLORS: [&str; 8] = ["#2f6fe0", "#2a7f49", "#b85a0b", "#c2326f", "#7d4fd6", "#0f7a86", "#c83a31", "#5d6470"];
pub const SYMBOLS: u32 = 8;
const FOLDER: &str = "Space-";

/// Settings that each space has for itself, see [`own_key`].
pub const OWN_SETTINGS: [&str; 4] = ["session", "home", "home-unread", crate::extensions::manager::WORKERS];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Space {
    pub id: SpaceId,
    pub name: String,
    /// Which of the colours, and which of the signs (`SpaceSign` in `ui/spaces.slint`).
    pub color: u32,
    pub symbol: u32,
    /// Installed extensions and userscripts run here.
    pub extensions: bool,
}

impl Space {
    pub fn color(&self) -> &'static str {
        COLORS[self.color as usize % COLORS.len()]
    }
}

/// The key under which a space keeps a setting. The first one's is as it was before there were others.
pub fn own_key(key: &str, space: SpaceId) -> String {
    if space == FIRST { key.to_string() } else { format!("{key}@{space}") }
}

/// The folder with a space's cookies and storage, inside Chromium's.
pub fn folder(space: SpaceId) -> String {
    if space == FIRST { "Default".into() } else { format!("{FOLDER}{space}") }
}

/// Delete the folders of spaces that are gone. No other Caliburn may be running with this profile.
pub fn sweep(chromium: &Path, spaces: &[Space]) {
    for entry in std::fs::read_dir(chromium).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix(FOLDER).and_then(|id| id.parse::<SpaceId>().ok()) else { continue };
        if !spaces.iter().any(|s| s.id == id)
            && let Err(err) = std::fs::remove_dir_all(entry.path())
        {
            eprintln!("caliburn: what a deleted space left could not be removed: {err}");
        }
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(24).collect();
    if name.is_empty() { bail!("A space needs a name.") } else { Ok(name) }
}

/// The list of spaces, in the order the user gave them.
#[derive(Default)]
pub struct Spaces {
    list: RwLock<Vec<Space>>,
}

impl Spaces {
    pub fn load(db: &Database) -> Result<Self> {
        let list = db.spaces()?;
        if !list.iter().any(|s| s.id == FIRST) {
            bail!("the first space is missing");
        }
        Ok(Self { list: RwLock::new(list) })
    }

    pub fn all(&self) -> Vec<Space> {
        self.list.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn get(&self, id: SpaceId) -> Option<Space> {
        self.list.read().unwrap_or_else(|e| e.into_inner()).iter().find(|s| s.id == id).cloned()
    }

    pub fn exists(&self, id: SpaceId) -> bool {
        self.get(id).is_some()
    }

    /// Read them anew, after a change that did not come through here.
    pub fn reload(&self) -> Result<()> {
        let list = db().spaces()?;
        *self.list.write().unwrap_or_else(|e| e.into_inner()) = list;
        Ok(())
    }

    pub fn create(&self, name: &str, color: u32, symbol: u32, extensions: bool) -> Result<Space> {
        if self.all().len() >= MOST {
            bail!("There can be {MOST} spaces at most.");
        }
        let space = Space { id: 0, name: clean_name(name)?, color: color % COLORS.len() as u32, symbol: symbol % SYMBOLS, extensions };
        let id = db().add_space(&space)?;
        self.reload()?;
        self.get(id).context("the space was not saved")
    }

    pub fn change(&self, id: SpaceId, change: impl FnOnce(&mut Space)) -> Result<()> {
        let mut space = self.get(id).context("there is no such space")?;
        change(&mut space);
        let space = Space { id, name: clean_name(&space.name)?, color: space.color % COLORS.len() as u32, symbol: space.symbol % SYMBOLS, ..space };
        db().change_space(&space)?;
        self.reload()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(id: SpaceId) -> Space {
        Space { id, name: "x".into(), color: 0, symbol: 0, extensions: true }
    }

    #[test]
    fn the_first_space_keeps_what_was_there_before() {
        assert_eq!((own_key("session", FIRST).as_str(), folder(FIRST).as_str()), ("session", "Default"));
        assert_eq!((own_key("session", 3).as_str(), folder(3).as_str()), ("session@3", "Space-3"));
    }

    #[test]
    fn only_folders_of_deleted_spaces_are_swept_away() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Default", "Space-2", "Space-3", "Space-x", "Crashpad"] {
            std::fs::create_dir_all(dir.path().join(name).join("deep")).unwrap();
        }
        std::fs::write(dir.path().join("Local State"), "{}").unwrap();
        sweep(dir.path(), &[space(FIRST), space(3)]);
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
        left.sort();
        assert_eq!(left, ["Crashpad", "Default", "Local State", "Space-3", "Space-x"]);
        sweep(&dir.path().join("nowhere"), &[]);
    }

    #[test]
    fn names_are_one_short_line() {
        assert_eq!(clean_name("  My\n work\t ").unwrap(), "My work");
        assert_eq!(clean_name(&"é".repeat(99)).unwrap().chars().count(), 24);
        assert!(clean_name(" \n").is_err());
    }
}
