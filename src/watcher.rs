//! Filesystem watcher for live git status and `MultiBuffer` synchronization.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoWatchEvent {
    /// `.git/HEAD`, `.git/index`, `.git/refs/` etc. changed — reload full git status & diff.
    GitStateChanged,
    /// Specific workspace files changed — refresh only these paths.
    FilesChanged(Vec<String>),
}

/// Keeps the underlying `notify` watcher and debounce thread alive while held.
pub struct RepoWatcher {
    _watcher: RecommendedWatcher,
    _handle: std::thread::JoinHandle<()>,
}

impl std::fmt::Debug for RepoWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoWatcher").finish_non_exhaustive()
    }
}

impl RepoWatcher {
    pub fn start(repo_root: PathBuf) -> Option<(Self, async_channel::Receiver<RepoWatchEvent>)> {
        let canonical_root = repo_root.canonicalize().unwrap_or_else(|_| repo_root.clone());
        let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<Event>>();
        let (out_tx, out_rx) = async_channel::unbounded::<RepoWatchEvent>();

        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = raw_tx.send(res);
        })
        .ok()?;

        watcher
            .watch(&repo_root, RecursiveMode::Recursive)
            .ok()?;

        let handle = std::thread::Builder::new()
            .name("aera-repo-watcher".into())
            .spawn(move || {
                run_debounce_loop(&canonical_root, &repo_root, &raw_rx, &out_tx);
            })
            .ok()?;

        Some((
            Self {
                _watcher: watcher,
                _handle: handle,
            },
            out_rx,
        ))
    }
}

fn run_debounce_loop(
    canonical_root: &Path,
    repo_root: &Path,
    raw_rx: &mpsc::Receiver<notify::Result<Event>>,
    out_tx: &async_channel::Sender<RepoWatchEvent>,
) {
    let mut pending_git_reload = false;
    let mut pending_files: HashSet<String> = HashSet::new();
    let mut last_event_at: Option<Instant> = None;

    loop {
        let timeout = if last_event_at.is_some() {
            DEBOUNCE_WINDOW
        } else {
            Duration::from_secs(60)
        };

        match raw_rx.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                if matches!(event.kind, notify::EventKind::Access(_)) {
                    continue;
                }
                let mut had_meaningful = false;
                for path in &event.paths {
                    if should_ignore_path(path) {
                        continue;
                    }
                    if is_git_state_path(path) {
                        pending_git_reload = true;
                        had_meaningful = true;
                    } else if let Some(rel) = relative_repo_path(path, canonical_root, repo_root) {
                        pending_files.insert(rel);
                        had_meaningful = true;
                    }
                }
                if had_meaningful {
                    last_event_at = Some(Instant::now());
                }
            }
            Ok(Err(_)) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(t) = last_event_at
                    && t.elapsed() >= DEBOUNCE_WINDOW
                {
                    flush_pending(&mut pending_git_reload, &mut pending_files, out_tx);
                    last_event_at = None;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn flush_pending(
    pending_git_reload: &mut bool,
    pending_files: &mut HashSet<String>,
    out_tx: &async_channel::Sender<RepoWatchEvent>,
) {
    if *pending_git_reload {
        *pending_git_reload = false;
        pending_files.clear();
        let _ = out_tx.try_send(RepoWatchEvent::GitStateChanged);
    } else if !pending_files.is_empty() {
        let mut paths: Vec<String> = pending_files.drain().collect();
        paths.sort();
        let _ = out_tx.try_send(RepoWatchEvent::FilesChanged(paths));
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
        || s.ends_with('~')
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

    let rel_str = rel_path.to_string_lossy().to_string();
    if rel_str.is_empty() || rel_str.starts_with(".git/") || rel_str == ".git" {
        None
    } else {
        Some(rel_str)
    }
}
