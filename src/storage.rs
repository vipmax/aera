//! SQLite persistence in `~/aera/aera.db`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use aera_agent_chat::{
    PersistedChatSession, SavedAgentSession, decode_base64, encode_base64, extract_search_snippet,
};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::{Connection, Result, params, params_from_iter};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::content::PanelContent;
use crate::layout::{DEFAULT_SIDE_WIDTH, MIN_SIDE_WIDTH};

const DATA_TYPE_GZIP: &str = "gzip";

/// Default location of the SQLite database (`~/aera/aera.db`).
///
/// Returns `None` under `cfg(test)` so unit and GPUI tests never read or mutate user data.
pub fn default_db_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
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
                role_name      TEXT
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
                    remote_host_id, last_seq, role_id, role_name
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
            });
        }
        Ok(sessions)
    }

    /// Loads metadata (without `items_json`) for a single persisted agent session by id.
    pub fn load_agent_session_by_id(&self, id: &str) -> Result<Option<SavedAgentSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, agent_id, agent_name, profile, cwd, title,
                    message_count, prompt_count, created_at, updated_at,
                    remote_host_id, last_seq, role_id, role_name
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
        }))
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
            "SELECT id, items_json, data_type, data, search_text \
             FROM agent_sessions {where_clause} ORDER BY updated_at DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(args.iter()))?;
        let mut matches = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let items_json: String = row.get(1)?;
            let data_type: String = row.get(2)?;
            let data: Option<Vec<u8>> = row.get(3)?;
            let search_text: String = row.get(4)?;

            if data_type == DATA_TYPE_GZIP && !search_text.to_lowercase().contains(query_lower) {
                continue;
            }
            let json = decode_session_json(items_json, &data_type, data.as_deref())?;
            if let Some(snippet) = extract_search_snippet(&json, query_lower) {
                matches.push((id, snippet));
            }
        }
        Ok(matches)
    }

    /// Inserts or updates a persisted agent session, compressing the JSON payload with gzip
    /// and deduplicating embedded images into `agent_session_images`.
    pub fn upsert_agent_session(&mut self, session: &SavedAgentSession) -> Result<()> {
        let prepared = prepare_session_payload(&session.items_json)?;
        let tx = self.conn.transaction()?;

        if !prepared.images.is_empty() {
            let mut img_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO agent_session_images (hash, mime_type, data)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (hash, mime_type, bytes) in &prepared.images {
                img_stmt.execute(params![hash, mime_type, bytes])?;
            }
        }

        let deleted_refs = tx.execute(
            "DELETE FROM agent_session_image_refs WHERE session_id = ?1",
            params![session.id],
        )?;
        if !prepared.image_refs.is_empty() {
            let mut ref_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO agent_session_image_refs (session_id, image_hash)
                 VALUES (?1, ?2)",
            )?;
            for hash in &prepared.image_refs {
                ref_stmt.execute(params![session.id, hash])?;
            }
        }
        if deleted_refs > 0 {
            tx.execute(
                "DELETE FROM agent_session_images
                 WHERE hash NOT IN (SELECT image_hash FROM agent_session_image_refs)",
                [],
            )?;
        }

        tx.execute(
            "INSERT INTO agent_sessions (
                id, agent_id, agent_name, profile, cwd, title,
                message_count, prompt_count, items_json, data_type, data, search_text,
                created_at, updated_at, remote_host_id, last_seq, role_id, role_name
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '', ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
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
                role_name      = excluded.role_name",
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
            ],
        )?;
        tx.commit()
    }

    /// Deletes a persisted agent session by id and prunes unreferenced image blobs.
    pub fn delete_agent_session(&mut self, id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM agent_sessions WHERE id = ?1", params![id])?;
        let deleted_refs = tx.execute(
            "DELETE FROM agent_session_image_refs WHERE session_id = ?1",
            params![id],
        )?;
        if deleted_refs > 0 {
            tx.execute(
                "DELETE FROM agent_session_images
                 WHERE hash NOT IN (SELECT image_hash FROM agent_session_image_refs)",
                [],
            )?;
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
    pub current_project: Option<String>,
    pub remote_hosts: Vec<RemoteHostRecord>,
    pub remote_projects: Vec<RemoteProjectRecord>,
}

enum DbCmd {
    UpsertSession(SavedAgentSession),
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
    SaveCurrentProject(String),
    SaveWindowBounds(SavedWindowBounds),
    UpsertRemoteHost(RemoteHostRecord),
    DeleteRemoteHost(String),
    UpsertRemoteProject(RemoteProjectRecord),
    DeleteRemoteProject(String),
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

/// Asynchronous persistence handle backed by a single long-lived SQLite worker thread.
///
/// Opens `aera.db` once, queues all writes without blocking the UI thread, and executes
/// startup reads and `flush` as FIFO barriers over the same connection.
#[derive(Clone, Debug)]
pub struct AppDatabase {
    tx: mpsc::Sender<DbCmd>,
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
        let (tx, rx) = mpsc::channel::<DbCmd>();
        let spawn_res = std::thread::Builder::new()
            .name("aera-db".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        DbCmd::UpsertSession(session) => {
                            log_db_err("upsert_agent_session", db.upsert_agent_session(&session));
                        }
                        DbCmd::DeleteSession(id) => {
                            log_db_err("delete_agent_session", db.delete_agent_session(&id));
                        }
                        DbCmd::LoadSessions { cwds, reply } => {
                            let rows =
                                log_db_err("load_agent_sessions", db.load_agent_sessions(&cwds))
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
                            log_db_err("save_app_settings_json", db.save_app_settings_json(&json));
                        }
                        DbCmd::SaveAgentSetting { key, value } => {
                            log_db_err("save_agent_setting", db.save_agent_setting(&key, &value));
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
                            log_db_err("upsert_remote_project", db.upsert_remote_project(&project));
                        }
                        DbCmd::DeleteRemoteProject(id) => {
                            log_db_err("delete_remote_project", db.delete_remote_project(&id));
                        }
                        DbCmd::Flush(reply) => {
                            let _ = reply.send(());
                        }
                    }
                }
            });
        if spawn_res.is_err() {
            // If thread creation fails, dropping `rx` makes callers degrade cleanly to no-op/empty.
        }
        Self { tx }
    }

    /// Loads startup settings, workspace panels, window bounds, and project metadata once.
    pub fn load_startup_snapshot(&self) -> StartupSnapshot {
        let (reply, rx) = mpsc::sync_channel(1);
        if self.tx.send(DbCmd::LoadStartup(reply)).is_err() {
            return StartupSnapshot::default();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn save_panels(&self, panels: &[SavedPanel; 3]) {
        let _ = self.tx.send(DbCmd::SavePanels(*panels));
    }

    pub fn save_app_settings_json(&self, json: String) {
        let _ = self.tx.send(DbCmd::SaveAppSettingsJson(json));
    }

    pub fn save_agent_setting(&self, key: String, value: String) {
        let _ = self.tx.send(DbCmd::SaveAgentSetting { key, value });
    }

    pub fn save_recent_projects(&self, paths: Vec<String>) {
        let _ = self.tx.send(DbCmd::SaveRecentProjects(paths));
    }

    pub fn save_recent_project_mru(&self, keys: Vec<String>) {
        let _ = self.tx.send(DbCmd::SaveRecentProjectMru(keys));
    }

    pub fn save_current_project(&self, path: String) {
        let _ = self.tx.send(DbCmd::SaveCurrentProject(path));
    }

    pub fn save_window_bounds(&self, bounds: SavedWindowBounds) {
        let _ = self.tx.send(DbCmd::SaveWindowBounds(bounds));
    }

    pub fn upsert_agent_session(&self, session: SavedAgentSession) {
        let _ = self.tx.send(DbCmd::UpsertSession(session));
    }

    pub fn delete_agent_session(&self, id: String) {
        let _ = self.tx.send(DbCmd::DeleteSession(id));
    }

    pub fn load_agent_sessions(&self, cwds: &[String]) -> Vec<SavedAgentSession> {
        let (reply, rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(DbCmd::LoadSessions {
                cwds: cwds.to_vec(),
                reply,
            })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn load_agent_session_by_id(&self, id: &str) -> Option<SavedAgentSession> {
        let (reply, rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(DbCmd::LoadSessionById {
                id: id.to_string(),
                reply,
            })
            .is_err()
        {
            return None;
        }
        rx.recv().ok().flatten()
    }

    pub fn load_agent_session_items(&self, id: &str) -> Option<String> {
        let (reply, rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(DbCmd::LoadSessionItems {
                id: id.to_string(),
                reply,
            })
            .is_err()
        {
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
        if self
            .tx
            .send(DbCmd::SearchSnippets {
                cwds: cwds.to_vec(),
                query_lower: query_lower.to_string(),
                reply,
            })
            .is_err()
        {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    pub fn upsert_remote_host(&self, host: RemoteHostRecord) {
        let _ = self.tx.send(DbCmd::UpsertRemoteHost(host));
    }

    pub fn delete_remote_host(&self, id: String) {
        let _ = self.tx.send(DbCmd::DeleteRemoteHost(id));
    }

    pub fn upsert_remote_project(&self, project: RemoteProjectRecord) {
        let _ = self.tx.send(DbCmd::UpsertRemoteProject(project));
    }

    pub fn delete_remote_project(&self, id: String) {
        let _ = self.tx.send(DbCmd::DeleteRemoteProject(id));
    }

    /// Blocks until every previously queued write has been committed to SQLite.
    pub fn flush(&self) {
        let (reply, rx) = mpsc::sync_channel(1);
        if self.tx.send(DbCmd::Flush(reply)).is_ok() {
            let _ = rx.recv();
        }
    }
}

struct PreparedSessionPayload {
    compressed_json: Vec<u8>,
    search_text: String,
    images: Vec<(String, String, Vec<u8>)>,
    image_refs: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn compress_gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(bytes)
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

fn extract_items_search_text(session: &PersistedChatSession) -> String {
    let mut out = String::new();
    for item in session
        .items
        .iter()
        .chain(session.collapsed_groups.values().flatten())
    {
        item.append_search_text(&mut out);
    }
    out
}

fn prepare_session_payload(items_json: &str) -> Result<PreparedSessionPayload> {
    let Some(mut session) = PersistedChatSession::from_json(items_json) else {
        return Ok(PreparedSessionPayload {
            compressed_json: compress_gzip(items_json.as_bytes())?,
            search_text: items_json.to_string(),
            images: Vec::new(),
            image_refs: Vec::new(),
        });
    };

    let search_text = extract_items_search_text(&session);
    let mut seen_blobs = HashSet::new();
    let mut seen_refs = HashSet::new();
    let mut images = Vec::new();
    let mut image_refs = Vec::new();

    for item in &mut session.items {
        if let Some(img) = item.as_image_mut()
            && let Some(ref mut persisted) = img.data
        {
            if !persisted.data.is_empty()
                && let Some(raw_bytes) = decode_base64(&persisted.data)
                && !raw_bytes.is_empty()
            {
                let hash = sha256_hex(&raw_bytes);
                if seen_blobs.insert(hash.clone()) {
                    images.push((hash.clone(), persisted.mime_type.clone(), raw_bytes));
                }
                if seen_refs.insert(hash.clone()) {
                    image_refs.push(hash.clone());
                }
                persisted.hash = Some(hash);
                persisted.data.clear();
            } else if let Some(ref hash) = persisted.hash
                && seen_refs.insert(hash.clone())
            {
                image_refs.push(hash.clone());
            }
        }
    }

    let compact_json = serde_json::to_string(&session)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let compressed_json = compress_gzip(compact_json.as_bytes())?;

    Ok(PreparedSessionPayload {
        compressed_json,
        search_text,
        images,
        image_refs,
    })
}

fn rehydrate_session_images(conn: &Connection, json: String) -> Result<String> {
    if !json.contains("\"hash\"") {
        return Ok(json);
    }
    let Some(mut session) = PersistedChatSession::from_json(&json) else {
        return Ok(json);
    };
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    let mut modified = false;
    let mut stmt = conn.prepare_cached("SELECT data FROM agent_session_images WHERE hash = ?1")?;

    for item in &mut session.items {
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
                        zoom: None,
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
}
