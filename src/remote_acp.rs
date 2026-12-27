//! Bridge between `aera-agent-chat`'s `RemoteAcpConnector`, `aera-remote` host connections,
//! SSH `ControlMaster` terminal launching, and profile delta-sync.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use aera_agent_chat::acp_profiles;
use aera_agent_chat::{
    AcpAuthMethod, AcpAuthMethodKind, AcpCommand, AcpEvent, AcpLaunchConfig, AgentSystemPromptMode,
    ConfigOptionValue, ElicitationDecision, PermissionKind, PermissionOptionChoice,
    RemoteAcpConnector, SessionConfigOption, acp_session_id,
    parse_elicitation_request_with_session_json, parse_session_notification_json,
    serialize_elicitation_decision_json, serialize_prompt_blocks,
};
use aera_remote::client::{
    BootstrapOptions, ClientOptions, ConnectionState, DaemonBootstrap, IncomingStreamMsg,
    ProfileSyncClient, RemoteDaemonInfo, RemoteHostClient, RemoteHostConfig, SshConfigHostEntry,
    SshControlMaster, SshProxyTransport, default_release_base_url,
};
use aera_remote::protocol::profile::ProfileSyncMode;
use aera_remote::protocol::rpc::{
    RemoteErrorCode, RemoteHostId, RemoteInstalledAgentStatus, RemotePlatform,
    RemoteSessionSummary, RemoteSystemPrompt, RemoteSystemPromptMode, RpcRequest, RpcResponse,
};
use aera_remote::protocol::stream::{
    AcpElicitationCompletePayload, AcpElicitationReqPayload, AcpFsWritePayload,
    AcpLifecyclePayload, AcpPermissionReqPayload, RemoteAuthMethod, RemoteAuthMethodKind,
    RemoteConfigOption, RemotePermissionKind, RemotePermissionOption, ReplayCompletePayload,
    StreamEventTag,
};
use anyhow::Context as _;
use futures::future::BoxFuture;

use crate::storage::{RemoteHostRecord, RemoteProjectRecord};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
static TOKIO_RUNTIME: OnceLock<anyhow::Result<tokio::runtime::Runtime>> = OnceLock::new();

pub(crate) fn tokio_runtime() -> anyhow::Result<&'static tokio::runtime::Runtime> {
    let res = TOKIO_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("aera-remote-rt")
            .enable_all()
            .build()
            .context("failed creating aera remote tokio runtime")
    });
    match res {
        Ok(rt) => Ok(rt),
        Err(err) => Err(anyhow::anyhow!("{err}")),
    }
}

pub(crate) async fn spawn_on_tokio<F, T>(fut: F) -> anyhow::Result<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    tokio_runtime()?
        .spawn(fut)
        .await
        .context("tokio task panicked")
}

pub(crate) fn spawn_detached_on_tokio<F>(fut: F) -> anyhow::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    tokio_runtime()?.spawn(fut);
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteProjectTarget {
    pub(crate) host_id: String,
    pub(crate) host_name: String,
    pub(crate) remote_path: String,
}

impl RemoteProjectTarget {
    pub(crate) fn storage_key(&self) -> String {
        encode_remote_storage_key(&self.host_id, &self.remote_path)
    }

    pub(crate) fn display_name(&self) -> String {
        remote_path_display_name(&self.remote_path)
    }
}

pub(crate) fn encode_remote_storage_key(host_id: &str, remote_path: &str) -> String {
    let trimmed = remote_path.trim();
    if trimmed.is_empty() {
        return format!("remote://{host_id}/");
    }
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        format!("remote://{host_id}{trimmed}")
    } else {
        format!("remote://{host_id}/{trimmed}")
    }
}

pub(crate) fn parse_remote_storage_key(raw: &str) -> Option<(String, String)> {
    let rest = raw.strip_prefix("remote://")?;
    let split_idx = rest.find(['/', '~'])?;
    let host_id = &rest[..split_idx];
    if host_id.is_empty() {
        return None;
    }
    let path = &rest[split_idx..];
    Some((host_id.to_string(), path.to_string()))
}

pub(crate) fn remote_path_display_name(remote_path: &str) -> String {
    let trimmed = remote_path.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        if remote_path.trim().starts_with('/') {
            return "/".to_string();
        }
        return "Remote Project".to_string();
    }
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

pub(crate) fn host_config_from_record(rec: &RemoteHostRecord) -> RemoteHostConfig {
    RemoteHostConfig {
        id: RemoteHostId(rec.id.clone()),
        name: rec.name.clone(),
        ssh_target: rec.ssh_target.clone(),
        port: rec.port,
        identity_file: rec.identity_file.clone(),
        extra_ssh_args: rec.extra_ssh_args.clone(),
        default_cwd: rec.default_cwd.clone(),
        auto_sync_profiles: rec.auto_sync_profiles,
        upload_binary_over_ssh: rec.upload_binary_over_ssh,
    }
}

pub(crate) fn host_record_from_ssh_entry(
    entry: &SshConfigHostEntry,
    existing_ids: &[String],
) -> RemoteHostRecord {
    let base_slug = acp_profiles::sanitize_slug(&entry.alias);
    let mut id = format!("ssh-{base_slug}");
    let mut n = 2usize;
    while existing_ids.contains(&id) {
        id = format!("ssh-{base_slug}-{n}");
        n += 1;
    }
    let ssh_target = entry.alias.clone();
    RemoteHostRecord {
        id,
        name: entry.alias.clone(),
        ssh_target,
        port: entry.port,
        identity_file: entry.identity_files.first().cloned(),
        extra_ssh_args: Vec::new(),
        default_cwd: None,
        auto_sync_profiles: true,
        upload_binary_over_ssh: false,
        last_connected_at: None,
    }
}

pub(crate) fn new_remote_project_id(host_id: &str, remote_path: &str) -> String {
    format!("{host_id}:{remote_path}")
}

pub(crate) fn make_remote_project_record(
    host_id: &str,
    remote_path: &str,
    now_secs: i64,
) -> RemoteProjectRecord {
    RemoteProjectRecord {
        id: new_remote_project_id(host_id, remote_path),
        host_id: host_id.to_string(),
        remote_path: remote_path.to_string(),
        last_opened_at: now_secs,
    }
}

#[derive(Clone)]
pub(crate) struct PendingRemoteSave {
    pub(crate) client: Arc<RemoteHostClient>,
    pub(crate) remote_path: String,
    pub(crate) content: String,
    pub(crate) expected_sha256: Option<[u8; 32]>,
}

