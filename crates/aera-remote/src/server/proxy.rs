//! `aera-remote proxy`: bridges `stdin`/`stdout`/`stderr` to the 3 Unix sockets of `aera-remote run`.
//!
//! When `--reconnect` is set and the daemon is not running, exits immediately with code `90`
//! (`EXIT_CODE_SERVER_NOT_RUNNING`).
//! When `--replace-daemon` is set, stops any outdated daemon recorded in `daemon.pid` and
//! cold-starts a fresh `aera-remote run` from the current binary. Both steps run under
//! `startup.lock`.

use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

use crate::protocol::EXIT_CODE_SERVER_NOT_RUNNING;
use crate::server::daemon::{daemon_lock_path, socket_paths};

/// A `startup.lock` older than this is considered abandoned and may be broken. Must exceed
/// the worst case of a `--replace-daemon` run: stopping the old daemon (TERM 1.5s + KILL
/// 0.5s) plus waiting for the new one to bind its sockets (5s).
const STARTUP_LOCK_STALE_AFTER: Duration = Duration::from_secs(8);

#[derive(Clone, Copy)]
enum StartMode {
    /// Start a daemon only if none is accepting connections.
    IfMissing,
    /// Stop whatever daemon is running and start a fresh one from the current binary,
    /// unless a concurrent replacer already did so after `requested_at`.
    Replace { requested_at: SystemTime },
}

struct StartupLockGuard(PathBuf);

impl Drop for StartupLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn execute_proxy(
    identifier: &str,
    socket_dir: &Path,
    reconnect: bool,
    replace_daemon: bool,
) -> anyhow::Result<i32> {
    let requested_at = SystemTime::now();
    let (stdin_sock_path, stdout_sock_path, stderr_sock_path, _pid_path) = socket_paths(socket_dir);

    let streams = if replace_daemon {
        // Stop + start both run under `startup.lock`, so concurrent proxies can never
        // kill each other's freshly started daemons.
        ensure_daemon_started(identifier, socket_dir, StartMode::Replace { requested_at }).await?;
        try_connect_three(&stdin_sock_path, &stdout_sock_path, &stderr_sock_path)
            .await
            .context("daemon replaced but failed connecting to its Unix sockets")?
    } else {
        match try_connect_three(&stdin_sock_path, &stdout_sock_path, &stderr_sock_path).await {
            Ok(streams) => streams,
            Err(_) if reconnect => {
                return Ok(EXIT_CODE_SERVER_NOT_RUNNING);
            }
            Err(_) => {
                ensure_daemon_started(identifier, socket_dir, StartMode::IfMissing).await?;
                try_connect_three(&stdin_sock_path, &stdout_sock_path, &stderr_sock_path)
                    .await
                    .context("daemon started but failed connecting to its Unix sockets")?
            }
        }
    };

    let (mut stdin_sock, mut stdout_sock, mut stderr_sock) = streams;

    let mut stdin_task = tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n) = stdin.read(&mut buf).await {
            if n == 0 {
                let _ = stdin_sock.shutdown().await;
                break;
            }
            if stdin_sock.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });

    let mut stdout_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n) = stdout_sock.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if stdout.write_all(&buf[..n]).await.is_err() {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    });

    let stderr_task = tokio::spawn(async move {
        let mut stderr = tokio::io::stderr();
        let mut buf = vec![0u8; 16 * 1024];
        while let Ok(n) = stderr_sock.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if stderr.write_all(&buf[..n]).await.is_err() {
                break;
            }
            let _ = stderr.flush().await;
        }
    });

    tokio::select! {
        _ = &mut stdout_task => {}
        _ = &mut stdin_task => {
            // Wait briefly for any trailing response/flush before tearing down.
            let _ = tokio::time::timeout(Duration::from_millis(200), &mut stdout_task).await;
        }
    }

    stdin_task.abort();
    stdout_task.abort();
    stderr_task.abort();
    Ok(0)
}

enum DaemonProbe<'a> {
    Lock(&'a File),
    LegacyPid(u32),
}

