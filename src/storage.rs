//! SQLite persistence in `~/aera/aera.db`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aera_agent_chat::{SavedAgentSession, extract_search_snippet};
use rusqlite::{Connection, Result, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::content::PanelContent;
use crate::layout::{DEFAULT_SIDE_WIDTH, MIN_SIDE_WIDTH};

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
            "CREATE TABLE IF NOT EXISTS agent_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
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

    fn load_app_state(&self, key: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM app_state WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    fn save_app_state(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_state (key, value)
             VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Loads saved panel states from `app_state`. Returns `None` if not saved yet.
    pub fn load_panels(&self) -> Result<Option<[SavedPanel; 3]>> {
        let Some(raw) = self.load_app_state("workspace_panels")? else {
            return Ok(None);
        };
        let Ok(stored) = serde_json::from_str::<Vec<StoredPanel>>(&raw) else {
            return Ok(None);
        };
        if stored.is_empty() {
            return Ok(None);
        }

        let mut panels = [SavedPanel::default(); 3];
        for (target, item) in panels.iter_mut().zip(stored) {
            let clamped_width = if item.width.is_finite() {
                item.width.max(MIN_SIDE_WIDTH)
            } else {
                DEFAULT_SIDE_WIDTH
            };
            *target = SavedPanel {
                visible: item.visible,
                width: clamped_width,
                content: item.content.as_deref().and_then(PanelContent::from_key),
            };
        }
        Ok(Some(panels))
    }

    /// Persists all three panel slots atomically into `app_state`.
    pub fn save_panels(&mut self, panels: &[SavedPanel; 3]) -> Result<()> {
        let stored: Vec<StoredPanel> = panels
            .iter()
            .map(|p| StoredPanel {
                visible: p.visible,
                width: p.width,
                content: p.content.map(|c| c.as_str().to_string()),
            })
            .collect();
        let json = serde_json::to_string(&stored)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.save_app_state("workspace_panels", &json)
    }

    /// Loads all saved agent settings (`key -> value`).
    pub fn load_agent_settings(&self) -> Result<BTreeMap<String, String>> {
        let mut stmt = self.conn.prepare("SELECT key, value FROM agent_settings")?;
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

    /// Loads ordered recent project paths from `app_state`.
    pub fn load_recent_projects(&self) -> Result<Vec<String>> {
        let Some(raw) = self.load_app_state("recent_projects")? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default())
    }

    /// Replaces the saved recent project list in `app_state`.
    pub fn save_recent_projects(&mut self, paths: &[String]) -> Result<()> {
        let json = serde_json::to_string(paths)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.save_app_state("recent_projects", &json)
    }

    /// Loads the last opened project path, if any.
    pub fn load_current_project(&self) -> Result<Option<String>> {
        self.load_app_state("current_project")
    }

    /// Persists the currently opened project path.
    pub fn save_current_project(&mut self, path: &str) -> Result<()> {
        self.save_app_state("current_project", path)
    }

    /// Loads saved window bounds (`x, y, width, height`) from `app_state`.
    pub fn load_window_bounds(&self) -> Result<Option<SavedWindowBounds>> {
        let Some(raw) = self.load_app_state("window_bounds")? else {
            return Ok(None);
        };
        Ok(serde_json::from_str::<SavedWindowBounds>(&raw).ok())
    }

    /// Persists window bounds into `app_state`.
    pub fn save_window_bounds(&mut self, bounds: SavedWindowBounds) -> Result<()> {
        let json = serde_json::to_string(&bounds)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.save_app_state("window_bounds", &json)
    }

    /// Loads saved agent sessions metadata (without `items_json`), most recently updated first.
    /// When `cwds` is non-empty, filters to sessions whose `cwd` matches any entry in `cwds`.
    pub fn load_agent_sessions(&self, cwds: &[String]) -> Result<Vec<SavedAgentSession>> {
        let where_clause = if cwds.is_empty() {
            String::new()
        } else {
            let placeholders = std::iter::repeat_n("?", cwds.len())
                .collect::<Vec<_>>()
                .join(", ");
            format!("WHERE cwd IN ({placeholders})")
        };
        let sql = format!(
            "SELECT id, agent_id, agent_name, profile, cwd, title,
                    message_count, prompt_count, created_at, updated_at
             FROM agent_sessions
             {where_clause}
             ORDER BY updated_at DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(cwds.iter()))?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            let msg_count: i64 = row.get(6)?;
            let prompt_count: i64 = row.get(7)?;
            sessions.push(SavedAgentSession {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                agent_name: row.get(2)?,
                profile: row.get(3)?,
                cwd: row.get(4)?,
                title: row.get(5)?,
                message_count: usize::try_from(msg_count).unwrap_or(0),
                prompt_count: usize::try_from(prompt_count).unwrap_or(0),
                items_json: String::new(),
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
            });
        }
        Ok(sessions)
    }

    /// Loads serialized `items_json` for a single persisted agent session on demand.
    pub fn load_agent_session_items(&self, id: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT items_json FROM agent_sessions WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    /// Searches persisted sessions in SQLite and returns `(session_id, snippet)` pairs
    /// without retaining `items_json` in memory.
    pub fn search_agent_session_snippets(
        &self,
        cwds: &[String],
        query_lower: &str,
    ) -> Result<Vec<(String, String)>> {
        if query_lower.is_empty() {
            return Ok(Vec::new());
        }
        let mut conditions = Vec::new();
        let mut args: Vec<String> = Vec::new();
        if !cwds.is_empty() {
            let placeholders = std::iter::repeat_n("?", cwds.len())
                .collect::<Vec<_>>()
                .join(", ");
            conditions.push(format!("cwd IN ({placeholders})"));
            args.extend(cwds.iter().cloned());
        }
        // SQLite `lower()` only folds ASCII characters; scan rows for non-ASCII queries.
        if query_lower.is_ascii() {
            conditions.push("instr(lower(items_json), ?) > 0".to_string());
            args.push(query_lower.to_string());
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT id, items_json FROM agent_sessions {where_clause} ORDER BY updated_at DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(args.iter()))?;
        let mut matches = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let items_json: String = row.get(1)?;
            if let Some(snippet) = extract_search_snippet(&items_json, query_lower) {
                matches.push((id, snippet));
            }
        }
        Ok(matches)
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

/// Persisted window geometry (`x, y, width, height`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindowBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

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

#[derive(Serialize, Deserialize)]
struct StoredPanel {
    visible: bool,
    width: f32,
    content: Option<String>,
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
                "INSERT INTO app_state (key, value) VALUES ('workspace_panels', ?1)",
                params![r#"[{"visible":true,"width":10.0,"content":"unknown_module"}]"#],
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

        let repo_a = db
            .load_agent_sessions(&["/tmp/repo-a".to_string()])
            .expect("load a");
        let mut s1_meta = s1.clone();
        s1_meta.items_json.clear();
        let mut s2_meta = s2.clone();
        s2_meta.items_json.clear();
        assert_eq!(repo_a, vec![s1_meta.clone()]);

        let all = db.load_agent_sessions(&[]).expect("load all");
        assert_eq!(all, vec![s2_meta, s1_meta]);
        assert_eq!(
            db.load_agent_session_items("sess-1").expect("load items"),
            Some("[]".to_string())
        );

        db.delete_agent_session("sess-2").expect("delete s2");
        let after_del = db.load_agent_sessions(&[]).expect("after del");
        assert_eq!(after_del.len(), 1);
    }

    #[test]
    fn searches_agent_session_snippets_in_sqlite() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let items = serde_json::json!([{
            "id": 1,
            "kind": "Text",
            "turn_id": 1,
            "group_id": 0,
            "author": "Agent",
            "is_first_in_turn": true,
            "is_last_in_turn": true,
            "markdown": "Привет, проверяем поиск по кириллице и multibuffer",
            "raw_text": "",
            "code_lang": "",
            "tool_id": "",
            "tool_title": "",
            "tool_status": "",
            "tool_detail": "",
            "plan_lines": [],
            "image_size": null,
            "expanded": false
        }])
        .to_string();
        let sess = SavedAgentSession {
            id: "sess-search".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/repo-a".to_string(),
            title: "Search test".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: items,
            created_at: 100,
            updated_at: 200,
        };
        db.upsert_agent_session(&sess).expect("insert");

        let ascii = db
            .search_agent_session_snippets(&["/tmp/repo-a".to_string()], "multibuffer")
            .expect("ascii search");
        assert_eq!(ascii.len(), 1);
        assert_eq!(ascii[0].0, "sess-search");

        let cyrillic = db
            .search_agent_session_snippets(&[], "кириллице")
            .expect("cyrillic search");
        assert_eq!(cyrillic.len(), 1);
        assert_eq!(cyrillic[0].0, "sess-search");
    }
}
