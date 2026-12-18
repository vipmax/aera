//! Bridge between `aera-terminal`'s [`RemotePtyConnector`] / [`InteractivePtyBackend`]
//! and `aera-remote`'s daemon-managed persistent PTY sessions (`PtySupervisor`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aera_remote::client::{IncomingStreamMsg, RemoteHostClient, RemotePtyHandle};
use aera_remote::protocol::stream::{PtyExitedPayload, StreamEventTag};
use aera_terminal::{InteractivePtyBackend, PtyEvent, RemotePtyConnector};

use crate::remote_acp::spawn_detached_on_tokio;

#[derive(Debug)]
enum PtyControlMsg {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Detach,
    Kill,
}

/// [`RemotePtyConnector`] backed by an active [`RemoteHostClient`] (`aera-remote` daemon).
#[derive(Clone)]
pub struct DaemonRemotePtyConnector {
    client: Arc<RemoteHostClient>,
    remote_cwd: String,
}

impl std::fmt::Debug for DaemonRemotePtyConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonRemotePtyConnector")
            .field("remote_cwd", &self.remote_cwd)
            .finish_non_exhaustive()
    }
}

impl DaemonRemotePtyConnector {
    #[must_use]
    pub fn new(client: Arc<RemoteHostClient>, remote_cwd: String) -> Self {
        Self { client, remote_cwd }
    }
}

