//! `aera-remote proxy`: bridges `stdin`/`stdout`/`stderr` to the 3 Unix sockets of `aera-remote run`.
//!
//! When `--reconnect` is set and the daemon is not running, exits immediately with code `90`
//! (`EXIT_CODE_SERVER_NOT_RUNNING`).

use std::fs::{File, OpenOptions};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

use crate::protocol::EXIT_CODE_SERVER_NOT_RUNNING;
use crate::server::daemon::socket_paths;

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
) -> anyhow::Result<i32> {
    let (stdin_sock_path, stdout_sock_path, stderr_sock_path, _pid_path) = socket_paths(socket_dir);

    let streams =
        match try_connect_three(&stdin_sock_path, &stdout_sock_path, &stderr_sock_path).await {
            Ok(streams) => streams,
            Err(_) if reconnect => {
                return Ok(EXIT_CODE_SERVER_NOT_RUNNING);
            }
            Err(_) => {
                ensure_daemon_started(identifier, socket_dir).await?;
                try_connect_three(&stdin_sock_path, &stdout_sock_path, &stderr_sock_path)
                    .await
                    .context("daemon started but failed connecting to its Unix sockets")?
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

async fn ensure_daemon_started(identifier: &str, socket_dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(socket_dir)
        .with_context(|| format!("failed creating socket dir {}", socket_dir.display()))?;

    let lock_path = socket_dir.join("startup.lock");
    let lock_deadline = Instant::now() + Duration::from_secs(6);

    let _lock_guard = loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_) => break Some(StartupLockGuard(lock_path.clone())),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another proxy is starting the daemon; check if sockets came up.
                let (s_in, s_out, s_err, _) = socket_paths(socket_dir);
                if UnixStream::connect(&s_in).await.is_ok()
                    && UnixStream::connect(&s_out).await.is_ok()
                    && UnixStream::connect(&s_err).await.is_ok()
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

    let (stdin_sock, stdout_sock, stderr_sock, _) = socket_paths(socket_dir);
    if UnixStream::connect(&stdin_sock).await.is_ok()
        && UnixStream::connect(&stdout_sock).await.is_ok()
        && UnixStream::connect(&stderr_sock).await.is_ok()
    {
        return Ok(());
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
