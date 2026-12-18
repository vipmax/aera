//! Server subcommands (`run`, `proxy`, `exec`, `version`) and directory resolution.

pub mod acp_supervisor;
#[cfg(unix)]
pub mod daemon;
pub mod event_log;
#[cfg(unix)]
pub mod exec;
pub mod fs_service;
pub mod git_service;
pub mod installer;
pub mod profile_store;
#[cfg(unix)]
pub mod proxy;
pub mod pty_supervisor;
pub mod search_service;
pub mod watcher;

use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;

use anyhow::{Context as _, bail};

use crate::protocol::{DAEMON_VERSION, PROTOCOL_VERSION};
#[cfg(unix)]
use crate::server::daemon::DaemonServer;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerCommand {
    /// Long-lived daemon listening on 3 Unix sockets in `socket_dir`.
    Run {
        identifier: String,
        socket_dir: PathBuf,
    },
    /// Relays stdin/stdout/stderr to the daemon's 3 Unix sockets.
    Proxy {
        identifier: String,
        socket_dir: Option<PathBuf>,
        reconnect: bool,
        replace_daemon: bool,
    },
    /// Reads length-prefixed `RemoteCommand` from stdin and calls `exec()`.
    Exec,
    /// Prints `PROTOCOL_VERSION` and build version for `DaemonBootstrap`.
    Version,
}

impl ServerCommand {
    pub fn parse_from_args<I>(args: I) -> anyhow::Result<Self>
    where
        I: IntoIterator<Item = String>,
    {
        let mut iter = args.into_iter();
        let _bin = iter.next();
        let Some(sub) = iter.next() else {
            bail!("missing subcommand (expected: run | proxy | exec | version)");
        };

        match sub.as_str() {
            "version" => Ok(Self::Version),
            "exec" => Ok(Self::Exec),
            "run" => {
                let mut identifier: Option<String> = None;
                let mut socket_dir: Option<PathBuf> = None;
                while let Some(arg) = iter.next() {
                    match arg.as_str() {
                        "--identifier" => {
                            identifier =
                                Some(iter.next().context("missing value for --identifier")?);
                        }
                        "--socket-dir" => {
                            socket_dir = Some(PathBuf::from(
                                iter.next().context("missing value for --socket-dir")?,
                            ));
                        }
                        other => bail!("unknown flag for `run`: {other}"),
                    }
                }
                let identifier = identifier.unwrap_or_else(|| "default".to_string());
                let socket_dir = socket_dir.unwrap_or_else(|| default_socket_dir(&identifier));
                Ok(Self::Run {
                    identifier,
                    socket_dir,
                })
            }
            "proxy" => {
                let mut identifier: Option<String> = None;
                let mut socket_dir: Option<PathBuf> = None;
                let mut reconnect = false;
                let mut replace_daemon = false;
                while let Some(arg) = iter.next() {
                    match arg.as_str() {
                        "--identifier" => {
                            identifier =
                                Some(iter.next().context("missing value for --identifier")?);
                        }
                        "--socket-dir" => {
                            socket_dir = Some(PathBuf::from(
                                iter.next().context("missing value for --socket-dir")?,
                            ));
                        }
                        "--reconnect" => reconnect = true,
                        "--replace-daemon" => replace_daemon = true,
                        other => bail!("unknown flag for `proxy`: {other}"),
                    }
                }
                let identifier = identifier.unwrap_or_else(|| "default".to_string());
                Ok(Self::Proxy {
                    identifier,
                    socket_dir,
                    reconnect,
                    replace_daemon,
                })
            }
            other => bail!("unknown subcommand `{other}` (expected: run | proxy | exec | version)"),
        }
    }
}

#[must_use]
pub fn remote_home_dir() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned())
}

#[must_use]
pub fn base_aera_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("AERA_REMOTE_HOME")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    PathBuf::from(remote_home_dir()).join(".aera")
}

#[must_use]
pub fn sanitize_identifier(identifier: &str) -> String {
    let clean: String = identifier
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "default".to_string()
    } else {
        clean
    }
}

#[must_use]
pub fn default_socket_dir(identifier: &str) -> PathBuf {
    base_aera_dir()
        .join("run")
        .join(sanitize_identifier(identifier))
}

#[must_use]
pub fn default_sessions_dir() -> PathBuf {
    base_aera_dir().join("remote-sessions")
}

#[must_use]
pub fn default_profiles_dir() -> PathBuf {
    base_aera_dir().join("profiles")
}

#[must_use]
pub fn default_agent_bins_dir() -> PathBuf {
    base_aera_dir().join("agent-bins")
}

#[cfg_attr(not(unix), allow(clippy::unused_async))]
pub async fn run_cli(cmd: ServerCommand) -> anyhow::Result<i32> {
    match cmd {
        ServerCommand::Version => {
            println!("protocol={PROTOCOL_VERSION} version={DAEMON_VERSION}");
            Ok(0)
        }
        #[cfg(unix)]
        ServerCommand::Exec => {
            exec::execute_command()?;
            Ok(0)
        }
        #[cfg(unix)]
        ServerCommand::Run {
            identifier: _,
            socket_dir,
        } => {
            let server = Arc::new(DaemonServer::new(
                remote_home_dir(),
                socket_dir,
                default_sessions_dir(),
            ));
            server.run().await?;
            Ok(0)
        }
        #[cfg(unix)]
        ServerCommand::Proxy {
            identifier,
            socket_dir,
            reconnect,
            replace_daemon,
        } => {
            let dir = socket_dir.unwrap_or_else(|| default_socket_dir(&identifier));
            proxy::execute_proxy(&identifier, &dir, reconnect, replace_daemon).await
        }
        #[cfg(not(unix))]
        ServerCommand::Exec | ServerCommand::Run { .. } | ServerCommand::Proxy { .. } => {
            bail!(
                "aera-remote daemon server (`run`/`proxy`/`exec`) is only supported on Unix hosts"
            )
        }
    }
}
