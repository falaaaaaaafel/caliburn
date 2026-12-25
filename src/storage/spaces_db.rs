//! The list of spaces, and what a space alone owns in the database (see `crate::spaces`).

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use super::db::Database;
use crate::spaces::{FIRST, Space, SpaceId};

/// The number of a deleted space is never given to another one: it names the folder with its logins.
pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS spaces (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL,
    color      INTEGER NOT NULL DEFAULT 0,
    symbol     INTEGER NOT NULL DEFAULT 0,
    extensions INTEGER NOT NULL DEFAULT 1,
    position   INTEGER NOT NULL DEFAULT 0
);
INSERT INTO spaces (id, name) SELECT 1, 'Personal' WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'spaces');
"#;

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", params![table, column], |r| r.get(0))
}

/// Schema 9: what there was belongs to the first space.
pub(super) fn add_spaces(conn: &Connection) -> rusqlite::Result<()> {
    divide(conn, "extension_values", super::extensions_db::VALUES, "ext_id, key, value_json")?;
    divide(conn, "hid_permissions", super::browser_db::DEVICES, "origin, vendor_id, product_id, name, created_at")?;
    if !has_column(conn, "downloads", "space")? {
        conn.execute_batch("ALTER TABLE downloads ADD COLUMN space INTEGER NOT NULL DEFAULT 1;")?;
    }
    let old: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'history')", [], |r| r.get(0))?;
    if !old || has_column(conn, "history", "space")? {
        return conn.execute_batch(super::db::HISTORY);
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE history RENAME TO history_of_all; DROP INDEX IF EXISTS history_last_visited;")?;
    tx.execute_batch(super::db::HISTORY)?;
    tx.execute_batch(
        "INSERT INTO history (id, space, url, title, visit_count, last_visited_at)
             SELECT id, 1, url, title, visit_count, last_visited_at FROM history_of_all;
         DROP TABLE history_of_all;",
    )?;
    tx.commit()
}

/// Make a table that keeps something for each space. What an older one held goes to the first.
fn divide(conn: &Connection, table: &str, schema: &str, columns: &str) -> rusqlite::Result<()> {
    let old: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = ?1)", params![table], |r| r.get(0))?;
    if !old || has_column(conn, table, "space")? {
        return conn.execute_batch(schema);
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!("ALTER TABLE {table} RENAME TO {table}_of_all;"))?;
    tx.execute_batch(schema)?;
    tx.execute_batch(&format!("INSERT INTO {table} (space, {columns}) SELECT 1, {columns} FROM {table}_of_all; DROP TABLE {table}_of_all;"))?;
    tx.commit()
}

