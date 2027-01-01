//! Unified local and remote project I/O abstraction.
//!
//! Dispatches directory listing, file search, reads, optimistic-lock atomic
//! writes, Git operations, turn diffs, commit history, and filesystem watchers
//! across `Local` and `Remote` (`RemoteHostClient`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use aera_agent_chat::{EditedFileItem, EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus, FileDiskState};
use aera_remote::client::{RemoteFsStat, RemoteHostClient, RemoteWatchHandle};
use aera_remote::protocol::rpc::{
    RemoteCommitFileChange, RemoteComparisonTarget, RemoteDirListing, RemoteErrorCode,
    RemoteGitCommit, RemoteGitRef, RemoteGitRefType, RemoteHostId, RemoteTurnFallbackDiff,
};
use aera_remote::protocol::stream::RemoteRepoWatchEvent;
use serde::{Deserialize, Serialize};

use crate::files::{
    FileEntry, FileSearchRequest, MAX_CLEAN_FILE_BYTES, MAX_SEARCH_MATCHES,
    MAX_SEARCH_VISITED_DIRS, SearchFilesResult, SearchMatch, contains_ignore_case,
    load_directories_batch, search_project_files,
};
use crate::git::{
    ComparisonTarget, GitBranchMetadata, GitRepoSnapshot, GitWorktree, SingleFileDiff,
    parse_diff_bytes,
};
use crate::history::{
    CommitFileChange, GitCommit, GitRef, GitRefType, GraphLayout, build_graph_layout,
    calculate_graph_rows_with_search, contains_ignore_ascii_case,
};
use crate::remote_acp::{
    encode_remote_storage_key, remote_path_display_name, spawn_detached_on_tokio, spawn_on_tokio,
};
use crate::watcher::{RepoWatchEvent, RepoWatcher};

const REMOTE_SEARCH_BATCH_SIZE: usize = 32;
const REMOTE_BINARY_PROBE_BYTES: usize = 4096;

/// Identifies whether a workspace points at a local folder or a remote SSH host path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectTarget {
    Local(PathBuf),
    Remote {
        host_id: RemoteHostId,
        remote_path: String,
    },
}

impl ProjectTarget {
    /// Stable storage key for SQLite persistence (`agent_sessions.cwd` & recent projects).
    #[must_use]
    pub fn storage_key(&self) -> String {
        match self {
            Self::Local(path) => path.to_string_lossy().to_string(),
            Self::Remote {
                host_id,
                remote_path,
            } => encode_remote_storage_key(&host_id.0, remote_path),
        }
    }

    #[must_use]
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn display_name(&self, host_name: Option<&str>) -> String {
        match self {
            Self::Local(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Open Project".to_string()),
            Self::Remote { remote_path, .. } => {
                let name = remote_path_display_name(remote_path);
                match host_name {
                    Some(host) if !host.is_empty() => format!("{name} ({host})"),
                    _ => name,
                }
            }
        }
    }
}

/// Text content and integrity metadata loaded from either a local or remote file.
#[derive(Debug, Clone)]
pub struct LoadedFile {
    pub text: String,
    pub sha256: Option<[u8; 32]>,
    pub disk_state: Option<FileDiskState>,
    pub full_path: PathBuf,
}

impl LoadedFile {
    /// Converts this loaded file into a clean full-file [`Buffer`] + [`Excerpt`] pair.
    pub fn into_buffer_excerpt(self, rel_path: &str) -> (Buffer, Excerpt) {
        let path_arc: Arc<str> = Arc::from(rel_path);
        let buffer = Buffer::from_disk_text(
            Arc::clone(&path_arc),
            self.text,
            Some(self.full_path),
            self.disk_state,
        );
        let line_count = buffer.line_count();
        let excerpt = Excerpt::new(
            buffer.id,
            path_arc,
            FileDiffStatus::Unmodified,
            0..line_count,
            None,
            true,
        );
        (buffer, excerpt)
    }
}

/// Structured error returned by [`ProjectBackend::write_file_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteFileError {
    /// Optimistic lock mismatch: the file was modified concurrently on the remote host.
    HashConflict {
        message: String,
    },
    Other {
        message: String,
    },
}

/// Keeps either a local `notify` watcher or a remote `WatchStart` stream alive.
pub enum ProjectWatcherHandle {
    Local(RepoWatcher),
    Remote {
        client: Arc<RemoteHostClient>,
        handle: RemoteWatchHandle,
    },
}

impl std::fmt::Debug for ProjectWatcherHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(watcher) => f.debug_tuple("Local").field(watcher).finish(),
            Self::Remote { handle, .. } => f.debug_tuple("Remote").field(handle).finish(),
        }
    }
}

impl Drop for ProjectWatcherHandle {
    fn drop(&mut self) {
        if let Self::Remote { client, handle } = self {
            let client = Arc::clone(client);
            let handle = handle.clone();
            let _ = spawn_detached_on_tokio(async move {
                let _ = client.watch_stop(&handle).await;
            });
        }
    }
}

/// Turn-diff & checkpoint backend executing via `RemoteGitService` over [`RemoteHostClient`].
#[derive(Clone)]
pub struct RemoteTurnDiffBackend {
    pub default_repo_root: String,
    pub client: Arc<RemoteHostClient>,
}

impl std::fmt::Debug for RemoteTurnDiffBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteTurnDiffBackend")
            .field("default_repo_root", &self.default_repo_root)
            .finish_non_exhaustive()
    }
}

impl RemoteTurnDiffBackend {
    fn resolve_dir(&self, working_dir: Option<&Path>) -> String {
        working_dir
            .map(path_to_remote_string)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_repo_root.clone())
    }
}

fn block_on_remote<F, T>(fut: F) -> anyhow::Result<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    futures::executor::block_on(spawn_on_tokio(fut))
}

