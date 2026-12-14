//! Server-side recursive filesystem & git state watcher with 120ms/450ms debounce
//! and offline dirty coalescing (`offline_fs_dirty` -> single `GitStateChanged` on reconnect).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::protocol::rpc::{RemoteError, RemoteErrorCode};
use crate::protocol::stream::RemoteRepoWatchEvent;

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(120);
const MAX_DEBOUNCE_WAIT: Duration = Duration::from_millis(450);

#[derive(Debug, Clone)]
pub struct WatchSubscriptionHandle {
    pub stream_id: u64,
    pub canonical_root: String,
    pub rx: async_channel::Receiver<RemoteRepoWatchEvent>,
    pub initial_dirty_event: bool,
}

struct WatchEntryInner {
    canonical_root: String,
    subscribers: Mutex<HashMap<u64, async_channel::Sender<RemoteRepoWatchEvent>>>,
    offline_dirty: AtomicBool,
    global_offline_dirty: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

struct WatchEntry {
    inner: Arc<WatchEntryInner>,
    _watcher: RecommendedWatcher,
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for WatchEntry {
    fn drop(&mut self) {
        self.inner.stopped.store(true, Ordering::Release);
    }
}

/// Manages active filesystem watchers on the daemon across proxy disconnects.
pub struct RemoteWatchHub {
    remote_home: String,
    global_offline_dirty: Arc<AtomicBool>,
    entries: Mutex<HashMap<String, WatchEntry>>,
    stream_to_root: Mutex<HashMap<u64, String>>,
}

impl std::fmt::Debug for RemoteWatchHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteWatchHub")
            .field("remote_home", &self.remote_home)
            .finish_non_exhaustive()
    }
}

impl RemoteWatchHub {
    #[must_use]
    pub fn new(remote_home: String, global_offline_dirty: Arc<AtomicBool>) -> Self {
        Self {
            remote_home,
            global_offline_dirty,
            entries: Mutex::new(HashMap::new()),
            stream_to_root: Mutex::new(HashMap::new()),
        }
    }

    pub fn global_offline_dirty_flag(&self) -> bool {
        self.global_offline_dirty.load(Ordering::Acquire)
    }

    fn resolve_root(&self, raw: &str) -> Result<PathBuf, RemoteError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                "watch root must not be empty",
            ));
        }
        let path = if trimmed == "~" {
            PathBuf::from(&self.remote_home)
        } else if let Some(rest) = trimmed.strip_prefix("~/") {
            PathBuf::from(&self.remote_home).join(rest)
        } else {
            PathBuf::from(trimmed)
        };
        if !path.exists() {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                format!("watch root does not exist: {}", path.display()),
            ));
        }
        Ok(path)
    }

    pub fn subscribe(
        &self,
        stream_id: u64,
        raw_root: &str,
    ) -> Result<WatchSubscriptionHandle, RemoteError> {
        let repo_root = self.resolve_root(raw_root)?;
        let canonical_root_path = repo_root
            .canonicalize()
            .unwrap_or_else(|_| repo_root.clone());
        let canonical_key = canonical_root_path.to_string_lossy().into_owned();

        let (tx, rx) = async_channel::unbounded();
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| RemoteError::new(RemoteErrorCode::Internal, "watch hub lock poisoned"))?;

        let initial_dirty_event = if let Some(existing) = entries.get(&canonical_key) {
            if let Ok(mut subs) = existing.inner.subscribers.lock() {
                subs.insert(stream_id, tx);
            }
            let entry_dirty = existing.inner.offline_dirty.swap(false, Ordering::AcqRel);
            let global_dirty = self.global_offline_dirty.swap(false, Ordering::AcqRel);
            entry_dirty || global_dirty
        } else {
            let mut initial_subs = HashMap::new();
            initial_subs.insert(stream_id, tx);
            let inner = Arc::new(WatchEntryInner {
                canonical_root: canonical_key.clone(),
                subscribers: Mutex::new(initial_subs),
                offline_dirty: AtomicBool::new(false),
                global_offline_dirty: Arc::clone(&self.global_offline_dirty),
                stopped: AtomicBool::new(false).into(),
            });

            let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<Event>>();
            let mut watcher = notify::recommended_watcher(move |res| {
                let _ = raw_tx.send(res);
            })
            .map_err(|e| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed starting notify watcher: {e}"),
                )
            })?;

            watcher
                .watch(&repo_root, RecursiveMode::Recursive)
                .map_err(|e| {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("failed watching {}: {e}", repo_root.display()),
                    )
                })?;

            let inner_for_thread = Arc::clone(&inner);
            let canon_clone = canonical_root_path.clone();
            let repo_clone = repo_root.clone();
            let thread = std::thread::Builder::new()
                .name("aera-remote-watcher".into())
                .spawn(move || {
                    run_debounce_loop(&canon_clone, &repo_clone, &raw_rx, &inner_for_thread);
                })
                .map_err(|e| {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("failed spawning watcher thread: {e}"),
                    )
                })?;

            entries.insert(
                canonical_key.clone(),
                WatchEntry {
                    inner,
                    _watcher: watcher,
                    _thread: Some(thread),
                },
            );
            false
        };
        drop(entries);

        if let Ok(mut map) = self.stream_to_root.lock() {
            map.insert(stream_id, canonical_key.clone());
        }

        Ok(WatchSubscriptionHandle {
            stream_id,
            canonical_root: canonical_key,
            rx,
            initial_dirty_event,
        })
    }

    /// Detaches a proxy subscriber on disconnect while keeping the OS watcher alive
    /// so edits made while offline coalesce into `offline_fs_dirty`.
    pub fn detach_subscriber(&self, stream_id: u64) {
        let Some(root_key) = self
            .stream_to_root
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&stream_id))
        else {
            return;
        };
        if let Ok(entries) = self.entries.lock()
            && let Some(entry) = entries.get(&root_key)
            && let Ok(mut subs) = entry.inner.subscribers.lock()
        {
            subs.remove(&stream_id);
        }
    }

    /// Explicitly stops a watch stream (`WatchStop`), shutting down the underlying OS watcher
    /// when no active subscribers remain.
    pub fn stop_stream(&self, stream_id: u64) {
        let Some(root_key) = self
            .stream_to_root
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&stream_id))
        else {
            return;
        };
        if let Ok(mut entries) = self.entries.lock() {
            let should_remove = if let Some(entry) = entries.get(&root_key)
                && let Ok(mut subs) = entry.inner.subscribers.lock()
            {
                subs.remove(&stream_id);
                subs.is_empty()
            } else {
                false
            };
            if should_remove {
                entries.remove(&root_key);
            }
        }
    }
}

