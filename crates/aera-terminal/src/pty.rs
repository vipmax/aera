//! Safe PTY session wrapper backed by `portable-pty`.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::shell::ShellKind;

/// Custom executable & argument list used to override the default login shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Events emitted by a running PTY session.
#[derive(Debug)]
pub enum PtyEvent {
    Output(Vec<u8>),
    /// Clears the terminal screen & VT parser before replaying a fresh/truncated buffer.
    ResetScreen,
    Exited(Option<i32>),
}

/// Backend-agnostic handle to a live interactive PTY (local `portable-pty` or remote daemon).
pub trait InteractivePtyBackend: Send + Sync + std::fmt::Debug {
    /// Writes raw bytes to the PTY stdin.
    fn write_bytes(&self, bytes: &[u8]);

    /// Resizes the PTY window dimensions.
    fn resize(&self, cols: u16, rows: u16);

    /// Permanently terminates the underlying PTY process (explicit tab close or restart).
    fn kill(&self);

    /// Detaches from the PTY without terminating a persistent remote shell (called on Drop).
    fn detach(&self) {
        self.kill();
    }

    /// Sends Ctrl+C (`ETX`) to interrupt the foreground process.
    fn send_interrupt(&self) {
        self.write_bytes(&[0x03]);
    }

    /// Returns the persistent remote daemon PTY identifier, if backed by `aera-remote`.
    fn remote_pty_id(&self) -> Option<String> {
        None
    }
}

/// Factory used by [`TerminalPanel`](crate::TerminalPanel) to open or attach to daemon-managed remote PTYs.
pub trait RemotePtyConnector: Send + Sync + std::fmt::Debug {
    /// Opens a new remote PTY (`existing_pty_id == None`) or attaches to an existing persistent
    /// remote PTY (`existing_pty_id == Some(id)`) and streams events into `event_tx`.
    fn open_pty(
        &self,
        cols: u16,
        rows: u16,
        shell: Option<&str>,
        existing_pty_id: Option<&str>,
        event_tx: async_channel::Sender<PtyEvent>,
    ) -> Result<Arc<dyn InteractivePtyBackend>, String>;
}

/// Manages a live pseudo-terminal child process.
pub struct PtySession {
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    shell_kind: ShellKind,
}

impl std::fmt::Debug for PtySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtySession")
            .field("shell_kind", &self.shell_kind)
            .finish_non_exhaustive()
    }
}

impl PtySession {
    /// Spawns an interactive shell with custom env vars and an optional shell executable override.
    pub fn spawn_with_shell_and_env(
        working_dir: &Path,
        cols: u16,
        rows: u16,
        event_tx: async_channel::Sender<PtyEvent>,
        extra_env: &[(&str, &str)],
        shell_override: Option<&str>,
    ) -> Result<Self, String> {
        Self::spawn_with_command_spec(
            working_dir,
            cols,
            rows,
            event_tx,
            extra_env,
            shell_override,
            None,
        )
    }

    /// Spawns a PTY session using either `command_override` (e.g. `ssh -tt ...`) or the default login shell.
    pub fn spawn_with_command_spec(
        working_dir: &Path,
        cols: u16,
        rows: u16,
        event_tx: async_channel::Sender<PtyEvent>,
        extra_env: &[(&str, &str)],
        shell_override: Option<&str>,
        command_override: Option<&TerminalCommandSpec>,
    ) -> Result<Self, String> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| format!("failed to open pty: {err}"))?;

        let (shell, shell_kind) = ShellKind::resolve_shell(shell_override);
        let mut cmd = if let Some(spec) = command_override {
            let mut b = CommandBuilder::new(&spec.program);
            for arg in &spec.args {
                b.arg(arg);
            }
            b
        } else {
            let mut b = CommandBuilder::new(&shell);
            for arg in shell_kind.login_args() {
                b.arg(arg);
            }
            b
        };
        if working_dir.exists() {
            cmd.cwd(working_dir);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (key, value) in extra_env {
            cmd.env(key, value);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| format!("failed to spawn shell: {err}"))?;

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| format!("failed to clone pty reader: {err}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| format!("failed to take pty writer: {err}"))?;

        let child = Arc::new(Mutex::new(child));
        let child_for_wait = Arc::clone(&child);

        std::thread::Builder::new()
            .name("aera-pty-reader".to_owned())
            .spawn(move || {
                let mut reader = reader;
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if event_tx
                                .send_blocking(PtyEvent::Output(buf[..n].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
                let exit_code = child_for_wait
                    .lock()
                    .ok()
                    .and_then(|mut c| c.wait().ok())
                    .map(|status| i32::try_from(status.exit_code()).unwrap_or(1));
                let _ = event_tx.send_blocking(PtyEvent::Exited(exit_code));
            })
            .map_err(|err| format!("failed to spawn pty reader thread: {err}"))?;

        Ok(Self {
            master: Arc::new(Mutex::new(pair.master)),
            writer: Arc::new(Mutex::new(writer)),
            child,
            shell_kind,
        })
    }

    /// Returns the detected shell family for this PTY session.
    pub const fn shell_kind(&self) -> ShellKind {
        self.shell_kind
    }

    /// Writes raw bytes to the PTY stdin.
    pub fn write_bytes(&self, bytes: &[u8]) {
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.write_all(bytes);
            let _ = writer.flush();
        }
    }

    /// Sends a string to the PTY stdin.
    pub fn write_str(&self, text: &str) {
        self.write_bytes(text.as_bytes());
    }

    /// Sends Ctrl+C (`ETX`) to interrupt the foreground process.
    pub fn send_interrupt(&self) {
        self.write_bytes(&[0x03]);
    }

    /// Resizes the PTY window dimensions.
    pub fn resize(&self, cols: u16, rows: u16) {
        if let Ok(master) = self.master.lock() {
            let _ = master.resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }

    /// Terminates the child process.
    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill();
    }
}

impl InteractivePtyBackend for PtySession {
    fn write_bytes(&self, bytes: &[u8]) {
        PtySession::write_bytes(self, bytes);
    }

    fn resize(&self, cols: u16, rows: u16) {
        PtySession::resize(self, cols, rows);
    }

    fn kill(&self) {
        PtySession::kill(self);
    }
}