impl TurnDiffBackend for RemoteTurnDiffBackend {
    fn requires_local_working_dir(&self) -> bool {
        false
    }

    fn capture_snapshot(&self, working_dir: &Path) -> Option<TurnDiffSnapshot> {
        let client = Arc::clone(&self.client);
        let root = path_to_remote_string(working_dir);
        let val = block_on_remote(async move { client.git_turn_snapshot(root).await })
            .ok()?
            .ok()?;
        if val.is_null() {
            return None;
        }
        Some(TurnDiffSnapshot::new(val))
    }

    fn compute_summary(
        &self,
        working_dir: &Path,
        snapshot: &TurnDiffSnapshot,
    ) -> Option<EditedFilesSummary> {
        let pre_snapshot = snapshot.downcast_ref::<serde_json::Value>()?.clone();
        if pre_snapshot.is_null() {
            return None;
        }
        let client = Arc::clone(&self.client);
        let root = path_to_remote_string(working_dir);
        let remote = block_on_remote(async move { client.git_turn_diff(root, pre_snapshot).await })
            .ok()?
            .ok()??;
        let files = remote
            .files
            .into_iter()
            .map(|f| EditedFileItem {
                path: f.path,
                additions: f.additions,
                deletions: f.deletions,
            })
            .collect();
        Some(EditedFilesSummary {
            files,
            raw_diff: remote.raw_diff,
            fallback_diffs: Vec::new(),
            fallback_diffs_blob: None,
            is_reverted: false,
            checkpoint_reverted: false,
            can_revert: remote.can_revert,
            backend_state: remote.backend_state,
        })
    }

    fn revert_turn(&self, working_dir: Option<&Path>, summary: &mut EditedFilesSummary) -> bool {
        if summary.is_reverted {
            return false;
        }
        let client = Arc::clone(&self.client);
        let root = self.resolve_dir(working_dir);
        let backend_state = summary
            .backend_state
            .clone()
            .unwrap_or(serde_json::Value::Null);
        let is_reverted = summary.is_reverted;
        let files: Vec<String> = summary.files.iter().map(|f| f.path.clone()).collect();
        let fallback_diffs: Vec<RemoteTurnFallbackDiff> = summary
            .fallback_diffs
            .iter()
            .map(|d| RemoteTurnFallbackDiff {
                path: d.path.clone(),
                old_text: d.old_text.clone(),
                new_text: d.new_text.clone(),
            })
            .collect();

        let Ok(Ok(outcome)) = block_on_remote(async move {
            client
                .git_turn_revert(root, backend_state, is_reverted, files, fallback_diffs)
                .await
        }) else {
            return false;
        };
        if outcome.backend_state.is_some() {
            summary.backend_state = outcome.backend_state;
        }
        summary.is_reverted = outcome.is_reverted;
        outcome.ok
    }

    fn restore_turn(&self, working_dir: Option<&Path>, summary: &mut EditedFilesSummary) -> bool {
        if !summary.is_reverted {
            return false;
        }
        let client = Arc::clone(&self.client);
        let root = self.resolve_dir(working_dir);
        let backend_state = summary
            .backend_state
            .clone()
            .unwrap_or(serde_json::Value::Null);
        let is_reverted = summary.is_reverted;
        let raw_diff = summary.raw_diff.clone();
        let fallback_diffs: Vec<RemoteTurnFallbackDiff> = summary
            .fallback_diffs
            .iter()
            .map(|d| RemoteTurnFallbackDiff {
                path: d.path.clone(),
                old_text: d.old_text.clone(),
                new_text: d.new_text.clone(),
            })
            .collect();

        let Ok(Ok(outcome)) = block_on_remote(async move {
            client
                .git_turn_restore(root, backend_state, is_reverted, raw_diff, fallback_diffs)
                .await
        }) else {
            return false;
        };
        if outcome.backend_state.is_some() {
            summary.backend_state = outcome.backend_state;
        }
        summary.is_reverted = outcome.is_reverted;
        outcome.ok
    }

    fn load_patch(&self, working_dir: &Path, summary: &EditedFilesSummary) -> Option<String> {
        let backend_state = summary.backend_state.clone()?;
        let client = Arc::clone(&self.client);
        let root = path_to_remote_string(working_dir);
        let files: Vec<String> = summary.files.iter().map(|f| f.path.clone()).collect();
        block_on_remote(async move { client.git_turn_load_patch(root, backend_state, files).await })
            .ok()?
            .ok()?
    }

    fn snapshot_to_checkpoint(&self, snapshot: &TurnDiffSnapshot) -> Option<serde_json::Value> {
        let val = snapshot.downcast_ref::<serde_json::Value>()?;
        if val
            .get("is_git_repository")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        {
            return None;
        }
        Some(val.clone())
    }

    fn restore_checkpoint(&self, working_dir: &Path, checkpoint: &serde_json::Value) -> bool {
        let client = Arc::clone(&self.client);
        let root = path_to_remote_string(working_dir);
        let cp = checkpoint.clone();
        matches!(
            block_on_remote(async move { client.git_turn_restore_checkpoint(root, cp).await }),
            Ok(Ok(true))
        )
    }
}

#[derive(Debug, Clone)]
pub struct LocalProjectBackend {
    pub root: PathBuf,
}

#[derive(Clone)]
pub struct RemoteProjectBackend {
    pub host_id: RemoteHostId,
    pub remote_root: String,
    pub client: Arc<RemoteHostClient>,
}

impl std::fmt::Debug for RemoteProjectBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteProjectBackend")
            .field("host_id", &self.host_id)
            .field("remote_root", &self.remote_root)
            .finish_non_exhaustive()
    }
}

