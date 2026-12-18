//! Persistent server-side PTY supervisor for `aera-remote`.
//!
//! Manages long-lived `portable-pty` login shells inside the headless daemon so remote
//! terminals survive project switches, SSH drops, laptop sleep, and Aera restarts.
//! Each PTY retains a bounded ring buffer of raw output bytes indexed by monotonic `seq`
//! numbers so clients can seamlessly replay missed output via `PtyAttach(after_seq)`.

use std::collections::{HashMap, VecDeque};
use std::io::{Read as _, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::protocol::rpc::{RemoteError, RemoteErrorCode, RemotePtySummary};

/// Maximum raw output bytes retained per PTY for attach/reconnect replay (2 MiB).
pub const MAX_PTY_RING_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of exited PTYs retained in memory for post-mortem inspection.
const MAX_RETAINED_EXITED_PTYS: usize = 32;

/// Bounded per-subscriber live channel capacity.
pub const PTY_SUBSCRIBER_CHANNEL_CAPACITY: usize = 512;

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[derive(Debug, Clone)]
pub struct StartPtyParams {
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub shell: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone)]
pub enum PtyStreamEvent {
    Output { seq: u64, data: Bytes },
    Exited { seq: u64, exit_code: Option<i32> },
}

#[derive(Debug)]
pub struct PtyAttachOutcome {
    pub pty_id: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub last_seq: u64,
    pub truncated: bool,
    pub replay_chunks: Vec<(u64, Bytes)>,
    pub live_rx: async_channel::Receiver<PtyStreamEvent>,
}

struct PtyRingState {
    ring: VecDeque<(u64, Bytes)>,
    ring_bytes: usize,
    earliest_seq: u64,
    last_seq: u64,
    cols: u16,
    rows: u16,
    running: bool,
    exit_code: Option<i32>,
    subscribers: HashMap<u64, async_channel::Sender<PtyStreamEvent>>,
}

impl PtyRingState {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            ring: VecDeque::new(),
            ring_bytes: 0,
            earliest_seq: 1,
            last_seq: 0,
            cols,
            rows,
            running: true,
            exit_code: None,
            subscribers: HashMap::new(),
        }
    }

    fn push_output(&mut self, data: &Bytes) -> u64 {
        self.last_seq = self.last_seq.saturating_add(1);
        let seq = self.last_seq;
        let len = data.len();

        // If a single chunk exceeds the entire ring cap, retain only its tail.
        let stored = if len > MAX_PTY_RING_BYTES {
            data.slice(len - MAX_PTY_RING_BYTES..)
        } else {
            data.clone()
        };

        self.ring_bytes = self.ring_bytes.saturating_add(stored.len());
        self.ring.push_back((seq, stored));

        while self.ring_bytes > MAX_PTY_RING_BYTES && self.ring.len() > 1 {
            if let Some((_, evicted)) = self.ring.pop_front() {
                self.ring_bytes = self.ring_bytes.saturating_sub(evicted.len());
            }
        }
        if let Some((front_seq, _)) = self.ring.front() {
            self.earliest_seq = *front_seq;
        }

        let mut dead_subs = Vec::new();
        for (&sub_id, tx) in &self.subscribers {
            match tx.try_send(PtyStreamEvent::Output {
                seq,
                data: data.clone(),
            }) {
                Err(async_channel::TrySendError::Closed(_)) => dead_subs.push(sub_id),
                Ok(()) | Err(async_channel::TrySendError::Full(_)) => {
                    // Slow consumer: drop live delivery; it can resync via `PtyAttach(after_seq)`.
                }
            }
        }
        for sub_id in dead_subs {
            self.subscribers.remove(&sub_id);
        }
        seq
    }

    fn mark_exited(&mut self, exit_code: Option<i32>) -> u64 {
        if !self.running {
            return self.last_seq;
        }
        self.running = false;
        self.exit_code = exit_code;
        self.last_seq = self.last_seq.saturating_add(1);
        let seq = self.last_seq;

        let mut dead_subs = Vec::new();
        for (&sub_id, tx) in &self.subscribers {
            if tx
                .try_send(PtyStreamEvent::Exited { seq, exit_code })
                .is_err()
            {
                dead_subs.push(sub_id);
            }
        }
        for sub_id in dead_subs {
            self.subscribers.remove(&sub_id);
        }
        seq
    }

    fn snapshot_for_attach(&self, after_seq: u64) -> (Vec<(u64, Bytes)>, bool) {
        let truncated = if after_seq == 0 {
            self.earliest_seq > 1 && self.last_seq > 0
        } else {
            self.earliest_seq > after_seq.saturating_add(1)
        };
        let chunks = self
            .ring
            .iter()
            .filter(|(seq, _)| *seq > after_seq)
            .map(|(seq, bytes)| (*seq, bytes.clone()))
            .collect();
        (chunks, truncated)
    }
}

