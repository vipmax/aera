//! SQLite persistence in `~/aera/aera.db`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Result, params};

use crate::content::PanelContent;
use crate::layout::{DEFAULT_SIDE_WIDTH, MIN_SIDE_WIDTH, PanelId};

/// Persisted snapshot of one panel slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedPanel {
    pub visible: bool,
    pub width: f32,
    pub content: Option<PanelContent>,
}

impl Default for SavedPanel {
    fn default() -> Self {
        Self {
            visible: true,
            width: DEFAULT_SIDE_WIDTH,
            content: None,
        }
    }
}

/// Default location of the SQLite database (`~/aera/aera.db`).
pub fn default_db_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("aera").join("aera.db"))
}

/// Thin wrapper around a SQLite connection managing the `aera` schema.
#[derive(Debug)]
pub struct Database {
    conn: Connection,
}

impl Database {
    /// Opens (or creates) the database at `path` and ensures the schema exists.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(err)));
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS workspace_panels (
                slot    INTEGER PRIMARY KEY CHECK (slot IN (0, 1, 2)),
                visible INTEGER NOT NULL,
                width   REAL NOT NULL,
                content TEXT
            );
            CREATE TABLE IF NOT EXISTS agent_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS recent_projects (
                path     TEXT PRIMARY KEY,
                position INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS app_state (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )?;
        Ok(Self { conn })
    }

    /// Loads saved panel states. Returns `None` if no rows have been saved yet.
    pub fn load_panels(&self) -> Result<Option<[SavedPanel; 3]>> {
        let mut stmt = self
            .conn
            .prepare("SELECT slot, visible, width, content FROM workspace_panels")?;
        let mut rows = stmt.query([])?;

        let mut panels = [SavedPanel::default(); 3];
        let mut found = false;

        while let Some(row) = rows.next()? {
            let slot: i64 = row.get(0)?;
            let Ok(ix) = usize::try_from(slot) else {
                continue;
            };
            let Some(target) = panels.get_mut(ix) else {
                continue;
            };
            let visible: i64 = row.get(1)?;
            let width_f64: f64 = row.get(2)?;
            let content_key: Option<String> = row.get(3)?;

            #[expect(
                clippy::cast_possible_truncation,
                reason = "panel widths are small pixel values well within f32 range"
            )]
            let width = width_f64 as f32;
            let clamped_width = if width.is_finite() {
                width.max(MIN_SIDE_WIDTH)
            } else {
                DEFAULT_SIDE_WIDTH
            };

            *target = SavedPanel {
                visible: visible != 0,
                width: clamped_width,
                content: content_key.as_deref().and_then(PanelContent::from_key),
            };
            found = true;
        }

        Ok(found.then_some(panels))
    }

    /// Persists all three panel slots atomically.
    pub fn save_panels(&mut self, panels: &[SavedPanel; 3]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO workspace_panels (slot, visible, width, content)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(slot) DO UPDATE SET
                     visible = excluded.visible,
                     width   = excluded.width,
                     content = excluded.content",
            )?;
            for id in PanelId::ALL {
                let ix = id.index();
                let panel = &panels[ix];
                let slot = i64::from(u8::try_from(ix).unwrap_or(0));
                let visible = i64::from(panel.visible);
                let width = f64::from(panel.width);
                let content = panel.content.map(PanelContent::as_str);
                stmt.execute(params![slot, visible, width, content])?;
            }
        }
        tx.commit()
    }

    /// Loads all saved agent settings (`key -> value`).
    pub fn load_agent_settings(&self) -> Result<BTreeMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM agent_settings")?;
        let mut rows = stmt.query([])?;
        let mut settings = BTreeMap::new();

        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            settings.insert(key, value);
        }

        Ok(settings)
    }

    /// Inserts or updates a single agent setting.
    pub fn save_agent_setting(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO agent_settings (key, value)
             VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Loads ordered recent project paths.
    pub fn load_recent_projects(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path FROM recent_projects ORDER BY position ASC")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row.get(0)?);
        }
        Ok(out)
    }

    /// Replaces the saved recent project list in order.
    pub fn save_recent_projects(&mut self, paths: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM recent_projects", [])?;
        {
            let mut stmt =
                tx.prepare("INSERT INTO recent_projects (path, position) VALUES (?1, ?2)")?;
            for (ix, path) in paths.iter().enumerate() {
                stmt.execute(params![path, i64::try_from(ix).unwrap_or(i64::MAX)])?;
            }
        }
        tx.commit()
    }

    /// Loads the last opened project path, if any.
    pub fn load_current_project(&self) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM app_state WHERE key = 'current_project'")?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    /// Persists the currently opened project path.
    pub fn save_current_project(&mut self, path: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_state (key, value)
             VALUES ('current_project', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![path],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_database_returns_none() {
        let db = Database::open_in_memory().expect("in-memory db");
        assert_eq!(db.load_panels().expect("query"), None);
    }

    #[test]
    fn saves_and_loads_panels_across_reopen() {
        let dir = std::env::temp_dir().join(format!("aera-sqlite-test-{}", std::process::id()));
        let db_path = dir.join("aera.db");
        let _ = fs::remove_dir_all(&dir);

        let panels = [
            SavedPanel {
                visible: true,
                width: 340.0,
                content: Some(PanelContent::Files),
            },
            SavedPanel {
                visible: false,
                width: 280.0,
                content: None,
            },
            SavedPanel {
                visible: true,
                width: 420.0,
                content: Some(PanelContent::Agent),
            },
        ];

        {
            let mut db = Database::open(&db_path).expect("open for write");
            db.save_panels(&panels).expect("save");
        }

        let reopened = Database::open(&db_path).expect("reopen");
        let loaded = reopened.load_panels().expect("load").expect("rows exist");
        assert_eq!(loaded, panels);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_width_and_unknown_content_are_sanitized() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        db.conn
            .execute(
                "INSERT INTO workspace_panels (slot, visible, width, content) VALUES (0, 1, 10.0, 'unknown_module')",
                [],
            )
            .expect("insert");

        let loaded = db.load_panels().expect("load").expect("row exists");
        assert!(loaded[0].visible);
        assert_eq!(loaded[0].width, MIN_SIDE_WIDTH);
        assert_eq!(loaded[0].content, None);

        // Saving again overwrites cleanly.
        let updated = [
            SavedPanel {
                visible: false,
                width: 260.0,
                content: Some(PanelContent::Terminal),
            },
            SavedPanel::default(),
            SavedPanel::default(),
        ];
        db.save_panels(&updated).expect("update");
        assert_eq!(db.load_panels().expect("reload"), Some(updated));
    }

    #[test]
    fn saves_and_loads_agent_settings() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        assert!(db.load_agent_settings().expect("empty").is_empty());

        db.save_agent_setting("profile:claude-acp", "claude-acp--work")
            .expect("save profile");
        db.save_agent_setting("config:claude-acp--work:model", "claude-sonnet-5.5")
            .expect("save model");
        db.save_agent_setting("config:claude-acp--work:model", "gemini-4-hydrogen")
            .expect("overwrite model");

        let loaded = db.load_agent_settings().expect("load");
        assert_eq!(
            loaded.get("profile:claude-acp").map(String::as_str),
            Some("claude-acp--work")
        );
        assert_eq!(
            loaded
                .get("config:claude-acp--work:model")
                .map(String::as_str),
            Some("gemini-4-hydrogen")
        );
    }
}