/// Flushes dirty remote buffers (concurrently, within `save_timeout`) and then shuts down all
/// active remote clients (concurrently, within `shutdown_timeout`). Used during `on_app_quit`.
pub(crate) async fn flush_remote_saves_and_shutdown(
    pending_saves: Vec<PendingRemoteSave>,
    entries: Vec<HostRuntimeEntry>,
    save_timeout: Duration,
    shutdown_timeout: Duration,
) {
    if !pending_saves.is_empty() {
        let save_futs = pending_saves.into_iter().map(|save| async move {
            let _ = save
                .client
                .fs_write_file(
                    save.remote_path,
                    save.expected_sha256,
                    save.content.as_bytes(),
                )
                .await;
        });
        let _ = tokio::time::timeout(save_timeout, futures::future::join_all(save_futs)).await;
    }
    if !entries.is_empty() {
        let shutdown_futs = entries
            .into_iter()
            .map(|entry| async move { entry.client.shutdown().await });
        let _ =
            tokio::time::timeout(shutdown_timeout, futures::future::join_all(shutdown_futs)).await;
    }
}

#[derive(Clone)]
pub(crate) struct HostRuntimeEntry {
    pub(crate) config: RemoteHostConfig,
    pub(crate) control_socket: PathBuf,
    pub(crate) client: Arc<RemoteHostClient>,
    pub(crate) daemon_info: RemoteDaemonInfo,
}

impl std::fmt::Debug for HostRuntimeEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRuntimeEntry")
            .field("config", &self.config)
            .field("control_socket", &self.control_socket)
            .field("daemon_info", &self.daemon_info)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HostUiMeta {
    pub(crate) status_step: Option<String>,
    pub(crate) state: ConnectionState,
    pub(crate) platform: Option<RemotePlatform>,
    pub(crate) remote_home: Option<String>,
    pub(crate) installed_agents: Vec<RemoteInstalledAgentStatus>,
    pub(crate) active_sessions: Vec<RemoteSessionSummary>,
    pub(crate) sync_mode: ProfileSyncMode,
    pub(crate) last_error: Option<String>,
    pub(crate) syncing_profiles: bool,
    pub(crate) installing_agent_id: Option<String>,
}

