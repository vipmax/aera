//! SQLite persistence in `~/aera/aera.db`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

#[cfg(test)]
use aera_agent_chat::OffloadedToolBody;
use aera_agent_chat::{
    PersistedChatSession, PreparedToolBlob, SavedAgentSession, ToolStatus,
    compact_and_extract_tool_blob, decode_base64, encode_base64, extract_search_snippet,
    sha256_hex, snippet_from_text,
};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::{Connection, Result, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::content::PanelContent;
use crate::layout::{DEFAULT_SIDE_WIDTH, MIN_SIDE_WIDTH};

const DATA_TYPE_GZIP: &str = "gzip";
const SEARCH_TEXT_VERSION_KEY: &str = "search_text_version";
const SEARCH_TEXT_VERSION: &str = "2";
const EDITED_FILES_BLOBS_VERSION_KEY: &str = "edited_files_blobs_version";
const EDITED_FILES_BLOBS_VERSION: &str = "1";

/// Default location of the SQLite database (`~/aera/aera.db`).
///
/// Returns `None` under `cfg(test)` so unit and GPUI tests never read or mutate user data.
pub fn default_db_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let home = aera_ui::home_dir()?;
    Some(home.join("aera").join("aera.db"))
}

/// Default directory for cached remote Markdown preview images (`~/aera/cache/images`).
///
/// Returns `None` under `cfg(test)` so tests never read or mutate user data.
pub fn default_image_cache_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let home = aera_ui::home_dir()?;
    Some(home.join("aera").join("cache").join("images"))
}

/// Default personal conversations folder (`~/aera/conversations`) so users can chat and
/// store files without opening a Git repository or choosing a project folder first.
///
/// Returns `None` under `cfg(test)` so tests never read or mutate real user data.
pub fn default_conversations_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let home = aera_ui::home_dir()?;
    Some(home.join("aera").join("conversations"))
}

/// Ensures `dir` exists on disk and returns its canonicalized path.
pub fn ensure_conversations_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() && fs::create_dir_all(dir).is_err() {
        return None;
    }
    Some(aera_ui::canonicalize_path(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

/// Returns `true` when `dir` looks like a generic OS/launcher working directory
/// (filesystem root, `$HOME`, app bundle, or OS system folder) rather than a concrete
/// project directory passed via CLI.
pub fn is_generic_launch_dir(dir: &Path, home: Option<&Path>) -> bool {
    if dir.parent().is_none() {
        return true;
    }
    if let Some(home_dir) = home {
        if dir == home_dir {
            return true;
        }
        if let (Ok(canon_dir), Ok(canon_home)) = (
            aera_ui::canonicalize_path(dir),
            aera_ui::canonicalize_path(home_dir),
        ) && canon_dir == canon_home
        {
            return true;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if dir.starts_with("/Applications")
            || dir.starts_with("/System")
            || dir.starts_with("/usr")
            || dir == Path::new("/bin")
            || dir == Path::new("/sbin")
        {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if dir.starts_with("/usr") || dir == Path::new("/bin") || dir == Path::new("/sbin") {
            return true;
        }
    }
    #[cfg(target_os = "windows")]
    {
        let s = dir.to_string_lossy();
        let lower = s.to_ascii_lowercase();
        if lower.contains("\\windows\\system32")
            || lower.ends_with("\\windows")
            || lower.contains("\\program files")
            || lower.contains("\\appdata\\local\\programs")
        {
            return true;
        }
    }
    false
}

/// Chooses the initial local folder on startup:
/// 1. Last saved project (when `restore_last_project` is enabled and the folder exists),
/// 2. Concrete CLI `cwd` (when not a generic OS launch directory),
/// 3. Built-in personal `conversations` folder (created on demand),
/// 4. Fallback `cwd`.
pub fn resolve_startup_project(
    saved: Option<PathBuf>,
    cwd: Option<PathBuf>,
    home: Option<&Path>,
    conversations: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(saved_dir) = saved.filter(|p| p.is_dir()) {
        return Some(aera_ui::canonicalize_path(&saved_dir).unwrap_or(saved_dir));
    }
    let valid_cwd = cwd.filter(|p| p.is_dir());
    if let Some(ref cwd_dir) = valid_cwd
        && !is_generic_launch_dir(cwd_dir, home)
    {
        return Some(aera_ui::canonicalize_path(cwd_dir).unwrap_or_else(|_| cwd_dir.clone()));
    }
    if let Some(conv_dir) = conversations
        && let Some(ensured) = ensure_conversations_dir(&conv_dir)
    {
        return Some(ensured);
    }
    valid_cwd.map(|p| aera_ui::canonicalize_path(&p).unwrap_or(p))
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
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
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
                id             TEXT PRIMARY KEY,
                agent_id       TEXT NOT NULL,
                agent_name     TEXT NOT NULL,
                profile        TEXT NOT NULL,
                cwd            TEXT NOT NULL,
                title          TEXT NOT NULL,
                message_count  INTEGER NOT NULL DEFAULT 0,
                prompt_count   INTEGER NOT NULL DEFAULT 0,
                items_json     TEXT NOT NULL DEFAULT '',
                data_type      TEXT NOT NULL DEFAULT 'json',
                data           BLOB,
                search_text    TEXT NOT NULL DEFAULT '',
                created_at     INTEGER NOT NULL,
                updated_at     INTEGER NOT NULL,
                remote_host_id TEXT,
                last_seq       INTEGER NOT NULL DEFAULT 0,
                role_id        TEXT,
                role_name      TEXT,
                custom_title   TEXT,
                subagents_json TEXT
            );
            CREATE TABLE IF NOT EXISTS agent_session_images (
                hash      TEXT PRIMARY KEY,
                mime_type TEXT NOT NULL,
                data      BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS agent_session_image_refs (
                session_id TEXT NOT NULL,
                image_hash TEXT NOT NULL,
                PRIMARY KEY (session_id, image_hash)
            );
            CREATE TABLE IF NOT EXISTS agent_session_tool_blobs (
                hash        TEXT PRIMARY KEY,
                data        BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS agent_session_tool_blob_refs (
                session_id TEXT NOT NULL,
                blob_hash  TEXT NOT NULL,
                PRIMARY KEY (session_id, blob_hash)
            );
            CREATE TABLE IF NOT EXISTS remote_hosts (
                id                      TEXT PRIMARY KEY,
                name                    TEXT NOT NULL,
                ssh_target              TEXT NOT NULL,
                port                    INTEGER,
                identity_file           TEXT,
                extra_ssh_args_json     TEXT NOT NULL DEFAULT '[]',
                default_cwd             TEXT,
                auto_sync_profiles      INTEGER NOT NULL DEFAULT 1,
                upload_binary_over_ssh  INTEGER NOT NULL DEFAULT 0,
                last_connected_at       INTEGER
            );
            CREATE TABLE IF NOT EXISTS remote_projects (
                id              TEXT PRIMARY KEY,
                host_id         TEXT NOT NULL REFERENCES remote_hosts(id) ON DELETE CASCADE,
                remote_path     TEXT NOT NULL,
                last_opened_at  INTEGER NOT NULL,
                UNIQUE(host_id, remote_path)
            );
            CREATE INDEX IF NOT EXISTS idx_agent_sessions_cwd_updated
                ON agent_sessions (cwd, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_agent_sessions_updated
                ON agent_sessions (updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_agent_session_image_refs_hash
                ON agent_session_image_refs (image_hash);
            CREATE INDEX IF NOT EXISTS idx_agent_session_tool_blob_refs_hash
                ON agent_session_tool_blob_refs (blob_hash);
            CREATE INDEX IF NOT EXISTS idx_remote_projects_host_opened
                ON remote_projects (host_id, last_opened_at DESC);",
        )?;

        let mut existing_cols = HashSet::new();
        {
            let mut stmt = conn.prepare("PRAGMA table_info(agent_sessions)")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let col_name: String = row.get(1)?;
                existing_cols.insert(col_name);
            }
        }
        if !existing_cols.contains("data_type") {
            conn.execute(
                "ALTER TABLE agent_sessions ADD COLUMN data_type TEXT NOT NULL DEFAULT 'json'",
                [],
            )?;
        }
        if !existing_cols.contains("data") {
            conn.execute("ALTER TABLE agent_sessions ADD COLUMN data BLOB", [])?;
        }
        if !existing_cols.contains("search_text") {
            conn.execute(
                "ALTER TABLE agent_sessions ADD COLUMN search_text TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !existing_cols.contains("remote_host_id") {
            conn.execute(
                "ALTER TABLE agent_sessions ADD COLUMN remote_host_id TEXT",
                [],
            )?;
        }
        if !existing_cols.contains("last_seq") {
            conn.execute(
                "ALTER TABLE agent_sessions ADD COLUMN last_seq INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !existing_cols.contains("role_id") {
            conn.execute("ALTER TABLE agent_sessions ADD COLUMN role_id TEXT", [])?;
        }
        if !existing_cols.contains("role_name") {
            conn.execute("ALTER TABLE agent_sessions ADD COLUMN role_name TEXT", [])?;
        }
        if !existing_cols.contains("custom_title") {
            conn.execute(
                "ALTER TABLE agent_sessions ADD COLUMN custom_title TEXT",
                [],
            )?;
        }
        if !existing_cols.contains("subagents_json") {
            conn.execute(
                "ALTER TABLE agent_sessions ADD COLUMN subagents_json TEXT",
                [],
            )?;
        }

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

    /// Loads unified local + remote recent project storage keys in MRU order.
    pub fn load_recent_project_mru(&self) -> Result<Vec<String>> {
        let Some(raw) = self.load_app_state("recent_project_mru")? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default())
    }

    /// Replaces the unified local + remote recent project MRU order in `app_state`.
    pub fn save_recent_project_mru(&mut self, keys: &[String]) -> Result<()> {
        let json = serde_json::to_string(keys)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.save_app_state("recent_project_mru", &json)
    }

    /// Loads ordered pinned session IDs from `app_state`.
    pub fn load_pinned_sessions(&self) -> Result<Vec<String>> {
        let Some(raw) = self.load_app_state("pinned_sessions")? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default())
    }

    /// Replaces the ordered pinned session IDs in `app_state`.
    pub fn save_pinned_sessions(&mut self, ids: &[String]) -> Result<()> {
        let json = serde_json::to_string(ids)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.save_app_state("pinned_sessions", &json)
    }

    /// Loads manual drag-and-drop project order keys from `app_state`.
    pub fn load_project_order(&self) -> Result<Vec<String>> {
        let Some(raw) = self.load_app_state("project_order")? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default())
    }

    /// Replaces the manual drag-and-drop project order keys in `app_state`.
    pub fn save_project_order(&mut self, keys: &[String]) -> Result<()> {
        let json = serde_json::to_string(keys)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.save_app_state("project_order", &json)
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

    /// Loads serialized application settings JSON from `app_state`, if saved.
    pub fn load_app_settings_json(&self) -> Result<Option<String>> {
        self.load_app_state("app_settings")
    }

    /// Persists serialized application settings JSON into `app_state`.
    pub fn save_app_settings_json(&mut self, json: &str) -> Result<()> {
        self.save_app_state("app_settings", json)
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
                    message_count, prompt_count, created_at, updated_at,
                    remote_host_id, last_seq, role_id, role_name, custom_title, subagents_json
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
            let raw_last_seq: i64 = row.get(11)?;
            let raw_subagents: Option<String> = row.get(15)?;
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
                remote_host_id: row.get(10)?,
                last_seq: u64::try_from(raw_last_seq).unwrap_or(0),
                role_id: row.get(12)?,
                role_name: row.get(13)?,
                custom_title: row.get(14)?,
                subagents: parse_subagents_json(raw_subagents.as_deref()),
            });
        }
        Ok(sessions)
    }

    /// Loads metadata (without `items_json`) for a single persisted agent session by id.
    pub fn load_agent_session_by_id(&self, id: &str) -> Result<Option<SavedAgentSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, agent_id, agent_name, profile, cwd, title,
                    message_count, prompt_count, created_at, updated_at,
                    remote_host_id, last_seq, role_id, role_name, custom_title, subagents_json
             FROM agent_sessions
             WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let msg_count: i64 = row.get(6)?;
        let prompt_count: i64 = row.get(7)?;
        let raw_last_seq: i64 = row.get(11)?;
        let raw_subagents: Option<String> = row.get(15)?;
        Ok(Some(SavedAgentSession {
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
            remote_host_id: row.get(10)?,
            last_seq: u64::try_from(raw_last_seq).unwrap_or(0),
            role_id: row.get(12)?,
            role_name: row.get(13)?,
            custom_title: row.get(14)?,
            subagents: parse_subagents_json(raw_subagents.as_deref()),
        }))
    }

    /// Loads a persisted agent session directly into a [`PersistedChatSession`] with
    /// deduplicated images hydrated straight from raw SQLite BLOBs into `Arc<gpui::Image>`,
    /// avoiding `PNG -> base64 -> JSON -> parse -> decode_base64` round-tripping.
    pub fn load_agent_session_payload(&self, id: &str) -> Result<Option<PersistedChatSession>> {
        let mut stmt = self
            .conn
            .prepare("SELECT items_json, data_type, data FROM agent_sessions WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let items_json: String = row.get(0)?;
        let data_type: String = row.get(1)?;
        let data: Option<Vec<u8>> = row.get(2)?;

        let json = decode_session_json(items_json, &data_type, data.as_deref())?;
        let Some(mut session) = PersistedChatSession::from_json(&json) else {
            return Ok(None);
        };
        if json.contains("\"hash\"") {
            let mut cache: HashMap<String, Option<Arc<gpui::Image>>> = HashMap::new();
            let mut img_stmt = self
                .conn
                .prepare_cached("SELECT data FROM agent_session_images WHERE hash = ?1")?;
            rehydrate_session_images_binary_recursive(&mut session, &mut img_stmt, &mut cache)?;
        }
        Ok(Some(session))
    }

    /// Loads serialized `items_json` for a single persisted agent session on demand,
    /// decompressing gzip payloads and rehydrating deduplicated image blobs from `aera.db`.
    pub fn load_agent_session_items(&self, id: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT items_json, data_type, data FROM agent_sessions WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let items_json: String = row.get(0)?;
        let data_type: String = row.get(1)?;
        let data: Option<Vec<u8>> = row.get(2)?;

        let json = decode_session_json(items_json, &data_type, data.as_deref())?;
        rehydrate_session_images(&self.conn, json).map(Some)
    }

    /// Loads and decompresses an offloaded tool-call body payload JSON by its SHA-256 hash.
    pub fn load_agent_tool_blob(&self, hash: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT data FROM agent_session_tool_blobs WHERE hash = ?1")?;
        let mut rows = stmt.query(params![hash])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let compressed: Vec<u8> = row.get(0)?;
        decompress_gzip(&compressed).map(Some)
    }

    /// Searches persisted sessions in SQLite and returns `(session_id, snippet)` pairs
    /// without loading image blobs or keeping `items_json` in memory.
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
        // SQLite `lower()` only folds ASCII characters; non-ASCII queries filter on `search_text` in Rust.
        if query_lower.is_ascii() {
            conditions.push(
                "((data_type = 'json' AND instr(lower(items_json), ?) > 0) \
                  OR (data_type != 'json' AND instr(lower(search_text), ?) > 0))"
                    .to_string(),
            );
            args.push(query_lower.to_string());
            args.push(query_lower.to_string());
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT id, items_json, data_type, search_text \
             FROM agent_sessions {where_clause} ORDER BY updated_at DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(args.iter()))?;
        let mut matches = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let items_json: String = row.get(1)?;
            let data_type: String = row.get(2)?;
            let search_text: String = row.get(3)?;

            let snippet = if data_type == DATA_TYPE_GZIP {
                snippet_from_text(&search_text, query_lower)
            } else {
                extract_search_snippet(&items_json, query_lower)
            };
            if let Some(snippet) = snippet {
                matches.push((id, snippet));
            }
        }
        Ok(matches)
    }

    /// One-time migration that strips tool calls and thoughts from persisted `search_text`,
    /// clears legacy `agent_session_tool_blobs.detail_text`, and runs `VACUUM` when any rows
    /// were updated so disk space is reclaimed immediately.
    #[cfg(test)]
    pub fn migrate_search_text_v2(&mut self) -> Result<bool> {
        self.migrate_search_text_v2_inner(true)
    }

    fn migrate_search_text_v2_inner(&mut self, run_vacuum: bool) -> Result<bool> {
        if self.load_app_state(SEARCH_TEXT_VERSION_KEY)?.as_deref() == Some(SEARCH_TEXT_VERSION) {
            return Ok(false);
        }

        let has_detail_text_col = {
            let mut stmt = self
                .conn
                .prepare("PRAGMA table_info(agent_session_tool_blobs)")?;
            let mut rows = stmt.query([])?;
            let mut found = false;
            while let Some(row) = rows.next()? {
                let col_name: String = row.get(1)?;
                if col_name == "detail_text" {
                    found = true;
                    break;
                }
            }
            found
        };

        let cleared_blobs = if has_detail_text_col {
            self.conn.execute(
                "UPDATE agent_session_tool_blobs SET detail_text = NULL WHERE detail_text IS NOT NULL",
                [],
            )?
        } else {
            0
        };

        let session_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM agent_sessions WHERE data_type != 'json'")?;
            let mut rows = stmt.query([])?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next()? {
                ids.push(row.get(0)?);
            }
            ids
        };

        let tx = self.conn.transaction()?;
        let mut updated_sessions = 0usize;
        {
            let mut select_stmt = tx.prepare(
                "SELECT items_json, data_type, data, search_text \
                 FROM agent_sessions WHERE id = ?1",
            )?;
            let mut update_stmt =
                tx.prepare("UPDATE agent_sessions SET search_text = ?2 WHERE id = ?1")?;
            for id in &session_ids {
                let mut rows = select_stmt.query(params![id])?;
                let Some(row) = rows.next()? else {
                    continue;
                };
                let items_json: String = row.get(0)?;
                let data_type: String = row.get(1)?;
                let data: Option<Vec<u8>> = row.get(2)?;
                let old_search_text: String = row.get(3)?;
                drop(rows);

                let Ok(json) = decode_session_json(items_json, &data_type, data.as_deref()) else {
                    continue;
                };
                let Some(session) = PersistedChatSession::from_json(&json) else {
                    continue;
                };
                let new_search_text = extract_items_search_text(&session);
                if new_search_text != old_search_text {
                    update_stmt.execute(params![id, new_search_text])?;
                    updated_sessions += 1;
                }
            }
        }
        tx.execute(
            "INSERT INTO app_state (key, value)
             VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SEARCH_TEXT_VERSION_KEY, SEARCH_TEXT_VERSION],
        )?;
        tx.commit()?;

        let changed = cleared_blobs > 0 || updated_sessions > 0;
        if run_vacuum && changed {
            let _ = self.conn.execute_batch("VACUUM;");
        }
        Ok(changed)
    }

    /// One-time migration that offloads bloated `EditedFiles.fallback_diffs` into
    /// `agent_session_tool_blobs`, then runs `VACUUM` when any sessions were shrunk.
    #[cfg(test)]
    pub fn migrate_edited_files_blobs_v1(&mut self) -> Result<bool> {
        self.migrate_edited_files_blobs_v1_inner(true)
    }

    fn migrate_edited_files_blobs_v1_inner(&mut self, run_vacuum: bool) -> Result<bool> {
        if self
            .load_app_state(EDITED_FILES_BLOBS_VERSION_KEY)?
            .as_deref()
            == Some(EDITED_FILES_BLOBS_VERSION)
        {
            return Ok(false);
        }

        let session_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM agent_sessions WHERE data_type = 'gzip'")?;
            let mut rows = stmt.query([])?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next()? {
                ids.push(row.get(0)?);
            }
            ids
        };

        let tx = self.conn.transaction()?;
        let mut updated_sessions = 0usize;
        {
            let mut select_stmt =
                tx.prepare("SELECT items_json, data_type, data FROM agent_sessions WHERE id = ?1")?;
            let mut update_stmt =
                tx.prepare("UPDATE agent_sessions SET data = ?2 WHERE id = ?1")?;
            let mut blob_exists_stmt =
                tx.prepare_cached("SELECT 1 FROM agent_session_tool_blobs WHERE hash = ?1")?;
            let mut insert_blob_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO agent_session_tool_blobs (hash, data) VALUES (?1, ?2)",
            )?;
            let mut insert_ref_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO agent_session_tool_blob_refs (session_id, blob_hash) \
                 VALUES (?1, ?2)",
            )?;
            for id in &session_ids {
                let mut rows = select_stmt.query(params![id])?;
                let Some(row) = rows.next()? else {
                    continue;
                };
                let items_json: String = row.get(0)?;
                let data_type: String = row.get(1)?;
                let data: Option<Vec<u8>> = row.get(2)?;
                drop(rows);

                let Ok(json) = decode_session_json(items_json, &data_type, data.as_deref()) else {
                    continue;
                };
                if !json.contains("\"fallback_diffs\":[{") {
                    continue;
                }
                let Some(mut session) = PersistedChatSession::from_json(&json) else {
                    continue;
                };
                let mut seen_blobs = HashSet::new();
                let mut refs_to_add = HashSet::new();
                let mut new_blobs: Vec<(String, Vec<u8>)> = Vec::new();
                let modified = offload_edited_files_recursive(
                    &mut session,
                    &mut blob_exists_stmt,
                    &mut seen_blobs,
                    &mut refs_to_add,
                    &mut new_blobs,
                )?;
                if !modified {
                    continue;
                }
                let Ok(shrunk_json) = serde_json::to_string(&session) else {
                    continue;
                };
                let compressed = compress_gzip(shrunk_json.as_bytes())?;
                for (hash, blob) in new_blobs {
                    insert_blob_stmt.execute(params![hash, blob])?;
                }
                for hash in refs_to_add {
                    insert_ref_stmt.execute(params![id, hash])?;
                }
                update_stmt.execute(params![id, compressed])?;
                updated_sessions += 1;
            }
        }
        tx.execute(
            "INSERT INTO app_state (key, value)
             VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![EDITED_FILES_BLOBS_VERSION_KEY, EDITED_FILES_BLOBS_VERSION],
        )?;
        tx.commit()?;

        if run_vacuum && updated_sessions > 0 {
            let _ = self.conn.execute_batch("VACUUM;");
        }
        Ok(updated_sessions > 0)
    }

    /// Runs all one-time startup migrations and coalesces any needed `VACUUM` to a single pass.
    pub fn run_startup_migrations(&mut self) -> Result<bool> {
        let mut changed = self.migrate_search_text_v2_inner(false)?;
        changed |= self.migrate_edited_files_blobs_v1_inner(false)?;
        if changed {
            let _ = self.conn.execute_batch("VACUUM;");
        }
        Ok(changed)
    }

    /// Inserts or updates a persisted agent session from serialized `items_json`, compressing
    /// the JSON payload with gzip and deduplicating embedded images and offloaded tool blobs.
    pub fn upsert_agent_session(&mut self, session: &SavedAgentSession) -> Result<()> {
        let tx = self.conn.transaction()?;
        let mut prepared = prepare_session_payload(&tx, &session.items_json)?;
        write_prepared_agent_session(&tx, session, &mut prepared)?;
        tx.commit()
    }

    /// Inserts or updates a persisted agent session directly from a structured
    /// `PersistedChatSession`, avoiding a redundant JSON serialize/parse round-trip.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn upsert_agent_session_with_payload(
        &mut self,
        meta: &SavedAgentSession,
        session: PersistedChatSession,
    ) -> Result<()> {
        self.upsert_agent_session_with_blobs(meta, session, Vec::new())
    }

    /// Inserts or updates a persisted agent session along with any precomputed tool blobs
    /// preserved across coalesced saves.
    pub fn upsert_agent_session_with_blobs(
        &mut self,
        meta: &SavedAgentSession,
        session: PersistedChatSession,
        precomputed_tool_blobs: Vec<PreparedToolBlob>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let mut prepared =
            prepare_session_payload_from_session(&tx, session, precomputed_tool_blobs)?;
        write_prepared_agent_session(&tx, meta, &mut prepared)?;
        tx.commit()
    }

    /// Renames a persisted agent session's title and `custom_title` without altering message payloads.
    pub fn rename_agent_session(&mut self, id: &str, title: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE agent_sessions SET title = ?2, custom_title = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(())
    }

    /// Deletes a persisted agent session by id and prunes unreferenced image and tool blobs.
    pub fn delete_agent_session(&mut self, id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM agent_sessions WHERE id = ?1", params![id])?;

        let removed_images = load_session_refs(
            &tx,
            "SELECT image_hash FROM agent_session_image_refs WHERE session_id = ?1",
            id,
        )?;
        if !removed_images.is_empty() {
            tx.execute(
                "DELETE FROM agent_session_image_refs WHERE session_id = ?1",
                params![id],
            )?;
            let mut prune_img_stmt = tx.prepare_cached(
                "DELETE FROM agent_session_images
                 WHERE hash = ?1
                   AND NOT EXISTS (SELECT 1 FROM agent_session_image_refs WHERE image_hash = ?1)",
            )?;
            for hash in &removed_images {
                prune_img_stmt.execute(params![hash])?;
            }
        }

        let removed_blobs = load_session_refs(
            &tx,
            "SELECT blob_hash FROM agent_session_tool_blob_refs WHERE session_id = ?1",
            id,
        )?;
        if !removed_blobs.is_empty() {
            tx.execute(
                "DELETE FROM agent_session_tool_blob_refs WHERE session_id = ?1",
                params![id],
            )?;
            let mut prune_blob_stmt = tx.prepare_cached(
                "DELETE FROM agent_session_tool_blobs
                 WHERE hash = ?1
                   AND NOT EXISTS (SELECT 1 FROM agent_session_tool_blob_refs WHERE blob_hash = ?1)",
            )?;
            for hash in &removed_blobs {
                prune_blob_stmt.execute(params![hash])?;
            }
        }

        tx.commit()
    }

    /// Loads all saved remote SSH hosts ordered by most recently connected, then name.
    pub fn load_remote_hosts(&self) -> Result<Vec<RemoteHostRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, ssh_target, port, identity_file, extra_ssh_args_json,
                    default_cwd, auto_sync_profiles, upload_binary_over_ssh, last_connected_at
             FROM remote_hosts
             ORDER BY COALESCE(last_connected_at, 0) DESC, name ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut hosts = Vec::new();
        while let Some(row) = rows.next()? {
            let port_raw: Option<i64> = row.get(3)?;
            let extra_json: String = row.get(5)?;
            let auto_sync: i64 = row.get(7)?;
            let upload_ssh: i64 = row.get(8)?;
            hosts.push(RemoteHostRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                ssh_target: row.get(2)?,
                port: port_raw.and_then(|p| u16::try_from(p).ok()),
                identity_file: row.get(4)?,
                extra_ssh_args: serde_json::from_str(&extra_json).unwrap_or_default(),
                default_cwd: row.get(6)?,
                auto_sync_profiles: auto_sync != 0,
                upload_binary_over_ssh: upload_ssh != 0,
                last_connected_at: row.get(9)?,
            });
        }
        Ok(hosts)
    }

    /// Inserts or updates a remote SSH host configuration.
    pub fn upsert_remote_host(&mut self, host: &RemoteHostRecord) -> Result<()> {
        let extra_json = serde_json::to_string(&host.extra_ssh_args)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.conn.execute(
            "INSERT INTO remote_hosts (
                id, name, ssh_target, port, identity_file, extra_ssh_args_json,
                default_cwd, auto_sync_profiles, upload_binary_over_ssh, last_connected_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name                   = excluded.name,
                ssh_target             = excluded.ssh_target,
                port                   = excluded.port,
                identity_file          = excluded.identity_file,
                extra_ssh_args_json    = excluded.extra_ssh_args_json,
                default_cwd            = excluded.default_cwd,
                auto_sync_profiles     = excluded.auto_sync_profiles,
                upload_binary_over_ssh = excluded.upload_binary_over_ssh,
                last_connected_at      = excluded.last_connected_at",
            params![
                host.id,
                host.name,
                host.ssh_target,
                host.port.map(i64::from),
                host.identity_file,
                extra_json,
                host.default_cwd,
                i64::from(host.auto_sync_profiles),
                i64::from(host.upload_binary_over_ssh),
                host.last_connected_at,
            ],
        )?;
        Ok(())
    }

    /// Deletes a remote host by id (and cascades to `remote_projects`).
    pub fn delete_remote_host(&mut self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM remote_hosts WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Loads saved remote project folders ordered by most recently opened.
    pub fn load_remote_projects(&self) -> Result<Vec<RemoteProjectRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, host_id, remote_path, last_opened_at
             FROM remote_projects
             ORDER BY last_opened_at DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut projects = Vec::new();
        while let Some(row) = rows.next()? {
            projects.push(RemoteProjectRecord {
                id: row.get(0)?,
                host_id: row.get(1)?,
                remote_path: row.get(2)?,
                last_opened_at: row.get(3)?,
            });
        }
        Ok(projects)
    }

    /// Inserts or updates a remote project folder entry.
    pub fn upsert_remote_project(&mut self, project: &RemoteProjectRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO remote_projects (id, host_id, remote_path, last_opened_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(host_id, remote_path) DO UPDATE SET
                last_opened_at = excluded.last_opened_at",
            params![
                project.id,
                project.host_id,
                project.remote_path,
                project.last_opened_at,
            ],
        )?;
        Ok(())
    }

    /// Deletes a saved remote project entry by id.
    pub fn delete_remote_project(&mut self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM remote_projects WHERE id = ?1", params![id])?;
        Ok(())
    }
}