/// Zero-cost static dispatch backend for local and remote project I/O.
#[derive(Debug, Clone)]
pub enum ProjectBackend {
    Local(LocalProjectBackend),
    Remote(Arc<RemoteProjectBackend>),
}

impl ProjectBackend {
    #[must_use]
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    #[must_use]
    pub fn root_path_buf(&self) -> PathBuf {
        match self {
            Self::Local(local) => local.root.clone(),
            Self::Remote(remote) => PathBuf::from(&remote.remote_root),
        }
    }

    pub async fn stat(&self, path: &Path) -> Result<RemoteFsStat, String> {
        match self {
            Self::Local(_) => {
                let target = path.to_path_buf();
                let res = std::fs::metadata(&target);
                Ok(match res {
                    Ok(meta) => RemoteFsStat {
                        exists: true,
                        is_dir: meta.is_dir(),
                        size: if meta.is_dir() { 0 } else { meta.len() },
                        sha256: None,
                    },
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => RemoteFsStat {
                        exists: false,
                        is_dir: false,
                        size: 0,
                        sha256: None,
                    },
                    Err(err) => return Err(err.to_string()),
                })
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let path_str = path_to_remote_string(path);
                spawn_on_tokio(async move { client.fs_stat(path_str).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map_err(|err| err.message)
            }
        }
    }

    pub async fn read_dirs_batch(
        &self,
        dirs: Vec<PathBuf>,
        root_dir: Option<PathBuf>,
    ) -> Vec<(PathBuf, Arc<[FileEntry]>)> {
        if dirs.is_empty() {
            return Vec::new();
        }
        match self {
            Self::Local(_) => load_directories_batch(dirs, root_dir.as_deref()),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let dir_strings: Vec<String> =
                    dirs.iter().map(|p| path_to_remote_string(p)).collect();
                let Ok(Ok(listings)) =
                    spawn_on_tokio(async move { client.fs_read_dirs_batch(dir_strings).await })
                        .await
                else {
                    return Vec::new();
                };
                convert_remote_dir_listings(listings, root_dir.as_deref())
            }
        }
    }

    pub async fn search_files(&self, req: FileSearchRequest) -> SearchFilesResult {
        match self {
            Self::Local(_) => {
                search_project_files(&req.root_dir, &req.query_lower, &req.cached_dirs)
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_dir = req.root_dir;
                let query_lower = req.query_lower;
                let cached = req.cached_dirs;
                spawn_on_tokio(async move {
                    search_remote_project_files(&client, &root_dir, &query_lower, &cached).await
                })
                .await
                .unwrap_or_default()
            }
        }
    }

    pub async fn read_file_bytes(
        &self,
        full_path: &Path,
        max_bytes: u64,
    ) -> Result<Vec<u8>, String> {
        match self {
            Self::Local(_) => {
                use std::io::Read as _;
                let file =
                    std::fs::File::open(full_path).map_err(|_| "File not found".to_string())?;
                let meta = file
                    .metadata()
                    .map_err(|_| "Failed to inspect file".to_string())?;
                if !meta.is_file() {
                    return Err("Path is not a file".to_string());
                }
                if meta.len() > max_bytes {
                    return Err("File is too large".to_string());
                }
                let mut bytes =
                    Vec::with_capacity(usize::try_from(meta.len().min(max_bytes)).unwrap_or(0));
                file.take(max_bytes.saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(|_| "Failed to read file".to_string())?;
                if bytes.len() as u64 > max_bytes {
                    return Err("File is too large".to_string());
                }
                Ok(bytes)
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let path_str = path_to_remote_string(full_path);
                let res =
                    spawn_on_tokio(async move { client.fs_read_file(path_str, max_bytes).await })
                        .await
                        .map_err(|err| err.to_string())?
                        .map_err(|err| err.to_string())?;
                if res.bytes.len() as u64 > max_bytes {
                    return Err("File is too large".to_string());
                }
                Ok(res.bytes)
            }
        }
    }

    pub async fn read_file_text(&self, full_path: &Path) -> Option<LoadedFile> {
        match self {
            Self::Local(_) => load_local_file_text(full_path),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let path_str = path_to_remote_string(full_path);
                let full_path_buf = full_path.to_path_buf();
                let res = spawn_on_tokio(async move {
                    client.fs_read_file(path_str, MAX_CLEAN_FILE_BYTES).await
                })
                .await
                .ok()?
                .ok()?;
                if res.is_binary {
                    return None;
                }
                let probe_len = res.bytes.len().min(REMOTE_BINARY_PROBE_BYTES);
                if res.bytes[..probe_len].contains(&0) {
                    return None;
                }
                let text = String::from_utf8(res.bytes).ok()?;
                Some(LoadedFile {
                    text,
                    sha256: Some(res.sha256),
                    disk_state: None,
                    full_path: full_path_buf,
                })
            }
        }
    }

    pub async fn write_file_text(
        &self,
        full_path: &Path,
        content: &str,
        expected_sha256: Option<[u8; 32]>,
    ) -> Result<Option<[u8; 32]>, WriteFileError> {
        match self {
            Self::Local(_) => {
                std::fs::write(full_path, content.as_bytes()).map_err(|err| {
                    WriteFileError::Other {
                        message: err.to_string(),
                    }
                })?;
                Ok(None)
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let path_str = path_to_remote_string(full_path);
                let bytes = content.as_bytes().to_vec();
                let res = spawn_on_tokio(async move {
                    client
                        .fs_write_file(path_str, expected_sha256, &bytes)
                        .await
                })
                .await
                .map_err(|err| WriteFileError::Other {
                    message: err.to_string(),
                })?;
                match res {
                    Ok(sha) => Ok(Some(sha)),
                    Err(err) if err.code == RemoteErrorCode::HashConflict => {
                        Err(WriteFileError::HashConflict {
                            message: err.message,
                        })
                    }
                    Err(err) => Err(WriteFileError::Other {
                        message: err.message,
                    }),
                }
            }
        }
    }

    pub async fn create_file(&self, parent_dir: &Path, name: &str) -> Result<PathBuf, String> {
        match self {
            Self::Local(_) => {
                crate::file_ops::create_file(parent_dir, name).map_err(|err| err.to_string())
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let parent_str = path_to_remote_string(parent_dir);
                let name_owned = name.to_string();
                spawn_on_tokio(async move { client.fs_create_file(parent_str, name_owned).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map(PathBuf::from)
                    .map_err(|err| err.message)
            }
        }
    }

    pub async fn create_folder(&self, parent_dir: &Path, name: &str) -> Result<PathBuf, String> {
        match self {
            Self::Local(_) => {
                crate::file_ops::create_folder(parent_dir, name).map_err(|err| err.to_string())
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let parent_str = path_to_remote_string(parent_dir);
                let name_owned = name.to_string();
                spawn_on_tokio(async move { client.fs_create_dir(parent_str, name_owned).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map(PathBuf::from)
                    .map_err(|err| err.message)
            }
        }
    }

    pub async fn rename_entry(&self, path: &Path, new_name: &str) -> Result<PathBuf, String> {
        match self {
            Self::Local(_) => {
                crate::file_ops::rename_entry(path, new_name).map_err(|err| err.to_string())
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let path_str = path_to_remote_string(path);
                let new_name_owned = new_name.to_string();
                spawn_on_tokio(async move { client.fs_rename(path_str, new_name_owned).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map(PathBuf::from)
                    .map_err(|err| err.message)
            }
        }
    }

    pub async fn move_entry(&self, source: &Path, target_dir: &Path) -> Result<PathBuf, String> {
        match self {
            Self::Local(_) => {
                crate::file_ops::move_entry(source, target_dir).map_err(|err| err.to_string())
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let source_str = path_to_remote_string(source);
                let target_str = path_to_remote_string(target_dir);
                spawn_on_tokio(async move { client.fs_move(source_str, target_str).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map(PathBuf::from)
                    .map_err(|err| err.message)
            }
        }
    }

    pub async fn trash_entry(&self, path: &Path) -> Result<(), String> {
        match self {
            Self::Local(_) => crate::file_ops::move_to_trash(path).map_err(|err| err.to_string()),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let path_str = path_to_remote_string(path);
                spawn_on_tokio(async move { client.fs_trash(path_str).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map_err(|err| err.message)
            }
        }
    }

    pub async fn import_external_entries(
        &self,
        sources: Vec<PathBuf>,
        target_dir: &Path,
    ) -> Result<Vec<PathBuf>, String> {
        match self {
            Self::Local(_) => crate::file_ops::copy_external_entries(&sources, target_dir)
                .map_err(|err| err.to_string()),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let target_str = path_to_remote_string(target_dir);
                spawn_on_tokio(async move {
                    upload_external_entries_to_remote(&client, &sources, &target_str).await
                })
                .await
                .map_err(|err| err.to_string())?
            }
        }
    }

    pub async fn find_repo_root(&self, dir: &Path) -> Result<Option<PathBuf>, String> {
        match self {
            Self::Local(_) => Ok(crate::git::find_repo_root(dir)),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let dir_str = path_to_remote_string(dir);
                spawn_on_tokio(async move { client.git_find_root(dir_str).await })
                    .await
                    .map_err(|err| err.to_string())?
                    .map(|opt| opt.map(PathBuf::from))
                    .map_err(|err| err.to_string())
            }
        }
    }

    pub async fn load_repo_snapshot_for_target(
        &self,
        repo_root: &Path,
        target: &ComparisonTarget,
    ) -> GitRepoSnapshot {
        match self {
            Self::Local(_) => crate::git::load_repo_snapshot_for_target(repo_root, target),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let remote_target = match target {
                    ComparisonTarget::WorkingTree => RemoteComparisonTarget::Head,
                    ComparisonTarget::Branch(b) => RemoteComparisonTarget::Branch(b.clone()),
                };
                let raw_bytes = spawn_on_tokio(async move {
                    client.git_load_snapshot(root_str, remote_target).await
                })
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
                let (mut multi_buffer, files) =
                    parse_diff_bytes(&raw_bytes, &HashSet::new(), false);
                multi_buffer.base_directory = Some(repo_root.to_path_buf());
                GitRepoSnapshot {
                    files,
                    multi_buffer,
                }
            }
        }
    }

    pub async fn load_file_diff(
        &self,
        repo_root: &Path,
        rel_path: &str,
        collapsed: bool,
    ) -> SingleFileDiff {
        match self {
            Self::Local(_) => crate::git::load_file_diff(repo_root, rel_path, collapsed),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let rel_owned = rel_path.to_string();
                let raw_bytes =
                    spawn_on_tokio(
                        async move { client.git_load_file_diff(root_str, rel_owned).await },
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                if raw_bytes.is_empty() {
                    return SingleFileDiff {
                        file: None,
                        buffers: Vec::new(),
                        excerpts: Vec::new(),
                    };
                }
                let (mut mb, mut files) = parse_diff_bytes(&raw_bytes, &HashSet::new(), collapsed);
                let buffers = mb.take_all_buffers();
                let excerpts = mb.excerpts.take_vec();
                let file = files.drain(..).next();
                SingleFileDiff {
                    file,
                    buffers,
                    excerpts,
                }
            }
        }
    }

    pub async fn load_commit_diff_snapshot(&self, repo_root: &Path, hash: &str) -> GitRepoSnapshot {
        match self {
            Self::Local(_) => crate::git::load_commit_diff_snapshot(repo_root, hash),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let target = RemoteComparisonTarget::Commit(hash.to_string());
                let raw_bytes =
                    spawn_on_tokio(async move { client.git_load_snapshot(root_str, target).await })
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default();
                let (mut multi_buffer, files) =
                    parse_diff_bytes(&raw_bytes, &HashSet::new(), false);
                multi_buffer.base_directory = Some(repo_root.to_path_buf());
                GitRepoSnapshot {
                    files,
                    multi_buffer,
                }
            }
        }
    }

    pub async fn load_branch_metadata(&self, repo_root: &Path) -> GitBranchMetadata {
        match self {
            Self::Local(_) => crate::git::load_branch_metadata(repo_root),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let Ok(Ok((current_branch, local_branches, worktrees))) =
                    spawn_on_tokio(async move { client.git_load_branch_metadata(root_str).await })
                        .await
                else {
                    return GitBranchMetadata::default();
                };
                GitBranchMetadata {
                    current_branch,
                    local_branches,
                    worktrees: worktrees
                        .into_iter()
                        .map(|wt| GitWorktree {
                            path: PathBuf::from(&wt.path),
                            canonical_path: Some(PathBuf::from(&wt.path)),
                            branch: wt.branch.or(wt.head).unwrap_or_else(|| "HEAD".to_string()),
                            is_main: wt.is_main,
                        })
                        .collect(),
                }
            }
        }
    }

    pub async fn create_worktree(
        &self,
        repo_root: &Path,
        branch: &str,
        base: Option<&str>,
    ) -> Result<PathBuf, String> {
        match self {
            Self::Local(_) => crate::git::create_worktree(repo_root, branch, base),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let branch_owned = branch.to_string();
                let base_owned = base.map(str::to_string);
                let path_str = spawn_on_tokio(async move {
                    client
                        .git_create_worktree(root_str, branch_owned, base_owned)
                        .await
                })
                .await
                .map_err(|err| err.to_string())?
                .map_err(|err| err.message)?;
                Ok(PathBuf::from(path_str))
            }
        }
    }

    pub async fn remove_worktree(
        &self,
        repo_root: &Path,
        wt_path: &Path,
        force: bool,
    ) -> Result<(), String> {
        match self {
            Self::Local(_) => crate::git::remove_worktree(repo_root, wt_path, force),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let wt_str = path_to_remote_string(wt_path);
                spawn_on_tokio(
                    async move { client.git_remove_worktree(root_str, wt_str, force).await },
                )
                .await
                .map_err(|err| err.to_string())?
                .map_err(|err| err.message)
            }
        }
    }

    pub async fn read_commits(
        &self,
        repo_root: &Path,
        limit: usize,
        skip: usize,
    ) -> Vec<GitCommit> {
        match self {
            Self::Local(_) => crate::history::read_commits(repo_root, limit, skip),
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let Ok(Ok((commits, _has_more))) =
                    spawn_on_tokio(
                        async move { client.git_read_commits(root_str, skip, limit).await },
                    )
                    .await
                else {
                    return Vec::new();
                };
                commits.into_iter().map(convert_remote_git_commit).collect()
            }
        }
    }

    pub async fn search_graph_commits(
        &self,
        repo_root: &Path,
        commits: Arc<[GitCommit]>,
        query: &str,
    ) -> GraphLayout {
        match self {
            Self::Local(_) => calculate_graph_rows_with_search(commits, query, Some(repo_root)),
            Self::Remote(remote) => {
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    return build_graph_layout(commits, true);
                }
                let clean_query = trimmed
                    .rsplit_once("/commit/")
                    .map_or(trimmed, |(_, tail)| {
                        tail.split(['/', '?', '#'])
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(trimmed)
                    });
                let needle = clean_query.as_bytes();
                let mut filtered: Vec<GitCommit> = commits
                    .iter()
                    .filter(|commit| {
                        contains_ignore_ascii_case(&commit.summary, needle)
                            || contains_ignore_ascii_case(&commit.author_name, needle)
                            || contains_ignore_ascii_case(&commit.short_hash, needle)
                            || contains_ignore_ascii_case(&commit.hash, needle)
                    })
                    .cloned()
                    .collect();

                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let q = clean_query.to_string();

                if q.len() >= 6 {
                    let is_hex = q.chars().all(|c| c.is_ascii_hexdigit());
                    if is_hex {
                        if let Ok(Ok(Some(single))) = spawn_on_tokio({
                            let c = Arc::clone(&client);
                            let r = root_str.clone();
                            let h = q.clone();
                            async move { c.git_single_commit(r, h, true).await }
                        })
                        .await
                        {
                            let converted = convert_remote_git_commit(single);
                            if !filtered.iter().any(|c| c.hash == converted.hash) {
                                filtered.insert(0, converted);
                            }
                        }
                    } else if filtered.is_empty() {
                        if let Ok(Ok(Some(single))) = spawn_on_tokio({
                            let c = Arc::clone(&client);
                            let r = root_str.clone();
                            let h = q.clone();
                            async move { c.git_single_commit(r, h, true).await }
                        })
                        .await
                        {
                            filtered = vec![convert_remote_git_commit(single)];
                        } else if let Ok(Ok(found)) = spawn_on_tokio(async move {
                            client.git_search_commits(root_str, q, 30).await
                        })
                        .await
                        {
                            for res in found {
                                let converted = convert_remote_git_commit(res);
                                if !filtered.iter().any(|c| c.hash == converted.hash) {
                                    filtered.push(converted);
                                }
                            }
                        }
                    }
                } else if filtered.is_empty()
                    && q.len() >= 3
                    && let Ok(Ok(found)) =
                        spawn_on_tokio(
                            async move { client.git_search_commits(root_str, q, 30).await },
                        )
                        .await
                {
                    filtered = found.into_iter().map(convert_remote_git_commit).collect();
                }

                build_graph_layout(Arc::from(filtered), false)
            }
        }
    }

    pub async fn read_commit_files(&self, repo_root: &Path, hash: &str) -> Vec<CommitFileChange> {
        match self {
            Self::Local(_) => crate::history::read_commit_files(repo_root, hash),
            Self::Remote(remote) => {
                if hash.trim().is_empty() {
                    return Vec::new();
                }
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(repo_root);
                let hash_owned = hash.to_string();
                let Ok(Ok(files)) = spawn_on_tokio(async move {
                    client.git_read_commit_files(root_str, hash_owned).await
                })
                .await
                else {
                    return Vec::new();
                };
                files
                    .into_iter()
                    .map(|f: RemoteCommitFileChange| CommitFileChange {
                        path: f.path,
                        additions: f.additions,
                        deletions: f.deletions,
                        is_binary: f.is_binary,
                    })
                    .collect()
            }
        }
    }

    pub async fn start_repo_watcher(
        &self,
        watch_root: PathBuf,
    ) -> Option<(
        ProjectWatcherHandle,
        async_channel::Receiver<RepoWatchEvent>,
    )> {
        match self {
            Self::Local(_) => {
                RepoWatcher::start(watch_root).map(|(w, rx)| (ProjectWatcherHandle::Local(w), rx))
            }
            Self::Remote(remote) => {
                let client = Arc::clone(&remote.client);
                let root_str = path_to_remote_string(&watch_root);
                let (handle, remote_rx) = spawn_on_tokio({
                    let client = Arc::clone(&client);
                    async move { client.watch_start(root_str).await }
                })
                .await
                .ok()?
                .ok()?;

                let (tx, rx) = async_channel::unbounded::<RepoWatchEvent>();
                let _ = spawn_detached_on_tokio(async move {
                    while let Ok(ev) = remote_rx.recv().await {
                        let mapped = match ev {
                            RemoteRepoWatchEvent::GitStateChanged => {
                                RepoWatchEvent::GitStateChanged
                            }
                            RemoteRepoWatchEvent::FilesChanged { paths } => {
                                RepoWatchEvent::FilesChanged(paths)
                            }
                        };
                        if tx.send(mapped).await.is_err() {
                            break;
                        }
                    }
                });

                Some((ProjectWatcherHandle::Remote { client, handle }, rx))
            }
        }
    }
}

fn convert_remote_git_ref(r: RemoteGitRef) -> GitRef {
    let ref_type = match r.ref_type {
        RemoteGitRefType::Head => GitRefType::Head,
        RemoteGitRefType::LocalBranch => GitRefType::LocalBranch,
        RemoteGitRefType::Tag => GitRefType::Tag,
        RemoteGitRefType::RemoteBranch => GitRefType::RemoteBranch,
    };
    GitRef {
        name: r.name,
        short_name: r.short_name,
        ref_type,
    }
}

fn convert_remote_git_commit(c: RemoteGitCommit) -> GitCommit {
    GitCommit {
        hash: c.hash,
        short_hash: c.short_hash,
        parent_hashes: c.parent_hashes,
        author_name: c.author_name,
        author_email: c.author_email,
        timestamp: c.timestamp,
        formatted_date: c.formatted_date,
        summary: c.summary,
        body: c.body,
        refs: c.refs.into_iter().map(convert_remote_git_ref).collect(),
        files_changed: c.files_changed,
        additions: c.additions,
        deletions: c.deletions,
    }
}

/// Expands a leading `~` or `~/` using the remote host's resolved `$HOME`.
#[must_use]
pub fn expand_remote_tilde(raw: &str, remote_home: Option<&str>) -> String {
    let trimmed = raw.trim();
    let Some(home) = remote_home.map(|h| h.trim_end_matches('/')) else {
        return trimmed.to_string();
    };
    if home.is_empty() {
        return trimmed.to_string();
    }
    if trimmed == "~" {
        return home.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if rest.is_empty() {
            return home.to_string();
        }
        return format!("{home}/{rest}");
    }
    trimmed.to_string()
}

#[must_use]
pub fn path_to_remote_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.contains('\\') {
        raw.replace('\\', "/")
    } else {
        raw.into_owned()
    }
}