impl Default for HostUiMeta {
    fn default() -> Self {
        Self {
            status_step: None,
            state: ConnectionState::Disconnected,
            platform: None,
            remote_home: None,
            installed_agents: Vec::new(),
            active_sessions: Vec::new(),
            sync_mode: ProfileSyncMode::BidirectionalSync,
            last_error: None,
            syncing_profiles: false,
            installing_agent_id: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct SharedRemoteHosts {
    hosts: RwLock<HashMap<String, HostRuntimeEntry>>,
    saved_configs: RwLock<HashMap<String, RemoteHostConfig>>,
    sync_modes: RwLock<HashMap<String, ProfileSyncMode>>,
    connect_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl std::fmt::Debug for SharedRemoteHosts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.hosts.read().map_or(0, |g| g.len());
        f.debug_struct("SharedRemoteHosts")
            .field("connected_hosts", &count)
            .finish_non_exhaustive()
    }
}

impl SharedRemoteHosts {
    pub(crate) fn set_saved_hosts(&self, records: &[RemoteHostRecord]) {
        if let Ok(mut saved) = self.saved_configs.write() {
            saved.clear();
            for rec in records {
                saved.insert(rec.id.clone(), host_config_from_record(rec));
            }
        }
        if let Ok(mut modes) = self.sync_modes.write() {
            for rec in records {
                modes.entry(rec.id.clone()).or_insert({
                    if rec.auto_sync_profiles {
                        ProfileSyncMode::BidirectionalSync
                    } else {
                        ProfileSyncMode::RemoteOnly
                    }
                });
            }
        }
    }

    pub(crate) fn set_sync_mode(&self, host_id: &str, mode: ProfileSyncMode) {
        if let Ok(mut modes) = self.sync_modes.write() {
            modes.insert(host_id.to_string(), mode);
        }
    }

    pub(crate) fn sync_mode(&self, host_id: &str) -> ProfileSyncMode {
        self.sync_modes
            .read()
            .ok()
            .and_then(|m| m.get(host_id).copied())
            .unwrap_or(ProfileSyncMode::BidirectionalSync)
    }

    pub(crate) fn get_entry(&self, host_id: &str) -> Option<HostRuntimeEntry> {
        self.hosts.read().ok().and_then(|g| g.get(host_id).cloned())
    }

    pub(crate) fn get_client(&self, host_id: &str) -> Option<Arc<RemoteHostClient>> {
        self.hosts
            .read()
            .ok()
            .and_then(|g| g.get(host_id).map(|e| Arc::clone(&e.client)))
    }

    pub(crate) fn insert_entry(&self, host_id: &str, entry: HostRuntimeEntry) {
        if let Ok(mut g) = self.hosts.write() {
            g.insert(host_id.to_string(), entry);
        }
    }

    pub(crate) fn remove_entry(&self, host_id: &str) -> Option<HostRuntimeEntry> {
        self.hosts.write().ok().and_then(|mut g| g.remove(host_id))
    }

    pub(crate) fn saved_config(&self, host_id: &str) -> Option<RemoteHostConfig> {
        self.saved_configs
            .read()
            .ok()
            .and_then(|g| g.get(host_id).cloned())
    }

    pub(crate) fn take_all_entries(&self) -> Vec<HostRuntimeEntry> {
        let Ok(mut g) = self.hosts.write() else {
            return Vec::new();
        };
        g.drain().map(|(_, v)| v).collect()
    }

    fn lock_for_host(&self, host_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        if let Ok(mut guard) = self.connect_locks.lock() {
            return Arc::clone(
                guard
                    .entry(host_id.to_string())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            );
        }
        Arc::new(tokio::sync::Mutex::new(()))
    }

    pub(crate) async fn ensure_connected<F>(
        &self,
        host_id: &str,
        on_step: F,
    ) -> Result<HostRuntimeEntry, String>
    where
        F: Fn(&str) + Send + Sync,
    {
        if let Some(existing) = self.get_entry(host_id)
            && matches!(existing.client.state(), ConnectionState::Connected { .. })
        {
            return Ok(existing);
        }

        let mutex = self.lock_for_host(host_id);
        let _guard = mutex.lock().await;

        if let Some(existing) = self.get_entry(host_id) {
            match existing.client.state() {
                ConnectionState::Connected { .. } => return Ok(existing),
                ConnectionState::Connecting { .. } => {
                    if existing
                        .client
                        .wait_connected(CONNECT_TIMEOUT)
                        .await
                        .is_ok()
                    {
                        return Ok(existing);
                    }
                }
                ConnectionState::Degraded { .. } => {
                    // Wait briefly for the next heartbeat pong to recover without tearing down
                    // live in-flight RPCs on a transient blip; if it does not recover, force reconnect.
                    on_step("Waiting for remote session...");
                    if existing
                        .client
                        .wait_connected(Duration::from_secs(6))
                        .await
                        .is_ok()
                    {
                        return Ok(existing);
                    }
                    on_step("Reconnecting remote session...");
                    existing.client.force_reconnect();
                    if existing
                        .client
                        .wait_connected(Duration::from_secs(10))
                        .await
                        .is_ok()
                    {
                        return Ok(existing);
                    }
                }
                ConnectionState::Reconnecting { .. } | ConnectionState::ServerRestarted => {
                    on_step("Reconnecting remote session...");
                    existing.client.force_reconnect();
                    if existing
                        .client
                        .wait_connected(Duration::from_secs(10))
                        .await
                        .is_ok()
                    {
                        return Ok(existing);
                    }
                }
                ConnectionState::Disconnected | ConnectionState::Failed { .. } => {}
            }
        }

        let cfg = self
            .saved_config(host_id)
            .ok_or_else(|| format!("Remote host '{host_id}' is not configured"))?;

        if let Some(stale) = self.remove_entry(host_id) {
            stale.client.shutdown().await;
        }

        on_step("Opening SSH ControlMaster...");
        let mut master = SshControlMaster::connect(cfg.clone())
            .await
            .map_err(|err| format!("SSH connection to {} failed: {err}", cfg.ssh_target))?;
        let control_socket = master.control_socket().to_path_buf();

        let boot_opts = BootstrapOptions {
            upload_binary_over_ssh: cfg.upload_binary_over_ssh,
            release_base_url: Some(default_release_base_url()),
            local_binary_override: None,
        };
        let daemon_info = DaemonBootstrap::ensure_daemon_binary(&mut master, &boot_opts, |step| {
            on_step(step);
        })
        .await
        .map_err(|err| format!("Remote daemon bootstrap failed: {err}"))?;

        on_step("Connecting multiplexed session...");
        let master_arc = Arc::new(tokio::sync::Mutex::new(master));
        let transport = Arc::new(SshProxyTransport::new(
            Arc::clone(&master_arc),
            cfg.id.0.clone(),
            daemon_info.bin_path.clone(),
        ));
        let client = RemoteHostClient::connect(cfg.clone(), transport, ClientOptions::default())
            .map_err(|err| format!("Failed starting remote host client: {err}"))?;

        client
            .wait_connected(CONNECT_TIMEOUT)
            .await
            .map_err(|err| format!("Remote handshake failed: {err}"))?;

        let entry = HostRuntimeEntry {
            config: cfg,
            control_socket,
            client,
            daemon_info,
        };
        self.insert_entry(host_id, entry.clone());
        Ok(entry)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AeraRemoteConnector {
    registry: Arc<SharedRemoteHosts>,
}

impl AeraRemoteConnector {
    pub(crate) fn new(registry: Arc<SharedRemoteHosts>) -> Self {
        Self { registry }
    }
}

impl RemoteAcpConnector for AeraRemoteConnector {
    fn spawn_remote_connection(
        &self,
        config: AcpLaunchConfig,
        cmd_rx: async_channel::Receiver<AcpCommand>,
        event_tx: async_channel::Sender<AcpEvent>,
    ) -> BoxFuture<'static, ()> {
        let registry = Arc::clone(&self.registry);
        Box::pin(async move {
            let fallback_tx = event_tx.clone();
            if let Err(err) = spawn_on_tokio(async move {
                drive_remote_acp(registry, config, cmd_rx, event_tx).await;
            })
            .await
            {
                let _ = fallback_tx
                    .send(AcpEvent::Error(format!(
                        "Remote ACP connection task failed: {err}"
                    )))
                    .await;
                let _ = fallback_tx.send(AcpEvent::Disconnected).await;
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreparedRemoteEnv {
    env: BTreeMap<String, String>,
    profile: Option<(String, PathBuf, String)>, // (profile_id, local_dir, root_agent_id)
}

fn prepare_remote_env_and_profile(
    local_env: &BTreeMap<String, String>,
    local_profiles_dir: &Path,
    local_home: Option<&Path>,
    fallback_agent_id: &str,
) -> PreparedRemoteEnv {
    let mut remote_env = BTreeMap::new();
    let mut detected_profile: Option<(String, PathBuf, String)> = None;
    let fallback_root = acp_profiles::root_agent_id(fallback_agent_id, None);

    for (key, val) in local_env {
        if let Some((profile_id, local_dir)) =
            extract_profile_mapping(val, local_profiles_dir, local_home)
        {
            remote_env.insert(key.clone(), format!("~/.aera/profiles/{profile_id}"));
            if detected_profile.is_none() {
                let root_id = acp_profiles::root_agent_for_env_key(key).unwrap_or(&fallback_root);
                detected_profile = Some((profile_id, local_dir, root_id.to_string()));
            }
            continue;
        }

        if let Some(home) = local_home
            && let Ok(rel) = Path::new(val).strip_prefix(home)
        {
            let rel_str = rel.to_string_lossy();
            let mapped = if rel_str.is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", rel_str.trim_start_matches('/'))
            };
            remote_env.insert(key.clone(), mapped);
            continue;
        }

        remote_env.insert(key.clone(), val.clone());
    }

    PreparedRemoteEnv {
        env: remote_env,
        profile: detected_profile,
    }
}

fn extract_profile_mapping(
    raw_value: &str,
    local_profiles_dir: &Path,
    local_home: Option<&Path>,
) -> Option<(String, PathBuf)> {
    if let Ok(rel) = Path::new(raw_value).strip_prefix(local_profiles_dir) {
        let first = rel.iter().next()?.to_str()?;
        if !first.is_empty() && first != "." && first != ".." {
            return Some((first.to_string(), local_profiles_dir.join(first)));
        }
    }

    if let Some(rest) = raw_value.strip_prefix("~/aera/profiles/") {
        let first = rest.split('/').next()?;
        if !first.is_empty() && first != "." && first != ".." {
            return Some((first.to_string(), local_profiles_dir.join(first)));
        }
    }

    if let Some(home) = local_home {
        let alt_profiles = home.join(".aera").join("profiles");
        if let Ok(rel) = Path::new(raw_value).strip_prefix(&alt_profiles) {
            let first = rel.iter().next()?.to_str()?;
            if !first.is_empty() && first != "." && first != ".." {
                return Some((first.to_string(), local_profiles_dir.join(first)));
            }
        }
    }

    None
}

fn resolve_remote_launch_config(
    config: &mut AcpLaunchConfig,
    remote_command: String,
    prepared_env: &BTreeMap<String, String>,
    remote_home: Option<&str>,
) {
    config.command = remote_command;
    config.env = prepared_env
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                crate::project_backend::expand_remote_tilde(v, remote_home),
            )
        })
        .collect();
    config.resolve_profile_launch();
}

fn derive_agent_id(config: &AcpLaunchConfig) -> String {
    if let Some(ref id) = config.agent_id
        && !id.trim().is_empty()
    {
        return id.clone();
    }
    if config.command == "npx" {
        for arg in &config.args {
            if !arg.starts_with('-') {
                return arg.rsplit('/').next().unwrap_or(arg.as_str()).to_string();
            }
        }
    }
    Path::new(&config.command)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&config.command)
        .to_string()
}

fn looks_like_local_host_binary(command: &str, local_home: Option<&Path>) -> bool {
    if command.contains("/aera/bin/") {
        return true;
    }
    if let Some(home) = local_home
        && Path::new(command).starts_with(home)
    {
        return true;
    }
    false
}

fn validate_remote_probed_command(
    status: &RemoteInstalledAgentStatus,
    cmd_basename: &str,
    local_version: Option<&str>,
    root_agent_id: &str,
    host_name: &str,
) -> Option<Result<String, String>> {
    if !status.installed {
        return None;
    }
    let remote_cmd = status.command.as_ref()?;
    let remote_basename = Path::new(remote_cmd)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(remote_cmd.as_str());
    if let (Some(lver), Some(rver)) = (
        local_version.map(str::trim).filter(|s| !s.is_empty()),
        status
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) && lver != rver
        && !cmd_basename.is_empty()
        && !remote_basename.is_empty()
        && remote_basename != cmd_basename
    {
        return Some(Err(format!(
            "Agent '{root_agent_id}' on remote host '{host_name}' is version {rver} ('{remote_basename}'), which is incompatible with local version {lver} ('{cmd_basename}'). Open Project Picker -> Remote -> Host Agents to update it."
        )));
    }
    Some(Ok(remote_cmd.clone()))
}

async fn resolve_remote_command(
    client: &RemoteHostClient,
    local_command: &str,
    local_version: Option<&str>,
    root_agent_id: &str,
    local_home: Option<&Path>,
    host_name: &str,
) -> Result<String, String> {
    if local_command == "npx" {
        return Ok("npx".to_string());
    }

    let cmd_basename = Path::new(local_command)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(local_command)
        .to_string();

    let mut probe_ids = Vec::with_capacity(2);
    let mut preferred_cmds = BTreeMap::new();
    if !root_agent_id.is_empty() {
        probe_ids.push(root_agent_id.to_string());
        if !cmd_basename.is_empty() {
            preferred_cmds.insert(root_agent_id.to_string(), cmd_basename.clone());
        }
    }
    if !cmd_basename.is_empty() && !probe_ids.contains(&cmd_basename) {
        probe_ids.push(cmd_basename.clone());
        preferred_cmds.insert(cmd_basename.clone(), cmd_basename.clone());
    }

    if let Ok(RpcResponse::AgentProbeResult { installed }) = client
        .call(RpcRequest::AgentProbeInstalled {
            agent_ids: probe_ids,
            preferred_cmds,
        })
        .await
    {
        for status in installed {
            if let Some(res) = validate_remote_probed_command(
                &status,
                &cmd_basename,
                local_version,
                root_agent_id,
                host_name,
            ) {
                return res;
            }
        }
    }

    if looks_like_local_host_binary(local_command, local_home) {
        return Err(format!(
            "Agent '{root_agent_id}' is not installed on remote host '{host_name}'. Open Project Picker -> Remote -> Host Agents to install it."
        ));
    }

    Ok(local_command.to_string())
}

async fn drive_remote_acp(
    registry: Arc<SharedRemoteHosts>,
    mut config: AcpLaunchConfig,
    cmd_rx: async_channel::Receiver<AcpCommand>,
    event_tx: async_channel::Sender<AcpEvent>,
) {
    let cwd_raw = config.cwd.to_string_lossy();
    let Some((host_id, parsed_remote_cwd)) = parse_remote_storage_key(&cwd_raw) else {
        let _ = event_tx
            .send(AcpEvent::Error(format!(
                "Invalid remote session cwd: {cwd_raw}"
            )))
            .await;
        let _ = event_tx.send(AcpEvent::Disconnected).await;
        return;
    };
    let remote_cwd = config.remote_cwd.clone().unwrap_or(parsed_remote_cwd);

    let entry = match registry.ensure_connected(&host_id, |_| {}).await {
        Ok(entry) => entry,
        Err(err) => {
            let _ = event_tx.send(AcpEvent::Error(err)).await;
            let _ = event_tx.send(AcpEvent::Disconnected).await;
            return;
        }
    };
    let client = Arc::clone(&entry.client);
    let host_name = entry.config.name.clone();
    let agent_id = derive_agent_id(&config);
    let root_agent_id = acp_profiles::root_agent_id(&agent_id, None);
    let local_profiles_dir = acp_profiles::base_profiles_dir();
    let local_home = aera_ui::home_dir();
    let prepared_env = prepare_remote_env_and_profile(
        &config.env,
        &local_profiles_dir,
        local_home.as_deref(),
        &agent_id,
    );
    let sync_mode = registry.sync_mode(&host_id);

    let (remote_session_id, session_handle, rx, is_attach) = if let Some((attach_sid, after_seq)) =
        config.attach_session_id.clone()
    {
        match client.attach_session(attach_sid.clone(), after_seq).await {
            Ok((handle, rx)) => (attach_sid, handle, rx, true),
            Err(err) => {
                let msg = if err.code == RemoteErrorCode::SessionNotFound {
                    format!("Remote session '{attach_sid}' is no longer running on {host_name}.")
                } else {
                    format!("Failed attaching remote session: {err}")
                };
                let _ = event_tx.send(AcpEvent::Error(msg)).await;
                let _ = event_tx.send(AcpEvent::Disconnected).await;
                return;
            }
        }
    } else {
        if let Some((ref profile_id, ref local_dir, ref profile_root)) = prepared_env.profile
            && sync_mode == ProfileSyncMode::BidirectionalSync
            && local_dir.is_dir()
            && let Err(err) = ProfileSyncClient::sync_profile(
                &client,
                local_dir,
                profile_id,
                profile_root,
                sync_mode,
            )
            .await
        {
            let _ = event_tx
                .send(AcpEvent::Error(format!(
                    "Failed syncing profile '{profile_id}' to {host_name}: {err}"
                )))
                .await;
            let _ = event_tx.send(AcpEvent::Disconnected).await;
            return;
        }

        let remote_command = match resolve_remote_command(
            &client,
            &config.command,
            config.agent_version.as_deref(),
            &root_agent_id,
            local_home.as_deref(),
            &host_name,
        )
        .await
        {
            Ok(cmd) => cmd,
            Err(msg) => {
                let _ = event_tx.send(AcpEvent::Error(msg)).await;
                let _ = event_tx.send(AcpEvent::Disconnected).await;
                return;
            }
        };

        let remote_home = client.remote_home();
        resolve_remote_launch_config(
            &mut config,
            remote_command,
            &prepared_env.env,
            remote_home.as_deref(),
        );

        let sys_prompt = config.system_prompt.as_ref().map(|sp| RemoteSystemPrompt {
            text: sp.text.clone(),
            mode: match sp.mode {
                AgentSystemPromptMode::Append => RemoteSystemPromptMode::Append,
                AgentSystemPromptMode::Override => RemoteSystemPromptMode::Override,
            },
        });

        match client
            .start_session(
                agent_id.clone(),
                config.command.clone(),
                config.args.clone(),
                config.env.clone(),
                remote_cwd,
                config.resume_session_id.clone(),
                sys_prompt,
            )
            .await
        {
            Ok((sid, handle, rx)) => (sid, handle, rx, false),
            Err(err) => {
                let _ = event_tx
                    .send(AcpEvent::Error(format!(
                        "Failed starting remote session on {host_name}: {err}"
                    )))
                    .await;
                let _ = event_tx.send(AcpEvent::Disconnected).await;
                return;
            }
        }
    };

    let mut state_rx = client.subscribe_state();
    let mut emitted_connected = false;
    let mut has_explicit_agent_name = false;
    let mut cached_agent_name: Option<String> = Some(agent_id.clone());
    let mut cached_config_options: Vec<SessionConfigOption> = Vec::new();
    let mut cached_supports_embedded_context = false;
    let mut detached = false;

    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(IncomingStreamMsg::Event { seq, tag, payload }) => {
                        let _ = event_tx.send(AcpEvent::SeqUpdated(seq)).await;
                        match tag {
                            StreamEventTag::AcpRawNotification => {
                                if let Ok(notif) = parse_session_notification_json(&payload) {
                                    let _ = event_tx.send(AcpEvent::Notification(notif)).await;
                                }
                            }
                            StreamEventTag::AcpLifecycle => {
                                if let Ok(lifecycle) = serde_json::from_slice::<AcpLifecyclePayload>(&payload) {
                                    match lifecycle {
                                        AcpLifecyclePayload::Connected {
                                            acp_session_id: wire_acp_sid,
                                            agent_name,
                                            config_options,
                                            supports_embedded_context,
                                        } => {
                                            let converted = convert_remote_config_options(config_options);
                                            if agent_name.is_some() {
                                                cached_agent_name.clone_from(&agent_name);
                                                has_explicit_agent_name = true;
                                            }
                                            cached_config_options.clone_from(&converted);
                                            cached_supports_embedded_context = supports_embedded_context;
                                            if !wire_acp_sid.is_empty() {
                                                let _ = event_tx
                                                    .send(AcpEvent::RootSessionAlias(acp_session_id(
                                                        wire_acp_sid,
                                                    )))
                                                    .await;
                                            }
                                            emitted_connected = true;
                                            let _ = event_tx
                                                .send(AcpEvent::Connected {
                                                    session_id: acp_session_id(remote_session_id.clone()),
                                                    agent_name,
                                                    config_options: converted,
                                                    supports_embedded_context,
                                                })
                                                .await;
                                        }
                                        AcpLifecyclePayload::TurnFinished { stop_reason } => {
                                            let _ = event_tx
                                                .send(AcpEvent::TurnFinished { stop_reason })
                                                .await;
                                            // Sync back refreshed OAuth/profile tokens after turn completes.
                                            if sync_mode == ProfileSyncMode::BidirectionalSync
                                                && let Some((ref profile_id, ref local_dir, ref root_id)) = prepared_env.profile
                                            {
                                                let c = Arc::clone(&client);
                                                let dir = local_dir.clone();
                                                let pid = profile_id.clone();
                                                let rid = root_id.clone();
                                                tokio::spawn(async move {
                                                    let _ = ProfileSyncClient::sync_profile(
                                                        &c,
                                                        &dir,
                                                        &pid,
                                                        &rid,
                                                        ProfileSyncMode::BidirectionalSync,
                                                    )
                                                    .await;
                                                });
                                            }
                                        }
                                        AcpLifecyclePayload::ConcurrentPromptRejected {
                                            message,
                                        } => {
                                            let _ = event_tx
                                                .send(AcpEvent::ConcurrentPromptRejected {
                                                    message,
                                                })
                                                .await;
                                        }
                                        AcpLifecyclePayload::AuthRequired {
                                            agent_name,
                                            methods,
                                            error,
                                        } => {
                                            let _ = event_tx
                                                .send(AcpEvent::AuthRequired {
                                                    agent_name,
                                                    methods: convert_remote_auth_methods(methods),
                                                    error,
                                                })
                                                .await;
                                        }
                                        AcpLifecyclePayload::AuthUrl { url } => {
                                            let _ = event_tx.send(AcpEvent::AuthUrl(url)).await;
                                        }
                                        AcpLifecyclePayload::AuthFailed { error } => {
                                            let _ = event_tx.send(AcpEvent::AuthFailed(error)).await;
                                        }
                                        AcpLifecyclePayload::AuthSucceeded => {
                                            let _ = event_tx.send(AcpEvent::AuthSucceeded).await;
                                        }
                                        AcpLifecyclePayload::Error { message } => {
                                            let _ = event_tx.send(AcpEvent::Error(message)).await;
                                        }
                                        AcpLifecyclePayload::Disconnected => {
                                            let _ = event_tx.send(AcpEvent::Disconnected).await;
                                            break;
                                        }
                                    }
                                }
                            }
                            StreamEventTag::AcpFsWrite => {
                                if let Ok(fs_write) = serde_json::from_slice::<AcpFsWritePayload>(&payload) {
                                    let _ = event_tx
                                        .send(AcpEvent::FsWrite {
                                            session_id: fs_write.session_id.map(acp_session_id),
                                            path: fs_write.path,
                                            old_text: fs_write.old_text,
                                            new_text: fs_write.new_text,
                                        })
                                        .await;
                                }
                            }
                            StreamEventTag::AcpPermissionReq => {
                                if let Ok(req) = serde_json::from_slice::<AcpPermissionReqPayload>(&payload) {
                                    let (reply_tx, reply_rx) = async_channel::bounded(1);
                                    let options = convert_remote_permission_options(req.options);
                                    if event_tx
                                        .send(AcpEvent::PermissionPrompt {
                                            session_id: req.session_id.map(acp_session_id),
                                            title: req.title,
                                            tool_kind: req.tool_kind,
                                            detail: req.detail,
                                            options,
                                            reply: reply_tx,
                                        })
                                        .await
                                        .is_ok()
                                    {
                                        let client_reply = Arc::clone(&client);
                                        let sid = remote_session_id.clone();
                                        let perm_req_id = req.permission_req_id;
                                        let ev_tx_err = event_tx.clone();
                                        tokio::spawn(async move {
                                            let option_id = reply_rx.recv().await.ok().flatten();
                                            let idempotency_key = client_reply.next_idempotency_key();
                                            if let Err(err) = client_reply
                                                .call(RpcRequest::SessionPermissionReply {
                                                    idempotency_key,
                                                    session_id: sid,
                                                    permission_req_id: perm_req_id,
                                                    option_id,
                                                })
                                                .await
                                            {
                                                let _ = ev_tx_err
                                                    .send(AcpEvent::Error(format!(
                                                        "Failed delivering permission decision: {err}"
                                                    )))
                                                    .await;
                                            }
                                        });
                                    }
                                }
                            }
                            StreamEventTag::AcpElicitationReq => {
                                if let Ok(req) = serde_json::from_slice::<AcpElicitationReqPayload>(&payload) {
                                    let client_reply = Arc::clone(&client);
                                    let sid = remote_session_id.clone();
                                    let elicit_req_id = req.elicitation_req_id;
                                    let ev_tx_err = event_tx.clone();
                                    if let Some((elicit_sid, parsed)) =
                                        parse_elicitation_request_with_session_json(&req.request_json)
                                    {
                                        let (reply_tx, reply_rx) = async_channel::bounded(1);
                                        if event_tx
                                            .send(AcpEvent::ElicitationPrompt {
                                                session_id: elicit_sid,
                                                request: parsed,
                                                reply: reply_tx,
                                            })
                                            .await
                                            .is_ok()
                                        {
                                            tokio::spawn(async move {
                                                let decision = reply_rx
                                                    .recv()
                                                    .await
                                                    .unwrap_or(ElicitationDecision::Cancel);
                                                let response_json =
                                                    serialize_elicitation_decision_json(decision).ok();
                                                let idempotency_key =
                                                    client_reply.next_idempotency_key();
                                                if let Err(err) = client_reply
                                                    .call(RpcRequest::SessionElicitationReply {
                                                        idempotency_key,
                                                        session_id: sid,
                                                        elicitation_req_id: elicit_req_id,
                                                        response_json,
                                                    })
                                                    .await
                                                {
                                                    let _ = ev_tx_err
                                                        .send(AcpEvent::Error(format!(
                                                            "Failed delivering elicitation decision: {err}"
                                                        )))
                                                        .await;
                                                }
                                            });
                                        }
                                    } else {
                                        tokio::spawn(async move {
                                            let response_json = serialize_elicitation_decision_json(
                                                ElicitationDecision::Decline,
                                            )
                                            .ok();
                                            let idempotency_key = client_reply.next_idempotency_key();
                                            let _ = client_reply
                                                .call(RpcRequest::SessionElicitationReply {
                                                    idempotency_key,
                                                    session_id: sid,
                                                    elicitation_req_id: elicit_req_id,
                                                    response_json,
                                                })
                                                .await;
                                        });
                                    }
                                }
                            }
                            StreamEventTag::AcpElicitationComplete => {
                                if let Ok(done) =
                                    serde_json::from_slice::<AcpElicitationCompletePayload>(&payload)
                                {
                                    let _ = event_tx
                                        .send(AcpEvent::ElicitationCompleted {
                                            elicitation_id: done.elicitation_id,
                                        })
                                        .await;
                                }
                            }
                            StreamEventTag::AcpConfigUpdated => {
                                if let Ok(opts) = serde_json::from_slice::<Vec<RemoteConfigOption>>(&payload) {
                                    let converted = convert_remote_config_options(opts);
                                    cached_config_options.clone_from(&converted);
                                    let _ = event_tx
                                        .send(AcpEvent::ConfigOptionsUpdated(converted))
                                        .await;
                                }
                            }
                            StreamEventTag::ProfileUpdated => {
                                if sync_mode == ProfileSyncMode::BidirectionalSync
                                    && let Some((ref profile_id, ref local_dir, _)) = prepared_env.profile
                                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&payload)
                                    && let Some(rel_path) = val.get("rel_path").and_then(serde_json::Value::as_str)
                                {
                                    let c = Arc::clone(&client);
                                    let dir = local_dir.clone();
                                    let pid = profile_id.clone();
                                    let rel = rel_path.to_string();
                                    tokio::spawn(async move {
                                        let _ = ProfileSyncClient::pull_remote_file(&c, &dir, &pid, &rel, None).await;
                                    });
                                }
                            }
                            StreamEventTag::ReplayComplete => {
                                let mut replay_is_streaming = false;
                                if let Ok(replay) =
                                    serde_json::from_slice::<ReplayCompletePayload>(&payload)
                                {
                                    replay_is_streaming = replay.is_streaming;
                                    if let Some(wire_acp_sid) = replay
                                        .acp_session_id
                                        .filter(|s| !s.is_empty())
                                    {
                                        let _ = event_tx
                                            .send(AcpEvent::RootSessionAlias(acp_session_id(
                                                wire_acp_sid,
                                            )))
                                            .await;
                                    }
                                    if !has_explicit_agent_name
                                        && let Some(name) = replay.agent_name
                                    {
                                        cached_agent_name = Some(name);
                                        has_explicit_agent_name = true;
                                    }
                                    if cached_config_options.is_empty()
                                        && !replay.config_options.is_empty()
                                    {
                                        cached_config_options =
                                            convert_remote_config_options(replay.config_options);
                                    }
                                }
                                if !emitted_connected || is_attach {
                                    emitted_connected = true;
                                    let _ = event_tx
                                        .send(AcpEvent::Connected {
                                            session_id: acp_session_id(remote_session_id.clone()),
                                            agent_name: cached_agent_name.clone(),
                                            config_options: cached_config_options.clone(),
                                            supports_embedded_context:
                                                cached_supports_embedded_context,
                                        })
                                        .await;
                                }
                                if is_attach && replay_is_streaming {
                                    let _ = event_tx
                                        .send(AcpEvent::StreamingChanged(true))
                                        .await;
                                }
                            }
                            StreamEventTag::RepoWatch
                            | StreamEventTag::SearchMatchBatch
                            | StreamEventTag::PtyOutput
                            | StreamEventTag::PtyExited => {}
                        }
                    }
                    Ok(
                        IncomingStreamMsg::Chunk(_)
                        | IncomingStreamMsg::End
                        | IncomingStreamMsg::EndWithPayload(_),
                    ) => {}
                    Ok(IncomingStreamMsg::ServerRestarted) => {
                        let _ = event_tx
                            .send(AcpEvent::Error(format!(
                                "Remote daemon on '{host_name}' restarted; previous session exited."
                            )))
                            .await;
                        let _ = event_tx.send(AcpEvent::Disconnected).await;
                        break;
                    }
                    Ok(IncomingStreamMsg::Failed(err)) => {
                        let _ = event_tx.send(AcpEvent::Error(err.message)).await;
                        let _ = event_tx.send(AcpEvent::Disconnected).await;
                        break;
                    }
                    Ok(IncomingStreamMsg::Closed(reason)) => {
                        let _ = event_tx.send(AcpEvent::Error(reason)).await;
                        let _ = event_tx.send(AcpEvent::Disconnected).await;
                        break;
                    }
                    Err(_) => {
                        let _ = event_tx.send(AcpEvent::Disconnected).await;
                        break;
                    }
                }
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Ok(AcpCommand::Shutdown) | Err(_) => {
                        let _ = client.detach_session(&session_handle).await;
                        detached = true;
                        break;
                    }
                    Ok(AcpCommand::Cancel) => {
                        let c = Arc::clone(&client);
                        let sid = remote_session_id.clone();
                        tokio::spawn(async move {
                            let _ = c
                                .call(RpcRequest::SessionCancel {
                                    session_id: sid,
                                    target_session_id: None,
                                })
                                .await;
                        });
                    }
                    Ok(AcpCommand::CancelSession(target_sid)) => {
                        let c = Arc::clone(&client);
                        let sid = remote_session_id.clone();
                        let target = target_sid.0.to_string();
                        tokio::spawn(async move {
                            let _ = c
                                .call(RpcRequest::SessionCancel {
                                    session_id: sid,
                                    target_session_id: Some(target),
                                })
                                .await;
                        });
                    }
                    Ok(AcpCommand::Authenticate { method_id }) => {
                        if let Err(err) = client
                            .call(RpcRequest::SessionAuthenticate {
                                session_id: remote_session_id.clone(),
                                method_id,
                            })
                            .await
                        {
                            let _ = event_tx
                                .send(AcpEvent::AuthFailed(format!(
                                    "Remote authentication failed: {err}"
                                )))
                                .await;
                        }
                    }
                    Ok(AcpCommand::SetConfigOption { config_id, value }) => {
                        if let Err(err) = client
                            .call(RpcRequest::SessionSetConfig {
                                session_id: remote_session_id.clone(),
                                config_id,
                                value,
                            })
                            .await
                        {
                            let _ = event_tx
                                .send(AcpEvent::Error(format!(
                                    "Failed setting config option: {err}"
                                )))
                                .await;
                        }
                    }
                    Ok(AcpCommand::SendPrompt(blocks)) => {
                        let serialized = match serialize_prompt_blocks(&blocks)
                            .and_then(|vals| serde_json::to_string(&vals).map_err(|e| e.to_string()))
                        {
                            Ok(json) => json,
                            Err(err) => {
                                let _ = event_tx
                                    .send(AcpEvent::Error(format!(
                                        "Failed serializing prompt blocks: {err}"
                                    )))
                                    .await;
                                continue;
                            }
                        };
                        let c = Arc::clone(&client);
                        let sid = remote_session_id.clone();
                        let idempotency_key = c.next_idempotency_key();
                        let ev_tx_err = event_tx.clone();
                        tokio::spawn(async move {
                            if let Err(err) = c
                                .call(RpcRequest::SessionSendPrompt {
                                    idempotency_key,
                                    session_id: sid,
                                    blocks_json: serialized,
                                })
                                .await
                            {
                                let _ = ev_tx_err
                                    .send(AcpEvent::Error(format!("Failed sending prompt: {err}")))
                                    .await;
                            }
                        });
                    }
                }
            }
            changed = state_rx.changed() => {
                if changed.is_err() {
                    continue;
                }
                let state = state_rx.borrow().clone();
                match state {
                    ConnectionState::Reconnecting { attempt, .. } => {
                        let _ = event_tx.send(AcpEvent::Reconnecting { attempt }).await;
                    }
                    ConnectionState::ServerRestarted => {
                        let _ = event_tx
                            .send(AcpEvent::Error(format!(
                                "Remote daemon on '{host_name}' restarted; previous session exited."
                            )))
                            .await;
                        let _ = event_tx.send(AcpEvent::Disconnected).await;
                        break;
                    }
                    ConnectionState::Failed { error } => {
                        let _ = event_tx.send(AcpEvent::Error(error)).await;
                        let _ = event_tx.send(AcpEvent::Disconnected).await;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    if !detached {
        client.unregister_session(&session_handle);
    }
}

fn convert_remote_config_options(raw: Vec<RemoteConfigOption>) -> Vec<SessionConfigOption> {
    raw.into_iter()
        .map(|opt| SessionConfigOption {
            id: opt.id,
            name: opt.name,
            category: opt.category,
            current_value: opt.current_value,
            options: opt
                .options
                .into_iter()
                .map(|o| ConfigOptionValue {
                    value: o.value,
                    name: o.name,
                })
                .collect(),
        })
        .collect()
}

fn convert_remote_auth_methods(raw: Vec<RemoteAuthMethod>) -> Vec<AcpAuthMethod> {
    raw.into_iter()
        .map(|m| AcpAuthMethod {
            id: m.id,
            name: m.name,
            description: m.description,
            kind: match m.kind {
                RemoteAuthMethodKind::Agent => AcpAuthMethodKind::Agent,
                RemoteAuthMethodKind::Terminal { args, env } => {
                    AcpAuthMethodKind::Terminal { args, env }
                }
            },
        })
        .collect()
}

fn convert_remote_permission_options(
    raw: Vec<RemotePermissionOption>,
) -> Vec<PermissionOptionChoice> {
    raw.into_iter()
        .map(|opt| PermissionOptionChoice {
            option_id: opt.option_id,
            name: opt.name,
            kind: match opt.kind {
                RemotePermissionKind::AllowOnce => PermissionKind::AllowOnce,
                RemotePermissionKind::AllowAlways => PermissionKind::AllowAlways,
                RemotePermissionKind::RejectOnce => PermissionKind::RejectOnce,
                RemotePermissionKind::RejectAlways => PermissionKind::RejectAlways,
                RemotePermissionKind::Other => PermissionKind::Other,
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_parses_remote_storage_keys() {
        let key = encode_remote_storage_key("gpu-box", "/srv/work/aera");
        assert_eq!(key, "remote://gpu-box/srv/work/aera");
        assert_eq!(
            parse_remote_storage_key(&key),
            Some(("gpu-box".to_string(), "/srv/work/aera".to_string()))
        );
        assert_eq!(remote_path_display_name("/srv/work/aera/"), "aera");
        assert_eq!(remote_path_display_name("/"), "/");

        let tilde_key = encode_remote_storage_key("gpu-box", "~/repo");
        assert_eq!(tilde_key, "remote://gpu-box~/repo");
        assert_eq!(
            parse_remote_storage_key(&tilde_key),
            Some(("gpu-box".to_string(), "~/repo".to_string()))
        );
    }

    #[test]
    fn remaps_local_profile_env_to_remote_home_preserving_api_keys() {
        let local_home = PathBuf::from("/Users/alice");
        let local_profiles = local_home.join("aera").join("profiles");

        let mut env = BTreeMap::new();
        env.insert(
            "GEMINI_HOME".to_string(),
            "/Users/alice/aera/profiles/antigravity-work".to_string(),
        );
        env.insert(
            "XDG_CONFIG_HOME".to_string(),
            "/Users/alice/.config".to_string(),
        );
        env.insert("ANTHROPIC_API_KEY".to_string(), "sk-ant-secret".to_string());

        let prepared = prepare_remote_env_and_profile(
            &env,
            &local_profiles,
            Some(&local_home),
            "antigravity-acp-work",
        );

        assert_eq!(
            prepared.env.get("GEMINI_HOME").map(String::as_str),
            Some("~/.aera/profiles/antigravity-work")
        );
        assert_eq!(
            prepared.env.get("XDG_CONFIG_HOME").map(String::as_str),
            Some("~/.config")
        );
        assert_eq!(
            prepared.env.get("ANTHROPIC_API_KEY").map(String::as_str),
            Some("sk-ant-secret")
        );
        assert_eq!(
            prepared.profile,
            Some((
                "antigravity-work".to_string(),
                local_profiles.join("antigravity-work"),
                "antigravity-acp".to_string(),
            ))
        );
    }

    #[test]
    fn flush_remote_saves_and_shutdown_bounds_timeout_and_disconnects_client() {
        #[derive(Debug)]
        struct AlwaysFailTransport;

        impl aera_remote::client::ProxyTransportFactory for AlwaysFailTransport {
            fn spawn_proxy(
                &self,
                _mode: aera_remote::client::ProxySpawnMode,
            ) -> BoxFuture<'static, anyhow::Result<aera_remote::client::ProxyTransportProcess>>
            {
                Box::pin(async { anyhow::bail!("offline transport") })
            }
        }

        let rt = tokio_runtime().expect("tokio runtime");
        rt.block_on(async {
            let cfg = RemoteHostConfig::local_test("quit-test");
            let client = RemoteHostClient::connect(
                cfg.clone(),
                Arc::new(AlwaysFailTransport),
                ClientOptions {
                    initial_backoff: Duration::from_secs(30),
                    max_backoff: Duration::from_secs(30),
                    ..ClientOptions::default()
                },
            )
            .expect("connect");

            let entry = HostRuntimeEntry {
                config: cfg,
                control_socket: PathBuf::from("/tmp/unused-quit-test.sock"),
                client: Arc::clone(&client),
                daemon_info: RemoteDaemonInfo {
                    platform: RemotePlatform::current(),
                    remote_home: "/tmp".to_string(),
                    bin_path: "/tmp/aera-remote".to_string(),
                    installed_version: None,
                    matches_expected: true,
                },
            };
            let save = PendingRemoteSave {
                client: Arc::clone(&client),
                remote_path: "/tmp/dirty.rs".to_string(),
                content: "fn main() {}".to_string(),
                expected_sha256: None,
            };

            let started = std::time::Instant::now();
            flush_remote_saves_and_shutdown(
                vec![save],
                vec![entry],
                Duration::from_millis(120),
                Duration::from_millis(500),
            )
            .await;
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "quit flush + shutdown must stay bounded even on an offline host (took {:?})",
                started.elapsed()
            );
            assert_eq!(client.state(), ConnectionState::Disconnected);
        });
    }

    #[test]
    fn validate_remote_probed_command_rejects_incompatible_entrypoint_version() {
        let old_remote = RemoteInstalledAgentStatus {
            agent_id: "antigravity-acp".to_string(),
            installed: true,
            version: Some("1.5.2".to_string()),
            command: Some(
                "/root/.aera/agent-bins/antigravity-acp/1.5.2/agy_acp_server.par".to_string(),
            ),
        };
        let err = validate_remote_probed_command(
            &old_remote,
            "antigravity",
            Some("1.5.29"),
            "antigravity-acp",
            "agy",
        )
        .expect("installed result")
        .expect_err("must reject incompatible binary entrypoint");
        assert!(err.contains("1.5.2"));
        assert!(err.contains("1.5.29"));
        assert!(err.contains("Host Agents"));

        let matching_remote = RemoteInstalledAgentStatus {
            agent_id: "antigravity-acp".to_string(),
            installed: true,
            version: Some("1.5.29".to_string()),
            command: Some("/root/.aera/agent-bins/antigravity-acp/1.5.29/antigravity".to_string()),
        };
        assert_eq!(
            validate_remote_probed_command(
                &matching_remote,
                "antigravity",
                Some("1.5.29"),
                "antigravity-acp",
                "agy",
            ),
            Some(Ok(
                "/root/.aera/agent-bins/antigravity-acp/1.5.29/antigravity".to_string()
            ))
        );
    }

    #[test]
    fn resolve_remote_launch_config_expands_remote_home_and_applies_profile_spec() {
        let mut prepared_env = BTreeMap::new();
        prepared_env.insert(
            "GEMINI_HOME".to_string(),
            "~/.aera/profiles/antigravity-acp-work".to_string(),
        );
        let mut cfg = AcpLaunchConfig {
            agent_id: Some("antigravity-acp-work".to_string()),
            agent_version: Some("1.5.29".to_string()),
            command: "/Users/alice/aera/bin/antigravity-acp/1.5.29/antigravity".to_string(),
            args: vec!["acp".to_string(), "--process-per-session".to_string()],
            env: BTreeMap::new(),
            cwd: PathBuf::from("remote://gpu-box/srv/repo"),
            remote_cwd: Some("/srv/repo".to_string()),
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: aera_agent_chat::AcpTransport::Local,
        };
        resolve_remote_launch_config(
            &mut cfg,
            "/home/ubuntu/.aera/agent-bins/antigravity-acp/1.5.29/antigravity".to_string(),
            &prepared_env,
            Some("/home/ubuntu"),
        );

        assert_eq!(
            cfg.env.get("GEMINI_HOME").map(String::as_str),
            Some("/home/ubuntu/.aera/profiles/antigravity-acp-work")
        );
        assert_eq!(
            cfg.env
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            cfg.args,
            vec![
                "acp".to_string(),
                "--process-per-session".to_string(),
                "--gemini-dir".to_string(),
                "/home/ubuntu/.aera/profiles/antigravity-acp-work".to_string(),
            ]
        );
    }
}
