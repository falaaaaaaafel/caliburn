//! Tab icons of one profile: the 32x32 RGBA favicon of each origin, so tabs
//! show their icon at once after a restart.

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use super::db::{Database, now};

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS favicons (
    origin     TEXT PRIMARY KEY,
    icon_url   TEXT    NOT NULL,
    rgba       BLOB    NOT NULL,
    fetched_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS favicons_icon_url ON favicons(icon_url);
"#;

/// A cached icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Favicon {
    pub icon_url: String,
    pub rgba: Vec<u8>,
    pub fetched_at: i64,
}

impl Database {
    pub fn put_favicon(&self, origin: &str, icon_url: &str, rgba: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO favicons (origin, icon_url, rgba, fetched_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(origin) DO UPDATE SET
                icon_url = excluded.icon_url, rgba = excluded.rgba, fetched_at = excluded.fetched_at",
            params![origin, icon_url, rgba, now()],
        )?;
        Ok(())
    }

    pub fn favicon(&self, origin: &str) -> Result<Option<Favicon>> {
        Ok(self
            .conn
            .query_row("SELECT icon_url, rgba, fetched_at FROM favicons WHERE origin = ?1", params![origin], |r| {
                Ok(Favicon { icon_url: r.get(0)?, rgba: r.get(1)?, fetched_at: r.get(2)? })
            })
            .optional()?)
    }

    /// Forget the icons of sites that nothing here names any more: no history, no bookmark, no tab and no
    /// home screen. The hosts they belonged to.
    pub fn forget_favicons(&self) -> Result<Vec<String>> {
        // A range, so that the index of the history is used.
        let mut stmt = self.conn.prepare(
            "DELETE FROM favicons WHERE origin IN (
                 SELECT origin FROM favicons f
                 WHERE NOT EXISTS (SELECT 1 FROM spaces s JOIN history h ON h.space = s.id AND h.url >= f.origin || '/' AND h.url < f.origin || '0')
                   AND NOT EXISTS (SELECT 1 FROM bookmarks b WHERE b.url >= f.origin || '/' AND b.url < f.origin || '0')
                   AND NOT EXISTS (SELECT 1 FROM settings t WHERE instr(t.value, f.origin) > 0)
             ) RETURNING origin",
        )?;
        let origins = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(origins.iter().map(|origin| crate::services::host_of(origin)).filter(|host| !host.is_empty()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favicon_round_trip() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.favicon("https://example.com").unwrap(), None);
        let rgba: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        db.put_favicon("https://example.com", "https://example.com/a.png", &rgba).unwrap();
        let got = db.favicon("https://example.com").unwrap().unwrap();
        assert_eq!((got.icon_url.as_str(), &got.rgba), ("https://example.com/a.png", &rgba));
        assert!(got.fetched_at > 0);
        assert_eq!(db.favicon("https://other.example").unwrap(), None);
    }

    #[test]
    fn an_icon_goes_with_the_last_that_names_its_site() {
        let db = Database::open_in_memory().unwrap();
        let work = db.add_space(&crate::spaces::Space { id: 0, name: "Work".into(), color: 0, symbol: 0, extensions: true }).unwrap();
        for site in ["https://both.test", "https://work.test", "https://marked.test", "https://open.test", "https://never.test"] {
            db.put_favicon(site, "", &[1; 4096]).unwrap();
        }
        db.record_visit(1, "https://both.test/a", "").unwrap();
        db.record_visit(work, "https://both.test/a", "").unwrap();
        db.record_visit(work, "https://work.test/", "").unwrap();
        // Begins the same, and is another site.
        db.record_visit(1, "https://work.test.example/", "").unwrap();
        db.add_bookmark("", "https://marked.test/x", "Bookmarks Bar").unwrap();
        db.set_setting("session", r#"{"tabs":[{"url":"https://open.test/"}]}"#).unwrap();
        assert_eq!(db.forget_favicons().unwrap(), ["never.test"]);
        db.delete_space(work).unwrap();
        assert_eq!(db.forget_favicons().unwrap(), ["work.test"]);
        assert!(db.favicon("https://both.test").unwrap().is_some() && db.favicon("https://work.test").unwrap().is_none());
    }

    #[test]
    fn newer_icon_replaces_the_old_one() {
        let db = Database::open_in_memory().unwrap();
        db.put_favicon("https://e.com", "https://e.com/a.png", &[1; 4096]).unwrap();
        db.put_favicon("https://e.com", "https://e.com/b.ico", &[2; 4096]).unwrap();
        let got = db.favicon("https://e.com").unwrap().unwrap();
        assert_eq!((got.icon_url.as_str(), got.rgba[0]), ("https://e.com/b.ico", 2));
    }
}