#[must_use]
#[allow(dead_code)]
pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => {
                    out.push(comp);
                }
            },
            other => out.push(other),
        }
    }
    out
}

/// Converts daemon-returned directory listings into local `FileTreeState` entries.
#[must_use]
pub fn convert_remote_dir_listings(
    listings: Vec<RemoteDirListing>,
    root_dir: Option<&Path>,
) -> Vec<(PathBuf, Arc<[FileEntry]>)> {
    listings
        .into_iter()
        .map(|listing| {
            let dir_path = PathBuf::from(&listing.dir);
            let base_root = root_dir.unwrap_or(&dir_path);
            let entries: Vec<FileEntry> = listing
                .entries
                .into_iter()
                .map(|entry| {
                    let full_path = PathBuf::from(&entry.path);
                    let rel = full_path
                        .strip_prefix(base_root)
                        .ok()
                        .map(path_to_remote_string)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| entry.name.clone());
                    FileEntry {
                        name: Arc::from(entry.name.as_str()),
                        relative_path: Arc::from(rel.as_str()),
                        full_path: Arc::from(full_path.as_path()),
                        is_directory: entry.is_dir,
                    }
                })
                .collect();
            (dir_path, Arc::from(entries))
        })
        .collect()
}

fn load_local_file_text(full_path: &Path) -> Option<LoadedFile> {
    let meta = std::fs::metadata(full_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CLEAN_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(full_path).ok()?;
    let probe_len = bytes.len().min(REMOTE_BINARY_PROBE_BYTES);
    if bytes[..probe_len].contains(&0) {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let disk_state = FileDiskState::query(full_path);
    Some(LoadedFile {
        text,
        sha256: None,
        disk_state,
        full_path: full_path.to_path_buf(),
    })
}

/// Batched BFS search across remote directories via `FsReadDirsBatch`, keeping SSH RPC
/// roundtrips proportional to tree depth rather than directory count.
async fn search_remote_project_files(
    client: &RemoteHostClient,
    root_dir: &Path,
    query_lower: &str,
    cached: &HashMap<PathBuf, Arc<[FileEntry]>>,
) -> SearchFilesResult {
    let mut matches = Vec::new();
    let mut newly_loaded_dirs = Vec::new();
    let mut local_cache: HashMap<PathBuf, Arc<[FileEntry]>> = HashMap::new();
    let mut queue = VecDeque::new();
    let mut queued_or_visited = HashSet::new();
    let root_buf = root_dir.to_path_buf();
    queued_or_visited.insert(root_buf.clone());
    queue.push_back(root_buf);

    let mut visited_dirs = 0usize;
    while !queue.is_empty()
        && visited_dirs < MAX_SEARCH_VISITED_DIRS
        && matches.len() < MAX_SEARCH_MATCHES
    {
        let mut level_dirs = Vec::new();
        let mut uncached_paths = Vec::new();
        while let Some(dir) = queue.pop_front() {
            if visited_dirs >= MAX_SEARCH_VISITED_DIRS {
                break;
            }
            visited_dirs += 1;
            if !cached.contains_key(&dir) && !local_cache.contains_key(&dir) {
                uncached_paths.push(path_to_remote_string(&dir));
            }
            level_dirs.push(dir);
            if level_dirs.len() >= REMOTE_SEARCH_BATCH_SIZE {
                break;
            }
        }

        if !uncached_paths.is_empty()
            && let Ok(listings) = client.fs_read_dirs_batch(uncached_paths).await
        {
            for (dir_path, children) in convert_remote_dir_listings(listings, Some(root_dir)) {
                local_cache.insert(dir_path.clone(), Arc::clone(&children));
                newly_loaded_dirs.push((dir_path, children));
            }
        }

        for dir in level_dirs {
            let Some(children) = cached.get(&dir).or_else(|| local_cache.get(&dir)) else {
                continue;
            };
            for (child_index, child) in children.iter().enumerate() {
                if contains_ignore_case(&child.name, query_lower)
                    || contains_ignore_case(&child.relative_path, query_lower)
                {
                    matches.push(SearchMatch {
                        dir: dir.clone(),
                        child_index,
                        entry: child.clone(),
                    });
                    if matches.len() >= MAX_SEARCH_MATCHES {
                        return SearchFilesResult {
                            matches,
                            newly_loaded_dirs,
                        };
                    }
                }
                if child.is_directory {
                    let sub = child.full_path.to_path_buf();
                    if queued_or_visited.insert(sub.clone()) {
                        queue.push_back(sub);
                    }
                }
            }
        }
    }

    SearchFilesResult {
        matches,
        newly_loaded_dirs,
    }
}

const MAX_REMOTE_UPLOAD_FILE_BYTES: u64 = 32 * 1024 * 1024;

fn join_remote_posix(dir: &str, name: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    let mut out = String::with_capacity(trimmed.len() + 1 + name.len());
    out.push_str(trimmed);
    out.push('/');
    out.push_str(name);
    out
}

fn split_copy_stem_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(dot_idx) if dot_idx > 0 => (&name[..dot_idx], &name[dot_idx..]),
        _ => (name, ""),
    }
}

