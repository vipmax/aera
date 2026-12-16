//! Filesystem watcher for live git status, `MultiBuffer`, and Markdown preview synchronization.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use aera_remote::fs_filter::{IgnoreMatcher, WatchPathKind, classify_watch_path};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(120);
const MAX_DEBOUNCE_WAIT: Duration = Duration::from_millis(450);
const FILE_WATCH_DEBOUNCE: Duration = Duration::from_millis(80);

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
        let canonical_root = repo_root
            .canonicalize()
            .unwrap_or_else(|_| repo_root.clone());
        let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<Event>>();
        let (out_tx, out_rx) = async_channel::unbounded::<RepoWatchEvent>();

        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = raw_tx.send(res);
        })
        .ok()?;

        watcher.watch(&repo_root, RecursiveMode::Recursive).ok()?;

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

/// Watches a single target file (via its parent directory, non-recursively) so
/// previews stay live even when files live outside `repo_root` or are replaced atomically.
pub struct SingleFileWatcher {
    _watcher: RecommendedWatcher,
    _handle: std::thread::JoinHandle<()>,
}

impl std::fmt::Debug for SingleFileWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingleFileWatcher").finish_non_exhaustive()
    }
}

impl SingleFileWatcher {
    pub fn start(target_path: &Path) -> Option<(Self, async_channel::Receiver<()>)> {
        let parent = target_path.parent()?.to_path_buf();
        let file_name = target_path.file_name()?.to_os_string();
        let canonical_parent = parent.canonicalize().unwrap_or_else(|_| parent.clone());
        let canonical_target = canonical_parent.join(&file_name);
        let direct_target = parent.join(&file_name);

        let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<Event>>();
        let (out_tx, out_rx) = async_channel::unbounded::<()>();

        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = raw_tx.send(res);
        })
        .ok()?;

        watcher.watch(&parent, RecursiveMode::NonRecursive).ok()?;

        let handle = std::thread::Builder::new()
            .name("aera-file-watcher".into())
            .spawn(move || {
                run_single_file_loop(
                    &direct_target,
                    &canonical_target,
                    &parent,
                    &canonical_parent,
                    &raw_rx,
                    &out_tx,
                );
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

fn next_debounce_timeout(
    first_pending_at: Option<Instant>,
    last_event_at: Option<Instant>,
    debounce_window: Duration,
    max_wait: Duration,
) -> Duration {
    match (first_pending_at, last_event_at) {
        (Some(first), Some(last)) => {
            let until_quiet = debounce_window.saturating_sub(last.elapsed());
            let until_max = max_wait.saturating_sub(first.elapsed());
            until_quiet.min(until_max)
        }
        _ => Duration::from_secs(60),
    }
}

fn should_flush_pending(
    first_pending_at: Option<Instant>,
    last_event_at: Option<Instant>,
    debounce_window: Duration,
    max_wait: Duration,
) -> bool {
    match (first_pending_at, last_event_at) {
        (Some(first), Some(last)) => {
            last.elapsed() >= debounce_window || first.elapsed() >= max_wait
        }
        _ => false,
    }
}

fn run_single_file_loop(
    direct_target: &Path,
    canonical_target: &Path,
    parent: &Path,
    canonical_parent: &Path,
    raw_rx: &mpsc::Receiver<notify::Result<Event>>,
    out_tx: &async_channel::Sender<()>,
) {
    let mut first_pending_at: Option<Instant> = None;
    let mut last_event_at: Option<Instant> = None;

    loop {
        let timeout = next_debounce_timeout(
            first_pending_at,
            last_event_at,
            FILE_WATCH_DEBOUNCE,
            MAX_DEBOUNCE_WAIT,
        );

        match raw_rx.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                if !matches!(event.kind, notify::EventKind::Access(_))
                    && event.paths.iter().any(|p| {
                        p == direct_target
                            || p == canonical_target
                            || p == parent
                            || p == canonical_parent
                            || p.canonicalize().is_ok_and(|c| c == canonical_target)
                    })
                {
                    let now = Instant::now();
                    if first_pending_at.is_none() {
                        first_pending_at = Some(now);
                    }
                    last_event_at = Some(now);
                }
            }
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if should_flush_pending(
            first_pending_at,
            last_event_at,
            FILE_WATCH_DEBOUNCE,
            MAX_DEBOUNCE_WAIT,
        ) {
            first_pending_at = None;
            last_event_at = None;
            let _ = out_tx.try_send(());
        }
    }
}

fn run_debounce_loop(
    canonical_root: &Path,
    repo_root: &Path,
    raw_rx: &mpsc::Receiver<notify::Result<Event>>,
    out_tx: &async_channel::Sender<RepoWatchEvent>,
) {
    let mut ignore = IgnoreMatcher::for_root(canonical_root);
    let mut pending_git_reload = false;
    let mut pending_files: HashSet<String> = HashSet::new();
    let mut first_pending_at: Option<Instant> = None;
    let mut last_event_at: Option<Instant> = None;

    loop {
        let timeout = next_debounce_timeout(
            first_pending_at,
            last_event_at,
            DEBOUNCE_WINDOW,
            MAX_DEBOUNCE_WAIT,
        );

        match raw_rx.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                if !matches!(event.kind, notify::EventKind::Access(_)) {
                    let mut had_meaningful = false;
                    for path in &event.paths {
                        match classify_watch_path(path, canonical_root, repo_root, &mut ignore) {
                            WatchPathKind::Ignored => {}
                            WatchPathKind::GitState => {
                                ignore.reload();
                                pending_git_reload = true;
                                had_meaningful = true;
                            }
                            WatchPathKind::WorkspaceFile(rel) => {
                                if path.file_name().is_some_and(|n| n == ".gitignore") {
                                    ignore.reload();
                                }
                                pending_files.insert(rel);
                                had_meaningful = true;
                            }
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

        if should_flush_pending(
            first_pending_at,
            last_event_at,
            DEBOUNCE_WINDOW,
            MAX_DEBOUNCE_WAIT,
        ) {
            flush_pending(&mut pending_git_reload, &mut pending_files, out_tx);
            first_pending_at = None;
            last_event_at = None;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn debounce_loop_flushes_despite_continuous_ignored_events() {
        let dir = PathBuf::from("/tmp/aera-debounce-test");
        let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<Event>>();
        let (out_tx, out_rx) = async_channel::unbounded::<RepoWatchEvent>();

        let dir_for_thread = dir.clone();
        let handle = std::thread::spawn(move || {
            run_debounce_loop(&dir_for_thread, &dir_for_thread, &raw_rx, &out_tx);
        });

        raw_tx
            .send(Ok(Event::new(notify::EventKind::Modify(
                notify::event::ModifyKind::Data(notify::event::DataChange::Any),
            ))
            .add_path(dir.join("README.md"))))
            .expect("send md event");

        let stop_spam = std::sync::Arc::new(AtomicBool::new(false));
        let stop_clone = stop_spam.clone();
        let spam_tx = raw_tx.clone();
        let spam_dir = dir.clone();
        let spammer = std::thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                let _ = spam_tx.send(Ok(Event::new(notify::EventKind::Modify(
                    notify::event::ModifyKind::Data(notify::event::DataChange::Any),
                ))
                .add_path(spam_dir.join("target/debug/noise"))));
                std::thread::sleep(Duration::from_millis(25));
            }
        });

        let ev = out_rx
            .recv_blocking_timeout(Duration::from_secs(2))
            .expect("ignored spam must not starve debounce flush");
        assert_eq!(ev, RepoWatchEvent::FilesChanged(vec!["README.md".into()]));

        stop_spam.store(true, Ordering::Relaxed);
        let _ = spammer.join();
        drop(raw_tx);
        let _ = handle.join();
    }

    #[test]
    fn repo_and_single_file_watchers_detect_direct_and_atomic_edits() {
        let dir = std::env::temp_dir().join(format!(
            "aera-watcher-real-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let md = dir.join("NOTES.md");
        std::fs::write(&md, "# Initial\n").expect("write initial");

        let (_repo_w, repo_rx) = RepoWatcher::start(dir.clone()).expect("repo watcher");
        let (_file_w, file_rx) = SingleFileWatcher::start(&md).expect("file watcher");

        // Give FSEvents a brief moment to register.
        std::thread::sleep(Duration::from_millis(150));
        while repo_rx.try_recv().is_ok() {}
        while file_rx.try_recv().is_ok() {}

        // 1. Direct write.
        std::fs::write(&md, "# Direct Edit\n").expect("direct write");
        let ev1 = repo_rx
            .recv_blocking_timeout(Duration::from_secs(3))
            .expect("repo watcher should emit after direct write");
        assert_eq!(ev1, RepoWatchEvent::FilesChanged(vec!["NOTES.md".into()]));
        file_rx
            .recv_blocking_timeout(Duration::from_secs(3))
            .expect("single file watcher should emit after direct write");

        while repo_rx.try_recv().is_ok() {}
        while file_rx.try_recv().is_ok() {}

        // 2. Atomic write + rename.
        let tmp = dir.join(".NOTES.md.tmp");
        std::fs::write(&tmp, "# Atomic Edit\n").expect("write tmp");
        std::fs::rename(&tmp, &md).expect("rename over md");

        let mut saw_notes = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(RepoWatchEvent::FilesChanged(paths)) =
                repo_rx.recv_blocking_timeout(Duration::from_millis(400))
                && paths.iter().any(|p| p == "NOTES.md")
            {
                saw_notes = true;
                break;
            }
        }
        assert!(
            saw_notes,
            "repo watcher should detect atomic rename to NOTES.md"
        );
        file_rx
            .recv_blocking_timeout(Duration::from_secs(3))
            .expect("single file watcher should detect atomic rename");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignored_watch_dirs_apply_only_to_relative_subdirectories() {
        let root = PathBuf::from("/workspace/target");
        let mut ignore = IgnoreMatcher::for_root(&root);
        assert_eq!(
            classify_watch_path(&root.join("src/main.rs"), &root, &root, &mut ignore),
            WatchPathKind::WorkspaceFile("src/main.rs".into()),
            "project root named 'target' must not ignore its own source files"
        );
        assert_eq!(
            classify_watch_path(&root.join("src/target"), &root, &root, &mut ignore),
            WatchPathKind::WorkspaceFile("src/target".into()),
            "leaf file named 'target' must not be treated as an ignored directory"
        );
        assert_eq!(
            classify_watch_path(&root.join("target/debug/app"), &root, &root, &mut ignore),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".DS_Store"), &root, &root, &mut ignore),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join("foo.swp"), &root, &root, &mut ignore),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".git/index.lock"), &root, &root, &mut ignore),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".git/logs/HEAD"), &root, &root, &mut ignore),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".git/index"), &root, &root, &mut ignore),
            WatchPathKind::GitState
        );
    }

    trait RecvTimeoutExt<T> {
        fn recv_blocking_timeout(&self, timeout: Duration) -> Option<T>;
    }

    impl<T> RecvTimeoutExt<T> for async_channel::Receiver<T> {
        fn recv_blocking_timeout(&self, timeout: Duration) -> Option<T> {
            let deadline = Instant::now() + timeout;
            loop {
                if let Ok(v) = self.try_recv() {
                    return Some(v);
                }
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