struct ManagedPty {
    pty_id: String,
    cwd: String,
    canonical_cwd: PathBuf,
    shell: Option<String>,
    title: Option<String>,
    created_at: i64,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    state: Mutex<PtyRingState>,
}

impl std::fmt::Debug for ManagedPty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedPty")
            .field("pty_id", &self.pty_id)
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

impl ManagedPty {
    fn summary(&self) -> RemotePtySummary {
        let (cols, rows, running, exit_code, last_seq) =
            self.state.lock().map_or((100, 30, false, None, 0), |s| {
                (s.cols, s.rows, s.running, s.exit_code, s.last_seq)
            });
        RemotePtySummary {
            pty_id: self.pty_id.clone(),
            cwd: self.cwd.clone(),
            shell: self.shell.clone(),
            title: self.title.clone(),
            cols,
            rows,
            running,
            exit_code,
            last_seq,
            created_at: self.created_at,
        }
    }

    fn write_input(&self, data: &[u8]) -> Result<(), RemoteError> {
        let running = self.state.lock().is_ok_and(|s| s.running);
        if !running {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("PTY '{}' has already exited", self.pty_id),
            ));
        }
        let mut writer = self.writer.lock().map_err(|_| {
            RemoteError::new(RemoteErrorCode::Internal, "PTY writer mutex poisoned")
        })?;
        writer.write_all(data).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed writing to PTY '{}': {err}", self.pty_id),
            )
        })?;
        writer.flush().map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed flushing PTY '{}': {err}", self.pty_id),
            )
        })
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), RemoteError> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let should_resize = if let Ok(mut state) = self.state.lock() {
            if !state.running {
                return Ok(());
            }
            let changed = state.cols != cols || state.rows != rows;
            state.cols = cols;
            state.rows = rows;
            changed
        } else {
            false
        };
        if should_resize && let Ok(master) = self.master.lock() {
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|err| {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("failed resizing PTY '{}': {err}", self.pty_id),
                    )
                })?;
        }
        Ok(())
    }

    fn detach(&self, stream_id: u64) {
        if let Ok(mut state) = self.state.lock() {
            state.subscribers.remove(&stream_id);
        }
    }

    fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
        if let Ok(mut state) = self.state.lock() {
            state.mark_exited(None);
            state.subscribers.clear();
        }
    }
}

/// Supervises all persistent PTY sessions inside `aera-remote run`.
pub struct PtySupervisor {
    boot_id: u64,
    remote_home: String,
    next_id: AtomicU64,
    sessions: Mutex<HashMap<String, Arc<ManagedPty>>>,
}

impl std::fmt::Debug for PtySupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.sessions.lock().map_or(0, |s| s.len());
        f.debug_struct("PtySupervisor")
            .field("boot_id", &self.boot_id)
            .field("session_count", &count)
            .finish_non_exhaustive()
    }
}

impl PtySupervisor {
    #[must_use]
    pub fn new(boot_id: u64, remote_home: String) -> Self {
        Self {
            boot_id,
            remote_home,
            next_id: AtomicU64::new(1),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn start_pty(
        self: &Arc<Self>,
        params: StartPtyParams,
        stream_id: u64,
    ) -> Result<PtyAttachOutcome, RemoteError> {
        let resolved_cwd = resolve_remote_cwd(&params.cwd, &self.remote_home);
        let canonical_cwd = canonicalize_or_self(&resolved_cwd);
        let display_cwd = canonical_cwd.to_string_lossy().into_owned();
        let cols = params.cols.max(1);
        let rows = params.rows.max(1);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed opening remote PTY: {err}"),
                )
            })?;