async fn unique_remote_name(
    client: &RemoteHostClient,
    target_dir: &str,
    name: &str,
    is_dir: bool,
) -> Result<String, String> {
    use std::fmt::Write as _;

    let trimmed = target_dir.trim_end_matches('/');
    let (stem, ext) = split_copy_stem_ext(name, is_dir);
    let mut path_buf = String::with_capacity(trimmed.len() + 1 + name.len() + 12);
    path_buf.push_str(trimmed);
    path_buf.push('/');
    let dir_prefix_len = path_buf.len();

    path_buf.push_str(name);
    let stat = client
        .fs_stat_metadata(&path_buf)
        .await
        .map_err(|e| e.message)?;
    if !stat.exists {
        return Ok(name.to_string());
    }

    path_buf.truncate(dir_prefix_len);
    path_buf.push_str(stem);
    path_buf.push_str(" copy");
    let copy_prefix_len = path_buf.len();
    path_buf.push_str(ext);
    if !client
        .fs_stat_metadata(&path_buf)
        .await
        .map_err(|e| e.message)?
        .exists
    {
        return Ok(path_buf[dir_prefix_len..].to_string());
    }

    for n in 2usize..1_000 {
        path_buf.truncate(copy_prefix_len);
        let _ = write!(path_buf, " {n}{ext}");
        if !client
            .fs_stat_metadata(&path_buf)
            .await
            .map_err(|e| e.message)?
            .exists
        {
            return Ok(path_buf[dir_prefix_len..].to_string());
        }
    }
    Err(format!("Could not find unique remote name for “{name}”"))
}