/// Persisted remote SSH host entry (`remote_hosts` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostRecord {
    pub id: String,
    pub name: String,
    pub ssh_target: String,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub extra_ssh_args: Vec<String>,
    pub default_cwd: Option<String>,
    pub auto_sync_profiles: bool,
    pub upload_binary_over_ssh: bool,
    pub last_connected_at: Option<i64>,
}

/// Persisted remote project path entry (`remote_projects` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProjectRecord {
    pub id: String,
    pub host_id: String,
    pub remote_path: String,
    pub last_opened_at: i64,
}

/// Initial application state loaded once at startup from `aera.db`.
#[derive(Clone, Debug, Default)]
pub struct StartupSnapshot {
    pub app_settings_json: Option<String>,
    pub panels: Option<[SavedPanel; 3]>,
    pub window_bounds: Option<SavedWindowBounds>,
    pub agent_settings: BTreeMap<String, String>,
    pub recent_projects: Vec<String>,
    pub recent_project_mru: Vec<String>,
    pub pinned_sessions: Vec<String>,
    pub project_order: Vec<String>,
    pub current_project: Option<String>,
    pub remote_hosts: Vec<RemoteHostRecord>,
    pub remote_projects: Vec<RemoteProjectRecord>,
}

enum DbCmd {
    UpsertSession {
        id: String,
        generation: u64,
    },
    RenameSession {
        id: String,
        title: String,
    },
    DeleteSession(String),
    LoadSessions {
        cwds: Vec<String>,
        reply: mpsc::SyncSender<Vec<SavedAgentSession>>,
    },
    LoadSessionById {
        id: String,
        reply: mpsc::SyncSender<Option<SavedAgentSession>>,
    },
    LoadSessionItems {
        id: String,
        reply: mpsc::SyncSender<Option<String>>,
    },
    LoadSessionPayload {
        id: String,
        reply: mpsc::SyncSender<Option<PersistedChatSession>>,
    },
    LoadToolBlob {
        hash: String,
        reply: mpsc::SyncSender<Option<String>>,
    },
    SearchSnippets {
        cwds: Vec<String>,
        query_lower: String,
        reply: mpsc::SyncSender<Vec<(String, String)>>,
    },
    LoadStartup(mpsc::SyncSender<StartupSnapshot>),
    SavePanels([SavedPanel; 3]),
    SaveAppSettingsJson(String),
    SaveAgentSetting {
        key: String,
        value: String,
    },
    SaveRecentProjects(Vec<String>),
    SaveRecentProjectMru(Vec<String>),
    SavePinnedSessions(Vec<String>),
    SaveProjectOrder(Vec<String>),
    SaveCurrentProject(String),
    SaveWindowBounds(SavedWindowBounds),
    UpsertRemoteHost(RemoteHostRecord),
    DeleteRemoteHost(String),
    UpsertRemoteProject(RemoteProjectRecord),
    DeleteRemoteProject(String),
    RunStartupMigrations,
    Flush(mpsc::SyncSender<()>),
}

fn log_db_err<T>(op: &str, res: Result<T>) -> Option<T> {
    match res {
        Ok(val) => Some(val),
        Err(err) => {
            eprintln!("aera-db {op} failed: {err}");
            None
        }
    }
}