        let (shell_bin, login_args) = resolve_remote_shell(params.shell.as_deref());
        let mut cmd = CommandBuilder::new(&shell_bin);
        for arg in login_args {
            cmd.arg(arg);
        }
        if canonical_cwd.is_dir() {
            cmd.cwd(&canonical_cwd);
        } else if Path::new(&self.remote_home).is_dir() {
            cmd.cwd(&self.remote_home);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let child = pair.slave.spawn_command(cmd).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed spawning remote shell '{shell_bin}': {err}"),
            )
        })?;
        let mut reader = pair.master.try_clone_reader().map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed cloning PTY reader: {err}"),
            )
        })?;
        let writer = pair.master.take_writer().map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed taking PTY writer: {err}"),
            )
        })?;

        let seq_num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let pty_id = format!("pty-{}-{seq_num}", self.boot_id);
        let (live_tx, live_rx) = async_channel::bounded(PTY_SUBSCRIBER_CHANNEL_CAPACITY);

        let mut initial_state = PtyRingState::new(cols, rows);
        initial_state.subscribers.insert(stream_id, live_tx);

        let managed = Arc::new(ManagedPty {
            pty_id: pty_id.clone(),
            cwd: display_cwd.clone(),
            canonical_cwd,
            shell: Some(shell_bin),
            title: params.title,
            created_at: now_unix_secs(),
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            state: Mutex::new(initial_state),
        });

        if let Ok(mut map) = self.sessions.lock() {
            prune_exited_sessions(&mut map);
            map.insert(pty_id.clone(), Arc::clone(&managed));
        }

        let managed_for_reader = Arc::clone(&managed);
        let thread_name = format!("aera-rpty-{seq_num}");
        std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let chunk = Bytes::copy_from_slice(&buf[..n]);
                            if let Ok(mut state) = managed_for_reader.state.lock() {
                                state.push_output(&chunk);
                            }
                        }
                    }
                }
                let exit_code = managed_for_reader
                    .child
                    .lock()
                    .ok()
                    .and_then(|mut c| c.wait().ok())
                    .map(|status| i32::try_from(status.exit_code()).unwrap_or(1));
                if let Ok(mut state) = managed_for_reader.state.lock() {
                    state.mark_exited(exit_code);
                }
            })
            .map_err(|err| {
                managed.kill();
                if let Ok(mut map) = self.sessions.lock() {
                    map.remove(&pty_id);
                }
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed spawning PTY reader thread: {err}"),
                )
            })?;

        Ok(PtyAttachOutcome {
            pty_id,
            cwd: display_cwd,
            cols,
            rows,
            running: true,
            exit_code: None,
            last_seq: 0,
            truncated: false,
            replay_chunks: Vec::new(),
            live_rx,
        })
    }

    pub fn attach_pty(
        &self,
        pty_id: &str,
        after_seq: u64,
        cols: u16,
        rows: u16,
        stream_id: u64,
    ) -> Result<PtyAttachOutcome, RemoteError> {
        let managed = self.get(pty_id)?;
        let _ = managed.resize(cols, rows);

        let (live_tx, live_rx) = async_channel::bounded(PTY_SUBSCRIBER_CHANNEL_CAPACITY);
        let (replay_chunks, truncated, running, exit_code, last_seq, actual_cols, actual_rows) = {
            let mut state = managed.state.lock().map_err(|_| {
                RemoteError::new(RemoteErrorCode::Internal, "PTY state mutex poisoned")
            })?;
            let (chunks, truncated) = state.snapshot_for_attach(after_seq);
            let running = state.running;
            let exit_code = state.exit_code;
            let last_seq = state.last_seq;
            let actual_cols = state.cols;
            let actual_rows = state.rows;
            if running {
                state.subscribers.insert(stream_id, live_tx);
            }
            (
                chunks,
                truncated,
                running,
                exit_code,
                last_seq,
                actual_cols,
                actual_rows,
            )
        };

        Ok(PtyAttachOutcome {
            pty_id: managed.pty_id.clone(),
            cwd: managed.cwd.clone(),
            cols: actual_cols,
            rows: actual_rows,
            running,
            exit_code,
            last_seq,
            truncated,
            replay_chunks,
            live_rx,
        })
    }

    pub fn write_input(&self, pty_id: &str, data: &[u8]) -> Result<(), RemoteError> {
        let managed = self.get(pty_id)?;
        managed.write_input(data)
    }

    pub fn resize(&self, pty_id: &str, cols: u16, rows: u16) -> Result<(), RemoteError> {
        let managed = self.get(pty_id)?;
        managed.resize(cols, rows)
    }

    pub fn detach(&self, pty_id: &str, stream_id: u64) {
        if let Ok(managed) = self.get(pty_id) {
            managed.detach(stream_id);
        }
    }

    pub fn kill(&self, pty_id: &str) -> Result<(), RemoteError> {
        let removed = self
            .sessions
            .lock()
            .map_err(|_| RemoteError::new(RemoteErrorCode::Internal, "PTY map mutex poisoned"))?
            .remove(pty_id);
        let Some(managed) = removed else {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                format!("unknown PTY '{pty_id}'"),
            ));
        };
        managed.kill();
        Ok(())
    }

    #[must_use]
    pub fn list(&self, cwd_filter: Option<&str>) -> Vec<RemotePtySummary> {
        let filter_canon = cwd_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| canonicalize_or_self(&resolve_remote_cwd(raw, &self.remote_home)));

        let Ok(map) = self.sessions.lock() else {
            return Vec::new();
        };
        let mut items: Vec<RemotePtySummary> = map
            .values()
            .filter(|m| {
                filter_canon
                    .as_ref()
                    .is_none_or(|target| m.canonical_cwd == *target)
            })
            .map(|m| m.summary())
            .collect();
        items.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.pty_id.cmp(&b.pty_id))
        });
        items
    }

    pub fn shutdown_all(&self) {
        let all: Vec<Arc<ManagedPty>> = if let Ok(mut map) = self.sessions.lock() {
            map.drain().map(|(_, v)| v).collect()
        } else {
            Vec::new()
        };
        for managed in all {
            managed.kill();
        }
    }

    fn get(&self, pty_id: &str) -> Result<Arc<ManagedPty>, RemoteError> {
        self.sessions
            .lock()
            .map_err(|_| RemoteError::new(RemoteErrorCode::Internal, "PTY map mutex poisoned"))?
            .get(pty_id)
            .cloned()
            .ok_or_else(|| {
                RemoteError::new(RemoteErrorCode::NotFound, format!("unknown PTY '{pty_id}'"))
            })
    }
}