enum LocalEntryKind {
    Dir,
    File(u64),
    Other,
}

struct ScannedLocalChild {
    path: PathBuf,
    name: String,
    kind: LocalEntryKind,
}

fn inspect_local_entry(path: &Path) -> Result<LocalEntryKind, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        Ok(LocalEntryKind::Other)
    } else if meta.is_dir() {
        Ok(LocalEntryKind::Dir)
    } else if meta.is_file() {
        Ok(LocalEntryKind::File(meta.len()))
    } else {
        Ok(LocalEntryKind::Other)
    }
}

fn list_local_dir_entries(local_dir: &Path) -> Result<Vec<ScannedLocalChild>, String> {
    let entries = std::fs::read_dir(local_dir).map_err(|e| e.to_string())?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => std::fs::symlink_metadata(entry.path())
                .map_err(|e| e.to_string())?
                .file_type(),
        };
        if file_type.is_symlink() {
            continue;
        }
        let kind = if file_type.is_dir() {
            LocalEntryKind::Dir
        } else if file_type.is_file() {
            let len = entry.metadata().map_err(|e| e.to_string())?.len();
            LocalEntryKind::File(len)
        } else {
            continue;
        };
        let name = entry
            .file_name()
            .into_string()
            .unwrap_or_else(|os| os.to_string_lossy().into_owned());
        children.push(ScannedLocalChild {
            path: entry.path(),
            name,
            kind,
        });
    }
    Ok(children)
}

