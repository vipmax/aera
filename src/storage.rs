//! SQLite persistence in `~/aera/aera.db`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aera_agent_chat::SavedAgentSession;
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
            );
            CREATE TABLE IF NOT EXISTS agent_sessions (
                id            TEXT PRIMARY KEY,
                agent_id      TEXT NOT NULL,
                agent_name    TEXT NOT NULL,
                profile       TEXT NOT NULL,
                cwd           TEXT NOT NULL,
                title         TEXT NOT NULL,
                message_count INTEGER NOT NULL DEFAULT 0,
                prompt_count  INTEGER NOT NULL DEFAULT 0,
                items_json    TEXT NOT NULL,
                created_at    INTEGER NOT NULL,
                updated_at    INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_agent_sessions_cwd_updated
                ON agent_sessions (cwd, updated_at DESC);",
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

    /// Loads saved agent sessions ordered by most recently updated first.
    /// When `cwd` is `Some`, filters to sessions belonging to that directory.
    pub fn load_agent_sessions(&self, cwd: Option<&str>) -> Result<Vec<SavedAgentSession>> {
        let map_row = |row: &rusqlite::Row<'_>| -> Result<SavedAgentSession> {
            let msg_count: i64 = row.get(6)?;
            let prompt_count: i64 = row.get(7)?;
            Ok(SavedAgentSession {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                agent_name: row.get(2)?,
                profile: row.get(3)?,
                cwd: row.get(4)?,
                title: row.get(5)?,
                message_count: usize::try_from(msg_count).unwrap_or(0),
                prompt_count: usize::try_from(prompt_count).unwrap_or(0),
                items_json: row.get(8)?,
                created_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        };

        let mut sessions = Vec::new();
        if let Some(dir) = cwd {
            let mut stmt = self.conn.prepare(
                "SELECT id, agent_id, agent_name, profile, cwd, title,
                        message_count, prompt_count, items_json, created_at, updated_at
                 FROM agent_sessions
                 WHERE cwd = ?1
                 ORDER BY updated_at DESC",
            )?;
            let mut rows = stmt.query(params![dir])?;
            while let Some(row) = rows.next()? {
                sessions.push(map_row(row)?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, agent_id, agent_name, profile, cwd, title,
                        message_count, prompt_count, items_json, created_at, updated_at
                 FROM agent_sessions
                 ORDER BY updated_at DESC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                sessions.push(map_row(row)?);
            }
        }
        Ok(sessions)
    }

    /// Inserts or updates a persisted agent session.
    pub fn upsert_agent_session(&mut self, session: &SavedAgentSession) -> Result<()> {
        self.conn.execute(
            "INSERT INTO agent_sessions (
                id, agent_id, agent_name, profile, cwd, title,
                message_count, prompt_count, items_json, created_at, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                agent_id      = excluded.agent_id,
                agent_name    = excluded.agent_name,
                profile       = excluded.profile,
                cwd           = excluded.cwd,
                title         = excluded.title,
                message_count = excluded.message_count,
                prompt_count  = excluded.prompt_count,
                items_json    = excluded.items_json,
                updated_at    = excluded.updated_at",
            params![
                session.id,
                session.agent_id,
                session.agent_name,
                session.profile,
                session.cwd,
                session.title,
                i64::try_from(session.message_count).unwrap_or(i64::MAX),
                i64::try_from(session.prompt_count).unwrap_or(i64::MAX),
                session.items_json,
                session.created_at,
                session.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Deletes a persisted agent session by id.
    pub fn delete_agent_session(&mut self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM agent_sessions WHERE id = ?1", params![id])?;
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

    #[test]
    fn saves_loads_and_deletes_agent_sessions() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let s1 = SavedAgentSession {
            id: "sess-1".to_string(),
            agent_id: "claude-acp".to_string(),
            agent_name: "Claude".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/repo-a".to_string(),
            title: "Fix bug".to_string(),
            message_count: 4,
            prompt_count: 2,
            items_json: "[]".to_string(),
            created_at: 100,
            updated_at: 200,
        };
        let s2 = SavedAgentSession {
            id: "sess-2".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock Agent".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/repo-b".to_string(),
            title: "Other repo".to_string(),
            message_count: 2,
            prompt_count: 1,
            items_json: "[]".to_string(),
            created_at: 150,
            updated_at: 300,
        };

        db.upsert_agent_session(&s1).expect("insert s1");
        db.upsert_agent_session(&s2).expect("insert s2");

        let repo_a = db.load_agent_sessions(Some("/tmp/repo-a")).expect("load a");
        assert_eq!(repo_a, vec![s1.clone()]);

        let all = db.load_agent_sessions(None).expect("load all");
        assert_eq!(all, vec![s2.clone(), s1]);

        db.delete_agent_session("sess-2").expect("delete s2");
        let after_del = db.load_agent_sessions(None).expect("after del");
        assert_eq!(after_del.len(), 1);
    }
}