struct StructuredUpsert {
    meta: SavedAgentSession,
    session: PersistedChatSession,
    tool_blobs: Vec<PreparedToolBlob>,
}

enum PendingUpsert {
    Raw(Box<SavedAgentSession>),
    Structured(Box<StructuredUpsert>),
}

struct DbQueueState {
    closed: bool,
    next_gen: u64,
    ops: VecDeque<DbCmd>,
    pending_upserts: HashMap<String, (u64, PendingUpsert)>,
}

impl DbQueueState {
    /// Enqueues or coalesces a pending session upsert, preserving any precomputed tool blobs
    /// from the superseded snapshot so newly offloaded bodies are never dropped before hitting
    /// SQLite. Returns `(superseded_payload_to_drop_outside_lock, should_notify_worker)`.
    fn enqueue_upsert(
        &mut self,
        id: String,
        mut payload: PendingUpsert,
    ) -> (Option<PendingUpsert>, bool) {
        if self.closed {
            return (Some(payload), false);
        }
        if let Some((_, existing)) = self.pending_upserts.get_mut(&id) {
            if let (PendingUpsert::Structured(prev), PendingUpsert::Structured(next)) =
                (&mut *existing, &mut payload)
                && !prev.tool_blobs.is_empty()
            {
                if next.tool_blobs.is_empty() {
                    std::mem::swap(&mut prev.tool_blobs, &mut next.tool_blobs);
                } else {
                    let mut seen: HashSet<String> =
                        next.tool_blobs.iter().map(|b| b.hash.clone()).collect();
                    for blob in prev.tool_blobs.drain(..) {
                        if !seen.contains(&blob.hash) {
                            seen.insert(blob.hash.clone());
                            next.tool_blobs.push(blob);
                        }
                    }
                }
            }
            return (Some(std::mem::replace(existing, payload)), false);
        }
        let generation = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1);
        self.pending_upserts
            .insert(id.clone(), (generation, payload));
        self.ops.push_back(DbCmd::UpsertSession { id, generation });
        (None, true)
    }
}

struct DbQueueShared {
    state: Mutex<DbQueueState>,
    notify: Condvar,
}

struct DbQueueHandle {
    shared: Arc<DbQueueShared>,
}

impl Drop for DbQueueHandle {
    fn drop(&mut self) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.closed = true;
        self.shared.notify.notify_all();
    }
}

/// Asynchronous persistence handle backed by a single long-lived SQLite worker thread.
///
/// Opens `aera.db` once, coalesces pending session upserts per session id so bursts of updates
/// never accumulate gigabytes of stale snapshots in RAM, and executes startup reads and `flush`
/// as FIFO barriers over the same connection.
#[derive(Clone)]
pub struct AppDatabase {
    handle: Arc<DbQueueHandle>,
}

impl std::fmt::Debug for AppDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppDatabase").finish_non_exhaustive()
    }
}

impl AppDatabase {
    /// Opens a background database worker on `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::open(path)?;
        Ok(Self::from_database(db))
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let db = Database::open_in_memory()?;
        Ok(Self::from_database(db))
    }

    fn from_database(mut db: Database) -> Self {
        let shared = Arc::new(DbQueueShared {
            state: Mutex::new(DbQueueState {
                closed: false,
                next_gen: 1,
                ops: VecDeque::new(),
                pending_upserts: HashMap::new(),
            }),
            notify: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let spawn_res = std::thread::Builder::new()
            .name("aera-db".to_string())
            .spawn(move || {
                enum WorkerItem {
                    Upsert(Box<PendingUpsert>),
                    Cmd(DbCmd),
                }

                loop {
                    let next = {
                        let mut guard = worker_shared
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        while guard.ops.is_empty() && !guard.closed {
                            guard = worker_shared
                                .notify
                                .wait(guard)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        let Some(cmd) = guard.ops.pop_front() else {
                            break;
                        };
                        match cmd {
                            DbCmd::UpsertSession { id, generation } => {
                                let matches = guard
                                    .pending_upserts
                                    .get(&id)
                                    .is_some_and(|(pending_gen, _)| *pending_gen == generation);
                                if matches {
                                    guard
                                        .pending_upserts
                                        .remove(&id)
                                        .map(|(_, session)| WorkerItem::Upsert(Box::new(session)))
                                } else {
                                    None
                                }
                            }
                            other => Some(WorkerItem::Cmd(other)),
                        }
                    };
                    let Some(item) = next else {
                        continue;
                    };
                    match item {
                        WorkerItem::Upsert(payload) => match *payload {
                            PendingUpsert::Raw(session) => {
                                log_db_err(
                                    "upsert_agent_session",
                                    db.upsert_agent_session(&session),
                                );
                            }
                            PendingUpsert::Structured(structured) => {
                                let StructuredUpsert {
                                    meta,
                                    session,
                                    tool_blobs,
                                } = *structured;
                                log_db_err(
                                    "upsert_agent_session_with_blobs",
                                    db.upsert_agent_session_with_blobs(&meta, session, tool_blobs),
                                );
                            }
                        },
                        WorkerItem::Cmd(cmd) => match cmd {
                            DbCmd::UpsertSession { .. } => {}
                            DbCmd::RenameSession { id, title } => {
                                log_db_err(
                                    "rename_agent_session",
                                    db.rename_agent_session(&id, &title),
                                );
                            }
                            DbCmd::DeleteSession(id) => {
                                log_db_err("delete_agent_session", db.delete_agent_session(&id));
                            }
                            DbCmd::LoadSessions { cwds, reply } => {
                                let rows = log_db_err(
                                    "load_agent_sessions",
                                    db.load_agent_sessions(&cwds),
                                )
                                .unwrap_or_default();
                                let _ = reply.send(rows);
                            }
                            DbCmd::LoadSessionById { id, reply } => {
                                let session = log_db_err(
                                    "load_agent_session_by_id",
                                    db.load_agent_session_by_id(&id),
                                )
                                .flatten();
                                let _ = reply.send(session);
                            }
                            DbCmd::LoadSessionItems { id, reply } => {
                                let items = log_db_err(
                                    "load_agent_session_items",
                                    db.load_agent_session_items(&id),
                                )
                                .flatten();
                                let _ = reply.send(items);
                            }
                            DbCmd::LoadSessionPayload { id, reply } => {
                                let payload = log_db_err(
                                    "load_agent_session_payload",
                                    db.load_agent_session_payload(&id),
                                )
                                .flatten();
                                let _ = reply.send(payload);
                            }
                            DbCmd::LoadToolBlob { hash, reply } => {
                                let blob = log_db_err(
                                    "load_agent_tool_blob",
                                    db.load_agent_tool_blob(&hash),
                                )
                                .flatten();
                                let _ = reply.send(blob);
                            }
                            DbCmd::SearchSnippets {
                                cwds,
                                query_lower,
                                reply,
                            } => {
                                let snippets = log_db_err(
                                    "search_agent_session_snippets",
                                    db.search_agent_session_snippets(&cwds, &query_lower),
                                )
                                .unwrap_or_default();
                                let _ = reply.send(snippets);
                            }
                            DbCmd::LoadStartup(reply) => {
                                let snapshot = StartupSnapshot {
                                    app_settings_json: log_db_err(
                                        "load_app_settings_json",
                                        db.load_app_settings_json(),
                                    )
                                    .flatten(),
                                    panels: log_db_err("load_panels", db.load_panels()).flatten(),
                                    window_bounds: log_db_err(
                                        "load_window_bounds",
                                        db.load_window_bounds(),
                                    )
                                    .flatten(),
                                    agent_settings: log_db_err(
                                        "load_agent_settings",
                                        db.load_agent_settings(),
                                    )
                                    .unwrap_or_default(),
                                    recent_projects: log_db_err(
                                        "load_recent_projects",
                                        db.load_recent_projects(),
                                    )
                                    .unwrap_or_default(),
                                    recent_project_mru: log_db_err(
                                        "load_recent_project_mru",
                                        db.load_recent_project_mru(),
                                    )
                                    .unwrap_or_default(),
                                    pinned_sessions: log_db_err(
                                        "load_pinned_sessions",
                                        db.load_pinned_sessions(),
                                    )
                                    .unwrap_or_default(),
                                    project_order: log_db_err(
                                        "load_project_order",
                                        db.load_project_order(),
                                    )
                                    .unwrap_or_default(),
                                    current_project: log_db_err(
                                        "load_current_project",
                                        db.load_current_project(),
                                    )
                                    .flatten(),
                                    remote_hosts: log_db_err(
                                        "load_remote_hosts",
                                        db.load_remote_hosts(),
                                    )
                                    .unwrap_or_default(),
                                    remote_projects: log_db_err(
                                        "load_remote_projects",
                                        db.load_remote_projects(),
                                    )
                                    .unwrap_or_default(),
                                };
                                let _ = reply.send(snapshot);
                            }
                            DbCmd::SavePanels(panels) => {
                                log_db_err("save_panels", db.save_panels(&panels));
                            }
                            DbCmd::SaveAppSettingsJson(json) => {
                                log_db_err(
                                    "save_app_settings_json",
                                    db.save_app_settings_json(&json),
                                );
                            }
                            DbCmd::SaveAgentSetting { key, value } => {
                                log_db_err(
                                    "save_agent_setting",
                                    db.save_agent_setting(&key, &value),
                                );
                            }
                            DbCmd::SaveRecentProjects(paths) => {
                                log_db_err("save_recent_projects", db.save_recent_projects(&paths));
                            }
                            DbCmd::SaveRecentProjectMru(keys) => {
                                log_db_err(
                                    "save_recent_project_mru",
                                    db.save_recent_project_mru(&keys),
                                );
                            }
                            DbCmd::SavePinnedSessions(ids) => {
                                log_db_err("save_pinned_sessions", db.save_pinned_sessions(&ids));
                            }
                            DbCmd::SaveProjectOrder(keys) => {
                                log_db_err("save_project_order", db.save_project_order(&keys));
                            }
                            DbCmd::SaveCurrentProject(path) => {
                                log_db_err("save_current_project", db.save_current_project(&path));
                            }
                            DbCmd::SaveWindowBounds(bounds) => {
                                log_db_err("save_window_bounds", db.save_window_bounds(bounds));
                            }
                            DbCmd::UpsertRemoteHost(host) => {
                                log_db_err("upsert_remote_host", db.upsert_remote_host(&host));
                            }
                            DbCmd::DeleteRemoteHost(id) => {
                                log_db_err("delete_remote_host", db.delete_remote_host(&id));
                            }
                            DbCmd::UpsertRemoteProject(project) => {
                                log_db_err(
                                    "upsert_remote_project",
                                    db.upsert_remote_project(&project),
                                );
                            }
                            DbCmd::DeleteRemoteProject(id) => {
                                log_db_err("delete_remote_project", db.delete_remote_project(&id));
                            }
                            DbCmd::RunStartupMigrations => {
                                log_db_err("run_startup_migrations", db.run_startup_migrations());
                            }
                            DbCmd::Flush(reply) => {
                                let _ = reply.send(());
                            }
                        },
                    }
                }
            });
        if spawn_res.is_err() {
            // If thread creation fails, mark closed so callers degrade cleanly to no-op/empty.
            let mut guard = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.closed = true;
        }
        Self {
            handle: Arc::new(DbQueueHandle { shared }),
        }
    }

    fn enqueue(&self, cmd: DbCmd) -> bool {
        let mut guard = self
            .handle
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        guard.ops.push_back(cmd);
        self.handle.shared.notify.notify_one();
        true
    }

    /// Loads startup settings, workspace panels, window bounds, and project metadata once.
    pub fn load_startup_snapshot(&self) -> StartupSnapshot {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::LoadStartup(reply)) {
            return StartupSnapshot::default();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn save_panels(&self, panels: &[SavedPanel; 3]) {
        let _ = self.enqueue(DbCmd::SavePanels(*panels));
    }

    pub fn save_app_settings_json(&self, json: String) {
        let _ = self.enqueue(DbCmd::SaveAppSettingsJson(json));
    }

    pub fn save_agent_setting(&self, key: String, value: String) {
        let _ = self.enqueue(DbCmd::SaveAgentSetting { key, value });
    }

    pub fn save_recent_projects(&self, paths: Vec<String>) {
        let _ = self.enqueue(DbCmd::SaveRecentProjects(paths));
    }

    pub fn save_recent_project_mru(&self, keys: Vec<String>) {
        let _ = self.enqueue(DbCmd::SaveRecentProjectMru(keys));
    }

    pub fn save_pinned_sessions(&self, ids: Vec<String>) {
        let _ = self.enqueue(DbCmd::SavePinnedSessions(ids));
    }

    pub fn save_project_order(&self, keys: Vec<String>) {
        let _ = self.enqueue(DbCmd::SaveProjectOrder(keys));
    }

    pub fn save_current_project(&self, path: String) {
        let _ = self.enqueue(DbCmd::SaveCurrentProject(path));
    }

    pub fn save_window_bounds(&self, bounds: SavedWindowBounds) {
        let _ = self.enqueue(DbCmd::SaveWindowBounds(bounds));
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn upsert_agent_session(&self, session: SavedAgentSession) {
        let id = session.id.clone();
        self.enqueue_upsert(id, PendingUpsert::Raw(Box::new(session)));
    }

    pub fn upsert_agent_session_payload(
        &self,
        meta: SavedAgentSession,
        session: PersistedChatSession,
        tool_blobs: Vec<PreparedToolBlob>,
    ) {
        let id = meta.id.clone();
        self.enqueue_upsert(
            id,
            PendingUpsert::Structured(Box::new(StructuredUpsert {
                meta,
                session,
                tool_blobs,
            })),
        );
    }

    fn enqueue_upsert(&self, id: String, payload: PendingUpsert) {
        let replaced = {
            let mut guard = self
                .handle
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (replaced, should_notify) = guard.enqueue_upsert(id, payload);
            if should_notify {
                self.handle.shared.notify.notify_one();
            }
            replaced
        };
        drop(replaced);
    }

    pub fn rename_agent_session(&self, id: String, title: String) {
        let mut guard = self
            .handle
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return;
        }
        if let Some((_, pending)) = guard.pending_upserts.get_mut(&id) {
            match pending {
                PendingUpsert::Raw(session) => {
                    session.title.clone_from(&title);
                    session.custom_title = Some(title.clone());
                }
                PendingUpsert::Structured(structured) => {
                    structured.meta.title.clone_from(&title);
                    structured.meta.custom_title = Some(title.clone());
                }
            }
        }
        guard.ops.push_back(DbCmd::RenameSession { id, title });
        self.handle.shared.notify.notify_one();
    }

    pub fn delete_agent_session(&self, id: String) {
        let dropped = {
            let mut guard = self
                .handle
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.closed {
                return;
            }
            let dropped = guard.pending_upserts.remove(&id);
            guard.ops.push_back(DbCmd::DeleteSession(id));
            self.handle.shared.notify.notify_one();
            dropped
        };
        drop(dropped);
    }

    pub fn load_agent_sessions(&self, cwds: &[String]) -> Vec<SavedAgentSession> {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::LoadSessions {
            cwds: cwds.to_vec(),
            reply,
        }) {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn load_agent_session_by_id(&self, id: &str) -> Option<SavedAgentSession> {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::LoadSessionById {
            id: id.to_string(),
            reply,
        }) {
            return None;
        }
        rx.recv().ok().flatten()
    }

    pub fn load_agent_session_items(&self, id: &str) -> Option<String> {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::LoadSessionItems {
            id: id.to_string(),
            reply,
        }) {
            return None;
        }
        rx.recv().ok().flatten()
    }

    pub fn load_agent_session_payload(&self, id: &str) -> Option<PersistedChatSession> {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::LoadSessionPayload {
            id: id.to_string(),
            reply,
        }) {
            return None;
        }
        rx.recv().ok().flatten()
    }

    pub fn load_agent_tool_blob(&self, hash: &str) -> Option<String> {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::LoadToolBlob {
            hash: hash.to_string(),
            reply,
        }) {
            return None;
        }
        rx.recv().ok().flatten()
    }

    pub fn search_agent_session_snippets(
        &self,
        cwds: &[String],
        query_lower: &str,
    ) -> Vec<(String, String)> {
        let (reply, rx) = mpsc::sync_channel(1);
        if !self.enqueue(DbCmd::SearchSnippets {
            cwds: cwds.to_vec(),
            query_lower: query_lower.to_string(),
            reply,
        }) {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn upsert_remote_host(&self, host: RemoteHostRecord) {
        let _ = self.enqueue(DbCmd::UpsertRemoteHost(host));
    }

    pub fn delete_remote_host(&self, id: String) {
        let _ = self.enqueue(DbCmd::DeleteRemoteHost(id));
    }

    pub fn upsert_remote_project(&self, project: RemoteProjectRecord) {
        let _ = self.enqueue(DbCmd::UpsertRemoteProject(project));
    }

    pub fn delete_remote_project(&self, id: String) {
        let _ = self.enqueue(DbCmd::DeleteRemoteProject(id));
    }

    pub fn run_startup_migrations_async(&self) {
        let _ = self.enqueue(DbCmd::RunStartupMigrations);
    }

    /// Blocks until every previously queued write has been committed to SQLite.
    pub fn flush(&self) {
        let (reply, rx) = mpsc::sync_channel(1);
        if self.enqueue(DbCmd::Flush(reply)) {
            let _ = rx.recv();
        }
    }
}

fn load_session_refs(tx: &Transaction<'_>, sql: &str, session_id: &str) -> Result<HashSet<String>> {
    let mut stmt = tx.prepare_cached(sql)?;
    let mut rows = stmt.query(params![session_id])?;
    let mut existing = HashSet::new();
    while let Some(row) = rows.next()? {
        existing.insert(row.get(0)?);
    }
    Ok(existing)
}

fn write_prepared_agent_session(
    tx: &Transaction<'_>,
    session: &SavedAgentSession,
    prepared: &mut PreparedSessionPayload,
) -> Result<()> {
    if !prepared.images.is_empty() {
        let mut img_stmt = tx.prepare_cached(
            "INSERT OR IGNORE INTO agent_session_images (hash, mime_type, data)
             VALUES (?1, ?2, ?3)",
        )?;
        for (hash, mime_type, bytes) in &prepared.images {
            img_stmt.execute(params![hash, mime_type, bytes])?;
        }
    }

    let existing_image_refs = load_session_refs(
        tx,
        "SELECT image_hash FROM agent_session_image_refs WHERE session_id = ?1",
        &session.id,
    )?;
    let removed_image_refs: Vec<&String> = existing_image_refs
        .iter()
        .filter(|h| !prepared.image_refs.contains(h.as_str()))
        .collect();
    if !removed_image_refs.is_empty() {
        let mut del_ref_stmt = tx.prepare_cached(
            "DELETE FROM agent_session_image_refs WHERE session_id = ?1 AND image_hash = ?2",
        )?;
        for hash in &removed_image_refs {
            del_ref_stmt.execute(params![session.id, hash])?;
        }
    }
    let mut new_image_refs = prepared
        .image_refs
        .iter()
        .filter(|h| !existing_image_refs.contains(h.as_str()))
        .peekable();
    if new_image_refs.peek().is_some() {
        let mut ins_ref_stmt = tx.prepare_cached(
            "INSERT OR IGNORE INTO agent_session_image_refs (session_id, image_hash)
             VALUES (?1, ?2)",
        )?;
        for hash in new_image_refs {
            ins_ref_stmt.execute(params![session.id, hash])?;
        }
    }
    if !removed_image_refs.is_empty() {
        let mut prune_img_stmt = tx.prepare_cached(
            "DELETE FROM agent_session_images
             WHERE hash = ?1
               AND NOT EXISTS (SELECT 1 FROM agent_session_image_refs WHERE image_hash = ?1)",
        )?;
        for hash in &removed_image_refs {
            prune_img_stmt.execute(params![hash])?;
        }
    }

    if !prepared.tool_blobs.is_empty() {
        let mut blob_stmt = tx.prepare_cached(
            "INSERT OR IGNORE INTO agent_session_tool_blobs (hash, data)
             VALUES (?1, ?2)",
        )?;
        for (hash, compressed) in &prepared.tool_blobs {
            blob_stmt.execute(params![hash, compressed])?;
        }
    }

    let existing_blob_refs = load_session_refs(
        tx,
        "SELECT blob_hash FROM agent_session_tool_blob_refs WHERE session_id = ?1",
        &session.id,
    )?;
    let removed_blob_refs: Vec<&String> = existing_blob_refs
        .iter()
        .filter(|h| !prepared.tool_blob_refs.contains(h.as_str()))
        .collect();
    if !removed_blob_refs.is_empty() {
        let mut del_ref_stmt = tx.prepare_cached(
            "DELETE FROM agent_session_tool_blob_refs WHERE session_id = ?1 AND blob_hash = ?2",
        )?;
        for hash in &removed_blob_refs {
            del_ref_stmt.execute(params![session.id, hash])?;
        }
    }
    let mut new_blob_refs = prepared
        .tool_blob_refs
        .iter()
        .filter(|h| !existing_blob_refs.contains(h.as_str()))
        .peekable();
    if new_blob_refs.peek().is_some() {
        let mut ins_ref_stmt = tx.prepare_cached(
            "INSERT OR IGNORE INTO agent_session_tool_blob_refs (session_id, blob_hash)
             VALUES (?1, ?2)",
        )?;
        for hash in new_blob_refs {
            ins_ref_stmt.execute(params![session.id, hash])?;
        }
    }
    if !removed_blob_refs.is_empty() {
        let mut prune_blob_stmt = tx.prepare_cached(
            "DELETE FROM agent_session_tool_blobs
             WHERE hash = ?1
               AND NOT EXISTS (SELECT 1 FROM agent_session_tool_blob_refs WHERE blob_hash = ?1)",
        )?;
        for hash in &removed_blob_refs {
            prune_blob_stmt.execute(params![hash])?;
        }
    }

    let subagents_json = serialize_subagents_json(&session.subagents);
    tx.execute(
        "INSERT INTO agent_sessions (
            id, agent_id, agent_name, profile, cwd, title,
            message_count, prompt_count, items_json, data_type, data, search_text,
            created_at, updated_at, remote_host_id, last_seq, role_id, role_name, custom_title,
            subagents_json
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '', ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
         ON CONFLICT(id) DO UPDATE SET
            agent_id       = excluded.agent_id,
            agent_name     = excluded.agent_name,
            profile        = excluded.profile,
            cwd            = excluded.cwd,
            title          = excluded.title,
            message_count  = excluded.message_count,
            prompt_count   = excluded.prompt_count,
            items_json     = '',
            data_type      = excluded.data_type,
            data           = excluded.data,
            search_text    = excluded.search_text,
            updated_at     = excluded.updated_at,
            remote_host_id = excluded.remote_host_id,
            last_seq       = MAX(agent_sessions.last_seq, excluded.last_seq),
            role_id        = excluded.role_id,
            role_name      = excluded.role_name,
            custom_title   = excluded.custom_title,
            subagents_json = excluded.subagents_json",
        params![
            session.id,
            session.agent_id,
            session.agent_name,
            session.profile,
            session.cwd,
            session.title,
            i64::try_from(session.message_count).unwrap_or(i64::MAX),
            i64::try_from(session.prompt_count).unwrap_or(i64::MAX),
            DATA_TYPE_GZIP,
            prepared.compressed_json,
            prepared.search_text,
            session.created_at,
            session.updated_at,
            session.remote_host_id,
            i64::try_from(session.last_seq).unwrap_or(i64::MAX),
            session.role_id,
            session.role_name,
            session.custom_title,
            subagents_json,
        ],
    )?;
    Ok(())
}

fn parse_subagents_json(raw: Option<&str>) -> Vec<aera_agent_chat::SubagentSummary> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut parsed: Vec<aera_agent_chat::SubagentSummary> =
        serde_json::from_str(raw).unwrap_or_default();
    for s in &mut parsed {
        s.can_cancel = false;
        s.has_pending_approval = false;
        if s.state.is_active() {
            s.state = aera_agent_chat::SubagentWorkState::Unconfirmed;
        }
    }
    parsed
}

fn serialize_subagents_json(subagents: &[aera_agent_chat::SubagentSummary]) -> Option<String> {
    if subagents.is_empty() {
        return None;
    }
    let normalized: Vec<aera_agent_chat::SubagentSummary> = subagents
        .iter()
        .cloned()
        .map(|mut s| {
            s.can_cancel = false;
            s.has_pending_approval = false;
            if s.state.is_active() {
                s.state = aera_agent_chat::SubagentWorkState::Unconfirmed;
            }
            s
        })
        .collect();
    serde_json::to_string(&normalized).ok()
}

struct PreparedSessionPayload {
    compressed_json: Vec<u8>,
    search_text: String,
    images: Vec<(String, String, Vec<u8>)>,
    image_refs: HashSet<String>,
    tool_blobs: Vec<(String, Vec<u8>)>,
    tool_blob_refs: HashSet<String>,
}

fn compress_gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(bytes)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    encoder
        .finish()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn compress_json_gzip<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    serde_json::to_writer(&mut encoder, value)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    encoder
        .finish()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn decompress_gzip(bytes: &[u8]) -> Result<String> {
    let mut decoder = GzDecoder::new(bytes);
    let mut out = String::new();
    decoder
        .read_to_string(&mut out)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    Ok(out)
}

fn decode_session_json(items_json: String, data_type: &str, data: Option<&[u8]>) -> Result<String> {
    if data_type == DATA_TYPE_GZIP {
        let Some(blob) = data else {
            return Ok("[]".to_string());
        };
        decompress_gzip(blob)
    } else {
        Ok(items_json)
    }
}

fn append_session_search_text(session: &PersistedChatSession, out: &mut String) {
    for item in session
        .items
        .iter()
        .chain(session.collapsed_groups.values().flatten())
    {
        item.append_search_text(out);
    }
    for sub in &session.subagents {
        append_session_search_text(&sub.session, out);
    }
}

fn extract_items_search_text(session: &PersistedChatSession) -> String {
    let mut out = String::new();
    append_session_search_text(session, &mut out);
    out
}

fn prepare_session_payload(conn: &Connection, items_json: &str) -> Result<PreparedSessionPayload> {
    let Some(session) = PersistedChatSession::from_json(items_json) else {
        return Ok(PreparedSessionPayload {
            compressed_json: compress_gzip(items_json.as_bytes())?,
            search_text: items_json.to_string(),
            images: Vec::new(),
            image_refs: HashSet::new(),
            tool_blobs: Vec::new(),
            tool_blob_refs: HashSet::new(),
        });
    };
    prepare_session_payload_from_session(conn, session, Vec::new())
}

struct PayloadExtractionState<'a> {
    precomputed_by_hash: &'a HashMap<String, String>,
    seen_image_blobs: HashSet<String>,
    image_refs: HashSet<String>,
    images: Vec<(String, String, Vec<u8>)>,
    seen_tool_blobs: HashSet<String>,
    tool_blob_refs: HashSet<String>,
    tool_blobs: Vec<(String, Vec<u8>)>,
}