impl RemotePtyConnector for DaemonRemotePtyConnector {
    fn open_pty(
        &self,
        cols: u16,
        rows: u16,
        shell: Option<&str>,
        existing_pty_id: Option<&str>,
        event_tx: async_channel::Sender<PtyEvent>,
    ) -> Result<Arc<dyn InteractivePtyBackend>, String> {
        let (ctrl_tx, ctrl_rx) = async_channel::unbounded::<PtyControlMsg>();
        let pty_id_slot: Arc<Mutex<Option<String>>> =
            Arc::new(Mutex::new(existing_pty_id.map(ToOwned::to_owned)));
        let backend = Arc::new(DaemonRemotePtyBackend {
            ctrl_tx,
            pty_id: Arc::clone(&pty_id_slot),
            terminated: AtomicBool::new(false),
        });

        let client = Arc::clone(&self.client);
        let remote_cwd = self.remote_cwd.clone();
        let shell_owned = shell.map(ToOwned::to_owned);
        let existing_owned = existing_pty_id.map(ToOwned::to_owned);
        let cols = cols.max(1);
        let rows = rows.max(1);

        let spawned = spawn_detached_on_tokio(async move {
            let attach_res = if let Some(pty_id) = existing_owned {
                client.pty_attach(pty_id, 0, cols, rows).await
            } else {
                client
                    .pty_start(remote_cwd, cols, rows, shell_owned, None)
                    .await
            };

            let (handle, stream_rx) = match attach_res {
                Ok(pair) => pair,
                Err(err) => {
                    let msg = format!("\r\n[remote terminal error: {}]\r\n", err.message);
                    let _ = event_tx.send(PtyEvent::Output(msg.into_bytes())).await;
                    let _ = event_tx.send(PtyEvent::Exited(Some(1))).await;
                    return;
                }
            };

            if let Ok(mut guard) = pty_id_slot.lock() {
                *guard = Some(handle.pty_id.clone());
            }

            if handle.truncated {
                let _ = event_tx.send(PtyEvent::ResetScreen).await;
            }

            // Dedicated sequential control loop so keystrokes/resizes stay strictly FIFO.
            let client_ctrl = Arc::clone(&client);
            let handle_ctrl = handle.clone();
            let ctrl_task = tokio::spawn(async move {
                while let Ok(msg) = ctrl_rx.recv().await {
                    match msg {
                        PtyControlMsg::Input(data) => {
                            let _ = client_ctrl
                                .pty_input(handle_ctrl.pty_id.clone(), data)
                                .await;
                        }
                        PtyControlMsg::Resize { cols, rows } => {
                            let _ = client_ctrl.pty_resize(&handle_ctrl, cols, rows).await;
                        }
                        PtyControlMsg::Detach => {
                            let _ = client_ctrl.pty_detach(&handle_ctrl).await;
                            break;
                        }
                        PtyControlMsg::Kill => {
                            let _ = client_ctrl.pty_detach(&handle_ctrl).await;
                            let _ = client_ctrl.pty_kill(handle_ctrl.pty_id.clone()).await;
                            break;
                        }
                    }
                }
            });

            // Forward incoming stream events from `aera-remote` into `aera-terminal`.
            while let Ok(msg) = stream_rx.recv().await {
                match msg {
                    IncomingStreamMsg::Event {
                        tag: StreamEventTag::PtyOutput,
                        payload,
                        ..
                    } => {
                        if event_tx
                            .send(PtyEvent::Output(payload.to_vec()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    IncomingStreamMsg::Event {
                        tag: StreamEventTag::PtyExited,
                        payload,
                        ..
                    } => {
                        let exit_code = serde_json::from_slice::<PtyExitedPayload>(&payload)
                            .ok()
                            .and_then(|p| p.exit_code);
                        let _ = event_tx.send(PtyEvent::Exited(exit_code)).await;
                        break;
                    }
                    IncomingStreamMsg::ServerRestarted => {
                        let _ = event_tx
                            .send(PtyEvent::Output(
                                b"\r\n[remote daemon restarted -- press refresh to start a new shell]\r\n"
                                    .to_vec(),
                            ))
                            .await;
                        let _ = event_tx.send(PtyEvent::Exited(None)).await;
                        break;
                    }
                    IncomingStreamMsg::Failed(err) => {
                        let msg = format!("\r\n[remote terminal error: {}]\r\n", err.message);
                        let _ = event_tx.send(PtyEvent::Output(msg.into_bytes())).await;
                        let _ = event_tx.send(PtyEvent::Exited(Some(1))).await;
                        break;
                    }
                    IncomingStreamMsg::Closed(_)
                    | IncomingStreamMsg::End
                    | IncomingStreamMsg::EndWithPayload(_) => {
                        let _ = event_tx.send(PtyEvent::Exited(None)).await;
                        break;
                    }
                    IncomingStreamMsg::Event { .. } | IncomingStreamMsg::Chunk(_) => {}
                }
            }

            drop(ctrl_task);
        });

        if spawned.is_err() {
            return Err("failed spawning remote PTY task on tokio runtime".to_string());
        }

        Ok(backend)
    }
}

struct DaemonRemotePtyBackend {
    ctrl_tx: async_channel::Sender<PtyControlMsg>,
    pty_id: Arc<Mutex<Option<String>>>,
    terminated: AtomicBool,
}

impl std::fmt::Debug for DaemonRemotePtyBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonRemotePtyBackend")
            .field("pty_id", &self.remote_pty_id())
            .finish_non_exhaustive()
    }
}

impl InteractivePtyBackend for DaemonRemotePtyBackend {
    fn write_bytes(&self, bytes: &[u8]) {
        if !bytes.is_empty() && !self.terminated.load(Ordering::Acquire) {
            let _ = self.ctrl_tx.try_send(PtyControlMsg::Input(bytes.to_vec()));
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        if !self.terminated.load(Ordering::Acquire) {
            let _ = self.ctrl_tx.try_send(PtyControlMsg::Resize {
                cols: cols.max(1),
                rows: rows.max(1),
            });
        }
    }

    fn kill(&self) {
        if !self.terminated.swap(true, Ordering::AcqRel) {
            let _ = self.ctrl_tx.try_send(PtyControlMsg::Kill);
        }
    }

    fn detach(&self) {
        if !self.terminated.swap(true, Ordering::AcqRel) {
            let _ = self.ctrl_tx.try_send(PtyControlMsg::Detach);
        }
    }

    fn remote_pty_id(&self) -> Option<String> {
        self.pty_id.lock().ok().and_then(|g| g.clone())
    }
}

/// Pure helper that converts remote daemon PTY summaries into adopt specs for running shells.
#[must_use]
pub fn adopt_specs_from_remote_ptys(
    sessions: Vec<aera_remote::protocol::rpc::RemotePtySummary>,
) -> Vec<aera_terminal::RemotePtyAdoptSpec> {
    sessions
        .into_iter()
        .filter(|s| s.running)
        .map(|s| aera_terminal::RemotePtyAdoptSpec {
            pty_id: s.pty_id,
            title: s.title,
        })
        .collect()
}

/// Ensures `RemotePtyHandle` import stays visibly connected if needed in future extensions.
#[allow(dead_code)]
const fn _assert_handle_send_sync()
where
    RemotePtyHandle: Send + Sync,
{
}