impl Database {
    pub fn spaces(&self) -> Result<Vec<Space>> {
        let mut stmt = self.conn.prepare("SELECT id, name, color, symbol, extensions FROM spaces ORDER BY position, id")?;
        let rows = stmt.query_map([], |r| {
            Ok(Space { id: r.get(0)?, name: r.get(1)?, color: r.get(2)?, symbol: r.get(3)?, extensions: r.get(4)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Add a space at the end. Its own number is not looked at.
    pub fn add_space(&self, space: &Space) -> Result<SpaceId> {
        self.conn.execute(
            "INSERT INTO spaces (name, color, symbol, extensions, position)
             VALUES (?1, ?2, ?3, ?4, (SELECT COALESCE(MAX(position), 0) + 1 FROM spaces))",
            params![space.name, space.color, space.symbol, space.extensions],
        )?;
        Ok(SpaceId::try_from(self.conn.last_insert_rowid())?)
    }

    pub fn change_space(&self, space: &Space) -> Result<()> {
        self.conn.execute(
            "UPDATE spaces SET name = ?2, color = ?3, symbol = ?4, extensions = ?5 WHERE id = ?1",
            params![space.id, space.name, space.color, space.symbol, space.extensions],
        )?;
        Ok(())
    }

    /// Forget a space and all that only it had: its history, its tabs, its home screen, what scripts stored
    /// there, the devices that sites may use there, and that sites open in it. The first space cannot go.
    pub fn delete_space(&self, id: SpaceId) -> Result<()> {
        anyhow::ensure!(id != FIRST, "the first space cannot be deleted");
        self.transaction(|db| {
            db.conn.execute("DELETE FROM spaces WHERE id = ?1", params![id])?;
            for table in ["history", "extension_values", "hid_permissions"] {
                db.conn.execute(&format!("DELETE FROM {table} WHERE space = ?1"), params![id])?;
            }
            // The files stay, and so does the list of them. There is just nobody left to fetch more for.
            db.conn.execute("UPDATE downloads SET space = 0 WHERE space = ?1", params![id])?;
            db.conn.execute("DELETE FROM site_settings WHERE key = ?1 AND value = ?2", params![crate::sites::SPACE, id.to_string()])?;
            for key in crate::spaces::OWN_SETTINGS {
                db.conn.execute("DELETE FROM settings WHERE key = ?1", params![crate::spaces::own_key(key, id)])?;
            }
            Ok(())
        })
    }

    /// The space a download came from; none if that space is gone.
    pub fn space_of_download(&self, id: i64) -> Result<Option<SpaceId>> {
        let found: Option<SpaceId> = self.conn.query_row("SELECT space FROM downloads WHERE id = ?1", params![id], |r| r.get(0)).optional()?;
        Ok(found.filter(|space| *space != 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(name: &str) -> Space {
        Space { id: 0, name: name.into(), color: 2, symbol: 1, extensions: false }
    }

    #[test]
    fn there_is_always_a_first_space() {
        let db = Database::open_in_memory().unwrap();
        let spaces = db.spaces().unwrap();
        assert_eq!(spaces.iter().map(|s| (s.id, s.name.as_str(), s.extensions)).collect::<Vec<_>>(), [(FIRST, "Personal", true)]);
        assert!(db.delete_space(FIRST).is_err());
    }

    #[test]
    fn a_deleted_space_leaves_nothing_and_its_number_is_never_used_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("caliburn.db");
        let db = Database::open(&path).unwrap();
        let work = db.add_space(&space("Work")).unwrap();
        db.record_visit(FIRST, "https://a.test/", "").unwrap();
        db.record_visit(work, "https://b.test/", "").unwrap();
        db.set_site_setting("b.test", crate::sites::SPACE, Some(&work.to_string())).unwrap();
        for key in crate::spaces::OWN_SETTINGS {
            db.set_setting(&crate::spaces::own_key(key, work), "x").unwrap();
        }
        db.set_setting("session", "first").unwrap();
        let script = db.insert_extension(&crate::storage::extensions_db::ExtensionRecord { kind: "script".into(), uuid: "u".into(), ..Default::default() }).unwrap();
        for space in [FIRST, work] {
            db.apply_extension_storage(script, space, &[("k".into(), space.to_string())], &[]).unwrap();
            db.grant_hid(space, "https://b.test", 1, 2, "").unwrap();
        }
        assert_eq!(db.extension_values(script, work).unwrap(), [("k".to_string(), work.to_string())]);
        let download = db.insert_download(work, "f", "https://b.test/f", std::path::Path::new("/tmp/f"), 1).unwrap();
        assert_eq!(db.space_of_download(download).unwrap(), Some(work));

        db.delete_space(work).unwrap();
        assert_eq!(db.list_history(FIRST, "", 9).unwrap().len(), 1);
        assert!(db.list_history(work, "", 9).unwrap().is_empty() && db.site_settings().unwrap().is_empty());
        assert_eq!(db.space_of_download(download).unwrap(), None);
        assert_eq!((db.count_extension_values(script).unwrap(), db.extension_values(script, FIRST).unwrap().len()), (1, 1));
        assert_eq!((db.hid_grants(FIRST, "https://b.test").unwrap().len(), db.hid_grants(work, "https://b.test").unwrap().len()), (1, 0));
        assert_eq!(db.setting("session").unwrap().as_deref(), Some("first"));
        for key in crate::spaces::OWN_SETTINGS {
            assert_eq!(db.setting(&crate::spaces::own_key(key, work)).unwrap(), None, "{key}");
        }
        drop(db);
        // Neither in this run nor after the next start: the folder of the old one may still be there.
        let db = Database::open(&path).unwrap();
        assert!(db.add_space(&space("Other")).unwrap() > work);
        assert_eq!(db.spaces().unwrap().len(), 2);
    }

    #[test]
    fn spaces_keep_their_order_and_what_was_changed() {
        let db = Database::open_in_memory().unwrap();
        let (a, b) = (db.add_space(&space("A")).unwrap(), db.add_space(&space("B")).unwrap());
        db.change_space(&Space { id: a, name: "C".into(), color: 5, symbol: 3, extensions: true }).unwrap();
        let spaces = db.spaces().unwrap();
        assert_eq!(spaces.iter().map(|s| s.id).collect::<Vec<_>>(), [FIRST, a, b]);
        assert_eq!(spaces[1], Space { id: a, name: "C".into(), color: 5, symbol: 3, extensions: true });
    }

    #[test]
    fn what_an_older_version_kept_goes_to_the_first_space() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("caliburn.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE history (id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL DEFAULT '',
                 visit_count INTEGER NOT NULL DEFAULT 0, last_visited_at INTEGER NOT NULL);
             CREATE INDEX history_last_visited ON history(last_visited_at DESC);
             INSERT INTO history (id, url, title, visit_count, last_visited_at) VALUES (7, 'https://a.test/', 'A', 3, 50);
             CREATE TABLE extensions (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, uuid TEXT NOT NULL UNIQUE, name TEXT NOT NULL DEFAULT '',
                 namespace TEXT NOT NULL DEFAULT '', version TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT '',
                 enabled INTEGER NOT NULL DEFAULT 1, position INTEGER NOT NULL DEFAULT 0, source_url TEXT NOT NULL DEFAULT '',
                 meta_json TEXT NOT NULL DEFAULT '{}', settings_json TEXT NOT NULL DEFAULT '{}', assets_json TEXT NOT NULL DEFAULT '{}',
                 installed_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             INSERT INTO extensions (id, kind, uuid, installed_at, updated_at) VALUES (4, 'script', 'u', 1, 1);
             CREATE TABLE extension_values (ext_id INTEGER NOT NULL REFERENCES extensions(id) ON DELETE CASCADE, key TEXT NOT NULL,
                 value_json TEXT NOT NULL, PRIMARY KEY (ext_id, key));
             INSERT INTO extension_values VALUES (4, 'k', '1');
             CREATE TABLE hid_permissions (origin TEXT NOT NULL, vendor_id INTEGER NOT NULL, product_id INTEGER NOT NULL,
                 name TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, PRIMARY KEY (origin, vendor_id, product_id));
             INSERT INTO hid_permissions VALUES ('https://a.test', 1, 2, 'Mouse', 3);
             PRAGMA user_version = 8;",
        )
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let db = Database::open(&path).unwrap();
            let found = db.list_history(FIRST, "", 9).unwrap();
            assert_eq!(found.iter().map(|h| (h.id, h.title.as_str(), h.visit_count, h.last_visited_at)).collect::<Vec<_>>(), [(7, "A", 3, 50)]);
            db.record_visit(2, "https://a.test/", "").unwrap();
            assert_eq!(db.list_history(FIRST, "", 9).unwrap()[0].visit_count, 3, "the same page in another space is another visit");
            assert_eq!(db.extension_values(4, FIRST).unwrap(), [("k".to_string(), "1".to_string())]);
            assert_eq!(db.hid_grants(FIRST, "https://a.test").unwrap().iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Mouse"]);
        }
    }
}