fn extract_session_blobs_recursive(
    session: &mut PersistedChatSession,
    image_exists_stmt: &mut rusqlite::CachedStatement<'_>,
    tool_blob_exists_stmt: &mut rusqlite::CachedStatement<'_>,
    st: &mut PayloadExtractionState<'_>,
) -> Result<()> {
    for item in session
        .items
        .iter_mut()
        .chain(session.collapsed_groups.values_mut().flatten())
    {
        if let Some(img) = item.as_image_mut()
            && let Some(ref mut persisted) = img.data
        {
            if let Some(ref hash) = persisted.hash
                && !hash.is_empty()
                && (st.image_refs.contains(hash.as_str())
                    || image_exists_stmt.exists(params![hash])?)
            {
                if !st.image_refs.contains(hash.as_str()) {
                    st.image_refs.insert(hash.clone());
                }
                persisted.data.clear();
            } else if let Some(raw_bytes) = img
                .image
                .as_ref()
                .map(|im| im.bytes())
                .filter(|bytes| !bytes.is_empty())
            {
                let hash = persisted
                    .hash
                    .clone()
                    .filter(|h| !h.is_empty())
                    .unwrap_or_else(|| sha256_hex(raw_bytes));
                if !st.seen_image_blobs.contains(hash.as_str()) {
                    st.seen_image_blobs.insert(hash.clone());
                    st.images.push((
                        hash.clone(),
                        persisted.mime_type.clone(),
                        raw_bytes.to_vec(),
                    ));
                }
                if !st.image_refs.contains(hash.as_str()) {
                    st.image_refs.insert(hash.clone());
                }
                persisted.hash = Some(hash);
                persisted.data.clear();
            } else if !persisted.data.is_empty()
                && let Some(raw_bytes) = decode_base64(&persisted.data)
                && !raw_bytes.is_empty()
            {
                let hash = sha256_hex(&raw_bytes);
                if !st.seen_image_blobs.contains(hash.as_str()) {
                    st.seen_image_blobs.insert(hash.clone());
                    st.images
                        .push((hash.clone(), persisted.mime_type.clone(), raw_bytes));
                }
                if !st.image_refs.contains(hash.as_str()) {
                    st.image_refs.insert(hash.clone());
                }
                persisted.hash = Some(hash);
                persisted.data.clear();
            } else if let Some(ref hash) = persisted.hash
                && !hash.is_empty()
                && !st.image_refs.contains(hash.as_str())
            {
                st.image_refs.insert(hash.clone());
            }
        } else if let Some(tool) = item.as_tool_call_mut()
            && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
        {
            if tool.has_loaded_body() {
                if let Some(ref hash) = tool.body_blob
                    && (st.seen_tool_blobs.contains(hash.as_str())
                        || tool_blob_exists_stmt.exists(params![hash])?)
                {
                    if !st.tool_blob_refs.contains(hash.as_str()) {
                        st.tool_blob_refs.insert(hash.clone());
                    }
                    tool.evict_body();
                } else if let Some(ref hash) = tool.body_blob
                    && let Some(json) = st.precomputed_by_hash.get(hash.as_str())
                {
                    if !st.seen_tool_blobs.contains(hash.as_str()) {
                        let compressed = compress_gzip(json.as_bytes())?;
                        st.seen_tool_blobs.insert(hash.clone());
                        st.tool_blobs.push((hash.clone(), compressed));
                    }
                    if !st.tool_blob_refs.contains(hash.as_str()) {
                        st.tool_blob_refs.insert(hash.clone());
                    }
                    tool.evict_body();
                } else if let Some(prepared) = compact_and_extract_tool_blob(tool) {
                    if !st.seen_tool_blobs.contains(prepared.hash.as_str())
                        && !tool_blob_exists_stmt.exists(params![&prepared.hash])?
                    {
                        let compressed = compress_gzip(prepared.json.as_bytes())?;
                        st.seen_tool_blobs.insert(prepared.hash.clone());
                        st.tool_blobs.push((prepared.hash.clone(), compressed));
                    }
                    if !st.tool_blob_refs.contains(prepared.hash.as_str()) {
                        st.tool_blob_refs.insert(prepared.hash);
                    }
                    tool.evict_body();
                }
            } else if let Some(ref hash) = tool.body_blob {
                if let Some(json) = st.precomputed_by_hash.get(hash.as_str())
                    && !st.seen_tool_blobs.contains(hash.as_str())
                    && !tool_blob_exists_stmt.exists(params![hash])?
                {
                    let compressed = compress_gzip(json.as_bytes())?;
                    st.seen_tool_blobs.insert(hash.clone());
                    st.tool_blobs.push((hash.clone(), compressed));
                }
                if !st.tool_blob_refs.contains(hash.as_str()) {
                    st.tool_blob_refs.insert(hash.clone());
                }
            }
        } else if let Some(summary) = item.as_edited_files_mut() {
            offload_edited_files_summary(
                summary,
                tool_blob_exists_stmt,
                &mut st.seen_tool_blobs,
                &mut st.tool_blob_refs,
                &mut st.tool_blobs,
            )?;
        }
    }

    for draft in session
        .composer_draft
        .iter_mut()
        .chain(session.queued_prompts.iter_mut())
    {
        for draft_img in &mut draft.images {
            let persisted = &mut draft_img.data;
            if let Some(ref hash) = persisted.hash
                && !hash.is_empty()
                && (st.image_refs.contains(hash.as_str())
                    || image_exists_stmt.exists(params![hash])?)
            {
                if !st.image_refs.contains(hash.as_str()) {
                    st.image_refs.insert(hash.clone());
                }
                persisted.data.clear();
            } else if let Some(raw_bytes) = draft_img
                .image
                .as_ref()
                .map(|im| im.bytes())
                .filter(|bytes| !bytes.is_empty())
            {
                let hash = persisted
                    .hash
                    .clone()
                    .filter(|h| !h.is_empty())
                    .unwrap_or_else(|| sha256_hex(raw_bytes));
                if !st.seen_image_blobs.contains(hash.as_str()) {
                    st.seen_image_blobs.insert(hash.clone());
                    st.images.push((
                        hash.clone(),
                        persisted.mime_type.clone(),
                        raw_bytes.to_vec(),
                    ));
                }
                if !st.image_refs.contains(hash.as_str()) {
                    st.image_refs.insert(hash.clone());
                }
                persisted.hash = Some(hash);
                persisted.data.clear();
            } else if !persisted.data.is_empty()
                && let Some(raw_bytes) = decode_base64(&persisted.data)
                && !raw_bytes.is_empty()
            {
                let hash = sha256_hex(&raw_bytes);
                if !st.seen_image_blobs.contains(hash.as_str()) {
                    st.seen_image_blobs.insert(hash.clone());
                    st.images
                        .push((hash.clone(), persisted.mime_type.clone(), raw_bytes));
                }
                if !st.image_refs.contains(hash.as_str()) {
                    st.image_refs.insert(hash.clone());
                }
                persisted.hash = Some(hash);
                persisted.data.clear();
            } else if let Some(ref hash) = persisted.hash
                && !hash.is_empty()
                && !st.image_refs.contains(hash.as_str())
            {
                st.image_refs.insert(hash.clone());
            }
        }
    }

    for sub in &mut session.subagents {
        extract_session_blobs_recursive(
            &mut sub.session,
            image_exists_stmt,
            tool_blob_exists_stmt,
            st,
        )?;
    }

    Ok(())
}