impl DaemonProbe<'_> {
    fn is_alive(&self) -> bool {
        match *self {
            Self::Lock(file) => is_lock_held(file),
            Self::LegacyPid(pid) => is_legacy_pid_alive(pid),
        }
    }
}

async fn stop_existing_daemon(socket_dir: &Path) {
    let (stdin_sock, stdout_sock, stderr_sock, pid_path) = socket_paths(socket_dir);
    let lock_path = daemon_lock_path(socket_dir);

    if let Ok(lock_file) = OpenOptions::new().read(true).write(true).open(&lock_path) {
        stop_daemon_via_lock(&lock_file, &pid_path).await;
    } else if let Some(pid) = read_daemon_pid(&pid_path) {
        let probe = DaemonProbe::LegacyPid(pid);
        if probe.is_alive() {
            terminate_daemon(pid, &probe).await;
        }
    }

    for path in [&stdin_sock, &stdout_sock, &stderr_sock, &pid_path] {
        let _ = std::fs::remove_file(path);
    }
}

async fn stop_daemon_via_lock(lock_file: &File, pid_path: &Path) {
    if !is_lock_held(lock_file) {
        return;
    }

    let pid = if let Some(pid) = read_daemon_pid(pid_path) {
        pid
    } else {
        // Lock is held without a readable PID file (daemon is either starting up or shutting
        // down). Wait briefly for it to finish exiting or publish daemon.pid.
        let wait_deadline = Instant::now() + Duration::from_millis(500);
        loop {
            if !is_lock_held(lock_file) {
                return;
            }
            if let Some(pid) = read_daemon_pid(pid_path) {
                break pid;
            }
            if Instant::now() >= wait_deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    terminate_daemon(pid, &DaemonProbe::Lock(lock_file)).await;
}

async fn terminate_daemon(pid: u32, probe: &DaemonProbe<'_>) {
    send_signal(pid, DaemonSignal::Term);

    let term_deadline = Instant::now() + Duration::from_millis(1500);
    while probe.is_alive() && Instant::now() < term_deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    if probe.is_alive() {
        send_signal(pid, DaemonSignal::Kill);

        let kill_deadline = Instant::now() + Duration::from_millis(500);
        while probe.is_alive() && Instant::now() < kill_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[derive(Clone, Copy)]
enum DaemonSignal {
    Term,
    Kill,
}

fn read_daemon_pid(pid_path: &Path) -> Option<u32> {
    std::fs::read_to_string(pid_path)
        .ok()
        .and_then(|body| body.lines().next()?.trim().parse::<u32>().ok())
        .filter(|&pid| pid > 1 && pid != std::process::id())
}

/// Probes the daemon's advisory lock. Note that a free lock is briefly *acquired* here;
/// this is only safe because callers run under `startup.lock`, so no proxy can be
/// starting a daemon (whose own `try_lock` would then fail) at the same moment.
fn is_lock_held(file: &File) -> bool {
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
    }
}

#[cfg(unix)]
fn to_rustix_pid(pid: u32) -> Option<rustix::process::Pid> {
    i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
}

#[cfg(unix)]
fn send_signal(pid: u32, signal: DaemonSignal) {
    let Some(pid) = to_rustix_pid(pid) else {
        return;
    };
    let sig = match signal {
        DaemonSignal::Term => rustix::process::Signal::TERM,
        DaemonSignal::Kill => rustix::process::Signal::KILL,
    };
    let _ = rustix::process::kill_process(pid, sig);
}

#[cfg(not(unix))]
fn send_signal(_pid: u32, _signal: DaemonSignal) {}

fn is_legacy_pid_alive(pid: u32) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(alive) = is_linux_proc_pid_alive(pid) {
        return alive;
    }

    #[cfg(unix)]
    {
        let Some(pid) = to_rustix_pid(pid) else {
            return false;
        };
        matches!(
            rustix::process::test_kill_process(pid),
            Ok(()) | Err(rustix::io::Errno::PERM)
        )
    }

    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn format_u32(mut n: u32, buf: &mut [u8; 10]) -> &str {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[i..]).unwrap_or("")
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn is_linux_proc_pid_alive(pid: u32) -> Option<bool> {
    use std::io::Read as _;

    let mut path_buf = [0u8; 32];
    let path = format_proc_stat_path(pid, &mut path_buf);
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(false),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return Some(true),
        Err(_) => return None,
    };

    let mut stat_buf = [0u8; 512];
    let Ok(n) = file.read(&mut stat_buf) else {
        return None;
    };
    parse_proc_stat_is_alive(&stat_buf[..n])
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn format_proc_stat_path(pid: u32, buf: &mut [u8; 32]) -> &str {
    const PREFIX: &[u8] = b"/proc/";
    const SUFFIX: &[u8] = b"/stat";
    let mut num = [0u8; 10];
    let digits = format_u32(pid, &mut num).as_bytes();
    let len = PREFIX.len() + digits.len() + SUFFIX.len();
    buf[..PREFIX.len()].copy_from_slice(PREFIX);
    buf[PREFIX.len()..PREFIX.len() + digits.len()].copy_from_slice(digits);
    buf[PREFIX.len() + digits.len()..len].copy_from_slice(SUFFIX);
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_proc_stat_is_alive(stat: &[u8]) -> Option<bool> {
    let close_paren = stat.iter().rposition(|&b| b == b')')?;
    let state = stat[close_paren + 1..]
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())?;
    Some(!matches!(state, b'Z' | b'X' | b'x'))
}

async fn try_connect_three(
    stdin_path: &Path,
    stdout_path: &Path,
    stderr_path: &Path,
) -> anyhow::Result<(UnixStream, UnixStream, UnixStream)> {
    let conn_id = generate_conn_id();
    let id_bytes = conn_id.to_le_bytes();

    let (mut s_in, mut s_out, mut s_err) = tokio::try_join!(
        UnixStream::connect(stdin_path),
        UnixStream::connect(stdout_path),
        UnixStream::connect(stderr_path),
    )?;

    s_in.write_all(&id_bytes).await?;
    s_out.write_all(&id_bytes).await?;
    s_err.write_all(&id_bytes).await?;

    Ok((s_in, s_out, s_err))
}

async fn daemon_sockets_accepting(
    stdin_sock: &Path,
    stdout_sock: &Path,
    stderr_sock: &Path,
) -> bool {
    UnixStream::connect(stdin_sock).await.is_ok()
        && UnixStream::connect(stdout_sock).await.is_ok()
        && UnixStream::connect(stderr_sock).await.is_ok()
}

/// `true` when `daemon.pid` was published at or after `since`, i.e. the daemon was spawned
/// after this proxy started and therefore runs the binary currently on disk. Coarse mtime
/// granularity can only produce false negatives (an extra restart), never false positives.
fn daemon_started_since(pid_path: &Path, since: SystemTime) -> bool {
    std::fs::metadata(pid_path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|mtime| mtime >= since)
}

async fn ensure_daemon_started(
    identifier: &str,
    socket_dir: &Path,
    mode: StartMode,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(socket_dir)
        .with_context(|| format!("failed creating socket dir {}", socket_dir.display()))?;

    let (stdin_sock, stdout_sock, stderr_sock, pid_path) = socket_paths(socket_dir);
    let lock_path = socket_dir.join("startup.lock");
    let lock_deadline = Instant::now() + STARTUP_LOCK_STALE_AFTER;

    let _lock_guard = loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_) => break Some(StartupLockGuard(lock_path.clone())),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another proxy is starting the daemon; check if sockets came up. A replacer
                // must not take this shortcut: the sockets may still belong to the outdated
                // daemon it is about to stop.
                if matches!(mode, StartMode::IfMissing)
                    && daemon_sockets_accepting(&stdin_sock, &stdout_sock, &stderr_sock).await
                {
                    return Ok(());
                }
                if Instant::now() >= lock_deadline {
                    // Break stale lock and take over startup.
                    let _ = std::fs::remove_file(&lock_path);
                    continue;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            Err(err) => return Err(err).context("failed acquiring daemon startup lock"),
        }
    };

    match mode {
        StartMode::IfMissing => {
            if daemon_sockets_accepting(&stdin_sock, &stdout_sock, &stderr_sock).await {
                return Ok(());
            }
        }
        StartMode::Replace { requested_at } => {
            if daemon_started_since(&pid_path, requested_at)
                && daemon_sockets_accepting(&stdin_sock, &stdout_sock, &stderr_sock).await
            {
                // A concurrent replacer already restarted the daemon from the new binary.
                return Ok(());
            }
            stop_existing_daemon(socket_dir).await;
        }
    }

    for p in [&stdin_sock, &stdout_sock, &stderr_sock] {
        let _ = std::fs::remove_file(p);
    }

    let exe = std::env::current_exe().context("failed locating current aera-remote binary")?;
    let log_path = socket_dir.join("daemon.log");
    let log_file = File::create(&log_path)
        .with_context(|| format!("failed creating daemon log {}", log_path.display()))?;

    let mut cmd = Command::new(exe);
    cmd.arg("run")
        .arg("--identifier")
        .arg(identifier)
        .arg("--socket-dir")
        .arg(socket_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file))
        .process_group(0);

    let mut child = cmd.spawn().context("failed spawning daemon process")?;

    let wait_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            anyhow::bail!("daemon process exited prematurely with status {status}");
        }
        if stdin_sock.exists()
            && stdout_sock.exists()
            && stderr_sock.exists()
            && UnixStream::connect(&stdin_sock).await.is_ok()
        {
            return Ok(());
        }
        if Instant::now() >= wait_deadline {
            anyhow::bail!(
                "timed out waiting for daemon sockets in {}",
                socket_dir.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn generate_conn_id() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = u64::from(std::process::id());
    (nanos as u64) ^ pid.rotate_left(32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_u32_stack_matches_display() {
        let mut buf = [0u8; 10];
        for n in [0, 1, 42, 99_999, u32::MAX] {
            assert_eq!(format_u32(n, &mut buf), n.to_string());
        }
    }

    #[test]
    fn format_proc_stat_path_formats_expected_path() {
        let mut buf = [0u8; 32];
        assert_eq!(format_proc_stat_path(12345, &mut buf), "/proc/12345/stat");
        assert_eq!(
            format_proc_stat_path(u32::MAX, &mut buf),
            format!("/proc/{}/stat", u32::MAX)
        );
    }

    #[test]
    fn parse_proc_stat_handles_parens_and_zombie_states() {
        assert_eq!(
            parse_proc_stat_is_alive(b"123 (aera (remote) ) S 1 123"),
            Some(true)
        );
        assert_eq!(
            parse_proc_stat_is_alive(b"123 (aera-remote) R 1 123"),
            Some(true)
        );
        assert_eq!(
            parse_proc_stat_is_alive(b"123 (aera (remote) ) Z 1 123"),
            Some(false)
        );
        assert_eq!(
            parse_proc_stat_is_alive(b"123 (aera-remote) X 1 123"),
            Some(false)
        );
        assert_eq!(
            parse_proc_stat_is_alive(b"123 (aera-remote) x 1 123"),
            Some(false)
        );
        assert_eq!(parse_proc_stat_is_alive(b"malformed"), None);
    }

    #[test]
    fn is_lock_held_tracks_exclusive_advisory_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = daemon_lock_path(dir.path());
        let holder = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open holder");
        let probe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("open probe");

        assert!(!is_lock_held(&probe));
        holder.try_lock().expect("acquire exclusive lock");
        assert!(is_lock_held(&probe));
        drop(holder);
        assert!(!is_lock_held(&probe));
    }

    #[cfg(unix)]
    #[test]
    fn legacy_pid_liveness_reports_current_process_and_rejects_invalid_pids() {
        assert!(is_legacy_pid_alive(std::process::id()));
        assert!(!is_legacy_pid_alive(0));
        assert!(!is_legacy_pid_alive(u32::MAX));
    }
}
