use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aera_agent_chat::{
    ACPRegistryAgentEntry, RemoteActiveSessionInfo, RemoteAgentContext, RemoteSessionLiveStatus,
    acp_profiles,
};
use aera_remote::client::{
    ConnectionState, ProfileSyncClient, RemoteHostClient, SshConfigHostEntry, SshConfigParser,
};
use aera_remote::protocol::profile::ProfileSyncMode;
use aera_remote::protocol::rpc::{
    RemoteInstalledAgentStatus, RemotePlatform, RemoteSessionStatus, RemoteSessionSummary,
    RpcRequest, RpcResponse,
};
use gpui::{App, Context, Window};

use crate::remote_acp::{
    RemoteProjectTarget, encode_remote_storage_key, host_record_from_ssh_entry,
    make_remote_project_record, parse_remote_storage_key, spawn_detached_on_tokio, spawn_on_tokio,
};
use crate::storage::RemoteHostRecord;

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ProjectPopoverTab {
    #[default]
    Recent,
    Local,
    Remote,
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn remote_session_live_status(
    status: RemoteSessionStatus,
    pending_permissions: usize,
) -> RemoteSessionLiveStatus {
    if pending_permissions > 0 || status == RemoteSessionStatus::NeedsAttention {
        return RemoteSessionLiveStatus::NeedsAttention;
    }
    match status {
        RemoteSessionStatus::Connecting => RemoteSessionLiveStatus::Connecting,
        RemoteSessionStatus::Streaming => RemoteSessionLiveStatus::Streaming,
        RemoteSessionStatus::Idle | RemoteSessionStatus::Exited => RemoteSessionLiveStatus::Idle,
        RemoteSessionStatus::NeedsAttention => RemoteSessionLiveStatus::NeedsAttention,
    }
}

enum RemoteWatchMsg {
    State {
        state: ConnectionState,
        connection_epoch: u32,
    },
    Sessions(Vec<RemoteSessionSummary>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectTransition {
    Steady,
    Initial,
    Reconnected,
}

/// Compact 16-byte state machine distinguishing initial connect, steady
/// heartbeats, and reconnects (including `watch`-coalesced fast reconnects).
#[derive(Clone, Copy, Debug, Default)]
struct ReconnectTracker {
    last_boot_id: u64,
    last_epoch: u32,
    flags: u8,
}

impl ReconnectTracker {
    const IS_CONNECTED: u8 = 1 << 0;
    const HAS_CONNECTED_OR_INTERRUPTED: u8 = 1 << 1;

    const fn new(initial_connected: Option<(u32, u64)>) -> Self {
        match initial_connected {
            Some((epoch, boot_id)) => Self {
                last_boot_id: boot_id,
                last_epoch: epoch,
                flags: Self::IS_CONNECTED | Self::HAS_CONNECTED_OR_INTERRUPTED,
            },
            None => Self {
                last_boot_id: 0,
                last_epoch: 0,
                flags: 0,
            },
        }
    }

    const fn on_connected(
        &mut self,
        connection_epoch: u32,
        daemon_boot_id: u64,
    ) -> ConnectTransition {
        let is_same = (self.flags & Self::IS_CONNECTED) != 0
            && self.last_epoch == connection_epoch
            && self.last_boot_id == daemon_boot_id;
        let was_connected_or_interrupted = (self.flags & Self::HAS_CONNECTED_OR_INTERRUPTED) != 0;
        self.last_boot_id = daemon_boot_id;
        self.last_epoch = connection_epoch;
        self.flags = Self::IS_CONNECTED | Self::HAS_CONNECTED_OR_INTERRUPTED;
        if is_same {
            ConnectTransition::Steady
        } else if was_connected_or_interrupted {
            ConnectTransition::Reconnected
        } else {
            ConnectTransition::Initial
        }
    }

    const fn on_interrupted(&mut self) {
        self.flags = (self.flags & !Self::IS_CONNECTED) | Self::HAS_CONNECTED_OR_INTERRUPTED;
    }
}

impl AeraApp {
    pub(crate) fn sync_remote_host_labels(&mut self, cx: &mut Context<Self>) {
        let labels = self
            .remote_hosts
            .iter()
            .map(|h| (h.id.clone(), h.name.clone()))
            .collect();
        self.remote_registry.set_saved_hosts(&self.remote_hosts);
        self.agent_store.update(cx, |store, cx| {
            store.set_remote_host_labels(labels, cx);
        });
    }

    pub(crate) fn sync_remote_project_files_root(&mut self, cx: &mut Context<Self>) {
        self.sync_remote_files(false, cx);
    }

    fn sync_remote_files(&mut self, force_reload: bool, cx: &mut Context<Self>) {
        let Some(ref remote) = self.active_remote_project else {
            return;
        };
        let is_ready = self
            .remote_registry
            .get_client(&remote.host_id)
            .is_some_and(|c| {
                matches!(
                    c.state(),
                    ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }
                )
            });
        if !is_ready {
            return;
        }
        let Some(resolved_root) = self.resolved_remote_project_root() else {
            return;
        };
        let target_path = PathBuf::from(resolved_root);
        if self.files.tree.root_dir() != Some(target_path.as_path()) {
            self.set_remote_files_root(target_path, cx);
        } else if force_reload {
            self.reload_files_tree(false, cx);
        }
    }

    fn clear_remote_watcher(&mut self, host_id: &str) {
        if self
            .active_remote_project
            .as_ref()
            .is_some_and(|p| p.host_id == host_id)
        {
            self.remote_git_probed_target = None;
            self.repo_watcher = None;
            self.watcher_task = None;
        }
    }

    fn attach_watcher(
        &mut self,
        watch_res: Option<(
            crate::project_backend::ProjectWatcherHandle,
            async_channel::Receiver<RepoWatchEvent>,
        )>,
        cx: &mut Context<Self>,
    ) {
        if self.repo_watcher.is_none()
            && let Some((watcher, rx)) = watch_res
        {
            self.repo_watcher = Some(watcher);
            self.watcher_task = Some(cx.spawn(async move |this, cx| {
                while let Ok(event) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| {
                        app.handle_repo_watch_event(event, cx);
                    });
                }
            }));
        }
    }

    fn resync_remote_views(
        &mut self,
        refresh_previews: bool,
        reload_clean_manual: bool,
        cx: &mut Context<Self>,
    ) {
        self.reload_files_tree(false, cx);
        if refresh_previews {
            self.refresh_all_active_markdown_previews(cx);
        }
        if reload_clean_manual {
            let mut clean_paths: Vec<String> = Vec::new();
            for path in &self.files.manually_opened {
                if !self.multi_buffer.is_file_dirty(path) {
                    if clean_paths.is_empty() {
                        clean_paths.reserve(self.files.manually_opened.len());
                    }
                    clean_paths.push(path.clone());
                }
            }
            if !clean_paths.is_empty() {
                self.reload_clean_files_async(clean_paths, cx);
            }
        }
        for id in PanelId::ALL {
            if self.slots[id.index()]
                .global_search
                .as_ref()
                .is_some_and(|gs| gs.active && !gs.query.is_empty())
            {
                self.refresh_global_search_full(id, cx);
            }
        }
    }

    pub(crate) fn sync_remote_project_git_and_watcher(&mut self, cx: &mut Context<Self>) {
        self.sync_remote_git(false, cx);
    }

    fn sync_remote_git(&mut self, resync: bool, cx: &mut Context<Self>) {
        self.sync_agent_store_project_backends(cx);
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        if !backend.is_remote() {
            return;
        }
        let target_root = backend.root_path_buf();
        let generation = self.repo_generation;
        let need_watcher = self.repo_watcher.is_none();
        let already_probed_non_git = self.repo_root.is_none()
            && self.remote_git_probed_target.as_ref() == Some(&target_root);

        if self.repo_root.is_none() && !already_probed_non_git {
            let comparison_target = self.branch_popover.comparison_target.clone();
            let backend_clone = backend.clone();
            cx.spawn(async move |this, cx| {
                let probe_res = backend_clone.find_repo_root(&target_root).await;
                // Subscribe to watcher BEFORE snapshotting so edits made while the
                // snapshot is in flight cannot slip through the reconnect gap.
                let watch_res = if need_watcher && probe_res.is_ok() {
                    let watch_root = probe_res
                        .as_ref()
                        .ok()
                        .and_then(Clone::clone)
                        .unwrap_or_else(|| target_root.clone());
                    backend_clone.start_repo_watcher(watch_root).await
                } else {
                    None
                };
                let (snapshot, meta) = if let Ok(Some(ref repo_root)) = probe_res {
                    let (snap, meta) = futures::future::join(
                        backend_clone.load_repo_snapshot_for_target(repo_root, &comparison_target),
                        backend_clone.load_branch_metadata(repo_root),
                    )
                    .await;
                    (Some(snap), Some(meta))
                } else {
                    (None, None)
                };

                let _ = this.update(cx, |app, cx| {
                    if app.repo_generation != generation {
                        return;
                    }
                    let snapshot_applied = match probe_res {
                        Ok(Some(repo_root)) => {
                            app.remote_git_probed_target = Some(target_root);
                            app.set_repo_root(Some(repo_root.clone()));
                            if snapshot.is_none()
                                && app.multi_buffer.base_directory.as_ref() != Some(&repo_root)
                            {
                                Arc::make_mut(&mut app.multi_buffer).base_directory =
                                    Some(repo_root);
                            }
                            app.sync_agent_store_project_backends(cx);
                            if let Some(meta) = meta {
                                app.branch_popover.metadata = meta;
                            }
                            app.sync_agent_store_worktrees(cx);
                            let applied = if let Some(snapshot) = snapshot {
                                app.apply_repo_snapshot(snapshot, cx);
                                true
                            } else {
                                false
                            };
                            app.load_history_commits(true, cx);
                            applied
                        }
                        Ok(None) => {
                            app.remote_git_probed_target = Some(target_root.clone());
                            app.set_repo_root(None);
                            if app.multi_buffer.base_directory.as_ref() != Some(&target_root) {
                                Arc::make_mut(&mut app.multi_buffer).base_directory =
                                    Some(target_root);
                            }
                            app.branch_popover.metadata = GitBranchMetadata::default();
                            app.sync_agent_store_worktrees(cx);
                            app.load_history_commits(true, cx);
                            false
                        }
                        Err(_) => {
                            // Transient RPC/transport error: do not cache `remote_git_probed_target`
                            // so the next reconnect/sync retries probing git.
                            return;
                        }
                    };
                    app.attach_watcher(watch_res, cx);
                    if resync {
                        app.resync_remote_views(true, !snapshot_applied, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        } else if need_watcher {
            let watch_root = self.repo_root.clone().unwrap_or(target_root);
            let backend_clone = backend;
            cx.spawn(async move |this, cx| {
                let watch_res = backend_clone.start_repo_watcher(watch_root).await;
                let _ = this.update(cx, |app, cx| {
                    if app.repo_generation != generation {
                        return;
                    }
                    app.attach_watcher(watch_res, cx);
                    if resync {
                        app.reload_repo(cx);
                        app.load_history_commits(false, cx);
                        app.resync_remote_views(false, app.repo_root.is_none(), cx);
                    }
                });
            })
            .detach();
        } else if resync {
            self.reload_repo(cx);
            self.load_history_commits(false, cx);
            self.resync_remote_views(false, self.repo_root.is_none(), cx);
        }
    }

    pub(crate) fn current_terminal_project_key(&self) -> String {
        if let Some(ref remote) = self.active_remote_project {
            return remote.storage_key();
        }
        if let Some(ref path) = self.canonical_repo_root {
            return format!("local:{}", path.display());
        }
        if let Some(ref path) = self.repo_root {
            let canon = aera_ui::canonicalize_path(path).unwrap_or_else(|_| path.clone());
            return format!("local:{}", canon.display());
        }
        if let Some(ref path) = self.project_path {
            let canon = aera_ui::canonicalize_path(path).unwrap_or_else(|_| path.clone());
            return format!("local:{}", canon.display());
        }
        "local:~".to_string()
    }

    pub(crate) fn adopt_remote_ptys_for_panel(
        &self,
        panel: Entity<TerminalPanel>,
        cx: &mut Context<Self>,
    ) {
        let Some(ref remote) = self.active_remote_project else {
            return;
        };
        let Some(client) = self.remote_registry.get_client(&remote.host_id) else {
            return;
        };
        if !matches!(
            client.state(),
            ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }
        ) {
            return;
        }
        let host_id = remote.host_id.clone();
        let remote_path = remote.remote_path.clone();
        let display_cwd = format!("{}:{}", remote.host_name, remote.remote_path);
        let connector = Arc::new(crate::remote_terminal::DaemonRemotePtyConnector::new(
            Arc::clone(&client),
            remote_path.clone(),
        )) as Arc<dyn aera_terminal::RemotePtyConnector>;
        panel.update(cx, |tp, cx| {
            tp.set_remote_pty_connector(Some(&connector), Some(&display_cwd), cx);
        });

        let expected_storage_key = remote.storage_key();
        cx.spawn(async move |this, cx| {
            let list_res =
                spawn_on_tokio(async move { client.pty_list(Some(remote_path)).await }).await;
            let specs = match list_res {
                Ok(Ok(sessions)) => crate::remote_terminal::adopt_specs_from_remote_ptys(sessions),
                _ => Vec::new(),
            };
            let _ = this.update(cx, |app, cx| {
                let still_same_remote = app.active_remote_project.as_ref().is_some_and(|p| {
                    p.host_id == host_id && p.storage_key() == expected_storage_key
                });
                if !still_same_remote {
                    return;
                }
                panel.update(cx, |tp, cx| {
                    tp.sync_adopted_remote_ptys(specs, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn sync_open_terminals_target(&mut self, cx: &mut Context<Self>) {
        let new_key = self.current_terminal_project_key();
        let switched_project =
            self.active_terminal_project_key.as_deref() != Some(new_key.as_str());

        if switched_project {
            if let Some(old_key) = self.active_terminal_project_key.take() {
                for id in PanelId::ALL {
                    if let Some(old_term) = self.slots[id].terminal.take() {
                        self.terminal_panels_by_project
                            .insert((id, old_key.clone()), old_term);
                    }
                }
            }
            self.active_terminal_project_key = Some(new_key.clone());

            for id in PanelId::ALL {
                if let Some(restored) = self
                    .terminal_panels_by_project
                    .remove(&(id, new_key.clone()))
                {
                    self.slots[id].terminal = Some(restored);
                } else if self.workspace.panel(id).content == Some(PanelContent::Terminal) {
                    let created = self.create_terminal_entity(cx);
                    self.slots[id].terminal = Some(created);
                }
            }
        }

        if self.active_remote_project.is_some() {
            let active_terminals: Vec<Entity<TerminalPanel>> = self
                .slots
                .iter()
                .filter_map(|s| s.terminal.clone())
                .collect();
            for panel in active_terminals {
                self.adopt_remote_ptys_for_panel(panel, cx);
            }
        } else {
            let cwd = self.terminal_cwd();
            for terminal_panel in self.slots.iter().filter_map(|s| s.terminal.as_ref()) {
                let dir = cwd.clone();
                terminal_panel.update(cx, |tp, _| {
                    tp.set_working_dir(dir);
                });
            }
        }
    }

    fn finish_remote_connect(
        &mut self,
        host_id: &str,
        entry: &crate::remote_acp::HostRuntimeEntry,
        cx: &mut Context<Self>,
    ) {
        let meta = if let Some(meta) = self.remote_host_meta.get_mut(host_id) {
            meta
        } else {
            self.remote_host_meta
                .entry(host_id.to_string())
                .or_default()
        };
        meta.status_step = None;
        meta.last_error = None;
        meta.state = entry.client.state();
        meta.platform = Some(entry.daemon_info.platform);
        if meta.remote_home.as_deref() != Some(entry.daemon_info.remote_home.as_str()) {
            meta.remote_home = Some(entry.daemon_info.remote_home.clone());
        }

        let now = unix_now_secs();
        if let Some(host_rec) = self.remote_hosts.iter_mut().find(|h| h.id == host_id) {
            host_rec.last_connected_at = Some(now);
            if let Some(db) = &self.db {
                db.upsert_remote_host(host_rec.clone());
            }
        }

        if self
            .active_remote_project
            .as_ref()
            .is_some_and(|p| p.host_id == host_id)
        {
            let resync =
                self.files.tree.root_dir().is_some() || !self.files.manually_opened.is_empty();
            self.sync_open_terminals_target(cx);
            self.sync_remote_files(false, cx);
            self.sync_remote_git(resync, cx);
        }

        let initial_sessions = entry.client.cached_hello_sessions();
        self.apply_remote_host_sessions(host_id, initial_sessions, cx);
        self.spawn_remote_state_watcher(host_id.to_string(), &entry.client, cx);
        self.refresh_remote_host_sessions(host_id.to_string(), cx);
        self.on_remote_host_connected_for_browser(host_id, cx);
        self.probe_remote_host_agents(host_id.to_string(), cx);
    }

    pub(crate) fn connect_remote_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        {
            let meta = self.remote_host_meta.entry(host_id.clone()).or_default();
            meta.last_error = None;
            meta.status_step = Some("Connecting via SSH...".to_string());
            meta.state = ConnectionState::Connecting {
                step: "Connecting via SSH...".to_string(),
            };
        }
        cx.notify();

        let (step_tx, step_rx) = async_channel::unbounded::<String>();
        let hid_for_steps = host_id.clone();
        let step_task = cx.spawn(async move |this, cx| {
            while let Ok(step) = step_rx.recv().await {
                let ok = this.update(cx, |app, cx| {
                    let meta = app
                        .remote_host_meta
                        .entry(hid_for_steps.clone())
                        .or_default();
                    if matches!(meta.state, ConnectionState::Connecting { .. }) {
                        meta.status_step = Some(step.clone());
                        meta.state = ConnectionState::Connecting { step };
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });

        let registry = Arc::clone(&self.remote_registry);
        let hid = host_id.clone();
        cx.spawn(async move |this, cx| {
            let result = spawn_on_tokio(async move {
                let tx = step_tx;
                registry
                    .ensure_connected(&hid, move |step| {
                        let _ = tx.try_send(step.to_string());
                    })
                    .await
            })
            .await;
            step_task.await;

            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(Ok(entry)) => {
                        app.finish_remote_connect(&host_id, &entry, cx);
                    }
                    Ok(Err(err_msg)) => {
                        app.on_remote_host_failed_for_browser(&host_id, err_msg.clone());
                        let meta = app.remote_host_meta.entry(host_id).or_default();
                        meta.status_step = None;
                        meta.last_error = Some(err_msg.clone());
                        meta.state = ConnectionState::Failed { error: err_msg };
                    }
                    Err(join_err) => {
                        let msg = format!("Connection task failed: {join_err}");
                        app.on_remote_host_failed_for_browser(&host_id, msg.clone());
                        let meta = app.remote_host_meta.entry(host_id).or_default();
                        meta.status_step = None;
                        meta.last_error = Some(msg.clone());
                        meta.state = ConnectionState::Failed { error: msg };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn resolve_remote_storage_key_for_host(
        &self,
        host_id: &str,
        remote_cwd: &str,
        remote_home: Option<&str>,
    ) -> String {
        let expanded_cwd = expand_remote_tilde(remote_cwd, remote_home);
        if let Some(ref active) = self.active_remote_project
            && active.host_id == host_id
            && expand_remote_tilde(&active.remote_path, remote_home) == expanded_cwd
        {
            return active.storage_key();
        }
        if let Some(proj) = self.remote_projects.iter().find(|p| {
            p.host_id == host_id && expand_remote_tilde(&p.remote_path, remote_home) == expanded_cwd
        }) {
            return encode_remote_storage_key(host_id, &proj.remote_path);
        }
        encode_remote_storage_key(host_id, remote_cwd)
    }

    pub(crate) fn apply_remote_host_sessions(
        &mut self,
        host_id: &str,
        sessions: Vec<RemoteSessionSummary>,
        cx: &mut Context<Self>,
    ) {
        let live: Vec<RemoteSessionSummary> = sessions
            .into_iter()
            .filter(|s| s.status != RemoteSessionStatus::Exited)
            .collect();
        let host_label = self
            .remote_hosts
            .iter()
            .find(|h| h.id == host_id)
            .map_or_else(|| host_id.to_string(), |h| h.name.clone());
        let remote_home = {
            let meta = self
                .remote_host_meta
                .entry(host_id.to_string())
                .or_default();
            meta.active_sessions.clone_from(&live);
            meta.remote_home.clone()
        };
        let mapped: Vec<RemoteActiveSessionInfo> = live
            .into_iter()
            .map(|s| RemoteActiveSessionInfo {
                session_id: s.session_id,
                host_id: host_id.to_string(),
                host_label: host_label.clone(),
                agent_id: s.agent_id,
                agent_name: s.agent_name,
                storage_key: self.resolve_remote_storage_key_for_host(
                    host_id,
                    &s.remote_cwd,
                    remote_home.as_deref(),
                ),
                remote_cwd: s.remote_cwd,
                status: remote_session_live_status(s.status, s.pending_permissions),
                head_seq: s.head_seq,
                pending_permissions: s.pending_permissions,
            })
            .collect();
        self.agent_store.update(cx, |store, cx| {
            store.set_remote_active_sessions(host_id, mapped, cx);
        });
        cx.notify();
    }

    pub(crate) fn refresh_remote_host_sessions(&mut self, host_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.remote_registry.get_client(&host_id) else {
            return;
        };
        if !matches!(
            client.state(),
            ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }
        ) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let res = spawn_on_tokio(async move { client.list_sessions().await }).await;
            if let Ok(Ok(sessions)) = res {
                let _ = this.update(cx, |app, cx| {
                    app.apply_remote_host_sessions(&host_id, sessions, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn refresh_all_connected_remote_sessions(&mut self, cx: &mut Context<Self>) {
        let host_ids: Vec<String> = self
            .remote_hosts
            .iter()
            .filter(|h| {
                self.remote_registry.get_client(&h.id).is_some_and(|c| {
                    matches!(
                        c.state(),
                        ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }
                    )
                })
            })
            .map(|h| h.id.clone())
            .collect();
        for host_id in host_ids {
            self.refresh_remote_host_sessions(host_id, cx);
        }
    }

    pub(crate) fn kill_remote_host_session(
        &mut self,
        host_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(meta) = self.remote_host_meta.get_mut(&host_id) {
            meta.active_sessions.retain(|s| s.session_id != session_id);
        }
        let Some(client) = self.remote_registry.get_client(&host_id) else {
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let kill_res =
                spawn_on_tokio(async move { client.kill_session(session_id).await }).await;
            let _ = this.update(cx, |app, cx| {
                if let Ok(Err(err)) = kill_res {
                    let meta = app.remote_host_meta.entry(host_id.clone()).or_default();
                    meta.last_error = Some(format!("Failed stopping remote agent: {err}"));
                }
                app.refresh_remote_host_sessions(host_id, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn spawn_remote_state_watcher(
        &mut self,
        host_id: String,
        client: &Arc<RemoteHostClient>,
        cx: &mut Context<Self>,
    ) {
        let mut rx = client.subscribe_state();
        let client_for_watch = Arc::clone(client);
        let (tx_ui, rx_ui) = async_channel::unbounded::<RemoteWatchMsg>();

        // Forward tokio `watch` updates cleanly without holding GPUI on tokio locks.
        // Periodic session polling runs in a detached bounded task so a hung RPC
        // (e.g. sleeping remote laptop / TCP blackhole) can NEVER stall `rx.changed()`.
        let _ = spawn_detached_on_tokio(async move {
            let mut poll = tokio::time::interval(std::time::Duration::from_secs(8));
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Consume initial immediate tick; connect_remote_host already triggers an immediate refresh.
            poll.tick().await;
            let poll_in_flight = Arc::new(std::sync::atomic::AtomicBool::new(false));
            loop {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        // Read `state` BEFORE `connection_epoch`: `supervisor_loop` increments
                        // `connection_epoch` (AcqRel) before publishing `Connected`, so reading
                        // in reverse order guarantees we never pair a new `Connected` with an
                        // older epoch.
                        let state = rx.borrow().clone();
                        let connection_epoch = client_for_watch.connection_epoch();
                        let stop = matches!(state, ConnectionState::Disconnected);
                        if tx_ui
                            .send(RemoteWatchMsg::State {
                                state,
                                connection_epoch,
                            })
                            .await
                            .is_err()
                            || stop
                        {
                            break;
                        }
                    }
                    _ = poll.tick() => {
                        if matches!(client_for_watch.state(), ConnectionState::Connected { .. })
                            && !poll_in_flight.swap(true, std::sync::atomic::Ordering::AcqRel)
                        {
                            let client_poll = Arc::clone(&client_for_watch);
                            let tx_poll = tx_ui.clone();
                            let guard = Arc::clone(&poll_in_flight);
                            tokio::spawn(async move {
                                let res = tokio::time::timeout(
                                    std::time::Duration::from_secs(4),
                                    client_poll.list_sessions(),
                                )
                                .await;
                                guard.store(false, std::sync::atomic::Ordering::Release);
                                if let Ok(Ok(sessions)) = res {
                                    let _ = tx_poll.send(RemoteWatchMsg::Sessions(sessions)).await;
                                }
                            });
                        }
                    }
                }
            }
        });

        let hid = host_id.clone();
        let initial_connected_key = match client.state() {
            ConnectionState::Connected { daemon_boot_id, .. } => {
                Some((client.connection_epoch(), daemon_boot_id))
            }
            _ => None,
        };
        let task = cx.spawn(async move |this, cx| {
            let mut tracker = ReconnectTracker::new(initial_connected_key);
            while let Ok(msg) = rx_ui.recv().await {
                match msg {
                    RemoteWatchMsg::State {
                        state,
                        connection_epoch,
                    } => {
                        let stop = matches!(state, ConnectionState::Disconnected);
                        let ok = this.update(cx, |app, cx| {
                            enum StateAction {
                                None,
                                Connected { is_reconnect: bool },
                                Reconnecting,
                                Disconnected,
                                Failed,
                            }
                            let meta = if let Some(meta) = app.remote_host_meta.get_mut(&hid) {
                                meta
                            } else {
                                app.remote_host_meta.entry(hid.clone()).or_default()
                            };
                            let mut action = StateAction::None;
                            match &state {
                                ConnectionState::Connected {
                                    daemon_boot_id,
                                    platform,
                                    remote_home,
                                    ..
                                } => {
                                    let transition =
                                        tracker.on_connected(connection_epoch, *daemon_boot_id);
                                    meta.platform = Some(*platform);
                                    if meta.remote_home.as_deref() != Some(remote_home.as_ref()) {
                                        meta.remote_home = Some(remote_home.as_ref().to_string());
                                    }
                                    meta.last_error = None;
                                    meta.status_step = None;
                                    if transition != ConnectTransition::Steady {
                                        action = StateAction::Connected {
                                            is_reconnect: transition
                                                == ConnectTransition::Reconnected,
                                        };
                                    }
                                }
                                ConnectionState::Reconnecting { .. } => {
                                    tracker.on_interrupted();
                                    action = StateAction::Reconnecting;
                                }
                                ConnectionState::ServerRestarted
                                | ConnectionState::Disconnected => {
                                    tracker.on_interrupted();
                                    meta.active_sessions.clear();
                                    action = StateAction::Disconnected;
                                }
                                ConnectionState::Failed { error } => {
                                    tracker.on_interrupted();
                                    if meta.last_error.as_deref() != Some(error.as_str()) {
                                        meta.last_error = Some(error.clone());
                                    }
                                    meta.status_step = None;
                                    action = StateAction::Failed;
                                }
                                _ => {}
                            }
                            meta.state = state;
                            match action {
                                StateAction::None => {}
                                StateAction::Connected { is_reconnect } => {
                                    if app
                                        .active_remote_project
                                        .as_ref()
                                        .is_some_and(|p| p.host_id == hid)
                                    {
                                        app.sync_open_terminals_target(cx);
                                        // On initial connect, ensure the root is set (and reloaded
                                        // if `open_remote_project` ran before connect finished).
                                        // On reconnect, `sync_remote_git` subscribes to the watcher
                                        // first and then resyncs Files/Git/Editor.
                                        let initial_empty =
                                            !is_reconnect && app.files.tree.visible_count() <= 1;
                                        app.sync_remote_files(initial_empty, cx);
                                        app.sync_remote_git(is_reconnect, cx);
                                    }
                                    app.refresh_remote_host_sessions(hid.clone(), cx);
                                    app.on_remote_host_connected_for_browser(&hid, cx);
                                }
                                StateAction::Reconnecting => {
                                    app.clear_remote_watcher(&hid);
                                }
                                StateAction::Disconnected => {
                                    app.clear_remote_watcher(&hid);
                                    app.agent_store.update(cx, |store, cx| {
                                        store.set_remote_active_sessions(&hid, Vec::new(), cx);
                                    });
                                    app.on_remote_host_failed_for_browser(
                                        &hid,
                                        "Remote host disconnected.".to_string(),
                                    );
                                }
                                StateAction::Failed => {
                                    if app.project_popover.remote_browser.host_id.as_deref()
                                        == Some(hid.as_str())
                                    {
                                        let err = app
                                            .remote_host_meta
                                            .get(&hid)
                                            .and_then(|m| m.last_error.clone())
                                            .unwrap_or_default();
                                        app.on_remote_host_failed_for_browser(&hid, err);
                                    }
                                }
                            }
                            cx.notify();
                        });
                        if ok.is_err() || stop {
                            break;
                        }
                    }
                    RemoteWatchMsg::Sessions(sessions) => {
                        let ok = this.update(cx, |app, cx| {
                            app.apply_remote_host_sessions(&hid, sessions, cx);
                        });
                        if ok.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        self.remote_host_watcher_tasks.insert(host_id, task);
    }

    pub(crate) fn disconnect_remote_host(&mut self, host_id: &str, cx: &mut Context<Self>) {
        if self.project_popover.remote_browser.host_id.as_deref() == Some(host_id) {
            self.project_popover.remote_browser.reset();
        }
        self.remote_host_watcher_tasks.remove(host_id);
        let removed = self.remote_registry.remove_entry(host_id);
        if let Some(meta) = self.remote_host_meta.get_mut(host_id) {
            meta.state = ConnectionState::Disconnected;
            meta.status_step = None;
            meta.last_error = None;
            meta.active_sessions.clear();
        }
        self.agent_store.update(cx, |store, cx| {
            store.set_remote_active_sessions(host_id, Vec::new(), cx);
        });
        if let Some(entry) = removed {
            cx.spawn(async move |_, _| {
                let _ = spawn_on_tokio(async move {
                    entry.client.shutdown().await;
                })
                .await;
            })
            .detach();
        }
        if self
            .active_remote_project
            .as_ref()
            .is_some_and(|p| p.host_id == host_id)
        {
            self.remote_git_probed_target = None;
            self.repo_watcher = None;
            self.watcher_task = None;
            self.sync_agent_store_project_backends(cx);
            self.sync_open_terminals_target(cx);
        }
        cx.notify();
    }

    pub(crate) fn probe_remote_host_agents(&mut self, host_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.remote_registry.get_client(&host_id) else {
            return;
        };

        let platform = self.remote_host_meta.get(&host_id).and_then(|m| m.platform);
        let mut agent_ids: BTreeSet<String> = BTreeSet::new();
        let mut preferred_cmds: BTreeMap<String, String> = BTreeMap::new();
        let store = self.agent_store.read(cx);
        for entry in store.registry_agents() {
            agent_ids.insert(entry.id.clone());
            if let Some(pk) = platform.map(RemotePlatform::registry_key)
                && let Some(target) = entry.binary_target_for_platform(pk)
            {
                preferred_cmds.insert(entry.id.clone(), target.cmd.clone());
            }
        }
        for inst in store.installed_agents() {
            let root_id = inst.root_agent_id();
            agent_ids.insert(root_id.clone());
            if !preferred_cmds.contains_key(&root_id)
                && let Some(cmd_name) = PathBuf::from(&inst.command)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                && !cmd_name.is_empty()
            {
                preferred_cmds.insert(root_id, cmd_name);
            }
        }
        let ids: Vec<String> = agent_ids.into_iter().collect();
        if ids.is_empty() {
            return;
        }

        cx.spawn(async move |this, cx| {
            let res = spawn_on_tokio(async move {
                client
                    .call(RpcRequest::AgentProbeInstalled {
                        agent_ids: ids,
                        preferred_cmds,
                    })
                    .await
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                if let Ok(Ok(RpcResponse::AgentProbeResult { installed })) = res {
                    let meta = app.remote_host_meta.entry(host_id).or_default();
                    meta.installed_agents = installed;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn install_remote_agent(
        &mut self,
        host_id: String,
        entry: &ACPRegistryAgentEntry,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.remote_registry.get_client(&host_id) else {
            self.project_popover.error = Some("Connect to the remote host first.".to_string());
            cx.notify();
            return;
        };
        let Some(platform) = self.remote_host_meta.get(&host_id).and_then(|m| m.platform) else {
            self.project_popover.error =
                Some("Remote platform is not yet known; wait for handshake.".to_string());
            cx.notify();
            return;
        };
        let Some(target) = entry.binary_target_for_platform(platform.registry_key()) else {
            self.project_popover.error = Some(format!(
                "{} does not provide a native binary for {}",
                entry.name,
                platform.registry_key()
            ));
            cx.notify();
            return;
        };

        let agent_id = entry.id.clone();
        let meta = self.remote_host_meta.entry(host_id.clone()).or_default();
        if meta.installing_agent_id.is_some() {
            return;
        }
        meta.installing_agent_id = Some(agent_id.clone());
        meta.last_error = None;
        cx.notify();

        let req = RpcRequest::AgentInstallFromRegistry {
            agent_id: agent_id.clone(),
            version: entry.version.clone(),
            archive_url: target.archive.clone(),
            cmd_rel_path: target.cmd.clone(),
            expected_sha256: target.sha256.clone(),
        };

        cx.spawn(async move |this, cx| {
            let res = spawn_on_tokio(async move { client.call(req).await }).await;
            let _ = this.update(cx, |app, cx| {
                let meta = app.remote_host_meta.entry(host_id.clone()).or_default();
                meta.installing_agent_id = None;
                match res {
                    Ok(Ok(RpcResponse::AgentInstalled {
                        agent_id,
                        version,
                        command,
                    })) => {
                        meta.installed_agents.retain(|a| a.agent_id != agent_id);
                        meta.installed_agents.push(RemoteInstalledAgentStatus {
                            agent_id,
                            installed: true,
                            version: Some(version),
                            command: Some(command),
                        });
                    }
                    Ok(Ok(other)) => {
                        meta.last_error = Some(format!("Unexpected installer reply: {other:?}"));
                    }
                    Ok(Err(err)) => {
                        meta.last_error = Some(format!("Remote agent install failed: {err}"));
                    }
                    Err(err) => {
                        meta.last_error = Some(format!("Remote installer failed: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn sync_remote_profiles_now(&mut self, host_id: String, cx: &mut Context<Self>) {
        let Some(client) = self.remote_registry.get_client(&host_id) else {
            self.project_popover.error = Some("Connect to the remote host first.".to_string());
            cx.notify();
            return;
        };

        let profiles_dir = acp_profiles::base_profiles_dir();
        let mut jobs: Vec<(String, PathBuf, String)> = Vec::new();
        let mut seen = BTreeSet::new();
        for inst in self.agent_store.read(cx).installed_agents() {
            let profile_id = inst.id.clone();
            let dir = profiles_dir.join(&profile_id);
            if dir.is_dir() && seen.insert(profile_id.clone()) {
                jobs.push((profile_id, dir, inst.root_agent_id()));
            }
        }
        // Also scan any profile directories created manually under `~/aera/profiles`.
        if let Ok(entries) = std::fs::read_dir(&profiles_dir) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_dir()
                    && let Some(name) = p.file_name().and_then(|n| n.to_str())
                    && seen.insert(name.to_string())
                {
                    let root = acp_profiles::root_agent_id(name, None);
                    jobs.push((name.to_string(), p, root));
                }
            }
        }

        let meta = self.remote_host_meta.entry(host_id.clone()).or_default();
        meta.syncing_profiles = true;
        meta.last_error = None;
        cx.notify();

        let mode = self.remote_registry.sync_mode(&host_id);
        cx.spawn(async move |this, cx| {
            let res = spawn_on_tokio(async move {
                let mut uploaded = 0usize;
                let mut downloaded = 0usize;
                for (profile_id, local_dir, root_id) in jobs {
                    let report = ProfileSyncClient::sync_profile(
                        &client,
                        &local_dir,
                        &profile_id,
                        &root_id,
                        if mode == ProfileSyncMode::RemoteOnly {
                            ProfileSyncMode::BidirectionalSync
                        } else {
                            mode
                        },
                    )
                    .await?;
                    uploaded += report.uploaded.len();
                    downloaded += report.downloaded.len();
                }
                Ok::<(usize, usize), aera_remote::protocol::rpc::RemoteError>((
                    uploaded, downloaded,
                ))
            })
            .await;

            let _ = this.update(cx, |app, cx| {
                let meta = app.remote_host_meta.entry(host_id).or_default();
                meta.syncing_profiles = false;
                match res {
                    Ok(Ok((up, down))) => {
                        meta.status_step = Some(format!("Profiles synced ({up}↑, {down}↓)"));
                        meta.last_error = None;
                    }
                    Ok(Err(err)) => {
                        meta.last_error = Some(format!("Profile sync failed: {err}"));
                    }
                    Err(err) => {
                        meta.last_error = Some(format!("Profile sync failed: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_remote_sync_mode(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let next = match self.remote_registry.sync_mode(host_id) {
            ProfileSyncMode::BidirectionalSync => ProfileSyncMode::RemoteOnly,
            ProfileSyncMode::RemoteOnly => ProfileSyncMode::BidirectionalSync,
        };
        self.remote_registry.set_sync_mode(host_id, next);
        if let Some(meta) = self.remote_host_meta.get_mut(host_id) {
            meta.sync_mode = next;
        }
        if let Some(rec) = self.remote_hosts.iter_mut().find(|h| h.id == host_id) {
            rec.auto_sync_profiles = next == ProfileSyncMode::BidirectionalSync;
            if let Some(db) = &self.db {
                db.upsert_remote_host(rec.clone());
            }
        }
        cx.notify();
    }

    pub(crate) fn open_remote_project(
        &mut self,
        host_id: String,
        remote_path: &str,
        cx: &mut Context<Self>,
    ) {
        let normalized_path = remote_path.trim().to_string();
        if normalized_path.is_empty() {
            self.project_popover.error = Some("Enter a remote directory path.".to_string());
            cx.notify();
            return;
        }
        let Some(host_rec) = self.remote_hosts.iter().find(|h| h.id == host_id).cloned() else {
            self.project_popover.error = Some("Selected remote host no longer exists.".to_string());
            cx.notify();
            return;
        };

        aera_agent_chat::pause_active_inline_video(cx);
        self.flush_dirty_saves(cx);
        self.autosave_task = None;

        let target = RemoteProjectTarget {
            host_id: host_id.clone(),
            host_name: host_rec.name.clone(),
            remote_path: normalized_path.clone(),
        };
        let storage_key = target.storage_key();
        let display_name = target.display_name();

        self.active_remote_project = Some(target);
        self.project_path = None;
        self.remote_file_hashes.clear();
        self.remote_save_conflicts.clear();
        self.remote_save_in_flight.clear();
        self.set_repo_root(None);
        self.remote_git_probed_target = None;
        self.repo_generation = self.repo_generation.wrapping_add(1);
        self.repo_watcher = None;
        self.watcher_task = None;

        self.project_popover.open = false;
        self.project_popover.error = None;
        self.project_popover.remote_browser.reset();
        self.branch_popover.open = false;
        self.branch_popover.metadata = GitBranchMetadata::default();
        self.branch_popover.comparison_target = ComparisonTarget::WorkingTree;

        self.changes.git_files.clear();
        self.changes.search_open = false;
        self.changes
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.search_open = false;
        self.files
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.file_context_menu = None;
        self.clear_all_markdown_previews(cx);
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.history.reset();
        self.history.search_open = false;
        self.history
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.manually_opened.clear();
        self.set_files_root(None, cx);

        let mut next_mb = MultiBuffer::new();
        next_mb.base_directory = None;
        self.multi_buffer = Arc::new(next_mb);
        self.reset_editor_display_maps(cx);

        self.agent_store.update(cx, |store, cx| {
            store.set_remote_project(
                Some(RemoteAgentContext {
                    host_id: host_id.clone(),
                    host_label: host_rec.name.clone(),
                    remote_cwd: normalized_path.clone(),
                    storage_key: storage_key.clone(),
                }),
                display_name,
                cx,
            );
        });
        self.sync_agent_store_project_backends(cx);

        self.sync_open_terminals_target(cx);

        let now = unix_now_secs();
        let rec = make_remote_project_record(&host_id, &normalized_path, now);
        self.remote_projects
            .retain(|p| !(p.host_id == host_id && p.remote_path == normalized_path));
        self.remote_projects.insert(0, rec.clone());
        self.remote_projects.truncate(40);
        self.project_popover
            .recent_project_mru
            .retain(|k| k != &storage_key);
        self.project_popover
            .recent_project_mru
            .insert(0, storage_key.clone());
        self.project_popover.recent_project_mru.truncate(60);
        if let Some(db) = &self.db {
            db.upsert_remote_project(rec);
            db.save_recent_project_mru(self.project_popover.recent_project_mru.clone());
            db.save_current_project(storage_key);
        }
        self.sync_agent_store_projects(cx);

        let client_state = self.remote_registry.get_client(&host_id).map(|c| c.state());
        match remote_open_action_for_state(client_state.as_ref()) {
            RemoteOpenAction::SyncNow => {
                self.sync_remote_project_files_root(cx);
                self.sync_remote_project_git_and_watcher(cx);
                self.refresh_remote_host_sessions(host_id, cx);
            }
            RemoteOpenAction::WaitForConnection => {}
            RemoteOpenAction::Connect => {
                self.connect_remote_host(host_id, cx);
            }
        }

        cx.notify();
    }

    pub(crate) fn submit_remote_folder(&mut self, cx: &mut Context<Self>) {
        let path = self
            .project_popover
            .remote_path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if path.is_empty() {
            return;
        }
        let Some(host_id) = self
            .project_popover
            .selected_host_id
            .clone()
            .or_else(|| {
                self.active_remote_project
                    .as_ref()
                    .map(|p| p.host_id.clone())
            })
            .or_else(|| self.remote_hosts.first().map(|h| h.id.clone()))
        else {
            self.project_popover.error =
                Some("Add or import an SSH host first before opening a remote folder.".to_string());
            cx.notify();
            return;
        };

        self.project_popover
            .remote_path_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.open_remote_project(host_id, &path, cx);
    }

    pub(crate) fn apply_ssh_config_candidates(
        &mut self,
        entries: Vec<SshConfigHostEntry>,
        cx: &mut Context<Self>,
    ) {
        self.project_popover.error = None;
        if entries.is_empty() {
            self.project_popover.ssh_config_candidates.clear();
            self.project_popover.error =
                Some("No concrete Host entries found in ~/.ssh/config.".to_string());
        } else {
            let remaining: Vec<SshConfigHostEntry> = entries
                .into_iter()
                .filter(|entry| {
                    !self
                        .remote_hosts
                        .iter()
                        .any(|host| ssh_entry_matches_host(entry, host))
                })
                .collect();
            if remaining.is_empty() {
                self.project_popover.ssh_config_candidates.clear();
                self.project_popover.error =
                    Some("All hosts from ~/.ssh/config are already added.".to_string());
            } else {
                self.project_popover.ssh_config_candidates = remaining;
            }
        }
        cx.notify();
    }

    pub(crate) fn import_ssh_config_hosts(&mut self, cx: &mut Context<Self>) {
        let entries = SshConfigParser::parse_user_ssh_config();
        self.apply_ssh_config_candidates(entries, cx);
    }

    pub(crate) fn add_imported_ssh_host(
        &mut self,
        entry: &SshConfigHostEntry,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self
            .remote_hosts
            .iter()
            .find(|h| ssh_entry_matches_host(entry, h))
        {
            self.project_popover.selected_host_id = Some(existing.id.clone());
            self.project_popover.ssh_config_candidates.clear();
            cx.notify();
            return;
        }
        let existing_ids: Vec<String> = self.remote_hosts.iter().map(|h| h.id.clone()).collect();
        let rec = host_record_from_ssh_entry(entry, &existing_ids);
        let id = rec.id.clone();
        self.remote_hosts.push(rec.clone());
        if let Some(db) = &self.db {
            db.upsert_remote_host(rec);
        }
        self.sync_remote_host_labels(cx);
        self.project_popover.selected_host_id = Some(id.clone());
        self.project_popover.ssh_config_candidates.clear();
        self.connect_remote_host(id, cx);
        cx.notify();
    }

    fn clear_host_form_inputs(&mut self, cx: &mut Context<Self>) {
        self.project_popover.editing_host_id = None;
        self.project_popover.host_auto_sync_profiles = true;
        self.project_popover.host_upload_over_ssh = false;
        for input in [
            &self.project_popover.host_name_input,
            &self.project_popover.host_target_input,
            &self.project_popover.host_port_input,
            &self.project_popover.host_identity_input,
            &self.project_popover.host_cwd_input,
        ] {
            input.update(cx, |i, cx| i.set_value("", cx));
        }
    }

    pub(crate) fn close_host_form(&mut self, cx: &mut Context<Self>) {
        self.project_popover.add_host_open = false;
        self.project_popover.error = None;
        self.clear_host_form_inputs(cx);
        cx.notify();
    }

    pub(crate) fn open_add_host_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_popover.add_host_open {
            self.close_host_form(cx);
            return;
        }
        self.clear_host_form_inputs(cx);
        self.project_popover.add_host_open = true;
        self.project_popover.error = None;
        let focus = self
            .project_popover
            .host_name_input
            .read(cx)
            .focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn open_edit_host_form(
        &mut self,
        host_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_popover.add_host_open
            && self.project_popover.editing_host_id.as_deref() == Some(host_id)
        {
            self.close_host_form(cx);
            return;
        }
        let Some(rec) = self.remote_hosts.iter().find(|h| h.id == host_id).cloned() else {
            return;
        };

        self.project_popover
            .host_name_input
            .update(cx, |i, cx| i.set_value(rec.name, cx));
        self.project_popover
            .host_target_input
            .update(cx, |i, cx| i.set_value(rec.ssh_target, cx));
        let port_str = rec.port.map_or_default(|p| p.to_string());
        self.project_popover
            .host_port_input
            .update(cx, |i, cx| i.set_value(port_str, cx));
        let identity_str = rec.identity_file.unwrap_or_default();
        self.project_popover
            .host_identity_input
            .update(cx, |i, cx| i.set_value(identity_str, cx));
        let cwd_str = rec.default_cwd.unwrap_or_default();
        self.project_popover
            .host_cwd_input
            .update(cx, |i, cx| i.set_value(cwd_str, cx));

        self.project_popover.host_auto_sync_profiles = rec.auto_sync_profiles;
        self.project_popover.host_upload_over_ssh = rec.upload_binary_over_ssh;
        self.project_popover.editing_host_id = Some(rec.id);
        self.project_popover.add_host_open = true;
        self.project_popover.error = None;

        let focus = self
            .project_popover
            .host_name_input
            .read(cx)
            .focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn save_host_form_record(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let name = self
            .project_popover
            .host_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let ssh_target = self
            .project_popover
            .host_target_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let port_raw = self
            .project_popover
            .host_port_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let identity_raw = self
            .project_popover
            .host_identity_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let cwd_raw = self
            .project_popover
            .host_cwd_input
            .read(cx)
            .value()
            .trim()
            .to_string();

        if ssh_target.is_empty() {
            self.project_popover.error =
                Some("SSH target (e.g. user@host or ~/.ssh/config alias) is required.".to_string());
            cx.notify();
            return None;
        }
        let port = if port_raw.is_empty() {
            None
        } else {
            match port_raw.parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ => {
                    self.project_popover.error = Some(format!("Invalid SSH port: {port_raw}"));
                    cx.notify();
                    return None;
                }
            }
        };

        let display_name = if name.is_empty() {
            ssh_target.clone()
        } else {
            name
        };
        let identity_file = (!identity_raw.is_empty()).then_some(identity_raw);
        let default_cwd = (!cwd_raw.is_empty()).then_some(cwd_raw);
        let auto_sync_profiles = self.project_popover.host_auto_sync_profiles;
        let upload_binary_over_ssh = self.project_popover.host_upload_over_ssh;

        if let Some(editing_id) = self.project_popover.editing_host_id.clone()
            && let Some(idx) = self.remote_hosts.iter().position(|h| h.id == editing_id)
        {
            let prev = self.remote_hosts[idx].clone();
            let connection_changed = prev.ssh_target != ssh_target
                || prev.port != port
                || prev.identity_file != identity_file
                || prev.upload_binary_over_ssh != upload_binary_over_ssh;

            let updated = RemoteHostRecord {
                id: editing_id.clone(),
                name: display_name,
                ssh_target,
                port,
                identity_file,
                extra_ssh_args: prev.extra_ssh_args,
                default_cwd,
                auto_sync_profiles,
                upload_binary_over_ssh,
                last_connected_at: prev.last_connected_at,
            };
            self.remote_hosts[idx] = updated.clone();

            let next_mode = if auto_sync_profiles {
                ProfileSyncMode::BidirectionalSync
            } else {
                ProfileSyncMode::RemoteOnly
            };
            self.remote_registry.set_sync_mode(&editing_id, next_mode);
            if let Some(meta) = self.remote_host_meta.get_mut(&editing_id) {
                meta.sync_mode = next_mode;
            }
            if let Some(active) = self.active_remote_project.as_mut()
                && active.host_id == editing_id
            {
                active.host_name.clone_from(&updated.name);
            }

            if let Some(db) = &self.db {
                db.upsert_remote_host(updated);
            }
            self.sync_remote_host_labels(cx);

            if connection_changed && self.remote_registry.get_client(&editing_id).is_some() {
                self.disconnect_remote_host(&editing_id, cx);
            }

            self.project_popover.add_host_open = false;
            self.project_popover.selected_host_id = Some(editing_id.clone());
            self.project_popover.error = None;
            self.clear_host_form_inputs(cx);
            return Some(editing_id);
        }

        let existing_ids: Vec<String> = self.remote_hosts.iter().map(|h| h.id.clone()).collect();
        let slug = acp_profiles::sanitize_slug(&display_name);
        let mut id = slug.clone();
        let mut n = 2usize;
        while existing_ids.contains(&id) {
            id = format!("{slug}-{n}");
            n += 1;
        }

        let rec = RemoteHostRecord {
            id: id.clone(),
            name: display_name,
            ssh_target,
            port,
            identity_file,
            extra_ssh_args: Vec::new(),
            default_cwd,
            auto_sync_profiles,
            upload_binary_over_ssh,
            last_connected_at: None,
        };
        self.remote_hosts.push(rec.clone());
        if let Some(db) = &self.db {
            db.upsert_remote_host(rec);
        }
        self.sync_remote_host_labels(cx);

        self.project_popover.add_host_open = false;
        self.project_popover.selected_host_id = Some(id.clone());
        self.project_popover.error = None;
        self.clear_host_form_inputs(cx);
        Some(id)
    }

    pub(crate) fn submit_add_host_form(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.save_host_form_record(cx) {
            self.connect_remote_host(id, cx);
            cx.notify();
        }
    }

    pub(crate) fn delete_remote_host(&mut self, host_id: &str, cx: &mut Context<Self>) {
        self.disconnect_remote_host(host_id, cx);
        self.remote_hosts.retain(|h| h.id != host_id);
        let removed_keys: BTreeSet<String> = self
            .remote_projects
            .iter()
            .filter(|p| p.host_id == host_id)
            .map(|p| encode_remote_storage_key(&p.host_id, &p.remote_path))
            .collect();
        self.remote_projects.retain(|p| p.host_id != host_id);
        if !removed_keys.is_empty() {
            self.project_popover
                .recent_project_mru
                .retain(|k| !removed_keys.contains(k));
        }
        self.remote_host_meta.remove(host_id);
        if self.project_popover.selected_host_id.as_deref() == Some(host_id) {
            self.project_popover.selected_host_id = self.remote_hosts.first().map(|h| h.id.clone());
        }
        if self.project_popover.agents_drawer_host_id.as_deref() == Some(host_id) {
            self.project_popover.agents_drawer_host_id = None;
        }
        if self.project_popover.remote_browser.host_id.as_deref() == Some(host_id) {
            self.project_popover.remote_browser.reset();
        }
        if self.project_popover.editing_host_id.as_deref() == Some(host_id) {
            self.project_popover.add_host_open = false;
            self.clear_host_form_inputs(cx);
        }
        if let Some(db) = &self.db {
            db.delete_remote_host(host_id.to_string());
            if !removed_keys.is_empty() {
                db.save_recent_project_mru(self.project_popover.recent_project_mru.clone());
            }
        }
        self.sync_remote_host_labels(cx);
        self.sync_agent_store_projects(cx);
        cx.notify();
    }

    pub(crate) fn delete_remote_project_entry(&mut self, id: &str, cx: &mut Context<Self>) {
        let removed_key = self
            .remote_projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| encode_remote_storage_key(&p.host_id, &p.remote_path));
        self.remote_projects.retain(|p| p.id != id);
        if let Some(ref key) = removed_key {
            self.project_popover.recent_project_mru.retain(|k| k != key);
        }
        if let Some(db) = &self.db {
            db.delete_remote_project(id.to_string());
            if removed_key.is_some() {
                db.save_recent_project_mru(self.project_popover.recent_project_mru.clone());
            }
        }
        self.sync_agent_store_projects(cx);
        cx.notify();
    }

    pub(crate) fn project_active_session_counts(
        &self,
        storage_key: &str,
        cx: &App,
    ) -> (usize, usize) {
        let mut running = 0usize;
        let mut needs_approval = 0usize;
        let mut seen_ids = BTreeSet::new();
        for sess in self.agent_store.read(cx).sessions() {
            let matches_project = if let Some(ref hid) = sess.remote_host_id {
                let raw = sess.cwd.to_string_lossy();
                if raw == storage_key {
                    true
                } else if let Some((_, r_cwd)) = parse_remote_storage_key(raw.as_ref()) {
                    let remote_home = self
                        .remote_host_meta
                        .get(hid)
                        .and_then(|m| m.remote_home.as_deref());
                    self.resolve_remote_storage_key_for_host(hid, &r_cwd, remote_home)
                        == storage_key
                } else {
                    false
                }
            } else {
                sess.cwd.to_string_lossy() == storage_key
            };
            if matches_project {
                running += 1;
                if sess.needs_attention(cx) {
                    needs_approval += 1;
                }
                if let Some(ref pid) = sess.persistent_id {
                    seen_ids.insert(pid.clone());
                }
                let model_sid = sess.chat.read(cx).model.session_id.0.as_ref();
                if !model_sid.is_empty() {
                    seen_ids.insert(model_sid.to_string());
                }
            }
        }
        for info in self.agent_store.read(cx).remote_active_sessions() {
            if info.storage_key != storage_key || seen_ids.contains(&info.session_id) {
                continue;
            }
            seen_ids.insert(info.session_id.clone());
            running += 1;
            if info.status == RemoteSessionLiveStatus::NeedsAttention
                || info.pending_permissions > 0
            {
                needs_approval += 1;
            }
        }
        (running, needs_approval)
    }

    pub(crate) fn host_active_session_counts(&self, host_id: &str, cx: &App) -> (usize, usize) {
        let mut running = 0usize;
        let mut needs_approval = 0usize;
        let mut seen_ids = BTreeSet::new();
        for sess in self.agent_store.read(cx).sessions() {
            if sess.remote_host_id.as_deref() == Some(host_id) {
                running += 1;
                if sess.needs_attention(cx) {
                    needs_approval += 1;
                }
                if let Some(ref pid) = sess.persistent_id {
                    seen_ids.insert(pid.clone());
                }
                let model_sid = sess.chat.read(cx).model.session_id.0.as_ref();
                if !model_sid.is_empty() {
                    seen_ids.insert(model_sid.to_string());
                }
            }
        }
        if let Some(meta) = self.remote_host_meta.get(host_id) {
            for sess in &meta.active_sessions {
                if sess.status == RemoteSessionStatus::Exited || seen_ids.contains(&sess.session_id)
                {
                    continue;
                }
                seen_ids.insert(sess.session_id.clone());
                running += 1;
                if sess.pending_permissions > 0
                    || sess.status == RemoteSessionStatus::NeedsAttention
                {
                    needs_approval += 1;
                }
            }
        }
        (running, needs_approval)
    }

    pub(crate) fn remote_host_status_color(&self, host_id: &str) -> Option<gpui::Rgba> {
        let theme = self.theme;
        let meta = self.remote_host_meta.get(host_id)?;
        match &meta.state {
            ConnectionState::Connected { .. } => Some(theme.diff_added_gutter),
            ConnectionState::Connecting { .. } => Some(theme.accent),
            ConnectionState::Degraded { .. }
            | ConnectionState::Reconnecting { .. }
            | ConnectionState::ServerRestarted => Some(theme.diff_modified_gutter),
            ConnectionState::Failed { .. } => Some(theme.diff_deleted_gutter),
            ConnectionState::Disconnected => None,
        }
    }

    pub(crate) fn is_remote_host_connected(&self, host_id: &str) -> bool {
        self.remote_host_meta.get(host_id).is_some_and(|meta| {
            matches!(
                meta.state,
                ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }
            )
        })
    }

    pub(crate) fn remote_host_status_summary(&self, host_id: &str) -> (String, gpui::Rgba, bool) {
        let theme = self.theme;
        let Some(meta) = self.remote_host_meta.get(host_id) else {
            return ("Offline".to_string(), theme.gutter_foreground, false);
        };
        match &meta.state {
            ConnectionState::Connected { rtt_ms, .. } => (
                format!("Online • {rtt_ms}ms"),
                theme.diff_added_gutter,
                false,
            ),
            ConnectionState::Connecting { step } => (step.clone(), theme.accent, false),
            ConnectionState::Degraded { missed_heartbeats } => (
                format!("Degraded ({missed_heartbeats})"),
                theme.diff_modified_gutter,
                true,
            ),
            ConnectionState::Reconnecting { attempt, .. } => (
                format!("Reconnecting… ({attempt})"),
                theme.diff_modified_gutter,
                true,
            ),
            ConnectionState::ServerRestarted => (
                "Daemon restarted".to_string(),
                theme.diff_modified_gutter,
                true,
            ),
            ConnectionState::Failed { .. } => {
                ("Error".to_string(), theme.diff_deleted_gutter, true)
            }
            ConnectionState::Disconnected => {
                ("Offline".to_string(), theme.gutter_foreground, false)
            }
        }
    }

    pub(crate) fn toolbar_remote_status(
        &self,
        remote: &RemoteProjectTarget,
    ) -> ToolbarRemoteStatus {
        let state = self.remote_host_meta.get(&remote.host_id).map(|m| &m.state);
        toolbar_remote_status_from_state(state, &remote.host_name, &remote.remote_path, self.theme)
    }

    pub(crate) fn restore_startup_remote_project_if_any(
        &mut self,
        startup_current: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(raw) = startup_current else {
            return;
        };
        let Some((host_id, remote_path)) = parse_remote_storage_key(raw) else {
            return;
        };
        let Some(host_rec) = self.remote_hosts.iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        let target = RemoteProjectTarget {
            host_id: host_id.clone(),
            host_name: host_rec.name.clone(),
            remote_path: remote_path.clone(),
        };
        let storage_key = target.storage_key();
        let display_name = target.display_name();
        self.active_remote_project = Some(target);
        self.project_popover.selected_host_id = Some(host_id.clone());
        self.project_popover
            .recent_project_mru
            .retain(|k| k != &storage_key);
        self.project_popover
            .recent_project_mru
            .insert(0, storage_key.clone());
        self.project_popover.recent_project_mru.truncate(60);
        self.agent_store.update(cx, |store, cx| {
            store.set_remote_project(
                Some(RemoteAgentContext {
                    host_id: host_id.clone(),
                    host_label: host_rec.name,
                    remote_cwd: remote_path,
                    storage_key,
                }),
                display_name,
                cx,
            );
        });
        self.sync_agent_store_project_backends(cx);
        self.sync_open_terminals_target(cx);
        self.connect_remote_host(host_id, cx);
    }

    pub(crate) fn open_remote_project_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.branch_popover.open = false;
        self.settings_ui.popup_open = false;
        self.project_popover.open = true;
        self.project_popover.tab = ProjectPopoverTab::Remote;
        self.project_popover.error = None;
        self.refresh_all_connected_remote_sessions(cx);
        let focus = self
            .project_popover
            .remote_path_input
            .read(cx)
            .focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn switch_project_popover_tab(
        &mut self,
        tab: ProjectPopoverTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_popover.tab = tab;
        self.project_popover.error = None;
        let focus = match tab {
            ProjectPopoverTab::Recent => self
                .project_popover
                .recent_filter_input
                .read(cx)
                .focus_handle(cx),
            ProjectPopoverTab::Local => self.project_popover.path_input.read(cx).focus_handle(cx),
            ProjectPopoverTab::Remote => self
                .project_popover
                .remote_path_input
                .read(cx)
                .focus_handle(cx),
        };
        window.focus(&focus, cx);
        cx.notify();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToolbarRemoteStatus {
    pub(crate) status_label: Option<String>,
    pub(crate) status_color: gpui::Rgba,
    pub(crate) highlight: bool,
    pub(crate) can_reconnect: bool,
    pub(crate) tooltip: String,
}

fn toolbar_remote_status_from_state(
    state: Option<&ConnectionState>,
    host_name: &str,
    remote_path: &str,
    theme: &Theme,
) -> ToolbarRemoteStatus {
    match state {
        Some(ConnectionState::Connected { .. }) => ToolbarRemoteStatus {
            status_label: None,
            status_color: theme.diff_added_gutter,
            highlight: false,
            can_reconnect: false,
            tooltip: format!("{host_name} • {remote_path}"),
        },
        Some(ConnectionState::Connecting { step }) => {
            let label = if step.is_empty() {
                "Connecting…".to_string()
            } else {
                step.clone()
            };
            ToolbarRemoteStatus {
                tooltip: format!("{host_name} • {label}"),
                status_label: Some(label),
                status_color: theme.accent,
                highlight: false,
                can_reconnect: false,
            }
        }
        Some(ConnectionState::Degraded { missed_heartbeats }) => ToolbarRemoteStatus {
            status_label: Some(format!("Degraded ({missed_heartbeats})")),
            status_color: theme.diff_modified_gutter,
            highlight: true,
            can_reconnect: true,
            tooltip: format!("{host_name} • Degraded — Click to reconnect"),
        },
        Some(ConnectionState::Reconnecting { attempt, .. }) => ToolbarRemoteStatus {
            status_label: Some(format!("Reconnecting… ({attempt})")),
            status_color: theme.diff_modified_gutter,
            highlight: true,
            can_reconnect: true,
            tooltip: format!("{host_name} • Reconnecting (attempt {attempt}) — Click to retry"),
        },
        Some(ConnectionState::ServerRestarted) => ToolbarRemoteStatus {
            status_label: Some("Daemon restarted".to_string()),
            status_color: theme.diff_modified_gutter,
            highlight: true,
            can_reconnect: true,
            tooltip: format!("{host_name} • Daemon restarted — Click to reconnect"),
        },
        Some(ConnectionState::Failed { error }) => ToolbarRemoteStatus {
            status_label: Some("Error".to_string()),
            status_color: theme.diff_deleted_gutter,
            highlight: true,
            can_reconnect: true,
            tooltip: if error.is_empty() {
                format!("{host_name} • Connection error — Click to reconnect")
            } else {
                format!("{host_name} • {error} — Click to reconnect")
            },
        },
        None | Some(ConnectionState::Disconnected) => ToolbarRemoteStatus {
            status_label: Some("Offline".to_string()),
            status_color: theme.gutter_foreground,
            highlight: false,
            can_reconnect: false,
            tooltip: format!("{host_name} • Offline"),
        },
    }
}

pub(crate) fn ssh_entry_matches_host(entry: &SshConfigHostEntry, host: &RemoteHostRecord) -> bool {
    host.ssh_target == entry.alias || host.name == entry.alias
}

pub(crate) fn filter_unadded_ssh_candidates<'a>(
    entries: &'a [SshConfigHostEntry],
    remote_hosts: &[RemoteHostRecord],
) -> Vec<&'a SshConfigHostEntry> {
    entries
        .iter()
        .filter(|entry| {
            !remote_hosts
                .iter()
                .any(|host| ssh_entry_matches_host(entry, host))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteOpenAction {
    SyncNow,
    WaitForConnection,
    Connect,
}

const fn remote_open_action_for_state(state: Option<&ConnectionState>) -> RemoteOpenAction {
    match state {
        Some(ConnectionState::Connected { .. } | ConnectionState::Degraded { .. }) => {
            RemoteOpenAction::SyncNow
        }
        Some(ConnectionState::Connecting { .. } | ConnectionState::Reconnecting { .. }) => {
            RemoteOpenAction::WaitForConnection
        }
        None
        | Some(
            ConnectionState::Disconnected
            | ConnectionState::ServerRestarted
            | ConnectionState::Failed { .. },
        ) => RemoteOpenAction::Connect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn edit_remote_host_prefills_updates_in_place_and_validates_port(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-remote-edit-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.remote_hosts.push(RemoteHostRecord {
                id: "localhost".to_string(),
                name: "localhost".to_string(),
                ssh_target: "localhost".to_string(),
                port: None,
                identity_file: None,
                extra_ssh_args: vec!["-A".to_string()],
                default_cwd: Some("~/work".to_string()),
                auto_sync_profiles: true,
                upload_binary_over_ssh: false,
                last_connected_at: Some(123),
            });
            app.sync_remote_host_labels(cx);
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        app.update(cx, |app, _cx| {
            app.project_popover.open = true;
            app.project_popover.tab = ProjectPopoverTab::Remote;
        });

        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_edit_host_form("localhost", window, cx);
            });
        });

        app.read_with(cx, |app, cx| {
            assert!(app.project_popover.add_host_open);
            assert_eq!(
                app.project_popover.editing_host_id.as_deref(),
                Some("localhost")
            );
            assert_eq!(
                app.project_popover.host_name_input.read(cx).value(),
                "localhost"
            );
            assert_eq!(
                app.project_popover.host_target_input.read(cx).value(),
                "localhost"
            );
            assert_eq!(app.project_popover.host_port_input.read(cx).value(), "");
            assert_eq!(
                app.project_popover.host_cwd_input.read(cx).value(),
                "~/work"
            );
        });

        // Invalid port surfaces an error and preserves editing state.
        app.update(cx, |app, cx| {
            app.project_popover
                .host_port_input
                .update(cx, |i, cx| i.set_value("not-a-port", cx));
            assert!(app.save_host_form_record(cx).is_none());
            assert!(app.project_popover.error.is_some());
            assert!(app.project_popover.add_host_open);
        });

        // Updating port and name updates the existing host record in place.
        app.update(cx, |app, cx| {
            app.project_popover
                .host_name_input
                .update(cx, |i, cx| i.set_value("local-2222", cx));
            app.project_popover
                .host_port_input
                .update(cx, |i, cx| i.set_value("2222", cx));
            app.project_popover.host_auto_sync_profiles = false;
            let saved_id = app.save_host_form_record(cx).expect("valid edit save");
            assert_eq!(saved_id, "localhost");
        });

        app.read_with(cx, |app, cx| {
            assert!(!app.project_popover.add_host_open);
            assert!(app.project_popover.editing_host_id.is_none());
            assert_eq!(app.remote_hosts.len(), 1);
            let rec = &app.remote_hosts[0];
            assert_eq!(rec.id, "localhost");
            assert_eq!(rec.name, "local-2222");
            assert_eq!(rec.ssh_target, "localhost");
            assert_eq!(rec.port, Some(2222));
            assert_eq!(rec.extra_ssh_args, vec!["-A".to_string()]);
            assert_eq!(rec.last_connected_at, Some(123));
            assert!(!rec.auto_sync_profiles);
            assert_eq!(
                app.remote_registry
                    .saved_config("localhost")
                    .and_then(|c| c.port),
                Some(2222)
            );
            assert_eq!(app.project_popover.host_port_input.read(cx).value(), "");
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn remote_host_error_wraps_inside_popover_card_without_truncating(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-remote-err-wrap-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let long_error = "SSH connection to localhost failed: ssh master exited immediately (exit status: 255): ssh: connect to host localhost port 22: Connection refused".to_string();

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.remote_hosts.push(RemoteHostRecord {
                id: "localhost".to_string(),
                name: "localhost".to_string(),
                ssh_target: "localhost".to_string(),
                port: None,
                identity_file: None,
                extra_ssh_args: Vec::new(),
                default_cwd: None,
                auto_sync_profiles: true,
                upload_binary_over_ssh: false,
                last_connected_at: None,
            });
            app.project_popover.open = true;
            app.project_popover.tab = ProjectPopoverTab::Remote;
            app.remote_host_meta.insert(
                "localhost".to_string(),
                crate::remote_acp::HostUiMeta {
                    state: ConnectionState::Failed {
                        error: long_error.clone(),
                    },
                    last_error: Some(long_error),
                    ..Default::default()
                },
            );
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        let row_bounds = cx
            .debug_bounds("remote-host-row-0")
            .expect("remote host row bounds");
        let err_bounds = cx
            .debug_bounds("remote-host-error-0")
            .expect("remote host error bounds");

        assert!(
            err_bounds.size.width <= px(410.0),
            "error should wrap within the 440px popover card, got width {:?}",
            err_bounds.size.width
        );
        assert!(
            err_bounds.size.height >= px(24.0),
            "long error should wrap onto multiple lines (expected >= 24px, got {:?})",
            err_bounds.size.height
        );
        assert!(
            row_bounds.size.height > err_bounds.size.height,
            "host row height ({:?}) should include wrapped error ({:?})",
            row_bounds.size.height,
            err_bounds.size.height
        );

        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn apply_remote_host_sessions_normalizes_paths_filters_exited_and_dedups_counts(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-remote-sessions-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.remote_hosts.push(RemoteHostRecord {
                id: "agy".to_string(),
                name: "agy".to_string(),
                ssh_target: "agy".to_string(),
                port: None,
                identity_file: None,
                extra_ssh_args: Vec::new(),
                default_cwd: Some("~/flow".to_string()),
                auto_sync_profiles: true,
                upload_binary_over_ssh: false,
                last_connected_at: None,
            });
            app.sync_remote_host_labels(cx);
            app.active_remote_project = Some(RemoteProjectTarget {
                host_id: "agy".to_string(),
                host_name: "agy".to_string(),
                remote_path: "~/flow".to_string(),
            });
            app.remote_host_meta.insert(
                "agy".to_string(),
                crate::remote_acp::HostUiMeta {
                    remote_home: Some("/root".to_string()),
                    state: ConnectionState::Connected {
                        daemon_boot_id: 1,
                        rtt_ms: 42,
                        platform: RemotePlatform {
                            os: aera_remote::protocol::rpc::RemoteOs::Linux,
                            arch: aera_remote::protocol::rpc::RemoteArch::X86_64,
                        },
                        remote_home: Arc::from("/root"),
                    },
                    ..Default::default()
                },
            );
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        app.update(cx, |app, cx| {
            app.apply_remote_host_sessions(
                "agy",
                vec![
                    RemoteSessionSummary {
                        session_id: "rsess-1".to_string(),
                        agent_id: "antigravity".to_string(),
                        agent_name: Some("Google Antigravity".to_string()),
                        remote_cwd: "/root/flow".to_string(),
                        status: RemoteSessionStatus::Streaming,
                        head_seq: 9,
                        pending_permissions: 0,
                    },
                    RemoteSessionSummary {
                        session_id: "rsess-2".to_string(),
                        agent_id: "claude".to_string(),
                        agent_name: Some("Claude Code".to_string()),
                        remote_cwd: "/srv/other".to_string(),
                        status: RemoteSessionStatus::Idle,
                        head_seq: 3,
                        pending_permissions: 1,
                    },
                    RemoteSessionSummary {
                        session_id: "rsess-exited".to_string(),
                        agent_id: "mock".to_string(),
                        agent_name: None,
                        remote_cwd: "/root/flow".to_string(),
                        status: RemoteSessionStatus::Exited,
                        head_seq: 5,
                        pending_permissions: 0,
                    },
                ],
                cx,
            );
        });

        app.read_with(cx, |app, cx| {
            let store = app.agent_store.read(cx);
            let live: Vec<_> = store.remote_active_sessions().cloned().collect();
            assert_eq!(live.len(), 2);
            assert_eq!(live[0].session_id, "rsess-1");
            assert_eq!(live[0].storage_key, "remote://agy~/flow");
            assert_eq!(live[0].status, RemoteSessionLiveStatus::Streaming);
            assert_eq!(live[1].session_id, "rsess-2");
            assert_eq!(live[1].storage_key, "remote://agy/srv/other");
            assert_eq!(live[1].status, RemoteSessionLiveStatus::NeedsAttention);

            assert_eq!(app.host_active_session_counts("agy", cx), (2, 1));
            assert_eq!(
                app.project_active_session_counts("remote://agy~/flow", cx),
                (1, 0)
            );
            assert_eq!(
                app.project_active_session_counts("remote://agy/srv/other", cx),
                (1, 1)
            );
        });

        // If `rsess-1` is already attached in `AgentSessionStore`, counts must stay 2 (not 3).
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.agent_store.update(cx, |store, cx| {
                    store.restore_saved_session(
                        &aera_agent_chat::SavedAgentSession {
                            id: "rsess-1".to_string(),
                            agent_id: "antigravity".to_string(),
                            agent_name: "Google Antigravity".to_string(),
                            profile: "Default".to_string(),
                            cwd: "remote://agy~/flow".to_string(),
                            title: "Existing session".to_string(),
                            message_count: 1,
                            prompt_count: 1,
                            items_json: "[]".to_string(),
                            created_at: 100,
                            updated_at: 200,
                            remote_host_id: Some("agy".to_string()),
                            last_seq: 4,
                            role_id: None,
                            role_name: None,
                            custom_title: None,
                            subagents: Vec::new(),
                        },
                        window,
                        cx,
                    );
                });
                assert_eq!(app.host_active_session_counts("agy", cx), (2, 1));
                assert_eq!(
                    app.project_active_session_counts("remote://agy~/flow", cx),
                    (1, 0)
                );
                assert_eq!(
                    app.agent_store
                        .read(cx)
                        .detached_remote_active_sessions(cx)
                        .len(),
                    1
                );
            });
        });

        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn projects_popover_separates_unified_recent_from_local_and_remote_forms(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-projects-popover-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        let local_one = dir.join("alpha-local");
        let local_two = dir.join("beta-local");
        std::fs::create_dir_all(&local_one).expect("local one");
        std::fs::create_dir_all(&local_two).expect("local two");

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(local_one.clone(), window, cx);
            app.remote_hosts.push(RemoteHostRecord {
                id: "agy".to_string(),
                name: "agy".to_string(),
                ssh_target: "agy".to_string(),
                port: None,
                identity_file: None,
                extra_ssh_args: Vec::new(),
                default_cwd: Some("~/flow".to_string()),
                auto_sync_profiles: true,
                upload_binary_over_ssh: false,
                last_connected_at: None,
            });
            app.sync_remote_host_labels(cx);
            app.open_project(local_one.clone(), cx);
            app.remote_projects
                .push(make_remote_project_record("agy", "~/flow", 1_700_000_000));
            let remote_key = encode_remote_storage_key("agy", "~/flow");
            app.project_popover
                .recent_project_mru
                .retain(|k| k != &remote_key);
            app.project_popover.recent_project_mru.insert(0, remote_key);
            app.open_project(local_two.clone(), cx);
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        // Opening the popover lands on `Recent` and lists both local and remote projects in MRU order.
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.toggle_project_popover(window, cx);
            });
        });
        cx.run_until_parked_with_frame();

        app.read_with(cx, |app, _| {
            assert!(app.project_popover.open);
            assert_eq!(app.project_popover.tab, ProjectPopoverTab::Recent);
        });
        assert!(cx.debug_bounds("project-tab-recent").is_some());
        assert!(cx.debug_bounds("project-tab-local").is_some());
        assert!(cx.debug_bounds("project-tab-remote").is_some());
        assert!(cx.debug_bounds("recent-project-row-0").is_some());
        assert!(cx.debug_bounds("recent-project-row-1").is_some());
        assert!(cx.debug_bounds("recent-project-row-2").is_some());

        // Filtering narrows the unified list across both local and remote entries.
        app.update(cx, |app, cx| {
            app.project_popover
                .recent_filter_input
                .update(cx, |i, cx| i.set_value("flow", cx));
        });
        cx.run_until_parked_with_frame();
        assert!(cx.debug_bounds("recent-project-row-0").is_some());
        assert!(cx.debug_bounds("recent-project-row-1").is_none());

        // Switching to `Local` shows only the add/browse form (no recent rows).
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.switch_project_popover_tab(ProjectPopoverTab::Local, window, cx);
            });
        });
        cx.run_until_parked_with_frame();
        assert!(cx.debug_bounds("recent-project-row-0").is_none());

        // Switching to `Remote` shows server management + path input (no recent rows).
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.switch_project_popover_tab(ProjectPopoverTab::Remote, window, cx);
            });
        });
        cx.run_until_parked_with_frame();
        assert!(cx.debug_bounds("remote-host-row-0").is_some());
        assert!(cx.debug_bounds("recent-project-row-0").is_none());

        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_remote_project_waits_during_reconnect_instead_of_probing_broken_transport() {
        use aera_remote::protocol::rpc::{RemoteArch, RemoteOs, RemotePlatform};

        let connected = ConnectionState::Connected {
            daemon_boot_id: 1,
            rtt_ms: 20,
            platform: RemotePlatform {
                os: RemoteOs::MacOs,
                arch: RemoteArch::Aarch64,
            },
            remote_home: Arc::from("/Users/test"),
        };
        assert_eq!(
            remote_open_action_for_state(Some(&connected)),
            RemoteOpenAction::SyncNow
        );
        assert_eq!(
            remote_open_action_for_state(Some(&ConnectionState::Degraded {
                missed_heartbeats: 1,
            })),
            RemoteOpenAction::SyncNow
        );
        assert_eq!(
            remote_open_action_for_state(Some(&ConnectionState::Connecting {
                step: "ssh".to_string(),
            })),
            RemoteOpenAction::WaitForConnection
        );
        assert_eq!(
            remote_open_action_for_state(Some(&ConnectionState::Reconnecting {
                attempt: 1,
                next_retry_ms: 500,
            })),
            RemoteOpenAction::WaitForConnection
        );
        assert_eq!(
            remote_open_action_for_state(None),
            RemoteOpenAction::Connect
        );
        assert_eq!(
            remote_open_action_for_state(Some(&ConnectionState::Disconnected)),
            RemoteOpenAction::Connect
        );
        assert_eq!(
            remote_open_action_for_state(Some(&ConnectionState::ServerRestarted)),
            RemoteOpenAction::Connect
        );
        assert_eq!(
            remote_open_action_for_state(Some(&ConnectionState::Failed {
                error: "boom".to_string(),
            })),
            RemoteOpenAction::Connect
        );
    }

    #[gpui::test]
    fn switching_between_local_and_remote_projects_preserves_terminal_panels(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);

        let dir_a = std::env::temp_dir().join(format!(
            "aera-term-preserve-a-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        let dir_b = std::env::temp_dir().join(format!(
            "aera-term-preserve-b-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(2, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir_a).expect("mkdir a");
        std::fs::create_dir_all(&dir_b).expect("mkdir b");

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir_a.clone(), window, cx);
            app.disable_terminal_pty = true;
            app.select_panel_content(PanelId::Right, PanelContent::Terminal, cx);
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        // Record the exact terminal EntityId for project A and add a custom tab title.
        let first_term_id = app.update(cx, |app, cx| {
            let term = app.slots[PanelId::Right]
                .terminal
                .clone()
                .expect("terminal in Right slot");
            term.update(cx, |tp, _| {
                tp.tabs[0].custom_title = Some("local-a-shell".to_string());
            });
            term.entity_id()
        });

        // Switch to local project B -> gets its own distinct TerminalPanel entity.
        app.update(cx, |app, cx| {
            app.open_project(dir_b.clone(), cx);
        });
        cx.run_until_parked();

        let second_term_id = app.read_with(cx, |app, cx| {
            let term = app.slots[PanelId::Right]
                .terminal
                .as_ref()
                .expect("terminal for project B");
            assert_eq!(term.read(cx).tabs[0].custom_title, None);
            term.entity_id()
        });
        assert_ne!(first_term_id, second_term_id);

        // Switch back to project A -> exact original TerminalPanel entity and tab are restored!
        app.update(cx, |app, cx| {
            app.open_project(dir_a.clone(), cx);
        });
        cx.run_until_parked();

        app.read_with(cx, |app, cx| {
            let term = app.slots[PanelId::Right]
                .terminal
                .as_ref()
                .expect("restored terminal for project A");
            assert_eq!(term.entity_id(), first_term_id);
            assert_eq!(
                term.read(cx).tabs[0].custom_title.as_deref(),
                Some("local-a-shell")
            );
        });

        drop(app);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn toolbar_remote_status_is_minimal_when_connected_and_highlighted_on_issues() {
        use aera_remote::protocol::rpc::{RemoteArch, RemoteOs, RemotePlatform};

        let theme = Theme::default_theme();

        let connected = toolbar_remote_status_from_state(
            Some(&ConnectionState::Connected {
                daemon_boot_id: 1,
                rtt_ms: 35,
                platform: RemotePlatform {
                    os: RemoteOs::Linux,
                    arch: RemoteArch::X86_64,
                },
                remote_home: Arc::from("/home/test"),
            }),
            "air",
            "/srv/crawler-py",
            theme,
        );
        assert_eq!(connected.status_label, None);
        assert_eq!(connected.status_color, theme.diff_added_gutter);
        assert!(!connected.highlight);
        assert!(!connected.can_reconnect);
        assert_eq!(connected.tooltip, "air • /srv/crawler-py");

        let reconnecting = toolbar_remote_status_from_state(
            Some(&ConnectionState::Reconnecting {
                attempt: 2,
                next_retry_ms: 1_000,
            }),
            "air",
            "/srv/crawler-py",
            theme,
        );
        assert_eq!(
            reconnecting.status_label.as_deref(),
            Some("Reconnecting… (2)")
        );
        assert_eq!(reconnecting.status_color, theme.diff_modified_gutter);
        assert!(reconnecting.highlight);
        assert!(reconnecting.can_reconnect);

        let degraded = toolbar_remote_status_from_state(
            Some(&ConnectionState::Degraded {
                missed_heartbeats: 3,
            }),
            "air",
            "/srv/crawler-py",
            theme,
        );
        assert_eq!(degraded.status_label.as_deref(), Some("Degraded (3)"));
        assert!(degraded.highlight);
        assert!(degraded.can_reconnect);

        let failed = toolbar_remote_status_from_state(
            Some(&ConnectionState::Failed {
                error: "auth denied".to_string(),
            }),
            "air",
            "/srv/crawler-py",
            theme,
        );
        assert_eq!(failed.status_label.as_deref(), Some("Error"));
        assert_eq!(failed.status_color, theme.diff_deleted_gutter);
        assert!(failed.highlight);
        assert!(failed.can_reconnect);
        assert!(failed.tooltip.contains("auth denied"));

        let offline = toolbar_remote_status_from_state(None, "air", "/srv/crawler-py", theme);
        assert_eq!(offline.status_label.as_deref(), Some("Offline"));
        assert!(!offline.highlight);
        assert!(!offline.can_reconnect);
    }

    fn test_ssh_entry(alias: &str) -> SshConfigHostEntry {
        SshConfigHostEntry {
            alias: alias.to_string(),
            hostname: Some(format!("{alias}.example.com")),
            user: Some("dev".to_string()),
            port: None,
            identity_files: Vec::new(),
            proxy_jump: None,
            forward_agent: None,
        }
    }

    fn test_remote_host(id: &str, name: &str, ssh_target: &str) -> RemoteHostRecord {
        RemoteHostRecord {
            id: id.to_string(),
            name: name.to_string(),
            ssh_target: ssh_target.to_string(),
            port: None,
            identity_file: None,
            extra_ssh_args: Vec::new(),
            default_cwd: None,
            auto_sync_profiles: true,
            upload_binary_over_ssh: false,
            last_connected_at: None,
        }
    }

    #[test]
    fn filter_unadded_ssh_candidates_excludes_existing_and_keeps_all_remaining() {
        let existing = vec![
            test_remote_host("ssh-alpha", "alpha", "alpha"),
            test_remote_host("custom-beta", "beta", "user@10.0.0.2"),
            test_remote_host("custom-gamma", "My Server", "gamma.example.com"),
        ];
        let mut entries = vec![
            test_ssh_entry("alpha"),
            test_ssh_entry("beta"),
            test_ssh_entry("gamma.example.com"),
        ];
        for i in 1..=10 {
            entries.push(test_ssh_entry(&format!("node-{i}")));
        }

        let remaining = filter_unadded_ssh_candidates(&entries, &existing);
        let aliases: Vec<&str> = remaining.iter().map(|e| e.alias.as_str()).collect();
        assert_eq!(
            aliases,
            vec![
                "node-1", "node-2", "node-3", "node-4", "node-5", "node-6", "node-7", "node-8",
                "node-9", "node-10",
            ]
        );
    }

    #[gpui::test]
    fn apply_ssh_config_candidates_filters_existing_and_reports_empty_states(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-ssh-import-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");

        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.remote_hosts
                .push(test_remote_host("ssh-alpha", "alpha", "alpha"));
            app.remote_hosts
                .push(test_remote_host("ssh-beta", "beta", "beta"));
            app
        });
        let cx = &mut cx;
        cx.run_until_parked();

        // Mixed list with >8 unadded hosts keeps all unadded hosts and hides already-added ones.
        let mut entries = vec![test_ssh_entry("alpha"), test_ssh_entry("beta")];
        for i in 1..=10 {
            entries.push(test_ssh_entry(&format!("host-{i}")));
        }
        app.update(cx, |app, cx| {
            app.apply_ssh_config_candidates(entries, cx);
        });
        app.read_with(cx, |app, _| {
            assert_eq!(app.project_popover.error, None);
            assert_eq!(app.project_popover.ssh_config_candidates.len(), 10);
            assert_eq!(app.project_popover.ssh_config_candidates[0].alias, "host-1");
            assert_eq!(
                app.project_popover.ssh_config_candidates[9].alias,
                "host-10"
            );
        });

        // If every entry is already added, clear stale candidates and show a clear message.
        app.update(cx, |app, cx| {
            app.apply_ssh_config_candidates(
                vec![test_ssh_entry("alpha"), test_ssh_entry("beta")],
                cx,
            );
        });
        app.read_with(cx, |app, _| {
            assert_eq!(app.project_popover.ssh_config_candidates, Vec::new());
            assert_eq!(
                app.project_popover.error.as_deref(),
                Some("All hosts from ~/.ssh/config are already added.")
            );
        });

        // If config has no entries at all, show the empty-config message.
        app.update(cx, |app, cx| {
            app.apply_ssh_config_candidates(Vec::new(), cx);
        });
        app.read_with(cx, |app, _| {
            assert_eq!(app.project_popover.ssh_config_candidates, Vec::new());
            assert_eq!(
                app.project_popover.error.as_deref(),
                Some("No concrete Host entries found in ~/.ssh/config.")
            );
        });

        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconnect_tracker_transitions() {
        assert!(
            std::mem::size_of::<ReconnectTracker>() <= 16,
            "ReconnectTracker should fit in two 64-bit registers"
        );
        assert!(
            std::mem::size_of::<RemoteWatchMsg>() <= 64,
            "RemoteWatchMsg should stay within a single 64-byte cache line"
        );

        let mut tracker = ReconnectTracker::new(None);

        // First connection -> Initial (not a reconnect).
        assert_eq!(tracker.on_connected(1, 100), ConnectTransition::Initial);

        // Steady heartbeats / brief Degraded without disconnect -> Steady (no resync spam).
        assert_eq!(tracker.on_connected(1, 100), ConnectTransition::Steady);
        assert_eq!(tracker.on_connected(1, 100), ConnectTransition::Steady);

        // Laptop sleep / network drop -> Reconnecting -> Connected with same daemon_boot_id -> Reconnected!
        tracker.on_interrupted();
        assert_eq!(tracker.on_connected(2, 100), ConnectTransition::Reconnected);

        // Subsequent heartbeats settle back to Steady.
        assert_eq!(tracker.on_connected(2, 100), ConnectTransition::Steady);

        // Fast reconnect where `tokio::sync::watch` coalesced `Reconnecting` -> `Connected`
        // (same daemon_boot_id, no `on_interrupted()`, bumped `connection_epoch`) -> STILL Reconnected!
        assert_eq!(tracker.on_connected(3, 100), ConnectTransition::Reconnected);
        assert_eq!(tracker.on_connected(3, 100), ConnectTransition::Steady);

        // Daemon restart -> ServerRestarted -> Connected with new boot_id -> Reconnected!
        tracker.on_interrupted();
        assert_eq!(tracker.on_connected(4, 200), ConnectTransition::Reconnected);
    }

    #[gpui::test]
    fn remote_reconnect_resyncs_views(cx: &mut gpui::TestAppContext) {
        use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        use aera_multibuffer::BufferPoint;
        use aera_remote::client::{
            ClientOptions, ProxySpawnMode, ProxyTransportFactory, ProxyTransportProcess,
            RemoteDaemonInfo, RemoteHostConfig,
        };
        use aera_remote::protocol::rpc::{
            RemoteDirEntry, RemoteDirListing, RemoteError, RemoteErrorCode, RemotePlatform,
            RpcRequest, RpcResponse,
        };
        use aera_remote::protocol::{DAEMON_VERSION, FrameCodec, FrameKind};
        use futures::future::BoxFuture;
        use gpui::TestBackgroundExecutorExt as _;
        use sha2::{Digest as _, Sha256};

        use crate::remote_acp::HostRuntimeEntry;

        #[derive(Debug)]
        struct TestInMemoryRemoteServer {
            root_dir: PathBuf,
            daemon_boot_id: u64,
            allow_connect: Arc<AtomicBool>,
            connect_gate: Arc<tokio::sync::Notify>,
            drop_current_conn: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
            watch_start_count: Arc<AtomicUsize>,
            next_stream_id: Arc<AtomicU64>,
        }

        impl TestInMemoryRemoteServer {
            fn handle_rpc(
                &self,
                req: RpcRequest,
            ) -> Result<(RpcResponse, Option<(u64, Vec<u8>)>), RemoteError> {
                match req {
                    RpcRequest::Hello { .. } => Ok((
                        RpcResponse::HelloAck {
                            daemon_version: DAEMON_VERSION.to_string(),
                            daemon_boot_id: self.daemon_boot_id,
                            remote_home: self.root_dir.to_string_lossy().into_owned(),
                            platform: RemotePlatform::current(),
                            active_sessions: Vec::new(),
                        },
                        None,
                    )),
                    RpcRequest::SessionList => Ok((
                        RpcResponse::SessionList {
                            sessions: Vec::new(),
                        },
                        None,
                    )),
                    RpcRequest::GitFindRoot { .. } => {
                        Ok((RpcResponse::GitRoot { repo_root: None }, None))
                    }
                    RpcRequest::WatchStart { .. } => {
                        self.watch_start_count.fetch_add(1, Ordering::AcqRel);
                        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                        Ok((RpcResponse::WatchStarted { stream_id }, None))
                    }
                    RpcRequest::WatchStop { .. } => Ok((RpcResponse::Ack, None)),
                    RpcRequest::FsReadDirsBatch { paths } => {
                        let mut dirs = Vec::with_capacity(paths.len());
                        for dir in paths {
                            let mut entries = Vec::new();
                            if let Ok(rd) = std::fs::read_dir(&dir) {
                                for ent in rd.flatten() {
                                    let path = ent.path();
                                    let is_dir = path.is_dir();
                                    let size = ent.metadata().map_or(0, |m| m.len());
                                    entries.push(RemoteDirEntry {
                                        name: ent.file_name().to_string_lossy().into_owned(),
                                        path: path.to_string_lossy().into_owned(),
                                        is_dir,
                                        size,
                                    });
                                }
                            }
                            entries.sort_by(|a, b| a.name.cmp(&b.name));
                            dirs.push(RemoteDirListing { dir, entries });
                        }
                        Ok((RpcResponse::FsDirsBatch { dirs }, None))
                    }
                    RpcRequest::FsReadFile { path, .. } => {
                        let bytes = std::fs::read(&path).map_err(|err| {
                            RemoteError::new(RemoteErrorCode::NotFound, err.to_string())
                        })?;
                        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
                        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                        Ok((
                            RpcResponse::FsFileReady {
                                download_stream_id: stream_id,
                                total_bytes: bytes.len() as u64,
                                sha256,
                                is_binary: false,
                            },
                            Some((stream_id, bytes)),
                        ))
                    }
                    RpcRequest::PtyList { .. } => Ok((
                        RpcResponse::PtyList {
                            sessions: Vec::new(),
                        },
                        None,
                    )),
                    other => Err(RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("unexpected test RPC: {other:?}"),
                    )),
                }
            }

            fn drop_active_connection(&self) {
                if let Ok(mut guard) = self.drop_current_conn.lock()
                    && let Some(tx) = guard.take()
                {
                    let _ = tx.send(());
                }
            }
        }

        impl ProxyTransportFactory for TestInMemoryRemoteServer {
            fn spawn_proxy(
                &self,
                _mode: ProxySpawnMode,
            ) -> BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
                let allow_connect = Arc::clone(&self.allow_connect);
                let connect_gate = Arc::clone(&self.connect_gate);
                let drop_slot = Arc::clone(&self.drop_current_conn);
                let server_clone = Arc::new(Self {
                    root_dir: self.root_dir.clone(),
                    daemon_boot_id: self.daemon_boot_id,
                    allow_connect: Arc::clone(&self.allow_connect),
                    connect_gate: Arc::clone(&self.connect_gate),
                    drop_current_conn: Arc::clone(&self.drop_current_conn),
                    watch_start_count: Arc::clone(&self.watch_start_count),
                    next_stream_id: Arc::clone(&self.next_stream_id),
                });

                Box::pin(async move {
                    while !allow_connect.load(Ordering::Acquire) {
                        connect_gate.notified().await;
                    }
                    let (proc, mut stream) = ProxyTransportProcess::in_memory(64 * 1024);
                    let (drop_tx, mut drop_rx) = tokio::sync::oneshot::channel::<()>();
                    if let Ok(mut guard) = drop_slot.lock() {
                        *guard = Some(drop_tx);
                    }

                    tokio::spawn(async move {
                        let mut codec = FrameCodec::new();
                        loop {
                            let next = tokio::select! {
                                biased;
                                _ = &mut drop_rx => break,
                                res = codec.read_frame(&mut stream) => res,
                            };
                            let Ok(Some((header, payload))) = next else {
                                break;
                            };
                            match header.kind {
                                FrameKind::Ping => {
                                    let _ = codec
                                        .write_frame(
                                            &mut stream,
                                            FrameKind::Pong,
                                            header.id,
                                            true,
                                            &[],
                                        )
                                        .await;
                                }
                                FrameKind::Request => {
                                    let req: RpcRequest = match serde_json::from_slice(payload) {
                                        Ok(r) => r,
                                        Err(_) => break,
                                    };
                                    match server_clone.handle_rpc(req) {
                                        Ok((resp, download)) => {
                                            let body =
                                                serde_json::to_vec(&resp).expect("serialize resp");
                                            if codec
                                                .write_frame(
                                                    &mut stream,
                                                    FrameKind::Response,
                                                    header.id,
                                                    false,
                                                    &body,
                                                )
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                            if let Some((stream_id, bytes)) = download {
                                                let _ = codec
                                                    .write_frame(
                                                        &mut stream,
                                                        FrameKind::StreamChunk,
                                                        stream_id,
                                                        true,
                                                        &bytes,
                                                    )
                                                    .await;
                                                let _ = codec
                                                    .write_frame(
                                                        &mut stream,
                                                        FrameKind::StreamEnd,
                                                        stream_id,
                                                        true,
                                                        &[],
                                                    )
                                                    .await;
                                            }
                                        }
                                        Err(err) => {
                                            let body =
                                                serde_json::to_vec(&err).expect("serialize err");
                                            let _ = codec
                                                .write_frame(
                                                    &mut stream,
                                                    FrameKind::Error,
                                                    header.id,
                                                    false,
                                                    &body,
                                                )
                                                .await;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    });

                    Ok(proc)
                })
            }
        }

        fn wait_until(
            cx: &mut gpui::VisualTestContext,
            timeout: Duration,
            mut pred: impl FnMut(&mut gpui::VisualTestContext) -> bool,
        ) {
            let deadline = Instant::now() + timeout;
            loop {
                cx.run_until_parked();
                if pred(cx) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for async remote state convergence"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        cx.background_executor().allow_parking();
        cx.update(init);

        let local_dir = std::env::temp_dir().join(format!(
            "aera-remote-reconnect-local-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        let remote_dir = std::env::temp_dir().join(format!(
            "aera-remote-reconnect-proj-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(2, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&local_dir).expect("mkdir local");
        std::fs::create_dir_all(&remote_dir).expect("mkdir remote");
        std::fs::write(remote_dir.join("clean.txt"), "v1\n").expect("write clean.txt");
        std::fs::write(remote_dir.join("dirty.txt"), "orig\n").expect("write dirty.txt");

        let host_id = "test-remote-host".to_string();
        let watch_start_count = Arc::new(AtomicUsize::new(0));
        let allow_connect = Arc::new(AtomicBool::new(true));
        let connect_gate = Arc::new(tokio::sync::Notify::new());
        let server = Arc::new(TestInMemoryRemoteServer {
            root_dir: remote_dir.clone(),
            daemon_boot_id: 777,
            allow_connect: Arc::clone(&allow_connect),
            connect_gate: Arc::clone(&connect_gate),
            drop_current_conn: Arc::new(Mutex::new(None)),
            watch_start_count: Arc::clone(&watch_start_count),
            next_stream_id: Arc::new(AtomicU64::new(10)),
        });

        let host_config = RemoteHostConfig::local_test(host_id.clone());
        let client_opts = ClientOptions {
            client_id: "test-reconnect-client".to_string(),
            heartbeat_interval: Duration::from_secs(30),
            heartbeat_timeout: Duration::from_secs(5),
            max_missed_heartbeats: 2,
            initial_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(50),
        };
        let client = RemoteHostClient::connect(
            host_config.clone(),
            Arc::clone(&server) as Arc<dyn ProxyTransportFactory>,
            client_opts,
        )
        .expect("connect in-memory remote client");

        // Wait for initial handshake to complete on Tokio before wiring into AeraApp.
        let wait_client = Arc::clone(&client);
        crate::remote_acp::tokio_runtime()
            .expect("tokio runtime")
            .block_on(async move {
                wait_client
                    .wait_connected(Duration::from_secs(5))
                    .await
                    .expect("initial remote connect");
            });

        let remote_root_str = remote_dir.to_string_lossy().into_owned();
        let (app, mut cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(local_dir.clone(), window, cx);
            app.disable_terminal_pty = true;
            app.remote_hosts
                .push(test_remote_host(&host_id, "test-box", "localhost"));
            app.remote_registry.insert_entry(
                &host_id,
                HostRuntimeEntry {
                    config: host_config,
                    control_socket: local_dir.join("ctl.sock"),
                    client: Arc::clone(&client),
                    daemon_info: RemoteDaemonInfo {
                        platform: RemotePlatform::current(),
                        remote_home: remote_root_str.clone(),
                        bin_path: "/usr/local/bin/aera-remote".to_string(),
                        installed_version: Some(DAEMON_VERSION.to_string()),
                        matches_expected: true,
                    },
                },
            );
            app.spawn_remote_state_watcher(host_id.clone(), &client, cx);
            app.open_remote_project(host_id.clone(), &remote_root_str, cx);
            app
        });
        let cx = &mut cx;

        // 1. Verify initial Files tree populated and watcher started.
        wait_until(cx, Duration::from_secs(5), |cx| {
            app.read_with(cx, |app, _| {
                let snapshot = app.files.tree.visible_snapshot();
                let has_clean = snapshot.rows().iter().any(|r| {
                    snapshot
                        .entry(r.entry)
                        .is_some_and(|e| e.name.as_ref() == "clean.txt")
                });
                let has_dirty = snapshot.rows().iter().any(|r| {
                    snapshot
                        .entry(r.entry)
                        .is_some_and(|e| e.name.as_ref() == "dirty.txt")
                });
                has_clean && has_dirty && app.repo_watcher.is_some()
            })
        });
        assert!(watch_start_count.load(Ordering::Acquire) >= 1);

        // 2. Open both `clean.txt` and `dirty.txt` in Editor, then make `dirty.txt` dirty.
        app.update(cx, |app, cx| {
            app.open_file_in_multibuffer(&remote_dir.join("clean.txt"), "clean.txt", cx);
            app.open_file_in_multibuffer(&remote_dir.join("dirty.txt"), "dirty.txt", cx);
        });
        wait_until(cx, Duration::from_secs(5), |cx| {
            app.read_with(cx, |app, _| {
                app.multi_buffer.buffer_for_path("clean.txt").is_some()
                    && app.multi_buffer.buffer_for_path("dirty.txt").is_some()
            })
        });
        app.update(cx, |app, cx| {
            let dirty_buf_id = app
                .multi_buffer
                .buffer_for_path("dirty.txt")
                .expect("dirty.txt buffer")
                .id;
            Arc::make_mut(&mut app.multi_buffer).replace_buffer_range(
                dirty_buf_id,
                BufferPoint::new(0, 0),
                BufferPoint::new(0, 4),
                "unsaved local edit",
            );
            app.refresh_display_map(cx);
        });
        app.read_with(cx, |app, _| {
            assert_eq!(
                app.multi_buffer
                    .buffer_for_path("clean.txt")
                    .expect("clean.txt")
                    .text(),
                "v1"
            );
            assert!(app.multi_buffer.is_file_dirty("dirty.txt"));
        });

        // 3. Simulate lid close / network drop: hold reconnect gate closed and kill active stream.
        let watches_before_drop = watch_start_count.load(Ordering::Acquire);
        allow_connect.store(false, Ordering::Release);
        server.drop_active_connection();

        wait_until(cx, Duration::from_secs(5), |cx| {
            app.read_with(cx, |app, _| {
                app.repo_watcher.is_none()
                    && app
                        .remote_host_meta
                        .get(&host_id)
                        .is_some_and(|m| matches!(m.state, ConnectionState::Reconnecting { .. }))
            })
        });

        // 4. While offline, an agent creates a new file and modifies both existing files on disk!
        std::fs::write(remote_dir.join("agent_created.py"), "print('hi')\n")
            .expect("write agent_created.py");
        std::fs::write(remote_dir.join("clean.txt"), "v2 from agent\n")
            .expect("overwrite clean.txt");
        std::fs::write(remote_dir.join("dirty.txt"), "remote edit while offline\n")
            .expect("overwrite dirty.txt");

        // 5. Network comes back -> release reconnect gate (same daemon_boot_id = 777).
        allow_connect.store(true, Ordering::Release);
        connect_gate.notify_waiters();

        // 6. Verify automatic resync WITHOUT clicking Refresh:
        //    - Files tree discovers `agent_created.py`
        //    - Clean open buffer `clean.txt` updates to `"v2 from agent"`
        //    - Dirty open buffer `dirty.txt` preserves `"unsaved local edit"`
        //    - Remote watcher was re-subscribed (`watch_start_count > watches_before_drop`)
        wait_until(cx, Duration::from_secs(5), |cx| {
            app.read_with(cx, |app, _| {
                let snapshot = app.files.tree.visible_snapshot();
                let has_new_file = snapshot.rows().iter().any(|r| {
                    snapshot
                        .entry(r.entry)
                        .is_some_and(|e| e.name.as_ref() == "agent_created.py")
                });
                let clean_updated = app
                    .multi_buffer
                    .buffer_for_path("clean.txt")
                    .is_some_and(|b| b.text() == "v2 from agent");
                has_new_file && clean_updated && app.repo_watcher.is_some()
            })
        });

        assert!(
            watch_start_count.load(Ordering::Acquire) > watches_before_drop,
            "expected remote watcher to be re-subscribed after reconnect"
        );
        app.read_with(cx, |app, _| {
            assert!(app.multi_buffer.is_file_dirty("dirty.txt"));
            assert_eq!(
                app.multi_buffer
                    .buffer_for_path("dirty.txt")
                    .expect("dirty.txt")
                    .text(),
                "unsaved local edit"
            );
        });

        // 7. Manual Disconnect -> offline console edit -> manual Connect must ALSO resync!
        app.update(cx, |app, cx| {
            app.disconnect_remote_host(&host_id, cx);
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert!(app.repo_watcher.is_none());
        });

        std::fs::write(remote_dir.join("clean.txt"), "12345\n").expect("overwrite clean.txt");
        std::fs::write(remote_dir.join("manual_reconnect.py"), "x = 1\n")
            .expect("write manual_reconnect.py");

        let client2 = RemoteHostClient::connect(
            RemoteHostConfig::local_test(host_id.clone()),
            Arc::clone(&server) as Arc<dyn ProxyTransportFactory>,
            ClientOptions {
                client_id: "test-reconnect-client-2".to_string(),
                heartbeat_interval: Duration::from_secs(30),
                heartbeat_timeout: Duration::from_secs(5),
                max_missed_heartbeats: 2,
                initial_backoff: Duration::from_millis(20),
                max_backoff: Duration::from_millis(50),
            },
        )
        .expect("connect second in-memory remote client");
        let wait_client2 = Arc::clone(&client2);
        crate::remote_acp::tokio_runtime()
            .expect("tokio runtime")
            .block_on(async move {
                wait_client2
                    .wait_connected(Duration::from_secs(5))
                    .await
                    .expect("second remote connect");
            });

        let entry2 = HostRuntimeEntry {
            config: RemoteHostConfig::local_test(host_id.clone()),
            control_socket: local_dir.join("ctl2.sock"),
            client: Arc::clone(&client2),
            daemon_info: RemoteDaemonInfo {
                platform: RemotePlatform::current(),
                remote_home: remote_root_str,
                bin_path: "/usr/local/bin/aera-remote".to_string(),
                installed_version: Some(DAEMON_VERSION.to_string()),
                matches_expected: true,
            },
        };
        app.update(cx, |app, cx| {
            app.remote_registry.insert_entry(&host_id, entry2.clone());
            app.finish_remote_connect(&host_id, &entry2, cx);
        });

        wait_until(cx, Duration::from_secs(5), |cx| {
            app.read_with(cx, |app, _| {
                let snapshot = app.files.tree.visible_snapshot();
                let has_manual_file = snapshot.rows().iter().any(|r| {
                    snapshot
                        .entry(r.entry)
                        .is_some_and(|e| e.name.as_ref() == "manual_reconnect.py")
                });
                let clean_updated = app
                    .multi_buffer
                    .buffer_for_path("clean.txt")
                    .is_some_and(|b| b.text() == "12345");
                has_manual_file && clean_updated && app.repo_watcher.is_some()
            })
        });

        // Clean shutdown of background Tokio supervisors before removing temp dirs.
        let shutdown_client = Arc::clone(&client);
        let shutdown_client2 = Arc::clone(&client2);
        crate::remote_acp::tokio_runtime()
            .expect("tokio runtime")
            .block_on(async move {
                shutdown_client.shutdown().await;
                shutdown_client2.shutdown().await;
            });
        drop(app);
        let _ = std::fs::remove_dir_all(&local_dir);
        let _ = std::fs::remove_dir_all(&remote_dir);
    }
}
