//! Persistent OpenSSH `ControlMaster` connection manager and `ProxyTransportFactory`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use futures::future::BoxFuture;
use tempfile::TempDir;
#[cfg(not(windows))]
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::client::RemoteHostConfig;
#[cfg(not(windows))]
use crate::client::connection::spawn_stderr_drain_task;
use crate::client::connection::{ProxySpawnMode, ProxyTransportFactory, ProxyTransportProcess};

#[cfg(not(windows))]
const SSH_CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const SSH_CONNECT_TIMEOUT_SECS: &str = "10";

/// Maintains a multiplexed `ssh -o ControlMaster=yes` master socket for zero-handshake RPC/terminal calls.
#[derive(Debug)]
pub struct SshControlMaster {
    config: RemoteHostConfig,
    control_socket: PathBuf,
    _temp_dir: TempDir,
    master_child: Option<Child>,
    stderr_drain_task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for SshControlMaster {
    fn drop(&mut self) {
        if let Some(task) = self.stderr_drain_task.take() {
            task.abort();
        }
        if let Some(ref mut child) = self.master_child {
            let _ = child.start_kill();
        }
    }
}

impl SshControlMaster {
    pub async fn connect(config: RemoteHostConfig) -> anyhow::Result<Self> {
        // Use `/tmp` when available so `control_socket` stays well below macOS's 104-byte `sun_path` cap.
        let temp_dir = if Path::new("/tmp").is_dir() {
            tempfile::Builder::new()
                .prefix("aera-ssh-")
                .tempdir_in("/tmp")
                .or_else(|_| tempfile::tempdir())?
        } else {
            tempfile::Builder::new().prefix("aera-ssh-").tempdir()?
        };
        let control_socket = temp_dir.path().join("ctrl.sock");

        let mut master = Self {
            config,
            control_socket,
            _temp_dir: temp_dir,
            master_child: None,
            stderr_drain_task: None,
        };
        master.spawn_master().await?;
        Ok(master)
    }

    #[must_use]
    pub fn config(&self) -> &RemoteHostConfig {
        &self.config
    }

    #[must_use]
    pub fn control_socket(&self) -> &Path {
        &self.control_socket
    }