fn next_debounce_timeout(
    first_pending_at: Option<Instant>,
    last_event_at: Option<Instant>,
) -> Duration {
    match (first_pending_at, last_event_at) {
        (Some(first), Some(last)) => {
            let until_quiet = DEBOUNCE_WINDOW.saturating_sub(last.elapsed());
            let until_max = MAX_DEBOUNCE_WAIT.saturating_sub(first.elapsed());
            until_quiet.min(until_max)
        }
        _ => Duration::from_secs(1),
    }
}

fn should_flush_pending(first_pending_at: Option<Instant>, last_event_at: Option<Instant>) -> bool {
    match (first_pending_at, last_event_at) {
        (Some(first), Some(last)) => {
            last.elapsed() >= DEBOUNCE_WINDOW || first.elapsed() >= MAX_DEBOUNCE_WAIT
        }
        _ => false,
    }
}

fn run_debounce_loop(
    canonical_root: &Path,
    repo_root: &Path,
    raw_rx: &mpsc::Receiver<notify::Result<Event>>,
    inner: &WatchEntryInner,
) {
    let mut pending_git_reload = false;
    let mut pending_files: HashSet<String> = HashSet::new();
    let mut first_pending_at: Option<Instant> = None;
    let mut last_event_at: Option<Instant> = None;

    while !inner.stopped.load(Ordering::Acquire) {
        let timeout = next_debounce_timeout(first_pending_at, last_event_at);

        match raw_rx.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                if !matches!(event.kind, notify::EventKind::Access(_)) {
                    let mut had_meaningful = false;
                    for path in &event.paths {
                        if should_ignore_path(path) {
                            continue;
                        }
                        if is_git_state_path(path) {
                            pending_git_reload = true;
                            had_meaningful = true;
                        } else if let Some(rel) =
                            relative_repo_path(path, canonical_root, repo_root)
                        {
                            pending_files.insert(rel);
                            had_meaningful = true;
                        }
                    }
                    if had_meaningful {
                        let now = Instant::now();
                        if first_pending_at.is_none() {
                            first_pending_at = Some(now);
                        }
                        last_event_at = Some(now);
                    }
                }
            }
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if should_flush_pending(first_pending_at, last_event_at) {
            flush_pending(&mut pending_git_reload, &mut pending_files, inner);
            first_pending_at = None;
            last_event_at = None;
        }
    }
}

fn flush_pending(
    pending_git_reload: &mut bool,
    pending_files: &mut HashSet<String>,
    inner: &WatchEntryInner,
) {
    let event = if *pending_git_reload {
        *pending_git_reload = false;
        pending_files.clear();
        RemoteRepoWatchEvent::GitStateChanged
    } else if !pending_files.is_empty() {
        let mut paths: Vec<String> = pending_files.drain().collect();
        paths.sort();
        RemoteRepoWatchEvent::FilesChanged { paths }
    } else {
        return;
    };

    let mut delivered = false;
    if let Ok(mut subs) = inner.subscribers.lock() {
        subs.retain(|_, tx| {
            if tx.try_send(event.clone()).is_ok() {
                delivered = true;
                true
            } else {
                false
            }
        });
    }

    if !delivered {
        // Client is offline or all watch streams disconnected: coalesce into offline_fs_dirty
        // so the next reconnect emits a single GitStateChanged event.
        inner.offline_dirty.store(true, Ordering::Release);
        inner.global_offline_dirty.store(true, Ordering::Release);
        let _ = &inner.canonical_root;
    }
}

fn should_ignore_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.contains("/target/")
        || s.contains("/node_modules/")
        || s.contains("/.git/objects/")
        || s.contains("/.git/logs/")
        || s.ends_with(".DS_Store")
        || s.ends_with(".swp")
        || s.ends_with(".swo")
        || s.ends_with('~')
        || s.contains(".aera-tmp-")
}

fn is_git_state_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.ends_with("/.git/HEAD")
        || s.ends_with("/.git/index")
        || s.ends_with("/.git/packed-refs")
        || s.ends_with("/.git/commondir")
        || s.contains("/.git/refs/")
}

fn relative_repo_path(path: &Path, canonical_root: &Path, repo_root: &Path) -> Option<String> {
    let rel_path = path
        .strip_prefix(canonical_root)
        .or_else(|_| path.strip_prefix(repo_root))
        .map(Path::to_path_buf)
        .ok()
        .or_else(|| {
            path.canonicalize()
                .ok()
                .and_then(|c| c.strip_prefix(canonical_root).ok().map(Path::to_path_buf))
        })?;

    let rel_str = rel_path.to_string_lossy().replace('\\', "/");
    if rel_str.is_empty() || rel_str.starts_with(".git/") || rel_str == ".git" {
        None
    } else {
        Some(rel_str)
    }
}