fn offload_edited_files_summary(
    summary: &mut aera_agent_chat::EditedFilesSummary,
    blob_exists_stmt: &mut rusqlite::CachedStatement<'_>,
    seen_blobs: &mut HashSet<String>,
    refs_to_add: &mut HashSet<String>,
    new_blobs: &mut Vec<(String, Vec<u8>)>,
) -> Result<bool> {
    if summary.has_loaded_fallback_diffs() {
        if let Some(ref hash) = summary.fallback_diffs_blob
            && (seen_blobs.contains(hash.as_str()) || blob_exists_stmt.exists(params![hash])?)
        {
            if !refs_to_add.contains(hash.as_str()) {
                refs_to_add.insert(hash.clone());
            }
            summary.evict_fallback_diffs();
            return Ok(true);
        }
        if let Some(prepared) = summary.extract_fallback_diffs_blob() {
            if !seen_blobs.contains(prepared.hash.as_str())
                && !blob_exists_stmt.exists(params![&prepared.hash])?
            {
                let compressed = compress_gzip(prepared.json.as_bytes())?;
                seen_blobs.insert(prepared.hash.clone());
                new_blobs.push((prepared.hash.clone(), compressed));
            }
            if !refs_to_add.contains(prepared.hash.as_str()) {
                refs_to_add.insert(prepared.hash);
            }
            summary.evict_fallback_diffs();
            return Ok(true);
        }
    } else if let Some(ref hash) = summary.fallback_diffs_blob
        && !refs_to_add.contains(hash.as_str())
    {
        refs_to_add.insert(hash.clone());
    }
    Ok(false)
}

fn offload_edited_files_recursive(
    session: &mut PersistedChatSession,
    blob_exists_stmt: &mut rusqlite::CachedStatement<'_>,
    seen_blobs: &mut HashSet<String>,
    refs_to_add: &mut HashSet<String>,
    new_blobs: &mut Vec<(String, Vec<u8>)>,
) -> Result<bool> {
    let mut modified = false;
    for item in session
        .items
        .iter_mut()
        .chain(session.collapsed_groups.values_mut().flatten())
    {
        if let Some(summary) = item.as_edited_files_mut()
            && offload_edited_files_summary(
                summary,
                blob_exists_stmt,
                seen_blobs,
                refs_to_add,
                new_blobs,
            )?
        {
            modified = true;
        }
    }
    for sub in &mut session.subagents {
        if offload_edited_files_recursive(
            &mut sub.session,
            blob_exists_stmt,
            seen_blobs,
            refs_to_add,
            new_blobs,
        )? {
            modified = true;
        }
    }
    Ok(modified)
}

fn prepare_session_payload_from_session(
    conn: &Connection,
    mut session: PersistedChatSession,
    precomputed_tool_blobs: Vec<PreparedToolBlob>,
) -> Result<PreparedSessionPayload> {
    let search_text = extract_items_search_text(&session);
    let precomputed_by_hash: HashMap<String, String> = precomputed_tool_blobs
        .into_iter()
        .map(|blob| (blob.hash, blob.json))
        .collect();
    let mut image_exists_stmt =
        conn.prepare_cached("SELECT 1 FROM agent_session_images WHERE hash = ?1")?;
    let mut tool_blob_exists_stmt =
        conn.prepare_cached("SELECT 1 FROM agent_session_tool_blobs WHERE hash = ?1")?;

    let mut st = PayloadExtractionState {
        precomputed_by_hash: &precomputed_by_hash,
        seen_image_blobs: HashSet::new(),
        image_refs: HashSet::new(),
        images: Vec::new(),
        seen_tool_blobs: HashSet::new(),
        tool_blob_refs: HashSet::new(),
        tool_blobs: Vec::new(),
    };

    extract_session_blobs_recursive(
        &mut session,
        &mut image_exists_stmt,
        &mut tool_blob_exists_stmt,
        &mut st,
    )?;

    let compressed_json = compress_json_gzip(&session)?;
    let PayloadExtractionState {
        images,
        image_refs,
        tool_blobs,
        tool_blob_refs,
        ..
    } = st;

    Ok(PreparedSessionPayload {
        compressed_json,
        search_text,
        images,
        image_refs,
        tool_blobs,
        tool_blob_refs,
    })
}

fn load_cached_gpui_image(
    hash: &str,
    mime_type: &str,
    stmt: &mut rusqlite::CachedStatement<'_>,
    cache: &mut HashMap<String, Option<Arc<gpui::Image>>>,
) -> Result<Option<Arc<gpui::Image>>> {
    if let Some(cached) = cache.get(hash) {
        return Ok(cached.clone());
    }
    let mut rows = stmt.query(params![hash])?;
    let loaded = if let Some(row) = rows.next()? {
        let bytes: Vec<u8> = row.get(0)?;
        if bytes.is_empty() {
            None
        } else {
            let fmt = aera_agent_chat::image_format_from_mime_and_bytes(mime_type, &bytes);
            Some(Arc::new(gpui::Image::from_bytes(fmt, bytes)))
        }
    } else {
        None
    };
    cache.insert(hash.to_string(), loaded.clone());
    Ok(loaded)
}

fn rehydrate_session_images_binary_recursive(
    session: &mut PersistedChatSession,
    stmt: &mut rusqlite::CachedStatement<'_>,
    cache: &mut HashMap<String, Option<Arc<gpui::Image>>>,
) -> Result<()> {
    for item in session
        .items
        .iter_mut()
        .chain(session.collapsed_groups.values_mut().flatten())
    {
        if let Some(img) = item.as_image_mut()
            && img.image.is_none()
            && let Some(ref persisted) = img.data
            && persisted.data.is_empty()
            && let Some(ref hash) = persisted.hash
            && let Some(gpui_img) = load_cached_gpui_image(hash, &persisted.mime_type, stmt, cache)?
        {
            img.image = Some(gpui_img);
        }
    }

    for draft in session
        .composer_draft
        .iter_mut()
        .chain(session.queued_prompts.iter_mut())
    {
        for draft_img in &mut draft.images {
            if draft_img.image.is_none()
                && draft_img.data.data.is_empty()
                && let Some(ref hash) = draft_img.data.hash
                && let Some(gpui_img) =
                    load_cached_gpui_image(hash, &draft_img.data.mime_type, stmt, cache)?
            {
                draft_img.image = Some(gpui_img);
            }
        }
    }

    for sub in &mut session.subagents {
        rehydrate_session_images_binary_recursive(&mut sub.session, stmt, cache)?;
    }

    Ok(())
}

fn rehydrate_session_images_recursive(
    session: &mut PersistedChatSession,
    stmt: &mut rusqlite::CachedStatement<'_>,
    cache: &mut HashMap<String, Option<String>>,
) -> Result<bool> {
    let mut modified = false;
    for item in session
        .items
        .iter_mut()
        .chain(session.collapsed_groups.values_mut().flatten())
    {
        if let Some(img) = item.as_image_mut()
            && let Some(ref mut persisted) = img.data
            && persisted.data.is_empty()
            && let Some(ref hash) = persisted.hash
        {
            let b64 = if let Some(cached) = cache.get(hash) {
                cached.clone()
            } else {
                let mut rows = stmt.query(params![hash])?;
                let encoded = if let Some(row) = rows.next()? {
                    let bytes: Vec<u8> = row.get(0)?;
                    Some(encode_base64(&bytes))
                } else {
                    None
                };
                cache.insert(hash.clone(), encoded.clone());
                encoded
            };
            if let Some(encoded) = b64 {
                persisted.data = encoded;
                modified = true;
            }
        }
    }

    for draft in session
        .composer_draft
        .iter_mut()
        .chain(session.queued_prompts.iter_mut())
    {
        for draft_img in &mut draft.images {
            let persisted = &mut draft_img.data;
            if persisted.data.is_empty()
                && let Some(ref hash) = persisted.hash
            {
                let b64 = if let Some(cached) = cache.get(hash) {
                    cached.clone()
                } else {
                    let mut rows = stmt.query(params![hash])?;
                    let encoded = if let Some(row) = rows.next()? {
                        let bytes: Vec<u8> = row.get(0)?;
                        Some(encode_base64(&bytes))
                    } else {
                        None
                    };
                    cache.insert(hash.clone(), encoded.clone());
                    encoded
                };
                if let Some(encoded) = b64 {
                    persisted.data = encoded;
                    modified = true;
                }
            }
        }
    }

    for sub in &mut session.subagents {
        if rehydrate_session_images_recursive(&mut sub.session, stmt, cache)? {
            modified = true;
        }
    }

    Ok(modified)
}