async fn upload_external_entries_to_remote(
    client: &RemoteHostClient,
    sources: &[PathBuf],
    target_dir: &str,
) -> Result<Vec<PathBuf>, String> {
    let mut created = Vec::with_capacity(sources.len());
    for source in sources {
        let Some(raw_name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let source_for_meta = source.clone();
        let entry_kind = tokio::task::spawn_blocking(move || inspect_local_entry(&source_for_meta))
            .await
            .map_err(|e| e.to_string())??;
        let is_dir = matches!(entry_kind, LocalEntryKind::Dir);
        let top_dest = match entry_kind {
            LocalEntryKind::Dir => {
                let dest_name = unique_remote_name(client, target_dir, &raw_name, is_dir).await?;
                let created_dir = client
                    .fs_create_dir(target_dir, &dest_name)
                    .await
                    .map_err(|e| e.message)?;
                let mut queue: VecDeque<(PathBuf, String)> = VecDeque::new();
                queue.push_back((source.clone(), created_dir.clone()));
                while let Some((local_dir, remote_dir)) = queue.pop_front() {
                    let children =
                        tokio::task::spawn_blocking(move || list_local_dir_entries(&local_dir))
                            .await
                            .map_err(|e| e.to_string())??;
                    for child in children {
                        match child.kind {
                            LocalEntryKind::Dir => {
                                let next_remote = client
                                    .fs_create_dir(&remote_dir, &child.name)
                                    .await
                                    .map_err(|e| e.message)?;
                                queue.push_back((child.path, next_remote));
                            }
                            LocalEntryKind::File(file_len) => {
                                if file_len > MAX_REMOTE_UPLOAD_FILE_BYTES {
                                    return Err(format!(
                                        "“{}” exceeds 32 MiB remote upload limit",
                                        child.name
                                    ));
                                }
                                let remote_file = join_remote_posix(&remote_dir, &child.name);
                                let _ = client
                                    .fs_write_local_file(&remote_file, None, &child.path, file_len)
                                    .await
                                    .map_err(|e| e.message)?;
                            }
                            LocalEntryKind::Other => {}
                        }
                    }
                }
                created_dir
            }
            LocalEntryKind::File(file_len) => {
                if file_len > MAX_REMOTE_UPLOAD_FILE_BYTES {
                    return Err(format!("“{raw_name}” exceeds 32 MiB remote upload limit"));
                }
                let dest_name = unique_remote_name(client, target_dir, &raw_name, false).await?;
                let remote_file = join_remote_posix(target_dir, &dest_name);
                let _ = client
                    .fs_write_local_file(&remote_file, None, source, file_len)
                    .await
                    .map_err(|e| e.message)?;
                remote_file
            }
            LocalEntryKind::Other => continue,
        };
        created.push(PathBuf::from(top_dest));
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aera_remote::protocol::rpc::RemoteDirEntry;

    #[test]
    fn project_target_storage_key_and_display_name() {
        let local = ProjectTarget::Local(PathBuf::from("/Users/max/dev/aera"));
        assert_eq!(local.storage_key(), "/Users/max/dev/aera");
        assert_eq!(local.display_name(None), "aera");

        let remote = ProjectTarget::Remote {
            host_id: RemoteHostId("prod-gpu".to_string()),
            remote_path: "~/work/app".to_string(),
        };
        assert_eq!(remote.storage_key(), "remote://prod-gpu~/work/app");
        assert_eq!(remote.display_name(Some("prod-gpu")), "app (prod-gpu)");
    }

    #[test]
    fn expand_remote_tilde_resolves_home_prefix() {
        assert_eq!(
            expand_remote_tilde("~/dev/aera", Some("/home/max/")),
            "/home/max/dev/aera"
        );
        assert_eq!(expand_remote_tilde("~", Some("/home/max")), "/home/max");
        assert_eq!(
            expand_remote_tilde("/srv/repo", Some("/home/max")),
            "/srv/repo"
        );
        assert_eq!(expand_remote_tilde("~/dev/aera", None), "~/dev/aera");
    }

    #[test]
    fn convert_remote_dir_listings_computes_relative_paths() {
        let converted = convert_remote_dir_listings(
            vec![RemoteDirListing {
                dir: "/srv/app/src".to_string(),
                entries: vec![RemoteDirEntry {
                    name: "main.rs".to_string(),
                    path: "/srv/app/src/main.rs".to_string(),
                    is_dir: false,
                    size: 42,
                }],
            }],
            Some(Path::new("/srv/app")),
        );
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].0, PathBuf::from("/srv/app/src"));
        assert_eq!(converted[0].1[0].name.as_ref(), "main.rs");
        assert_eq!(converted[0].1[0].relative_path.as_ref(), "src/main.rs");
    }
}