    async fn spawn_master(&mut self) -> anyhow::Result<()> {
        #[cfg(windows)]
        {
            // Windows OpenSSH does not support ControlMaster/ControlPath Unix sockets.
            // Verify connectivity with a single non-interactive probe and run subsequent
            // SSH commands directly without socket multiplexing.
            let mut cmd = Command::new("ssh");
            crate::client::hide_console_window_tokio(&mut cmd);
            append_base_ssh_args(&mut cmd, &self.config, &self.control_socket, false);
            cmd.arg("-T")
                .arg(&self.config.ssh_target)
                .arg("true")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let child = cmd.spawn().with_context(|| {
                format!("failed spawning ssh probe for {}", self.config.ssh_target)
            })?;
            let output = tokio::time::timeout(Duration::from_secs(12), child.wait_with_output())
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "timed out connecting over SSH to {}",
                        self.config.ssh_target
                    )
                })?
                .with_context(|| {
                    format!("failed waiting for ssh probe to {}", self.config.ssh_target)
                })?;
            if !output.status.success() {
                let stderr_text = String::from_utf8_lossy(&output.stderr);
                anyhow::bail!(
                    "ssh connection failed ({}): {}",
                    output.status,
                    stderr_text.trim()
                );
            }
            Ok(())
        }

        #[cfg(not(windows))]
        {
            if self.control_socket.exists() {
                let _ = std::fs::remove_file(&self.control_socket);
            }

            let mut cmd = Command::new("ssh");
            append_base_ssh_args(&mut cmd, &self.config, &self.control_socket, true);
            cmd.arg("-N")
                .arg(&self.config.ssh_target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = cmd.spawn().with_context(|| {
                format!("failed spawning ssh master for {}", self.config.ssh_target)
            })?;

            // Wait briefly for `ctrl.sock` to come online (or surface immediate auth/connection errors).
            let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
            loop {
                if self.control_socket.exists() {
                    break;
                }
                if let Ok(Some(status)) = child.try_wait() {
                    let stderr_text = read_child_stderr(child.stderr.take()).await;
                    anyhow::bail!(
                        "ssh master exited immediately ({status}): {}",
                        stderr_text.trim()
                    );
                }
                if tokio::time::Instant::now() >= deadline {
                    let _ = child.kill().await;
                    anyhow::bail!(
                        "timed out waiting for SSH ControlMaster socket for {}",
                        self.config.ssh_target
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            if let Some(prev) = self.stderr_drain_task.take() {
                prev.abort();
            }
            self.stderr_drain_task = child.stderr.take().map(spawn_stderr_drain_task);
            self.master_child = Some(child);
            Ok(())
        }
    }

    /// Checks master socket liveness (`ssh -O check` within 2s); kills & respawns if stale.
    #[cfg_attr(windows, allow(clippy::unused_async, clippy::unused_async_trait_impl))]
    pub async fn ensure_alive(&mut self) -> anyhow::Result<()> {
        #[cfg(windows)]
        {
            Ok(())
        }
        #[cfg(not(windows))]
        {
            if self.check_once().await {
                return Ok(());
            }
            self.kill_master().await;
            self.spawn_master().await
        }
    }

    #[cfg(not(windows))]
    async fn check_once(&self) -> bool {
        if !self.control_socket.exists() {
            return false;
        }
        let mut cmd = Command::new("ssh");
        cmd.arg("-O")
            .arg("check")
            .arg("-o")
            .arg(format!("ControlPath={}", self.control_socket.display()));
        if let Some(port) = self.config.port {
            cmd.arg("-p").arg(port.to_string());
        }
        cmd.arg(&self.config.ssh_target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        matches!(
            tokio::time::timeout(SSH_CHECK_TIMEOUT, cmd.status()).await,
            Ok(Ok(status)) if status.success()
        )
    }

    #[cfg(not(windows))]
    async fn kill_master(&mut self) {
        let mut exit_cmd = Command::new("ssh");
        exit_cmd
            .arg("-O")
            .arg("exit")
            .arg("-o")
            .arg(format!("ControlPath={}", self.control_socket.display()))
            .arg(&self.config.ssh_target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(1), exit_cmd.status()).await;

        if let Some(task) = self.stderr_drain_task.take() {
            task.abort();
        }
        if let Some(mut child) = self.master_child.take() {
            let _ = child.kill().await;
        }
        if self.control_socket.exists() {
            let _ = std::fs::remove_file(&self.control_socket);
        }
    }

    /// Builds an `ssh` command multiplexed over the `ControlMaster` socket (`~5ms` startup).
    #[must_use]
    pub fn command(&self, remote_cmd: &str, allocate_tty: bool) -> Command {
        let mut cmd = Command::new("ssh");
        crate::client::hide_console_window_tokio(&mut cmd);
        append_base_ssh_args(&mut cmd, &self.config, &self.control_socket, false);
        if allocate_tty {
            cmd.arg("-tt");
        } else {
            cmd.arg("-T");
        }
        cmd.arg(&self.config.ssh_target).arg(remote_cmd);
        cmd
    }

    /// Builds raw `ssh` CLI args for `aera-terminal` interactive PTYs in `remote_cwd`.
    #[must_use]
    pub fn build_terminal_ssh_args(&self, remote_cwd: &str) -> Vec<String> {
        let control_socket = if cfg!(windows) {
            None
        } else {
            Some(self.control_socket.as_path())
        };
        build_terminal_ssh_args_for(&self.config, control_socket, remote_cwd)
    }
}

/// Builds `ssh` arguments suitable for `portable-pty` / `aera-terminal` without double-escaping.
#[must_use]
pub fn build_terminal_ssh_args_for(
    config: &RemoteHostConfig,
    control_socket: Option<&Path>,
    remote_cwd: &str,
) -> Vec<String> {
    let mut args = vec!["-tt".to_string()];
    if let Some(sock) = control_socket {
        args.push("-o".to_string());
        args.push(format!("ControlPath={}", sock.display()));
        args.push("-o".to_string());
        args.push("ControlMaster=auto".to_string());
    }
    args.push("-o".to_string());
    args.push("ServerAliveInterval=15".to_string());
    args.push("-o".to_string());
    args.push("ServerAliveCountMax=3".to_string());
    if let Some(port) = config.port {
        args.push("-p".to_string());
        args.push(port.to_string());
    }
    if let Some(ref identity) = config.identity_file
        && !identity.trim().is_empty()
    {
        args.push("-i".to_string());
        args.push(identity.clone());
    }
    for extra in &config.extra_ssh_args {
        args.push(extra.clone());
    }
    args.push(config.ssh_target.clone());

    let trimmed = remote_cwd.trim();
    if trimmed.is_empty() {
        args.push("exec \"${SHELL:-/bin/sh}\" -l".to_string());
    } else {
        let quoted_cwd = posix_single_quote(trimmed);
        args.push(format!(
            "cd {quoted_cwd} 2>/dev/null || true; exec \"${{SHELL:-/bin/sh}}\" -l"
        ));
    }
    args
}

#[must_use]
pub fn posix_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn append_base_ssh_args(
    cmd: &mut Command,
    config: &RemoteHostConfig,
    #[cfg_attr(windows, allow(unused_variables))] control_socket: &Path,
    #[cfg_attr(windows, allow(unused_variables))] is_master: bool,
) {
    cmd.arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg(format!("ConnectTimeout={SSH_CONNECT_TIMEOUT_SECS}"))
        .arg("-o")
        .arg("ServerAliveInterval=3")
        .arg("-o")
        .arg("ServerAliveCountMax=3");

    #[cfg(not(windows))]
    {
        cmd.arg("-o")
            .arg(format!("ControlPath={}", control_socket.display()))
            .arg("-o")
            .arg(if is_master {
                "ControlMaster=yes"
            } else {
                "ControlMaster=no"
            });

        if is_master {
            cmd.arg("-o").arg("ControlPersist=60");
        }
    }
    if let Some(port) = config.port {
        cmd.arg("-p").arg(port.to_string());
    }
    if let Some(ref identity) = config.identity_file
        && !identity.trim().is_empty()
    {
        cmd.arg("-i").arg(identity);
    }
    for extra in &config.extra_ssh_args {
        cmd.arg(extra);
    }
}

#[cfg(not(windows))]
async fn read_child_stderr(stderr: Option<tokio::process::ChildStderr>) -> String {
    let Some(mut err_pipe) = stderr else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(250), err_pipe.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf).into_owned()
}

/// `ProxyTransportFactory` that tunnels `aera-remote proxy` over a shared `SshControlMaster`.
#[derive(Debug, Clone)]
pub struct SshProxyTransport {
    master: Arc<Mutex<SshControlMaster>>,
    identifier: String,
    remote_bin_path: String,
}

impl SshProxyTransport {
    #[must_use]
    pub fn new(
        master: Arc<Mutex<SshControlMaster>>,
        identifier: String,
        remote_bin_path: String,
    ) -> Self {
        Self {
            master,
            identifier,
            remote_bin_path,
        }
    }

    #[must_use]
    pub fn master(&self) -> &Arc<Mutex<SshControlMaster>> {
        &self.master
    }
}

impl ProxyTransportFactory for SshProxyTransport {
    fn spawn_proxy(
        &self,
        mode: ProxySpawnMode,
    ) -> BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        let master = Arc::clone(&self.master);
        let identifier = self.identifier.clone();
        let remote_bin_path = self.remote_bin_path.clone();

        Box::pin(async move {
            let mut guard = master.lock().await;
            guard.ensure_alive().await?;

            let q_bin = posix_single_quote(&remote_bin_path);
            let q_id = posix_single_quote(&identifier);
            let remote_cmd = match mode {
                ProxySpawnMode::Normal => format!("exec {q_bin} proxy --identifier {q_id}"),
                ProxySpawnMode::Reconnect => {
                    format!("exec {q_bin} proxy --identifier {q_id} --reconnect")
                }
                ProxySpawnMode::ReplaceDaemon => {
                    format!("exec {q_bin} proxy --identifier {q_id} --replace-daemon")
                }
            };

            let mut cmd = guard.command(&remote_cmd, false);
            drop(guard);

            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = cmd.spawn().context("failed spawning remote ssh proxy")?;
            let stdin = child.stdin.take().context("missing ssh proxy stdin")?;
            let stdout = child.stdout.take().context("missing ssh proxy stdout")?;
            Ok(ProxyTransportProcess::from_child(child, stdin, stdout))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_single_quote_escapes_embedded_quotes_safely() {
        assert_eq!(posix_single_quote("/srv/app"), "'/srv/app'");
        assert_eq!(
            posix_single_quote("/srv/bob's app; rm -rf /"),
            "'/srv/bob'\\''s app; rm -rf /'"
        );
    }

    #[test]
    fn build_terminal_args_includes_control_path_port_identity_and_cwd() {
        let cfg = RemoteHostConfig {
            id: crate::protocol::rpc::RemoteHostId("h1".to_string()),
            name: "prod".to_string(),
            ssh_target: "deploy@prod.example.com".to_string(),
            port: Some(2222),
            identity_file: Some("~/.ssh/prod".to_string()),
            extra_ssh_args: vec!["-A".to_string()],
            default_cwd: None,
            auto_sync_profiles: true,
            upload_binary_over_ssh: false,
        };
        let args = build_terminal_ssh_args_for(
            &cfg,
            Some(Path::new("/tmp/aera-ssh-1/ctrl.sock")),
            "/srv/my app",
        );
        assert!(args.contains(&"-tt".to_string()));
        assert!(args.contains(&"ControlPath=/tmp/aera-ssh-1/ctrl.sock".to_string()));
        assert!(args.contains(&"2222".to_string()));
        assert!(args.contains(&"~/.ssh/prod".to_string()));
        assert!(args.contains(&"-A".to_string()));
        assert!(args.last().is_some_and(|s| s.contains("'/srv/my app'")));

        let no_mux_args = build_terminal_ssh_args_for(&cfg, None, "/srv/my app");
        assert!(!no_mux_args.iter().any(|a| a.starts_with("ControlPath=")));
        assert!(!no_mux_args.iter().any(|a| a.starts_with("ControlMaster=")));
        assert!(no_mux_args.contains(&"-tt".to_string()));
    }
}