fn rehydrate_session_images(conn: &Connection, json: String) -> Result<String> {
    if !json.contains("\"hash\"") {
        return Ok(json);
    }
    let Some(mut session) = PersistedChatSession::from_json(&json) else {
        return Ok(json);
    };
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    let mut stmt = conn.prepare_cached("SELECT data FROM agent_session_images WHERE hash = ?1")?;
    let modified = rehydrate_session_images_recursive(&mut session, &mut stmt, &mut cache)?;

    if modified {
        serde_json::to_string(&session)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
    } else {
        Ok(json)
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
    use aera_agent_chat::model::AuthorRole;
    use aera_agent_chat::{BlockKind, ChatBlockItem, ImageBlock, PersistedImage, TextKind};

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
    fn saves_and_loads_app_settings_json() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        assert_eq!(db.load_app_settings_json().expect("empty"), None);

        db.save_app_settings_json(r#"{"theme_id":"dracula"}"#)
            .expect("save settings");
        assert_eq!(
            db.load_app_settings_json().expect("load").as_deref(),
            Some(r#"{"theme_id":"dracula"}"#)
        );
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
            remote_host_id: None,
            last_seq: 0,
            role_id: Some("code-reviewer".to_string()),
            role_name: Some("Code Reviewer".to_string()),
            custom_title: None,
            subagents: Vec::new(),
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
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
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
        assert_eq!(
            db.load_agent_session_by_id("sess-2").expect("load by id"),
            Some(s2_meta.clone())
        );
        assert_eq!(
            db.load_agent_session_by_id("missing")
                .expect("load missing by id"),
            None
        );

        let all = db.load_agent_sessions(&[]).expect("load all");
        assert_eq!(all, vec![s2_meta, s1_meta]);
        assert_eq!(
            db.load_agent_session_items("sess-1").expect("load items"),
            Some(r#"{"items":[]}"#.to_string())
        );

        db.delete_agent_session("sess-2").expect("delete s2");
        let after_del = db.load_agent_sessions(&[]).expect("after del");
        assert_eq!(after_del.len(), 1);
    }

    #[test]
    fn searches_agent_session_snippets_in_sqlite() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let items = serde_json::to_string(&PersistedChatSession {
            items: vec![
                ChatBlockItem::text(
                    1,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    "Привет, проверяем поиск по кириллице и multibuffer",
                    None,
                )
                .with_turn_bounds(true, true),
            ],
            checkpoints: HashMap::new(),
            ..Default::default()
        })
        .expect("serialize search items");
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
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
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

    fn make_session_with_image(id: &str, text: &str, raw_image: &[u8]) -> SavedAgentSession {
        let items = PersistedChatSession {
            items: vec![
                ChatBlockItem::text(1, 1, AuthorRole::User, TextKind::Paragraph, text, None)
                    .with_turn_bounds(true, false),
                ChatBlockItem::image(
                    2,
                    1,
                    AuthorRole::User,
                    ImageBlock {
                        image: None,
                        size: Some((100, 80)),
                        data: Some(PersistedImage {
                            data: encode_base64(raw_image),
                            mime_type: "image/png".to_string(),
                            hash: None,
                        }),
                        ..Default::default()
                    },
                )
                .with_turn_bounds(false, true),
            ],
            checkpoints: HashMap::new(),
            ..Default::default()
        };
        SavedAgentSession {
            id: id.to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/repo-img".to_string(),
            title: text.to_string(),
            message_count: 2,
            prompt_count: 1,
            items_json: serde_json::to_string(&items).expect("serialize items"),
            created_at: 100,
            updated_at: 200,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        }
    }

    #[test]
    fn compresses_sessions_deduplicates_images_and_prunes_on_delete() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let fake_png = b"\x89PNG\r\n\x1a\nPAYLOAD_IMAGE_BYTES_123456".to_vec();
        let b64_prefix = &encode_base64(&fake_png)[..12];

        let s1 = make_session_with_image("sess-img-1", "Check screenshot alpha", &fake_png);
        let s2 = make_session_with_image("sess-img-2", "Check screenshot beta", &fake_png);
        db.upsert_agent_session(&s1).expect("upsert s1");
        db.upsert_agent_session(&s2).expect("upsert s2");

        // Verify stored row uses gzip compression and strips inline base64 from agent_sessions.
        let (items_json, data_type, blob_len, search_text): (String, String, usize, String) = db
            .conn
            .query_row(
                "SELECT items_json, data_type, length(data), search_text
                 FROM agent_sessions WHERE id = 'sess-img-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("query row");
        assert_eq!(items_json, "");
        assert_eq!(data_type, DATA_TYPE_GZIP);
        assert!(blob_len > 0);
        assert!(search_text.contains("Check screenshot alpha"));
        assert!(!search_text.contains(b64_prefix));

        // Searching never matches base64 payload, only text.
        assert_eq!(
            db.search_agent_session_snippets(&[], &b64_prefix.to_lowercase())
                .expect("search b64"),
            Vec::new()
        );
        let found = db
            .search_agent_session_snippets(&[], "alpha")
            .expect("search alpha");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "sess-img-1");

        // Both sessions share a single deduplicated blob in `agent_session_images`.
        let img_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_images", [], |r| {
                r.get(0)
            })
            .expect("count images");
        let ref_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_image_refs", [], |r| {
                r.get(0)
            })
            .expect("count refs");
        assert_eq!(img_count, 1);
        assert_eq!(ref_count, 2);

        // Loading rehydrates the base64 payload transparently.
        let loaded_json = db
            .load_agent_session_items("sess-img-1")
            .expect("load items")
            .expect("session exists");
        let restored = PersistedChatSession::from_json(&loaded_json).expect("parse restored");
        let img_item = restored
            .items
            .iter()
            .find(|b| b.kind() == BlockKind::Image)
            .expect("image item");
        let persisted = img_item
            .as_image()
            .and_then(|img| img.data.as_ref())
            .expect("persisted image");
        assert_eq!(persisted.data, encode_base64(&fake_png));
        assert!(persisted.hash.is_some());

        // Deleting first session retains shared blob; deleting second prunes it.
        db.delete_agent_session("sess-img-1").expect("delete s1");
        let img_count_after_first: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_images", [], |r| {
                r.get(0)
            })
            .expect("count images after first delete");
        assert_eq!(img_count_after_first, 1);

        db.delete_agent_session("sess-img-2").expect("delete s2");
        let img_count_after_second: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_images", [], |r| {
                r.get(0)
            })
            .expect("count images after second delete");
        assert_eq!(img_count_after_second, 0);
    }

    #[test]
    fn migrates_and_reads_legacy_uncompressed_json_sessions() {
        let legacy_conn = Connection::open_in_memory().expect("open legacy");
        legacy_conn
            .execute_batch(
                "CREATE TABLE agent_sessions (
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
                );",
            )
            .expect("create legacy table");

        let legacy_items = serde_json::to_string(&vec![
            ChatBlockItem::text(
                1,
                1,
                AuthorRole::User,
                TextKind::Paragraph,
                "Legacy row payload",
                None,
            )
            .with_turn_bounds(true, true),
        ])
        .expect("serialize legacy items");

        legacy_conn
            .execute(
                "INSERT INTO agent_sessions VALUES
                 ('legacy-1', 'mock', 'Mock', 'Default', '/tmp/legacy', 'Legacy', 1, 1, ?1, 10, 20)",
                params![legacy_items],
            )
            .expect("insert legacy row");

        let db = Database::init(legacy_conn).expect("migrate legacy db");
        assert!(
            db.load_agent_session_items("legacy-1")
                .expect("load legacy")
                .is_some()
        );
        let hits = db
            .search_agent_session_snippets(&[], "legacy row")
            .expect("search legacy");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "legacy-1");
    }

    #[test]
    fn app_database_persists_app_state_and_flushes_writes() {
        let db = AppDatabase::open_in_memory().expect("app db");
        let panels = [
            SavedPanel {
                visible: true,
                width: 310.0,
                content: Some(PanelContent::Files),
            },
            SavedPanel {
                visible: true,
                width: 400.0,
                content: Some(PanelContent::Editor),
            },
            SavedPanel {
                visible: false,
                width: 280.0,
                content: None,
            },
        ];
        db.save_panels(&panels);
        db.save_app_settings_json(r#"{"theme_id":"nord"}"#.to_string());
        db.save_agent_setting("avatar_size".to_string(), "36".to_string());
        db.save_recent_projects(vec!["/tmp/one".to_string(), "/tmp/two".to_string()]);
        db.save_recent_project_mru(vec![
            "remote://agy~/flow".to_string(),
            "/tmp/one".to_string(),
        ]);
        db.save_pinned_sessions(vec!["sess-b".to_string(), "sess-a".to_string()]);
        db.save_project_order(vec!["/tmp/two".to_string(), "/tmp/one".to_string()]);
        db.save_current_project("/tmp/one".to_string());
        db.save_window_bounds(SavedWindowBounds {
            x: 10.0,
            y: 20.0,
            width: 1280.0,
            height: 800.0,
        });
        db.flush();

        let snap = db.load_startup_snapshot();
        assert_eq!(snap.panels, Some(panels));
        assert_eq!(
            snap.app_settings_json.as_deref(),
            Some(r#"{"theme_id":"nord"}"#)
        );
        assert_eq!(
            snap.agent_settings.get("avatar_size").map(String::as_str),
            Some("36")
        );
        assert_eq!(snap.recent_projects, vec!["/tmp/one", "/tmp/two"]);
        assert_eq!(
            snap.recent_project_mru,
            vec!["remote://agy~/flow", "/tmp/one"]
        );
        assert_eq!(snap.pinned_sessions, vec!["sess-b", "sess-a"]);
        assert_eq!(snap.project_order, vec!["/tmp/two", "/tmp/one"]);
        assert_eq!(snap.current_project.as_deref(), Some("/tmp/one"));
        assert!(snap.window_bounds.is_some());
    }

    #[test]
    fn session_db_worker_flushes_writes_before_reads_and_quit() {
        let worker = AppDatabase::open_in_memory().expect("worker db");
        let sess = make_session_with_image("worker-1", "Queued session text", b"abc123");
        worker.upsert_agent_session(sess);
        worker.flush();

        let loaded = worker
            .load_agent_session_items("worker-1")
            .expect("load from worker");
        assert!(loaded.contains("Queued session text"));
        let hits = worker.search_agent_session_snippets(&[], "queued session");
        assert_eq!(hits.len(), 1);

        worker.delete_agent_session("worker-1".to_string());
        worker.flush();
        assert!(worker.load_agent_session_items("worker-1").is_none());
    }

    #[test]
    fn persists_remote_hosts_projects_and_cascade_deletes() {
        let db = AppDatabase::open_in_memory().expect("app db");
        let host = RemoteHostRecord {
            id: "host-gpu".to_string(),
            name: "GPU Box".to_string(),
            ssh_target: "max@gpu.example".to_string(),
            port: Some(2222),
            identity_file: Some("~/.ssh/id_ed25519".to_string()),
            extra_ssh_args: vec!["-J".to_string(), "bastion".to_string()],
            default_cwd: Some("/srv/app".to_string()),
            auto_sync_profiles: true,
            upload_binary_over_ssh: false,
            last_connected_at: Some(1_700_000_000),
        };
        let proj = RemoteProjectRecord {
            id: "proj-1".to_string(),
            host_id: "host-gpu".to_string(),
            remote_path: "/srv/app".to_string(),
            last_opened_at: 1_700_000_123,
        };
        db.upsert_remote_host(host.clone());
        db.upsert_remote_project(proj.clone());
        db.flush();

        let snap = db.load_startup_snapshot();
        assert_eq!(snap.remote_hosts, vec![host]);
        assert_eq!(snap.remote_projects, vec![proj]);

        // Cascade delete host removes its remote projects automatically.
        db.delete_remote_host("host-gpu".to_string());
        db.flush();
        let after = db.load_startup_snapshot();
        assert_eq!(after.remote_hosts, Vec::new());
        assert_eq!(after.remote_projects, Vec::new());
    }

    #[test]
    fn persists_remote_session_metadata_and_migrates_legacy_columns() {
        let mut db = Database::open_in_memory().expect("db");
        let sess = SavedAgentSession {
            id: "remote-sess-1".to_string(),
            agent_id: "claude-code-acp".to_string(),
            agent_name: "Claude Code".to_string(),
            profile: "Work".to_string(),
            cwd: "remote://host-gpu/srv/app".to_string(),
            title: "Refactor protocol".to_string(),
            message_count: 3,
            prompt_count: 1,
            items_json: r#"{"items":[],"checkpoints":{}}"#.to_string(),
            created_at: 100,
            updated_at: 200,
            remote_host_id: Some("host-gpu".to_string()),
            last_seq: 42,
            role_id: Some("perf-profiler".to_string()),
            role_name: Some("Performance Profiler".to_string()),
            custom_title: None,
            subagents: Vec::new(),
        };
        db.upsert_agent_session(&sess).expect("upsert");

        let loaded = db
            .load_agent_sessions(&["remote://host-gpu/srv/app".to_string()])
            .expect("load");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].remote_host_id.as_deref(), Some("host-gpu"));
        assert_eq!(loaded[0].last_seq, 42);

        // Saving a lower seq preserves monotonic MAX(last_seq).
        let mut stale = sess.clone();
        stale.last_seq = 10;
        db.upsert_agent_session(&stale).expect("upsert stale");
        let reloaded = db
            .load_agent_sessions(&["remote://host-gpu/srv/app".to_string()])
            .expect("reload");
        assert_eq!(reloaded[0].last_seq, 42);
    }

    #[test]
    fn app_database_coalesces_burst_upserts_and_preserves_delete_order() {
        let worker = AppDatabase::open_in_memory().expect("worker db");

        // Burst of 50 updates for the same session ID must coalesce cleanly to the final snapshot.
        for i in 0..50usize {
            let mut sess = make_session_with_image("burst-1", &format!("snapshot-{i}"), b"img");
            sess.updated_at = i64::try_from(1000 + i).expect("ts");
            worker.upsert_agent_session(sess);
        }
        worker.flush();
        let loaded = worker
            .load_agent_session_items("burst-1")
            .expect("burst session persisted");
        assert!(loaded.contains("snapshot-49"));
        assert!(!loaded.contains("snapshot-0"));

        // Upsert -> Delete -> Upsert must preserve order and retain the post-delete session.
        let s_old = make_session_with_image("order-1", "before-delete", b"img-a");
        let s_new = make_session_with_image("order-1", "after-delete", b"img-b");
        worker.upsert_agent_session(s_old);
        worker.delete_agent_session("order-1".to_string());
        worker.upsert_agent_session(s_new);
        worker.flush();
        let loaded_order = worker
            .load_agent_session_items("order-1")
            .expect("post-delete session must survive");
        assert!(loaded_order.contains("after-delete"));
        assert!(!loaded_order.contains("before-delete"));

        // Upsert -> Delete must end deleted.
        let s_drop = make_session_with_image("drop-1", "will-be-deleted", b"img-c");
        worker.upsert_agent_session(s_drop);
        worker.delete_agent_session("drop-1".to_string());
        worker.flush();
        assert!(worker.load_agent_session_items("drop-1").is_none());
    }

    #[test]
    fn upsert_reuses_existing_image_blobs_and_restores_if_missing() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let raw = b"\x89PNG\r\n\x1a\nREUSED_BLOB_BYTES".to_vec();
        let s1 = make_session_with_image("reuse-1", "First save", &raw);
        db.upsert_agent_session(&s1).expect("first upsert");

        // Loaded JSON contains both `hash: Some(...)` and rehydrated `data`.
        let loaded_json = db
            .load_agent_session_items("reuse-1")
            .expect("load")
            .expect("present");
        let mut s2 = s1.clone();
        s2.items_json = loaded_json.clone();
        db.upsert_agent_session(&s2)
            .expect("second upsert reuses blob");

        let reloaded = db
            .load_agent_session_items("reuse-1")
            .expect("reload")
            .expect("still present");
        let parsed = PersistedChatSession::from_json(&reloaded).expect("parse");
        let img = parsed
            .items
            .iter()
            .find_map(|b| b.as_image().and_then(|i| i.data.as_ref()))
            .expect("image data");
        assert_eq!(img.data, encode_base64(&raw));

        // If the blob row was missing despite `hash: Some(...)`, upsert falls back to base64.
        db.conn
            .execute("DELETE FROM agent_session_images", [])
            .expect("wipe blobs");
        db.upsert_agent_session(&s2)
            .expect("upsert restores missing blob");
        let blob_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_images", [], |r| {
                r.get(0)
            })
            .expect("count restored blobs");
        assert_eq!(blob_count, 1);
    }

    #[test]
    fn extracts_compacts_deduplicates_and_prunes_tool_blobs_including_collapsed_groups() {
        use aera_agent_chat::{ToolBadge, ToolCallBlock, ToolDiff};

        let mut db = Database::open_in_memory().expect("in-memory db");
        let old_lines: Vec<String> = (1..=30).map(|i| format!("line {i}")).collect();
        let mut new_lines = old_lines.clone();
        new_lines[1] = "line 2 edited".to_string();
        new_lines[25] = "line 26 edited".to_string();
        let shared_diff = ToolDiff::new(
            "src/shared.rs",
            Some(old_lines.join("\n")),
            new_lines.join("\n"),
        );

        let build_payload = |id: &str, group_detail: &str| {
            let mut collapsed_groups = HashMap::new();
            collapsed_groups.insert(
                10,
                vec![ChatBlockItem::tool_call(
                    2,
                    1,
                    ToolCallBlock {
                        tool_id: "collapsed-read".into(),
                        badge: ToolBadge::Read,
                        status: ToolStatus::Completed,
                        title: "Read hidden.rs".into(),
                        file_path: None,
                        detail: group_detail.to_string(),
                        diffs: Vec::new(),
                        body_blob: None,
                        content_revision: 0,
                    },
                )],
            );
            let session = PersistedChatSession {
                items: vec![
                    ChatBlockItem::tool_call(
                        1,
                        1,
                        ToolCallBlock {
                            tool_id: "edit-1".into(),
                            badge: ToolBadge::Edit,
                            status: ToolStatus::Completed,
                            title: "Edit src/shared.rs".into(),
                            file_path: None,
                            detail: "top-level unique token".to_string(),
                            diffs: vec![shared_diff.clone()],
                            body_blob: None,
                            content_revision: 0,
                        },
                    )
                    .with_turn_bounds(true, false),
                    ChatBlockItem::tool_group(3, 1, 10, "Worked (1 read)")
                        .with_turn_bounds(false, true),
                ],
                collapsed_groups,
                ..Default::default()
            };
            let meta = SavedAgentSession {
                id: id.to_string(),
                agent_id: "mock".to_string(),
                agent_name: "Mock".to_string(),
                profile: "Default".to_string(),
                cwd: "/tmp/tool-blobs".to_string(),
                title: "Tool blobs".to_string(),
                message_count: 2,
                prompt_count: 1,
                items_json: String::new(),
                created_at: 100,
                updated_at: 200,
                remote_host_id: None,
                last_seq: 0,
                role_id: None,
                role_name: None,
                custom_title: None,
                subagents: Vec::new(),
            };
            (meta, session)
        };

        let (m1, p1) = build_payload("tb-1", "secret_collapsed_needle_alpha");
        let (m2, p2) = build_payload("tb-2", "secret_collapsed_needle_beta");
        db.upsert_agent_session_with_payload(&m1, p1)
            .expect("upsert tb-1");
        db.upsert_agent_session_with_payload(&m2, p2)
            .expect("upsert tb-2");

        // Shared top-level edit blob is deduplicated across tb-1 & tb-2 (3 unique blobs total).
        let blob_count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_tool_blobs", [], |r| {
                r.get(0)
            })
            .expect("count tool blobs");
        assert_eq!(blob_count, 3);

        // Loaded session JSON has offloaded bodies (empty detail/old_text/new_text) + body_blob hashes.
        let loaded_json = db
            .load_agent_session_items("tb-1")
            .expect("load tb-1")
            .expect("present");
        let parsed = PersistedChatSession::from_json(&loaded_json).expect("parse");
        let edit_tool = parsed.items[0].as_tool_call().expect("edit tool");
        assert!(edit_tool.is_body_offloaded());
        assert_eq!(edit_tool.diffs[0].added_lines, 2);
        assert_eq!(edit_tool.diffs[0].deleted_lines, 2);
        let edit_hash = edit_tool.body_blob.as_deref().expect("edit hash");
        let blob_json = db
            .load_agent_tool_blob(edit_hash)
            .expect("load blob")
            .expect("blob exists");
        let body: OffloadedToolBody = serde_json::from_str(&blob_json).expect("parse blob");
        assert_eq!(body.detail, "top-level unique token");
        assert_eq!(body.diffs.len(), 1);
        assert_eq!(body.diffs[0].hunks.len(), 2);
        assert!(body.diffs[0].old_text.is_none());
        assert_eq!(body.diffs[0].new_text, "");

        // Re-saving the offloaded session preserves tool_blob_refs cleanly without indexing tool details.
        db.upsert_agent_session_with_payload(&m1, parsed)
            .expect("re-upsert offloaded tb-1");
        let hits = db
            .search_agent_session_snippets(&[], "secret_collapsed_needle_alpha")
            .expect("search offloaded");
        assert!(
            hits.is_empty(),
            "tool call details must not be indexed in session search"
        );

        // Deleting tb-1 prunes its unique collapsed blob while keeping the shared edit blob.
        db.delete_agent_session("tb-1").expect("delete tb-1");
        let after_first: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_tool_blobs", [], |r| {
                r.get(0)
            })
            .expect("count after first delete");
        assert_eq!(after_first, 2);

        db.delete_agent_session("tb-2").expect("delete tb-2");
        let after_second: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM agent_session_tool_blobs", [], |r| {
                r.get(0)
            })
            .expect("count after second delete");
        assert_eq!(after_second, 0);
    }

    #[test]
    fn app_database_worker_loads_tool_blobs_in_fifo_order() {
        use aera_agent_chat::{ToolBadge, ToolCallBlock};

        let worker = AppDatabase::open_in_memory().expect("worker db");
        let mut tool = ToolCallBlock {
            tool_id: "fifo-tool".into(),
            badge: ToolBadge::Run,
            status: ToolStatus::Completed,
            title: "Run cargo test".into(),
            file_path: None,
            detail: "all tests passed".to_string(),
            diffs: Vec::new(),
            body_blob: None,
            content_revision: 0,
        };
        let prepared = compact_and_extract_tool_blob(&mut tool).expect("hash");
        let expected_hash = prepared.hash.clone();
        let session = PersistedChatSession {
            items: vec![ChatBlockItem::tool_call(1, 1, tool).with_turn_bounds(true, true)],
            ..Default::default()
        };
        let meta = SavedAgentSession {
            id: "fifo-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/fifo".to_string(),
            title: "FIFO".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        worker.upsert_agent_session_payload(meta, session, vec![prepared]);
        // No explicit flush needed: FIFO queue serves LoadToolBlob after UpsertSession.
        let loaded = worker
            .load_agent_tool_blob(&expected_hash)
            .expect("blob must be visible after queued upsert");
        assert!(loaded.contains("all tests passed"));
    }

    #[test]
    fn upsert_updates_search_text_when_message_count_unchanged_with_offloaded_blobs() {
        use aera_agent_chat::{AuthorRole, TextKind, ToolBadge, ToolCallBlock};

        let mut db = Database::open_in_memory().expect("in-memory db");
        let meta = SavedAgentSession {
            id: "search-reuse-1".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/search-reuse".to_string(),
            title: "Search reuse".to_string(),
            message_count: 2,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 100,
            updated_at: 200,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let initial = PersistedChatSession {
            items: vec![
                ChatBlockItem::tool_call(
                    1,
                    1,
                    ToolCallBlock {
                        tool_id: "t1".into(),
                        badge: ToolBadge::Run,
                        status: ToolStatus::Completed,
                        title: "Run cmd".into(),
                        file_path: None,
                        detail: "hidden_tool_detail_needle".to_string(),
                        diffs: Vec::new(),
                        body_blob: None,
                        content_revision: 0,
                    },
                )
                .with_turn_bounds(true, false),
                ChatBlockItem::text(
                    2,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    "original_alpha_phrase",
                    None,
                )
                .with_turn_bounds(false, true),
            ],
            ..Default::default()
        };
        db.upsert_agent_session_with_payload(&meta, initial)
            .expect("initial upsert");

        // Reload offloaded session, update text in-place (message_count stays 2, same blob ref).
        let loaded_json = db
            .load_agent_session_items("search-reuse-1")
            .expect("load")
            .expect("present");
        let mut updated = PersistedChatSession::from_json(&loaded_json).expect("parse");
        assert!(
            updated.items[0]
                .as_tool_call()
                .expect("tool")
                .is_body_offloaded()
        );
        updated.items[1] = ChatBlockItem::text(
            2,
            1,
            AuthorRole::Agent,
            TextKind::Paragraph,
            "updated_beta_phrase",
            None,
        )
        .with_turn_bounds(false, true);

        db.upsert_agent_session_with_payload(&meta, updated)
            .expect("second upsert");

        let new_hits = db
            .search_agent_session_snippets(&[], "updated_beta_phrase")
            .expect("search updated text");
        assert_eq!(
            new_hits.len(),
            1,
            "updated text must be indexed even when message_count is unchanged"
        );
        let blob_hits = db
            .search_agent_session_snippets(&[], "hidden_tool_detail_needle")
            .expect("search offloaded tool detail");
        assert!(
            blob_hits.is_empty(),
            "tool call details must not pollute session search"
        );
    }

    #[test]
    fn coalesced_upsert_does_not_lose_newly_offloaded_tool_blob() {
        use aera_agent_chat::{ToolBadge, ToolCallBlock};

        let mut db = Database::open_in_memory().expect("in-memory db");
        let mut tool = ToolCallBlock {
            tool_id: "coalesce-tool".into(),
            badge: ToolBadge::Run,
            status: ToolStatus::Completed,
            title: "Run build".into(),
            file_path: None,
            detail: "unique_coalesced_tool_output".to_string(),
            diffs: Vec::new(),
            body_blob: None,
            content_revision: 0,
        };
        let prepared = compact_and_extract_tool_blob(&mut tool).expect("prepared blob");
        let hash = prepared.hash.clone();

        let meta = SavedAgentSession {
            id: "coalesce-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/coalesce".to_string(),
            title: "Coalesce".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };

        // Snapshot 1: tool still has loaded body in RAM and carries its prepared blob.
        let session_loaded = PersistedChatSession {
            items: vec![ChatBlockItem::tool_call(1, 1, tool.clone()).with_turn_bounds(true, true)],
            ..Default::default()
        };
        // UI immediately evicts collapsed tool body from RAM; Snapshot 2 arrives before worker pops Snapshot 1.
        tool.evict_body();
        assert!(tool.is_body_offloaded());
        let mut meta2 = meta.clone();
        meta2.updated_at = 21;
        let session_offloaded = PersistedChatSession {
            items: vec![ChatBlockItem::tool_call(1, 1, tool).with_turn_bounds(true, true)],
            ..Default::default()
        };

        // Deterministically coalesce Snapshot 2 over Snapshot 1 via DbQueueState::enqueue_upsert.
        let mut state = DbQueueState {
            closed: false,
            next_gen: 1,
            ops: VecDeque::new(),
            pending_upserts: HashMap::new(),
        };
        let _ = state.enqueue_upsert(
            "coalesce-sess".to_string(),
            PendingUpsert::Structured(Box::new(StructuredUpsert {
                meta,
                session: session_loaded,
                tool_blobs: vec![prepared],
            })),
        );
        let _ = state.enqueue_upsert(
            "coalesce-sess".to_string(),
            PendingUpsert::Structured(Box::new(StructuredUpsert {
                meta: meta2,
                session: session_offloaded,
                tool_blobs: Vec::new(),
            })),
        );

        let (_, pending) = state
            .pending_upserts
            .remove("coalesce-sess")
            .expect("pending upsert");
        match pending {
            PendingUpsert::Structured(structured) => {
                let StructuredUpsert {
                    meta,
                    session,
                    tool_blobs,
                } = *structured;
                db.upsert_agent_session_with_blobs(&meta, session, tool_blobs)
                    .expect("upsert coalesced");
            }
            PendingUpsert::Raw(s) => {
                db.upsert_agent_session(&s).expect("upsert raw");
            }
        }

        let loaded_blob = db
            .load_agent_tool_blob(&hash)
            .expect("query tool blob")
            .expect("coalesced upsert must not drop newly offloaded tool blob");
        assert!(loaded_blob.contains("unique_coalesced_tool_output"));
        let hits = db
            .search_agent_session_snippets(&[], "unique_coalesced_tool_output")
            .expect("search coalesced tool output");
        assert!(
            hits.is_empty(),
            "tool call output must not be indexed in search_text"
        );
    }

    #[test]
    fn migrate_search_text_v2_strips_tools_thoughts_and_clears_legacy_detail_text() {
        use aera_agent_chat::{
            AuthorRole, BlockPayload, TextKind, ThoughtBlock, ToolBadge, ToolCallBlock,
        };

        let mut db = Database::open_in_memory().expect("in-memory db");
        // Simulate a legacy DB that still has the `detail_text` column on `agent_session_tool_blobs`.
        db.conn
            .execute(
                "ALTER TABLE agent_session_tool_blobs ADD COLUMN detail_text TEXT",
                [],
            )
            .expect("add legacy detail_text column");

        let meta = SavedAgentSession {
            id: "migrate-v2-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/migrate-v2".to_string(),
            title: "Migrate".to_string(),
            message_count: 3,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let session = PersistedChatSession {
            items: vec![
                ChatBlockItem::text(
                    1,
                    1,
                    AuthorRole::User,
                    TextKind::Paragraph,
                    "обсуждаем кириллический поиск",
                    None,
                )
                .with_turn_bounds(true, false),
                ChatBlockItem::new(
                    2,
                    1,
                    AuthorRole::Agent,
                    BlockPayload::Thought(Box::new(ThoughtBlock {
                        title: "secret_thought_title".into(),
                        detail: "secret_thought_detail".into(),
                    })),
                ),
                ChatBlockItem::tool_call(
                    3,
                    1,
                    ToolCallBlock {
                        tool_id: "t-mig".into(),
                        badge: ToolBadge::Run,
                        status: ToolStatus::Completed,
                        title: "secret_tool_title".into(),
                        file_path: None,
                        detail: "secret_tool_output_blob".to_string(),
                        diffs: Vec::new(),
                        body_blob: None,
                        content_revision: 0,
                    },
                )
                .with_turn_bounds(false, true),
            ],
            ..Default::default()
        };
        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert");

        // Pollute search_text and legacy detail_text as old versions did.
        db.conn
            .execute(
                "UPDATE agent_sessions
                 SET search_text = 'обсуждаем кириллический поиск\nsecret_thought_detail\nsecret_tool_output_blob'
                 WHERE id = 'migrate-v2-sess'",
                [],
            )
            .expect("pollute search_text");
        db.conn
            .execute(
                "UPDATE agent_session_tool_blobs SET detail_text = 'secret_tool_output_blob'",
                [],
            )
            .expect("pollute detail_text");

        assert!(
            db.migrate_search_text_v2().expect("first migration"),
            "first migration should update bloated rows"
        );
        assert!(
            !db.migrate_search_text_v2().expect("second migration"),
            "second migration should be a no-op once search_text_version = 2"
        );

        let remaining_detail: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM agent_session_tool_blobs WHERE detail_text IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .expect("count non-null detail_text");
        assert_eq!(remaining_detail, 0);

        let msg_hits = db
            .search_agent_session_snippets(&[], "кириллический")
            .expect("search cyrillic message");
        assert_eq!(msg_hits.len(), 1);
        assert_eq!(msg_hits[0].0, "migrate-v2-sess");

        for excluded in [
            "secret_thought_title",
            "secret_thought_detail",
            "secret_tool_title",
            "secret_tool_output_blob",
        ] {
            let hits = db
                .search_agent_session_snippets(&[], excluded)
                .expect("search excluded");
            assert!(
                hits.is_empty(),
                "excluded token {excluded:?} should not match after migration"
            );
        }
    }

    #[test]
    fn upsert_recovers_missing_image_blob_from_in_memory_gpui_image() {
        use std::sync::Arc;

        let mut db = Database::open_in_memory().expect("in-memory db");
        let raw = b"\x89PNG\r\n\x1a\nIN_MEM_RECOVERY_BYTES".to_vec();
        let hash = sha256_hex(&raw);
        let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, raw.clone()));
        let meta = SavedAgentSession {
            id: "img-recover-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/img-recover".to_string(),
            title: "Img recover".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let session = PersistedChatSession {
            items: vec![
                ChatBlockItem::image(
                    1,
                    1,
                    aera_agent_chat::AuthorRole::User,
                    aera_agent_chat::ImageBlock {
                        image: Some(gpui_img),
                        size: Some((10, 10)),
                        data: Some(PersistedImage {
                            data: String::new(),
                            mime_type: "image/png".to_string(),
                            hash: Some(hash),
                        }),
                        ..Default::default()
                    },
                )
                .with_turn_bounds(true, true),
            ],
            ..Default::default()
        };

        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert from in-memory gpui::Image");
        let loaded = db
            .load_agent_session_items("img-recover-sess")
            .expect("load")
            .expect("present");
        let parsed = PersistedChatSession::from_json(&loaded).expect("parse");
        let img = parsed.items[0]
            .as_image()
            .and_then(|i| i.data.as_ref())
            .expect("image data");
        assert_eq!(img.data, encode_base64(&raw));
    }

    #[test]
    fn renames_agent_session_and_updates_pending_upserts() {
        let worker = AppDatabase::open_in_memory().expect("worker db");
        let meta = SavedAgentSession {
            id: "rename-sess-1".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/rename".to_string(),
            title: "Original prompt".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        worker.upsert_agent_session(meta);
        worker.rename_agent_session("rename-sess-1".to_string(), "Custom Task Name".to_string());
        let loaded = worker
            .load_agent_session_by_id("rename-sess-1")
            .expect("renamed session must exist");
        assert_eq!(loaded.title, "Custom Task Name");
        assert_eq!(loaded.custom_title.as_deref(), Some("Custom Task Name"));
        assert_eq!(loaded.updated_at, 20);
    }

    #[test]
    fn deduplicates_rehydrates_and_prunes_composer_draft_images() {
        use std::sync::Arc;

        let mut db = Database::open_in_memory().expect("in-memory db");
        let raw = b"\x89PNG\r\n\x1a\nDRAFT_IMAGE_BYTES".to_vec();
        let expected_hash = sha256_hex(&raw);
        let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, raw.clone()));
        let meta = SavedAgentSession {
            id: "draft-img-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/draft".to_string(),
            title: "Draft prompt".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let session = PersistedChatSession {
            items: Vec::new(),
            composer_draft: Some(aera_agent_chat::PersistedComposerDraft {
                text: "look at \u{FFFC}".to_string(),
                images: vec![aera_agent_chat::PersistedDraftImage {
                    image: Some(gpui_img),
                    data: PersistedImage {
                        data: String::new(),
                        mime_type: "image/png".to_string(),
                        hash: None,
                    },
                    size: Some((16, 8)),
                    zoom: Some(1.5),
                }],
                files: Vec::new(),
            }),
            ..Default::default()
        };

        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert draft with image");

        // Image blob must be stored once in `agent_session_images` and stripped from gzipped JSON.
        let blob_count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM agent_session_images WHERE hash = ?1",
                params![&expected_hash],
                |r| r.get(0),
            )
            .expect("blob count");
        assert_eq!(blob_count, 1);

        let loaded = db
            .load_agent_session_items("draft-img-sess")
            .expect("load")
            .expect("present");
        let parsed = PersistedChatSession::from_json(&loaded).expect("parse");
        let draft = parsed.composer_draft.expect("composer_draft present");
        assert_eq!(draft.text, "look at \u{FFFC}");
        assert_eq!(draft.images.len(), 1);
        assert_eq!(draft.images[0].data.data, encode_base64(&raw));
        assert_eq!(draft.images[0].size, Some((16, 8)));
        assert_eq!(draft.images[0].zoom, Some(1.5));

        // Clearing the draft prunes the unreferenced image blob cleanly.
        let cleared = PersistedChatSession::default();
        db.upsert_agent_session_with_payload(&meta, cleared)
            .expect("upsert cleared draft");
        let blob_count_after: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM agent_session_images WHERE hash = ?1",
                params![&expected_hash],
                |r| r.get(0),
            )
            .expect("blob count after");
        assert_eq!(blob_count_after, 0);
    }

    #[test]
    fn deduplicates_rehydrates_and_prunes_queued_prompt_images() {
        use std::sync::Arc;

        let mut db = Database::open_in_memory().expect("in-memory db");
        let raw = b"\x89PNG\r\n\x1a\nQUEUED_IMAGE_BYTES".to_vec();
        let expected_hash = sha256_hex(&raw);
        let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, raw.clone()));
        let meta = SavedAgentSession {
            id: "queued-img-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/queued".to_string(),
            title: "Queued prompt".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 10,
            updated_at: 20,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let session = PersistedChatSession {
            items: Vec::new(),
            queued_prompts: vec![aera_agent_chat::PersistedComposerDraft {
                text: "queued \u{FFFC} with \u{FFFC}".to_string(),
                images: vec![aera_agent_chat::PersistedDraftImage {
                    image: Some(gpui_img),
                    data: PersistedImage {
                        data: String::new(),
                        mime_type: "image/png".to_string(),
                        hash: None,
                    },
                    size: Some((16, 8)),
                    zoom: Some(1.5),
                }],
                files: vec![aera_agent_chat::PersistedDraftFile {
                    path: "/tmp/queued/file.rs".to_string(),
                    name: "file.rs".to_string(),
                    is_dir: false,
                    marker_index: Some(1),
                    zoom: None,
                }],
            }],
            ..Default::default()
        };

        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert queued prompt with image");

        let blob_count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM agent_session_images WHERE hash = ?1",
                params![&expected_hash],
                |r| r.get(0),
            )
            .expect("blob count");
        assert_eq!(blob_count, 1);

        let loaded = db
            .load_agent_session_items("queued-img-sess")
            .expect("load")
            .expect("present");
        let parsed = PersistedChatSession::from_json(&loaded).expect("parse");
        assert_eq!(parsed.queued_prompts.len(), 1);
        let queued = &parsed.queued_prompts[0];
        assert_eq!(queued.text, "queued \u{FFFC} with \u{FFFC}");
        assert_eq!(queued.images.len(), 1);
        assert_eq!(queued.images[0].data.data, encode_base64(&raw));
        assert_eq!(queued.images[0].size, Some((16, 8)));
        assert_eq!(queued.images[0].zoom, Some(1.5));
        assert_eq!(queued.files.len(), 1);
        assert_eq!(queued.files[0].path, "/tmp/queued/file.rs");
        assert_eq!(queued.files[0].name, "file.rs");
        assert!(!queued.files[0].is_dir);
        assert_eq!(queued.files[0].marker_index, Some(1));

        let cleared = PersistedChatSession::default();
        db.upsert_agent_session_with_payload(&meta, cleared)
            .expect("upsert cleared queued prompts");
        let blob_count_after: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM agent_session_images WHERE hash = ?1",
                params![&expected_hash],
                |r| r.get(0),
            )
            .expect("blob count after");
        assert_eq!(blob_count_after, 0);
    }

    #[test]
    fn saved_agent_session_subagents_summaries_roundtrip_and_normalize_live_state() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let meta = SavedAgentSession {
            id: "parent-sub-1".to_string(),
            agent_id: "claude".to_string(),
            agent_name: "Claude".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/repo".to_string(),
            title: "Main thread".to_string(),
            message_count: 2,
            prompt_count: 1,
            items_json: "[]".to_string(),
            created_at: 100,
            updated_at: 200,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: vec![
                aera_agent_chat::SubagentSummary {
                    session_id: "child-1".to_string(),
                    parent_session_id: "parent-sub-1".to_string(),
                    depth: 0,
                    title: "Test investigator".to_string(),
                    description: Some("Runs tests".to_string()),
                    model_label: Some("6 Luna".to_string()),
                    cwd: None,
                    state: aera_agent_chat::SubagentWorkState::Running,
                    can_cancel: true,
                    has_pending_approval: true,
                    tool_count: 3,
                    latest_activity: Some("Run cargo test".to_string()),
                    order: 0,
                },
                aera_agent_chat::SubagentSummary {
                    session_id: "child-2".to_string(),
                    parent_session_id: "parent-sub-1".to_string(),
                    depth: 0,
                    title: "Failing worker".to_string(),
                    description: None,
                    model_label: None,
                    cwd: Some("/tmp/repo/.worktrees/wt".to_string()),
                    state: aera_agent_chat::SubagentWorkState::Idle {
                        stop_reason: Some("error".to_string()),
                        error_code: Some(-32000),
                        error_message: Some("Timeout".to_string()),
                    },
                    can_cancel: false,
                    has_pending_approval: false,
                    tool_count: 1,
                    latest_activity: None,
                    order: 1,
                },
            ],
        };

        db.upsert_agent_session(&meta).expect("upsert");
        let loaded = db
            .load_agent_session_by_id("parent-sub-1")
            .expect("query")
            .expect("found");
        assert_eq!(loaded.subagents.len(), 2);
        assert_eq!(loaded.subagents[0].title, "Test investigator");
        assert!(
            !loaded.subagents[0].can_cancel,
            "persisted subagent must clear live cancel capability"
        );
        assert!(
            !loaded.subagents[0].has_pending_approval,
            "persisted subagent must clear pending approval"
        );
        assert_eq!(
            loaded.subagents[0].state,
            aera_agent_chat::SubagentWorkState::Unconfirmed,
            "persisted running state must normalize to Unconfirmed"
        );
        assert!(
            loaded.subagents[1].state.is_error(),
            "persisted terminal error outcome should be preserved"
        );
        assert_eq!(loaded.subagents[1].state.error_message(), Some("Timeout"));
    }

    #[test]
    fn subagent_inline_images_tool_blobs_and_search_text_roundtrip() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let png_bytes = vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3, 4];
        let gpui_img = std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::PNG,
            png_bytes.clone(),
        ));

        let child_img_item = aera_agent_chat::ChatBlockItem::image(
            2,
            1,
            aera_agent_chat::AuthorRole::Agent,
            aera_agent_chat::ImageBlock {
                image: Some(gpui_img),
                size: Some((16, 16)),
                // Matches `clone_item_for_persistence` which clears base64 when `img.image.is_some()`.
                data: Some(aera_agent_chat::PersistedImage {
                    data: String::new(),
                    mime_type: "image/png".to_string(),
                    hash: None,
                }),
                ..Default::default()
            },
        );

        let mut child_tool = aera_agent_chat::ChatBlockItem::tool_call(
            3,
            1,
            aera_agent_chat::ToolCallBlock {
                tool_id: "sub-tool-1".into(),
                badge: aera_agent_chat::ToolBadge::Run,
                status: aera_agent_chat::ToolStatus::Completed,
                title: "cargo test subagent_blob".into(),
                file_path: None,
                detail: "unique_subagent_tool_output_marker_77".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        );
        child_tool.expanded = false;

        let child_text = aera_agent_chat::ChatBlockItem::text(
            4,
            1,
            aera_agent_chat::AuthorRole::Agent,
            aera_agent_chat::TextKind::Paragraph,
            "Investigated unique_subagent_phrase_42 in worker".to_string(),
            None,
        );

        let session = PersistedChatSession {
            items: vec![aera_agent_chat::ChatBlockItem::text(
                1,
                1,
                aera_agent_chat::AuthorRole::User,
                aera_agent_chat::TextKind::Paragraph,
                "Root prompt".to_string(),
                None,
            )],
            subagents: vec![aera_agent_chat::PersistedSubagentSession {
                session_id: "sub-img-1".to_string(),
                parent_session_id: "parent-blob-1".to_string(),
                title: Some("Worker".to_string()),
                session_info_title: None,
                description: None,
                model_label: None,
                cwd: None,
                state: aera_agent_chat::SubagentWorkState::Idle {
                    stop_reason: Some("end_turn".to_string()),
                    error_code: None,
                    error_message: None,
                },
                order: 0,
                session: PersistedChatSession {
                    items: vec![child_img_item, child_tool, child_text],
                    ..PersistedChatSession::default()
                },
            }],
            ..PersistedChatSession::default()
        };

        let meta = SavedAgentSession {
            id: "parent-blob-1".to_string(),
            agent_id: "claude".to_string(),
            agent_name: "Claude".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/repo".to_string(),
            title: "Root prompt".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 100,
            updated_at: 200,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };

        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert payload");

        let loaded_json = db
            .load_agent_session_items("parent-blob-1")
            .expect("load items")
            .expect("present");
        let restored = PersistedChatSession::from_json(&loaded_json).expect("valid json");
        assert_eq!(restored.subagents.len(), 1);
        let sub_items = &restored.subagents[0].session.items;

        let restored_img = sub_items[0].as_image().expect("image block");
        let persisted_img = restored_img.data.as_ref().expect("persisted image data");
        assert!(
            persisted_img.hash.is_some(),
            "subagent image must be deduplicated into agent_session_images"
        );
        assert_eq!(
            aera_agent_chat::decode_base64(&persisted_img.data),
            Some(png_bytes),
            "subagent image bytes must be rehydrated on load"
        );

        let restored_tool = sub_items[1].as_tool_call().expect("tool block");
        let blob_hash = restored_tool
            .body_blob
            .as_deref()
            .expect("subagent tool body must be offloaded to tool_blobs");
        assert!(
            restored_tool.detail.is_empty(),
            "offloaded subagent tool detail should be evicted from main JSON"
        );
        let blob_json = db
            .load_agent_tool_blob(blob_hash)
            .expect("load blob")
            .expect("blob present");
        assert!(blob_json.contains("unique_subagent_tool_output_marker_77"));

        let snippets = db
            .search_agent_session_snippets(&["/tmp/repo".to_string()], "unique_subagent_phrase_42")
            .expect("search snippets");
        assert_eq!(snippets.len(), 1);
        assert_eq!(snippets[0].0, "parent-blob-1");
        assert!(snippets[0].1.contains("unique_subagent_phrase_42"));
    }

    #[test]
    fn offloads_and_migrates_edited_files_fallback_diffs_losslessly() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let old_src = "fn old() {}\n".repeat(400);
        let new_src = "fn new() {}\n".repeat(400);
        let summary = aera_agent_chat::EditedFilesSummary {
            files: vec![aera_agent_chat::EditedFileItem {
                path: "src/big.rs".to_string(),
                additions: 400,
                deletions: 400,
            }],
            raw_diff: None,
            fallback_diffs: vec![aera_agent_chat::ToolDiff::new(
                "src/big.rs",
                Some(old_src.clone()),
                new_src.clone(),
            )],
            fallback_diffs_blob: None,
            is_reverted: false,
            checkpoint_reverted: false,
            can_revert: true,
            backend_state: None,
        };
        let meta = SavedAgentSession {
            id: "ef-offload-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/ef".to_string(),
            title: "EditedFiles".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 1,
            updated_at: 2,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let session = PersistedChatSession {
            items: vec![aera_agent_chat::ChatBlockItem::edited_files(1, 1, summary)],
            ..Default::default()
        };

        // 1. Fresh upsert offloads fallback_diffs into agent_session_tool_blobs.
        let legacy_json = serde_json::to_string(&session).expect("legacy json");
        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert");
        let loaded_json = db
            .load_agent_session_items("ef-offload-sess")
            .expect("load")
            .expect("present");
        assert!(loaded_json.len() < 1024, "expected compact session JSON");
        let parsed = PersistedChatSession::from_json(&loaded_json).expect("parse");
        let ef = parsed.items[0].as_edited_files().expect("edited files");
        assert_eq!(ef.fallback_diffs, []);
        assert!(ef.can_undo_or_redo());
        let blob_hash = ef.fallback_diffs_blob.as_deref().expect("blob hash");
        let blob_json = db
            .load_agent_tool_blob(blob_hash)
            .expect("load blob")
            .expect("blob present");
        let body: OffloadedToolBody = serde_json::from_str(&blob_json).expect("parse blob");
        assert_eq!(body.diffs.len(), 1);
        assert_eq!(body.diffs[0].old_text.as_deref(), Some(old_src.as_str()));
        assert_eq!(body.diffs[0].new_text, new_src);

        // 2. Simulate legacy row with inline fallback_diffs and verify migration shrinks it.
        let mut legacy_meta = meta.clone();
        legacy_meta.id = "ef-legacy-sess".to_string();
        let legacy_gz = compress_gzip(legacy_json.as_bytes()).expect("gzip");
        db.conn
            .execute(
                "INSERT INTO agent_sessions (id, agent_id, agent_name, profile, cwd, title, message_count, prompt_count, items_json, data_type, data, search_text, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 1, '', 'gzip', ?7, '', 1, 2)",
                params![
                    legacy_meta.id,
                    legacy_meta.agent_id,
                    legacy_meta.agent_name,
                    legacy_meta.profile,
                    legacy_meta.cwd,
                    legacy_meta.title,
                    legacy_gz
                ],
            )
            .expect("insert legacy");
        assert!(db.migrate_edited_files_blobs_v1().expect("migrate once"));
        assert!(
            !db.migrate_edited_files_blobs_v1()
                .expect("migrate idempotent")
        );
        let migrated_json = db
            .load_agent_session_items("ef-legacy-sess")
            .expect("load migrated")
            .expect("migrated present");
        let migrated = PersistedChatSession::from_json(&migrated_json).expect("parse migrated");
        let mef = migrated.items[0].as_edited_files().expect("migrated ef");
        assert_eq!(mef.fallback_diffs, []);
        assert_eq!(mef.fallback_diffs_blob.as_deref(), Some(blob_hash));

        // Ref count protects the shared blob until both sessions are deleted.
        db.delete_agent_session("ef-offload-sess")
            .expect("delete 1");
        assert!(
            db.load_agent_tool_blob(blob_hash)
                .expect("still there")
                .is_some()
        );
        db.delete_agent_session("ef-legacy-sess").expect("delete 2");
        assert!(
            db.load_agent_tool_blob(blob_hash)
                .expect("pruned")
                .is_none()
        );
    }

    #[test]
    fn load_agent_session_payload_hydrates_images_without_base64() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let raw_png = b"\x89PNG\r\n\x1a\nBINARY_PAYLOAD_IMAGE".to_vec();
        let expected_hash = sha256_hex(&raw_png);
        let img = Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::PNG,
            raw_png.clone(),
        ));
        let meta = SavedAgentSession {
            id: "bin-img-sess".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock".to_string(),
            profile: "Default".to_string(),
            cwd: "/tmp/bin".to_string(),
            title: "Binary images".to_string(),
            message_count: 1,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 1,
            updated_at: 2,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let session = PersistedChatSession {
            items: vec![aera_agent_chat::ChatBlockItem::image(
                1,
                1,
                aera_agent_chat::AuthorRole::User,
                aera_agent_chat::ImageBlock {
                    image: Some(img.clone()),
                    size: Some((4, 4)),
                    data: Some(aera_agent_chat::PersistedImage {
                        data: String::new(),
                        mime_type: "image/png".to_string(),
                        hash: None,
                    }),
                    source_uri: None,
                    alt: None,
                    zoom: None,
                },
            )],
            composer_draft: Some(aera_agent_chat::PersistedComposerDraft {
                text: "draft \u{FFFC}".to_string(),
                images: vec![aera_agent_chat::PersistedDraftImage {
                    image: Some(img),
                    data: aera_agent_chat::PersistedImage {
                        data: String::new(),
                        mime_type: "image/png".to_string(),
                        hash: None,
                    },
                    size: Some((4, 4)),
                    zoom: None,
                }],
                files: Vec::new(),
            }),
            ..Default::default()
        };

        db.upsert_agent_session_with_payload(&meta, session)
            .expect("upsert");

        let loaded = db
            .load_agent_session_payload("bin-img-sess")
            .expect("load payload")
            .expect("present");
        let item_img = loaded.items[0].as_image().expect("item image");
        assert_eq!(item_img.data.as_ref().expect("meta").data, "");
        assert_eq!(
            item_img.data.as_ref().expect("meta").hash.as_deref(),
            Some(expected_hash.as_str())
        );
        let loaded_gpui = item_img.image.as_ref().expect("hydrated Arc<Image>");
        assert_eq!(loaded_gpui.bytes(), raw_png.as_slice());

        let draft = loaded.composer_draft.as_ref().expect("draft");
        let draft_gpui = draft.images[0]
            .image
            .as_ref()
            .expect("hydrated draft Arc<Image>");
        assert_eq!(draft.images[0].data.data, "");
        assert_eq!(draft_gpui.bytes(), raw_png.as_slice());
        // Deduplicated hash shares the exact same Arc allocation.
        assert!(Arc::ptr_eq(loaded_gpui, draft_gpui));
    }

    #[test]
    fn startup_project_resolves_saved_cli_cwd_or_conversations() {
        let base = std::env::temp_dir().join(format!(
            "aera-conv-startup-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        let home = base.join("home");
        let repo = base.join("my-repo");
        let saved = base.join("saved-repo");
        let conversations = base.join("aera").join("conversations");
        fs::create_dir_all(&home).expect("mkdir home");
        fs::create_dir_all(&repo).expect("mkdir repo");
        fs::create_dir_all(&saved).expect("mkdir saved");

        // 1. Saved project wins when valid.
        let picked = resolve_startup_project(
            Some(saved.clone()),
            Some(repo.clone()),
            Some(&home),
            Some(conversations.clone()),
        )
        .expect("saved picked");
        assert_eq!(
            picked,
            aera_ui::canonicalize_path(&saved).unwrap_or(saved.clone())
        );

        // 2. Concrete CLI cwd wins when there is no saved project.
        let picked = resolve_startup_project(
            None,
            Some(repo.clone()),
            Some(&home),
            Some(conversations.clone()),
        )
        .expect("cwd picked");
        assert_eq!(
            picked,
            aera_ui::canonicalize_path(&repo).unwrap_or(repo.clone())
        );

        // 3. Generic launch dir ($HOME or filesystem root) falls back to creating Conversations.
        assert!(!conversations.exists());
        let picked = resolve_startup_project(
            None,
            Some(home.clone()),
            Some(&home),
            Some(conversations.clone()),
        )
        .expect("conversations picked for home cwd");
        assert!(conversations.is_dir());
        assert_eq!(
            picked,
            aera_ui::canonicalize_path(&conversations).unwrap_or(conversations.clone())
        );

        let root_path = PathBuf::from(std::path::MAIN_SEPARATOR_STR);
        assert!(is_generic_launch_dir(&root_path, Some(&home)));
        let picked_from_root = resolve_startup_project(
            None,
            Some(root_path),
            Some(&home),
            Some(conversations.clone()),
        )
        .expect("conversations picked for root cwd");
        assert_eq!(
            picked_from_root,
            aera_ui::canonicalize_path(&conversations).unwrap_or(conversations)
        );

        let _ = fs::remove_dir_all(&base);
    }
}