fn prune_exited_sessions(map: &mut HashMap<String, Arc<ManagedPty>>) {
    let mut exited: Vec<(i64, String)> = map
        .values()
        .filter(|m| m.state.lock().is_ok_and(|s| !s.running))
        .map(|m| (m.created_at, m.pty_id.clone()))
        .collect();
    if exited.len() < MAX_RETAINED_EXITED_PTYS {
        return;
    }
    exited.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let to_remove = exited.len().saturating_sub(MAX_RETAINED_EXITED_PTYS - 1);
    for (_, id) in exited.into_iter().take(to_remove) {
        map.remove(&id);
    }
}

fn resolve_remote_cwd(raw: &str, remote_home: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "~" {
        return PathBuf::from(remote_home);
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return PathBuf::from(remote_home).join(rest);
    }
    PathBuf::from(trimmed)
}

fn canonicalize_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn resolve_remote_shell(shell_override: Option<&str>) -> (String, &'static [&'static str]) {
    let shell = shell_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("SHELL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
                if Path::new(candidate).is_file() {
                    return candidate.to_owned();
                }
            }
            "/bin/sh".to_owned()
        });

    let base = Path::new(&shell)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let args: &'static [&'static str] = match base {
        "zsh" | "bash" | "fish" | "sh" | "dash" | "ksh" => &["-l"],
        _ => &[],
    };
    (shell, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest_and_flags_truncation() {
        let mut ring = PtyRingState::new(80, 24);
        let chunk = Bytes::from(vec![b'x'; MAX_PTY_RING_BYTES / 2 + 1024]);
        let s1 = ring.push_output(&chunk);
        let s2 = ring.push_output(&chunk);
        let s3 = ring.push_output(&chunk);
        assert_eq!(s1, 1);
        assert_eq!(s2, 2);
        assert_eq!(s3, 3);
        assert!(ring.ring_bytes <= MAX_PTY_RING_BYTES);
        assert!(ring.earliest_seq > 1);

        let (replay_all, truncated_all) = ring.snapshot_for_attach(0);
        assert!(truncated_all);
        assert_eq!(replay_all.len(), 1);

        let (replay_recent, truncated_recent) = ring.snapshot_for_attach(s2);
        assert!(!truncated_recent);
        assert_eq!(replay_recent.len(), 1);
        assert_eq!(replay_recent[0].0, s3);
    }

    #[test]
    fn resolve_remote_cwd_expands_tilde() {
        assert_eq!(
            resolve_remote_cwd("~", "/Users/max"),
            PathBuf::from("/Users/max")
        );
        assert_eq!(
            resolve_remote_cwd("~/dev/app", "/Users/max"),
            PathBuf::from("/Users/max/dev/app")
        );
        assert_eq!(
            resolve_remote_cwd("/opt/work", "/Users/max"),
            PathBuf::from("/opt/work")
        );
    }
}
