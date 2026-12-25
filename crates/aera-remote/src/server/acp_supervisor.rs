//! Server-side ACP agent supervisor, local FS tool execution, and parked permissions.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthMethod, AuthMethodId, AuthenticateRequest, CancelNotification, ClientCapabilities,
    ClientSessionCapabilities, CompactionCapabilities, CompleteElicitationNotification,
    ContentBlock, CreateElicitationRequest, CreateElicitationResponse, ElicitationAction,
    ElicitationCapabilities, ElicitationFormCapabilities, ElicitationUrlCapabilities,
    FileSystemCapabilities, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    NoticeCapabilities, PermissionOptionKind, PromptRequest, ReadTextFileRequest,
    ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigId, SessionConfigKind,
    SessionConfigOption as AcpSchemaConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionConfigValueId, SessionId,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SubagentCapabilities,
    SystemPrompt, SystemPromptMode, TextContent, ToolCallUpdateFields, ToolKind,
    WriteTextFileRequest, WriteTextFileResponse,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, ErrorCode, LineDirection};
use anyhow::anyhow;
use bytes::Bytes;
use futures::FutureExt as _;
use serde::Serialize;

use crate::protocol::rpc::{
    RemoteError, RemoteErrorCode, RemoteSessionStatus, RemoteSessionSummary, RemoteSystemPrompt,
    RemoteSystemPromptMode,
};
use crate::protocol::stream::{
    AcpElicitationCompletePayload, AcpElicitationReqPayload, AcpFsWritePayload,
    AcpLifecyclePayload, AcpPermissionReqPayload, RemoteAuthMethod, RemoteAuthMethodKind,
    RemoteConfigOption, RemoteConfigOptionValue, RemotePermissionKind, RemotePermissionOption,
    ReplayCompletePayload, StreamEventTag,
};
use crate::server::event_log::{LoggedEvent, SessionEventLog};

#[derive(Debug, Clone)]
pub enum LocalAcpCommand {
    Authenticate { method_id: String },
    SendPrompt { blocks_json: String },
    Cancel,
    CancelSession { target_session_id: String },
    SetConfigOption { config_id: String, value: String },
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum SupervisorStreamItem {
    Event(LoggedEvent),
    ReplayComplete(ReplayCompletePayload),
}

struct PendingPermissionEntry {
    responder: tokio::sync::oneshot::Sender<Option<String>>,
}

struct PendingElicitationEntry {
    responder: tokio::sync::oneshot::Sender<Option<String>>,
}

pub struct ManagedAcpSession {
    pub session_id: String,
    pub agent_id: String,
    pub remote_cwd: String,
    acp_session_id: Mutex<Option<String>>,
    agent_name: Mutex<Option<String>>,
    config_options: Mutex<Vec<RemoteConfigOption>>,
    status: AtomicU8,
    prompt_in_flight: AtomicBool,
    pub cmd_tx: async_channel::Sender<LocalAcpCommand>,
    event_log: Mutex<SessionEventLog>,
    pending_permissions: Mutex<HashMap<u64, PendingPermissionEntry>>,
    pending_elicitations: Mutex<HashMap<u64, PendingElicitationEntry>>,
    subscribers: Mutex<HashMap<u64, async_channel::Sender<SupervisorStreamItem>>>,
    next_perm_req_id: Arc<AtomicU64>,
}

impl std::fmt::Debug for ManagedAcpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedAcpSession")
            .field("session_id", &self.session_id)
            .field("agent_id", &self.agent_id)
            .field("remote_cwd", &self.remote_cwd)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl ManagedAcpSession {
    #[must_use]
    pub fn status(&self) -> RemoteSessionStatus {
        RemoteSessionStatus::try_from(self.status.load(Ordering::Acquire))
            .unwrap_or(RemoteSessionStatus::Exited)
    }

    fn set_status(&self, status: RemoteSessionStatus) {
        self.status.store(status as u8, Ordering::Release);
    }

    #[must_use]
    pub fn summary(&self) -> RemoteSessionSummary {
        let head_seq = self.event_log.lock().map_or(0, |g| g.head_seq());
        let pending_permissions = self.pending_permissions.lock().map_or(0, |g| g.len())
            + self.pending_elicitations.lock().map_or(0, |g| g.len());
        let agent_name = self.agent_name.lock().ok().and_then(|g| g.clone());

        RemoteSessionSummary {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            agent_name,
            remote_cwd: self.remote_cwd.clone(),
            status: self.status(),
            head_seq,
            pending_permissions,
        }
    }

    /// Appends an event to `event_log` and fans it out to all live subscribers in strict `seq` order.
    ///
    /// Lock ordering invariant: ALWAYS `event_log` -> `subscribers`.
    pub(crate) fn emit_raw(&self, tag: StreamEventTag, payload: impl Into<Bytes>) {
        let Ok(mut log) = self.event_log.lock() else {
            return;
        };
        let Ok(event) = log.append(tag, payload) else {
            return;
        };
        let Ok(mut subs) = self.subscribers.lock() else {
            return;
        };
        subs.retain(|_, tx| {
            tx.try_send(SupervisorStreamItem::Event(event.clone()))
                .is_ok()
        });
    }

    pub(crate) fn emit_json<T: Serialize>(&self, tag: StreamEventTag, value: &T) {
        if let Ok(bytes) = serde_json::to_vec(value) {
            self.emit_raw(tag, bytes);
        }
    }

    /// Attaches a subscriber, queuing `after_seq..=head_seq` + `ReplayComplete` atomically
    /// before releasing locks so zero events can be missed or duplicated.
    pub fn attach_subscriber(
        &self,
        stream_id: u64,
        after_seq: u64,
        tx: async_channel::Sender<SupervisorStreamItem>,
    ) -> anyhow::Result<u64> {
        let log = self
            .event_log
            .lock()
            .map_err(|_| anyhow!("event_log mutex poisoned"))?;
        let mut subs = self
            .subscribers
            .lock()
            .map_err(|_| anyhow!("subscribers mutex poisoned"))?;

        let head_seq = log.head_seq();
        let missed = log.read_after(after_seq)?;
        for ev in missed {
            if tx.try_send(SupervisorStreamItem::Event(ev)).is_err() {
                return Ok(head_seq);
            }
        }
        let agent_name = self.agent_name.lock().ok().and_then(|g| g.clone());
        let config_options = self.config_options.lock().map_or_default(|g| g.clone());
        let is_streaming = matches!(
            self.status(),
            RemoteSessionStatus::Streaming | RemoteSessionStatus::NeedsAttention
        );
        let acp_session_id = self.acp_session_id.lock().ok().and_then(|g| g.clone());
        let _ = tx.try_send(SupervisorStreamItem::ReplayComplete(
            ReplayCompletePayload {
                after_seq,
                head_seq,
                acp_session_id,
                agent_name,
                config_options,
                is_streaming,
            },
        ));
        subs.insert(stream_id, tx);
        Ok(head_seq)
    }

    pub fn detach_subscriber(&self, stream_id: u64) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.remove(&stream_id);
        }
    }

    fn update_attention_status_if_clear(&self) {
        let perms_empty = self.pending_permissions.lock().is_ok_and(|g| g.is_empty());
        let elicits_empty = self.pending_elicitations.lock().is_ok_and(|g| g.is_empty());
        if perms_empty && elicits_empty && self.status() == RemoteSessionStatus::NeedsAttention {
            let next = if self.prompt_in_flight.load(Ordering::Acquire) {
                RemoteSessionStatus::Streaming
            } else {
                RemoteSessionStatus::Idle
            };
            self.set_status(next);
        }
    }

    pub fn reply_permission(
        &self,
        permission_req_id: u64,
        option_id: Option<String>,
    ) -> Result<(), RemoteError> {
        let entry = {
            let mut pending = self.pending_permissions.lock().map_err(|_| {
                RemoteError::new(RemoteErrorCode::Internal, "pending_permissions poisoned")
            })?;
            pending.remove(&permission_req_id)
        };
        self.update_attention_status_if_clear();

        let Some(entry) = entry else {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                format!("permission request {permission_req_id} not found or already resolved"),
            ));
        };
        let _ = entry.responder.send(option_id);
        Ok(())
    }

    fn park_permission(&self) -> (u64, tokio::sync::oneshot::Receiver<Option<String>>) {
        let req_id = self.next_perm_req_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Ok(mut pending) = self.pending_permissions.lock() {
            pending.insert(req_id, PendingPermissionEntry { responder: tx });
        }
        self.set_status(RemoteSessionStatus::NeedsAttention);
        (req_id, rx)
    }

    pub fn reply_elicitation(
        &self,
        elicitation_req_id: u64,
        response_json: Option<String>,
    ) -> Result<(), RemoteError> {
        let entry = {
            let mut pending = self.pending_elicitations.lock().map_err(|_| {
                RemoteError::new(RemoteErrorCode::Internal, "pending_elicitations poisoned")
            })?;
            pending.remove(&elicitation_req_id)
        };
        self.update_attention_status_if_clear();

        let Some(entry) = entry else {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                format!("elicitation request {elicitation_req_id} not found or already resolved"),
            ));
        };
        let _ = entry.responder.send(response_json);
        Ok(())
    }

    fn park_elicitation(&self) -> (u64, tokio::sync::oneshot::Receiver<Option<String>>) {
        let req_id = self.next_perm_req_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Ok(mut pending) = self.pending_elicitations.lock() {
            pending.insert(req_id, PendingElicitationEntry { responder: tx });
        }
        self.set_status(RemoteSessionStatus::NeedsAttention);
        (req_id, rx)
    }

    fn clear_pending_requests(&self) {
        if let Ok(mut pending) = self.pending_permissions.lock() {
            for (_, entry) in pending.drain() {
                let _ = entry.responder.send(None);
            }
        }
        if let Ok(mut pending) = self.pending_elicitations.lock() {
            for (_, entry) in pending.drain() {
                let _ = entry.responder.send(None);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct StartSessionParams {
    pub agent_id: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub remote_cwd: String,
    pub resume_session_id: Option<String>,
    pub system_prompt: Option<RemoteSystemPrompt>,
}

#[derive(Debug)]
pub struct SessionSupervisor {
    boot_id: u64,
    remote_home: String,
    sessions_dir: PathBuf,
    sessions: Mutex<HashMap<String, Arc<ManagedAcpSession>>>,
    next_session_num: AtomicU64,
    next_perm_req_id: Arc<AtomicU64>,
}

impl SessionSupervisor {
    #[must_use]
    pub fn new(boot_id: u64, remote_home: String, sessions_dir: PathBuf) -> Self {
        Self {
            boot_id,
            remote_home,
            sessions_dir,
            sessions: Mutex::new(HashMap::new()),
            next_session_num: AtomicU64::new(1),
            next_perm_req_id: Arc::new(AtomicU64::new(0)),
        }
    }

    #[must_use]
    pub fn list_sessions(&self) -> Vec<RemoteSessionSummary> {
        let Ok(guard) = self.sessions.lock() else {
            return Vec::new();
        };
        guard.values().map(|s| s.summary()).collect()
    }

    #[must_use]
    pub fn get_session(&self, session_id: &str) -> Option<Arc<ManagedAcpSession>> {
        self.sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned())
    }

    pub fn start_session(
        &self,
        params: StartSessionParams,
        initial_stream: Option<(u64, async_channel::Sender<SupervisorStreamItem>)>,
    ) -> anyhow::Result<Arc<ManagedAcpSession>> {
        let num = self.next_session_num.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("rsess-{}-{num}", self.boot_id);
        let wal_path = self.sessions_dir.join(format!("{session_id}.wal"));
        let event_log = SessionEventLog::create(&wal_path)?;

        let expanded_cwd = expand_remote_tilde(&params.remote_cwd, &self.remote_home);
        let mut expanded_env = BTreeMap::new();
        for (k, v) in params.env {
            expanded_env.insert(k, expand_remote_tilde(&v, &self.remote_home));
        }
        let expanded_command = expand_remote_tilde(&params.command, &self.remote_home);

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let session = Arc::new(ManagedAcpSession {
            session_id: session_id.clone(),
            agent_id: params.agent_id,
            remote_cwd: expanded_cwd.clone(),
            acp_session_id: Mutex::new(None),
            agent_name: Mutex::new(None),
            config_options: Mutex::new(Vec::new()),
            status: AtomicU8::new(RemoteSessionStatus::Connecting as u8),
            prompt_in_flight: AtomicBool::new(false),
            cmd_tx,
            event_log: Mutex::new(event_log),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_elicitations: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(HashMap::new()),
            next_perm_req_id: Arc::clone(&self.next_perm_req_id),
        });

        if let Some((stream_id, tx)) = initial_stream {
            let _ = session.attach_subscriber(stream_id, 0, tx)?;
        }

        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| anyhow!("sessions mutex poisoned"))?;
            guard.insert(session_id, Arc::clone(&session));
        }

        let session_bg = Arc::clone(&session);
        let launch_cfg = SupervisorLaunchConfig {
            command: expanded_command,
            args: params.args,
            env: expanded_env,
            cwd: PathBuf::from(expanded_cwd),
            resume_session_id: params.resume_session_id,
            system_prompt: params.system_prompt,
        };
        tokio::spawn(async move {
            run_supervised_acp(session_bg, launch_cfg, cmd_rx).await;
        });

        Ok(session)
    }

    pub fn kill_session(&self, session_id: &str) -> Result<(), RemoteError> {
        let session = self.get_session(session_id).ok_or_else(|| {
            RemoteError::new(
                RemoteErrorCode::SessionNotFound,
                format!("session {session_id} not found"),
            )
        })?;
        let _ = session.cmd_tx.try_send(LocalAcpCommand::Shutdown);
        session.set_status(RemoteSessionStatus::Exited);
        session.clear_pending_requests();
        Ok(())
    }
}

#[must_use]
pub fn expand_remote_tilde(input: &str, remote_home: &str) -> String {
    if input == "~" {
        return remote_home.to_string();
    }
    if let Some(rest) = input.strip_prefix("~/") {
        let base = remote_home.trim_end_matches('/');
        return format!("{base}/{rest}");
    }
    input.to_string()
}

struct SupervisorLaunchConfig {
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    resume_session_id: Option<String>,
    system_prompt: Option<RemoteSystemPrompt>,
}

fn is_agy_acp_server(command: &str) -> bool {
    Path::new(command)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == "agy_acp_server.par" || name.starts_with("agy_acp_server"))
}

fn has_uid_flag(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--uid" || arg.starts_with("--uid="))
}

fn normalize_agent_launch_args(
    command: &str,
    args: &[String],
    running_as_root: bool,
) -> Vec<String> {
    let mut normalized = args.to_vec();
    if running_as_root && is_agy_acp_server(command) && !has_uid_flag(args) {
        normalized.push("--uid=".to_string());
    }
    normalized
}

fn is_effective_root() -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let mut cols = rest.split_whitespace();
                let _real = cols.next();
                if let Some(effective) = cols.next() {
                    return effective == "0";
                }
            }
        }
    }
    #[cfg(unix)]
    {
        std::env::var("EUID").ok().as_deref() == Some("0")
            || std::env::var("UID").ok().as_deref() == Some("0")
            || std::env::var("USER").ok().as_deref() == Some("root")
    }
    #[cfg(not(unix))]
    {
        false
    }
}

async fn run_supervised_acp(
    session: Arc<ManagedAcpSession>,
    config: SupervisorLaunchConfig,
    cmd_rx: async_channel::Receiver<LocalAcpCommand>,
) {
    for (key, val) in &config.env {
        let trimmed = val.trim();
        if !trimmed.is_empty()
            && (key.ends_with("_HOME")
                || key.ends_with("_DIR")
                || trimmed.contains("/.aera/profiles/"))
        {
            let _ = std::fs::create_dir_all(trimmed);
        }
    }
    let launch_args =
        normalize_agent_launch_args(&config.command, &config.args, is_effective_root());
    let agent_cfg = AcpAgentConfig::new(config.command.clone())
        .args(launch_args)
        .envs(config.env.clone());

    let auth_active = Arc::new(AtomicBool::new(false));
    let auth_active_dbg = Arc::clone(&auth_active);
    let session_dbg = Arc::clone(&session);
    let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
    let stderr_tail_dbg = Arc::clone(&stderr_tail);
    let agent = AcpAgent::new(agent_cfg).with_debug(move |line, direction| {
        if direction == LineDirection::Stderr {
            push_stderr_line(&stderr_tail_dbg, line);
            if auth_active_dbg.load(Ordering::Relaxed)
                && let Some(url) = extract_first_http_url(line)
            {
                session_dbg.emit_json(
                    StreamEventTag::AcpLifecycle,
                    &AcpLifecyclePayload::AuthUrl { url },
                );
            }
        }
    });

    let session_notif = Arc::clone(&session);
    let session_elicit_complete = Arc::clone(&session);
    let session_perm = Arc::clone(&session);
    let session_elicit = Arc::clone(&session);
    let session_fs = Arc::clone(&session);
    let session_drive = Arc::clone(&session);
    let auth_active_conn = Arc::clone(&auth_active);

    let result = agent_client_protocol::Client
        .v1()
        .name("aera-remote")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                if let SessionUpdate::ConfigOptionUpdate(ref update) = notification.update {
                    let is_root = session_notif
                        .acp_session_id
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .is_some_and(|root| root == notification.session_id.0.as_ref());
                    if is_root {
                        let converted = convert_acp_config_options(&update.config_options);
                        if let Ok(mut guard) = session_notif.config_options.lock() {
                            guard.clone_from(&converted);
                        }
                        session_notif.emit_json(StreamEventTag::AcpConfigUpdated, &converted);
                    }
                }
                // Serialize once into raw JSON bytes; forward without double JSON encoding.
                if let Ok(raw_json) = serde_json::to_vec(&notification) {
                    session_notif.emit_raw(StreamEventTag::AcpRawNotification, raw_json);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            async move |notification: CompleteElicitationNotification, _cx| {
                session_elicit_complete.emit_json(
                    StreamEventTag::AcpElicitationComplete,
                    &AcpElicitationCompletePayload {
                        elicitation_id: notification.elicitation_id.0.to_string(),
                    },
                );
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: CreateElicitationRequest, responder, _cx| {
                let Ok(request_json) = serde_json::to_string(&request) else {
                    return responder
                        .respond(CreateElicitationResponse::new(ElicitationAction::Decline));
                };
                let (elicitation_req_id, reply_rx) = session_elicit.park_elicitation();
                session_elicit.emit_json(
                    StreamEventTag::AcpElicitationReq,
                    &AcpElicitationReqPayload {
                        elicitation_req_id,
                        request_json,
                    },
                );
                match reply_rx.await {
                    Ok(Some(raw_json)) => {
                        if let Ok(resp) =
                            serde_json::from_str::<CreateElicitationResponse>(&raw_json)
                        {
                            responder.respond(resp)
                        } else {
                            responder
                                .respond(CreateElicitationResponse::new(ElicitationAction::Cancel))
                        }
                    }
                    _ => {
                        responder.respond(CreateElicitationResponse::new(ElicitationAction::Cancel))
                    }
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _cx| {
                let title = request
                    .tool_call
                    .fields
                    .title
                    .clone()
                    .unwrap_or_else(|| "Permission Request".to_string());
                let tool_kind = permission_tool_kind_label(request.tool_call.fields.kind);
                let detail = extract_permission_detail(&request.tool_call.fields, &title);
                let options: Vec<RemotePermissionOption> = request
                    .options
                    .iter()
                    .map(|opt| RemotePermissionOption {
                        option_id: opt.option_id.0.to_string(),
                        name: opt.name.clone(),
                        kind: map_permission_kind(opt.kind),
                    })
                    .collect();

                let (permission_req_id, reply_rx) = session_perm.park_permission();
                session_perm.emit_json(
                    StreamEventTag::AcpPermissionReq,
                    &AcpPermissionReqPayload {
                        permission_req_id,
                        session_id: Some(request.session_id.0.to_string()),
                        title,
                        tool_kind,
                        detail,
                        options,
                    },
                );

                match reply_rx.await {
                    Ok(Some(option_id)) => responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            option_id,
                        )),
                    )),
                    _ => responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    )),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ReadTextFileRequest, responder, _cx| {
                let raw = read_local_text_file(&request.path).await?;
                let content = slice_file_lines(&raw, request.line, request.limit);
                responder.respond(ReadTextFileResponse::new(content))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: WriteTextFileRequest, responder, _cx| {
                let old_text = write_local_text_file(&request.path, &request.content).await?;
                session_fs.emit_json(
                    StreamEventTag::AcpFsWrite,
                    &AcpFsWritePayload {
                        session_id: Some(request.session_id.0.to_string()),
                        path: request.path.to_string_lossy().to_string(),
                        old_text,
                        new_text: request.content,
                    },
                );
                responder.respond(WriteTextFileResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            drive_supervised_connection(session_drive, connection, config, cmd_rx, auth_active_conn)
                .await
        })
        .await;

    if let Err(err) = result {
        let tail = take_stderr_tail(&stderr_tail);
        session.emit_json(
            StreamEventTag::AcpLifecycle,
            &AcpLifecyclePayload::Error {
                message: format_acp_connection_error(&err, tail.as_deref()),
            },
        );
    }
    session.set_status(RemoteSessionStatus::Exited);
    session.clear_pending_requests();
    session.emit_json(
        StreamEventTag::AcpLifecycle,
        &AcpLifecyclePayload::Disconnected,
    );
}

enum EstablishSessionError {
    AuthRequired(String),
    Fatal(agent_client_protocol::Error),
}

async fn establish_session(
    connection: &ConnectionTo<Agent>,
    config: &SupervisorLaunchConfig,
    supports_load: bool,
    native_system_prompt: Option<SystemPrompt>,
    fallback_prompt: Option<String>,
) -> Result<(SessionId, Vec<RemoteConfigOption>, Option<String>), EstablishSessionError> {
    if let Some(ref resume_id) = config.resume_session_id
        && supports_load
    {
        let mut req =
            LoadSessionRequest::new(SessionId::new(resume_id.clone()), config.cwd.clone());
        if let Some(sys) = native_system_prompt.clone() {
            req = req.system_prompt(sys);
        }
        match connection.send_request(req).block_task().await {
            Ok(resp) => {
                return Ok((
                    SessionId::new(resume_id.clone()),
                    resp.config_options
                        .as_deref()
                        .map_or_default(convert_acp_config_options),
                    None,
                ));
            }
            Err(err) if is_auth_required_error(&err) => {
                return Err(EstablishSessionError::AuthRequired(format_acp_error(&err)));
            }
            Err(_) => {}
        }
    }

    let mut new_req = NewSessionRequest::new(config.cwd.clone());
    if let Some(sys) = native_system_prompt {
        new_req = new_req.system_prompt(sys);
    }
    match connection.send_request(new_req).block_task().await {
        Ok(new_resp) => {
            let opts = new_resp
                .config_options
                .as_deref()
                .map_or_default(convert_acp_config_options);
            Ok((new_resp.session_id, opts, fallback_prompt))
        }
        Err(err) if is_auth_required_error(&err) => {
            Err(EstablishSessionError::AuthRequired(format_acp_error(&err)))
        }
        Err(err) => Err(EstablishSessionError::Fatal(err)),
    }
}

async fn drive_supervised_connection(
    session: Arc<ManagedAcpSession>,
    connection: ConnectionTo<Agent>,
    config: SupervisorLaunchConfig,
    cmd_rx: async_channel::Receiver<LocalAcpCommand>,
    auth_active: Arc<AtomicBool>,
) -> Result<(), agent_client_protocol::Error> {
    let capabilities = ClientCapabilities::new()
        .fs(FileSystemCapabilities::new()
            .read_text_file(true)
            .write_text_file(true))
        .elicitation(
            ElicitationCapabilities::new()
                .form(ElicitationFormCapabilities::new())
                .url(ElicitationUrlCapabilities::new()),
        )
        .subagents(SubagentCapabilities::new())
        .session(
            ClientSessionCapabilities::new()
                .compaction(CompactionCapabilities::new())
                .notices(NoticeCapabilities::new()),
        );
    let init_resp = connection
        .send_request(InitializeRequest::new(ProtocolVersion::V1).client_capabilities(capabilities))
        .block_task()
        .await?;

    let agent_name = init_resp.agent_info.map(|info| {
        info.title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(info.name)
    });
    if let Ok(mut guard) = session.agent_name.lock() {
        (*guard).clone_from(&agent_name);
    }

    let supports_load = init_resp.agent_capabilities.load_session;
    let supports_embedded_context = init_resp
        .agent_capabilities
        .prompt_capabilities
        .embedded_context;
    let advertised_methods = convert_auth_methods(&init_resp.auth_methods);
    let sys_caps = init_resp
        .agent_capabilities
        .session_capabilities
        .system_prompt
        .as_ref();
    let supports_system_prompt = sys_caps.is_some();
    let supports_override = sys_caps
        .and_then(|c| c.mode.as_ref())
        .and_then(|m| m.override_.as_ref())
        .is_some();
    let (native_system_prompt, fallback_prompt) = resolve_acp_system_prompt(
        config.system_prompt.as_ref(),
        supports_system_prompt,
        supports_override,
    );

    let mut had_auth_attempt = false;
    let (acp_session_id, config_options, mut pending_fallback_prompt) = loop {
        match establish_session(
            &connection,
            &config,
            supports_load,
            native_system_prompt.clone(),
            fallback_prompt.clone(),
        )
        .await
        {
            Ok(res) => break res,
            Err(EstablishSessionError::Fatal(err)) => return Err(err),
            Err(EstablishSessionError::AuthRequired(reason)) => {
                session.set_status(RemoteSessionStatus::NeedsAttention);
                let methods = fallback_auth_methods(advertised_methods.clone());
                let detail = auth_required_detail(&reason, had_auth_attempt);
                session.emit_json(
                    StreamEventTag::AcpLifecycle,
                    &AcpLifecyclePayload::AuthRequired {
                        agent_name: agent_name.clone(),
                        methods,
                        error: detail,
                    },
                );

                loop {
                    let Ok(cmd) = cmd_rx.recv().await else {
                        return Ok(());
                    };
                    match cmd {
                        LocalAcpCommand::Shutdown => return Ok(()),
                        LocalAcpCommand::Authenticate { method_id } => {
                            auth_active.store(true, Ordering::Relaxed);
                            let req = AuthenticateRequest::new(AuthMethodId::new(method_id));
                            let auth_raw =
                                std::pin::pin!(connection.send_request(req).block_task());
                            let mut auth_fut = auth_raw.fuse();
                            let mut retry_session = false;
                            let mut shutdown = false;

                            loop {
                                let next_cmd_raw = std::pin::pin!(cmd_rx.recv());
                                let mut next_cmd_fut = next_cmd_raw.fuse();
                                futures::select! {
                                    res = auth_fut => {
                                        auth_active.store(false, Ordering::Relaxed);
                                        match res {
                                            Ok(_) => {
                                                had_auth_attempt = true;
                                                session.emit_json(
                                                    StreamEventTag::AcpLifecycle,
                                                    &AcpLifecyclePayload::AuthSucceeded,
                                                );
                                                retry_session = true;
                                            }
                                            Err(err) => {
                                                session.emit_json(
                                                    StreamEventTag::AcpLifecycle,
                                                    &AcpLifecyclePayload::AuthFailed {
                                                        error: format_acp_error(&err),
                                                    },
                                                );
                                            }
                                        }
                                        break;
                                    }
                                    next_cmd = next_cmd_fut => {
                                        match next_cmd {
                                            Ok(LocalAcpCommand::Shutdown | LocalAcpCommand::Cancel) | Err(_) => {
                                                auth_active.store(false, Ordering::Relaxed);
                                                shutdown = true;
                                                break;
                                            }
                                            Ok(
                                                LocalAcpCommand::Authenticate { .. }
                                                | LocalAcpCommand::CancelSession { .. }
                                                | LocalAcpCommand::SendPrompt { .. }
                                                | LocalAcpCommand::SetConfigOption { .. },
                                            ) => {}
                                        }
                                    }
                                }
                            }

                            if shutdown {
                                return Ok(());
                            }
                            if retry_session {
                                break;
                            }
                        }
                        LocalAcpCommand::Cancel
                        | LocalAcpCommand::CancelSession { .. }
                        | LocalAcpCommand::SendPrompt { .. }
                        | LocalAcpCommand::SetConfigOption { .. } => {}
                    }
                }
            }
        }
    };

    if let Ok(mut guard) = session.acp_session_id.lock() {
        *guard = Some(acp_session_id.0.to_string());
    }
    if let Ok(mut guard) = session.config_options.lock() {
        guard.clone_from(&config_options);
    }
    session.set_status(RemoteSessionStatus::Idle);
    session.emit_json(
        StreamEventTag::AcpLifecycle,
        &AcpLifecyclePayload::Connected {
            acp_session_id: acp_session_id.0.to_string(),
            agent_name,
            config_options,
            supports_embedded_context,
        },
    );

    while let Ok(cmd) = cmd_rx.recv().await {
        match cmd {
            LocalAcpCommand::Shutdown => break,
            LocalAcpCommand::Cancel => {
                let _ =
                    connection.send_notification(CancelNotification::new(acp_session_id.clone()));
            }
            LocalAcpCommand::CancelSession { target_session_id } => {
                let _ = connection
                    .send_notification(CancelNotification::new(SessionId::new(target_session_id)));
            }
            LocalAcpCommand::SetConfigOption { config_id, value } => {
                let req = SetSessionConfigOptionRequest::new(
                    acp_session_id.clone(),
                    SessionConfigId::new(config_id),
                    SessionConfigOptionValue::from(SessionConfigValueId::new(value)),
                );
                match connection.send_request(req).block_task().await {
                    Ok(resp) => {
                        let converted = convert_acp_config_options(&resp.config_options);
                        if let Ok(mut guard) = session.config_options.lock() {
                            guard.clone_from(&converted);
                        }
                        session.emit_json(StreamEventTag::AcpConfigUpdated, &converted);
                    }
                    Err(err) => {
                        session.emit_json(
                            StreamEventTag::AcpLifecycle,
                            &AcpLifecyclePayload::Error {
                                message: format!(
                                    "Failed to update config option: {}",
                                    format_acp_error(&err)
                                ),
                            },
                        );
                    }
                }
            }
            LocalAcpCommand::SendPrompt { blocks_json } => {
                let Ok(mut blocks) = serde_json::from_str::<Vec<ContentBlock>>(&blocks_json) else {
                    session.emit_json(
                        StreamEventTag::AcpLifecycle,
                        &AcpLifecyclePayload::Error {
                            message: "Invalid prompt ContentBlock JSON payload".to_string(),
                        },
                    );
                    continue;
                };
                if let Some(prompt) = pending_fallback_prompt.take() {
                    blocks = prepend_fallback_system_prompt(&prompt, blocks);
                }
                session.prompt_in_flight.store(true, Ordering::Release);
                session.set_status(RemoteSessionStatus::Streaming);
                let req = PromptRequest::new(acp_session_id.clone(), blocks);
                let prompt_raw = std::pin::pin!(connection.send_request(req).block_task());
                let mut prompt_fut = prompt_raw.fuse();
                let mut shutdown = false;

                loop {
                    let cmd_raw = std::pin::pin!(cmd_rx.recv());
                    let mut cmd_fut = cmd_raw.fuse();
                    futures::select! {
                        res = prompt_fut => {
                            session.prompt_in_flight.store(false, Ordering::Release);
                            session.set_status(RemoteSessionStatus::Idle);
                            match res {
                                Ok(resp) => {
                                    session.emit_json(
                                        StreamEventTag::AcpLifecycle,
                                        &AcpLifecyclePayload::TurnFinished {
                                            stop_reason: format!("{:?}", resp.stop_reason),
                                        },
                                    );
                                }
                                Err(err) => {
                                    session.emit_json(
                                        StreamEventTag::AcpLifecycle,
                                        &AcpLifecyclePayload::Error {
                                            message: format!("Prompt error: {}", format_acp_error(&err)),
                                        },
                                    );
                                }
                            }
                            break;
                        }
                        next_cmd = cmd_fut => {
                            match next_cmd {
                                Ok(LocalAcpCommand::Cancel) => {
                                    let _ = connection.send_notification(
                                        CancelNotification::new(acp_session_id.clone())
                                    );
                                }
                                Ok(LocalAcpCommand::CancelSession { target_session_id }) => {
                                    let _ = connection.send_notification(CancelNotification::new(
                                        SessionId::new(target_session_id),
                                    ));
                                }
                                Ok(LocalAcpCommand::Shutdown) | Err(_) => {
                                    session.prompt_in_flight.store(false, Ordering::Release);
                                    let _ = connection.send_notification(
                                        CancelNotification::new(acp_session_id.clone())
                                    );
                                    shutdown = true;
                                    break;
                                }
                                Ok(LocalAcpCommand::SetConfigOption { config_id, value }) => {
                                    let req = SetSessionConfigOptionRequest::new(
                                        acp_session_id.clone(),
                                        SessionConfigId::new(config_id),
                                        SessionConfigOptionValue::from(SessionConfigValueId::new(value)),
                                    );
                                    let _ = connection.send_request(req).block_task().await;
                                }
                                Ok(
                                    LocalAcpCommand::Authenticate { .. }
                                    | LocalAcpCommand::SendPrompt { .. },
                                ) => {}
                            }
                        }
                    }
                }

                if shutdown {
                    break;
                }
            }
            LocalAcpCommand::Authenticate { .. } => {}
        }
    }

    Ok(())
}

async fn read_local_text_file(path: &Path) -> Result<String, agent_client_protocol::Error> {
    tokio::fs::read_to_string(path).await.map_err(|err| {
        agent_client_protocol::Error::internal_error()
            .data(format!("Failed to read {}: {err}", path.display()))
    })
}

async fn write_local_text_file(
    path: &Path,
    content: &str,
) -> Result<Option<String>, agent_client_protocol::Error> {
    let old_text = tokio::fs::read_to_string(path).await.ok();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    tokio::fs::write(path, content).await.map_err(|err| {
        agent_client_protocol::Error::internal_error()
            .data(format!("Failed to write {}: {err}", path.display()))
    })?;
    Ok(old_text)
}

fn slice_file_lines(raw: &str, line: Option<u32>, limit: Option<u32>) -> String {
    if line.is_none() && limit.is_none() {
        return raw.to_string();
    }
    let start_idx = line.unwrap_or(1).saturating_sub(1) as usize;
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    if start_idx >= lines.len() {
        return String::new();
    }
    let end_idx = match limit {
        Some(lim) => start_idx.saturating_add(lim as usize).min(lines.len()),
        None => lines.len(),
    };
    lines[start_idx..end_idx].concat()
}

fn resolve_acp_system_prompt(
    cfg: Option<&RemoteSystemPrompt>,
    supports_system_prompt: bool,
    supports_override: bool,
) -> (Option<SystemPrompt>, Option<String>) {
    let Some(cfg) = cfg else {
        return (None, None);
    };
    let trimmed = cfg.text.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if supports_system_prompt {
        let acp_mode = match cfg.mode {
            RemoteSystemPromptMode::Override if supports_override => SystemPromptMode::Override,
            RemoteSystemPromptMode::Append | RemoteSystemPromptMode::Override => {
                SystemPromptMode::Append
            }
        };
        let prompt =
            SystemPrompt::new(vec![ContentBlock::Text(TextContent::new(trimmed))]).mode(acp_mode);
        (Some(prompt), None)
    } else {
        (None, Some(trimmed.to_string()))
    }
}

fn prepend_fallback_system_prompt(
    prompt: &str,
    mut blocks: Vec<ContentBlock>,
) -> Vec<ContentBlock> {
    let wrapped = format!("<system-instructions>\n{prompt}\n</system-instructions>");
    blocks.insert(0, ContentBlock::Text(TextContent::new(wrapped)));
    blocks
}

fn convert_auth_methods(raw: &[AuthMethod]) -> Vec<RemoteAuthMethod> {
    raw.iter()
        .map(|method| match method {
            AuthMethod::Agent(agent) => RemoteAuthMethod {
                id: agent.id.0.to_string(),
                name: agent.name.clone(),
                description: agent.description.clone(),
                kind: RemoteAuthMethodKind::Agent,
            },
            AuthMethod::Terminal(term) => RemoteAuthMethod {
                id: term.id.0.to_string(),
                name: term.name.clone(),
                description: term.description.clone(),
                kind: RemoteAuthMethodKind::Terminal {
                    args: term.args.clone(),
                    env: term
                        .env
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                },
            },
            _ => RemoteAuthMethod {
                id: method.id().0.to_string(),
                name: method.name().to_string(),
                description: method.description().map(str::to_string),
                kind: RemoteAuthMethodKind::Agent,
            },
        })
        .collect()
}

fn fallback_auth_methods(methods: Vec<RemoteAuthMethod>) -> Vec<RemoteAuthMethod> {
    if methods.is_empty() {
        vec![RemoteAuthMethod {
            id: "default".to_string(),
            name: "Authenticate".to_string(),
            description: None,
            kind: RemoteAuthMethodKind::Agent,
        }]
    } else {
        methods
    }
}

fn convert_acp_config_options(raw: &[AcpSchemaConfigOption]) -> Vec<RemoteConfigOption> {
    raw.iter()
        .filter_map(|opt| {
            let category = match &opt.category {
                Some(SessionConfigOptionCategory::Model) => "model".to_string(),
                Some(SessionConfigOptionCategory::Mode) => "mode".to_string(),
                Some(SessionConfigOptionCategory::ThoughtLevel) => "reasoning".to_string(),
                Some(SessionConfigOptionCategory::Other(s)) => s.clone(),
                _ => opt.id.0.to_string(),
            };
            match &opt.kind {
                SessionConfigKind::Select(select) => {
                    let options = match &select.options {
                        SessionConfigSelectOptions::Ungrouped(items) => items
                            .iter()
                            .map(|o| RemoteConfigOptionValue {
                                value: o.value.0.to_string(),
                                name: o.name.clone(),
                            })
                            .collect(),
                        SessionConfigSelectOptions::Grouped(groups) => groups
                            .iter()
                            .flat_map(|g| {
                                g.options.iter().map(|o| RemoteConfigOptionValue {
                                    value: o.value.0.to_string(),
                                    name: o.name.clone(),
                                })
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    Some(RemoteConfigOption {
                        id: opt.id.0.to_string(),
                        name: opt.name.clone(),
                        category,
                        current_value: select.current_value.0.to_string(),
                        options,
                    })
                }
                _ => None,
            }
        })
        .collect()
}

fn json_value_text(value: &serde_json::Value) -> String {
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(msg) = value.get("message").and_then(serde_json::Value::as_str) {
        return msg.to_string();
    }
    value.to_string()
}

const MAX_STDERR_LINES: usize = 20;
const MAX_STDERR_BYTES: usize = 2048;
const MAX_STDERR_LINE_CHARS: usize = 400;

fn push_stderr_line(buf: &Mutex<VecDeque<String>>, raw_line: &str) {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return;
    }
    let truncated: String = if trimmed.chars().count() > MAX_STDERR_LINE_CHARS {
        let mut s: String = trimmed.chars().take(MAX_STDERR_LINE_CHARS).collect();
        s.push_str("...");
        s
    } else {
        trimmed.to_string()
    };
    let Ok(mut guard) = buf.lock() else {
        return;
    };
    guard.push_back(truncated);
    while guard.len() > MAX_STDERR_LINES {
        guard.pop_front();
    }
    let mut total_bytes: usize = guard.iter().map(String::len).sum();
    while total_bytes > MAX_STDERR_BYTES && guard.len() > 1 {
        if let Some(removed) = guard.pop_front() {
            total_bytes = total_bytes.saturating_sub(removed.len());
        } else {
            break;
        }
    }
}

fn take_stderr_tail(buf: &Mutex<VecDeque<String>>) -> Option<String> {
    let mut guard = buf.lock().ok()?;
    if guard.is_empty() {
        return None;
    }
    let lines: Vec<String> = guard.drain(..).collect();
    Some(lines.join("\n"))
}

fn format_acp_connection_error(
    err: &agent_client_protocol::Error,
    stderr_tail: Option<&str>,
) -> String {
    let base = format!("ACP connection error: {}", format_acp_error(err));
    match stderr_tail.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tail) => format!("{base}\n\nStderr:\n{tail}"),
        None => base,
    }
}

fn format_acp_error(err: &agent_client_protocol::Error) -> String {
    let base = if err.message.is_empty() {
        err.code.value().to_string()
    } else {
        err.message.clone()
    };
    let Some(data) = &err.data else {
        return base;
    };
    let detail = json_value_text(data);
    let trimmed = detail.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed.eq_ignore_ascii_case(&base) {
        base
    } else if base.eq_ignore_ascii_case("Authentication required") {
        trimmed.to_string()
    } else {
        format!("{base}: {trimmed}")
    }
}

fn is_auth_required_error(err: &agent_client_protocol::Error) -> bool {
    let msg_lower = err.message.to_ascii_lowercase();
    if msg_lower.contains("authentication required") || msg_lower.contains("auth required") {
        return true;
    }
    let data_lower = err
        .data
        .as_ref()
        .map_or_default(json_value_text)
        .to_ascii_lowercase();
    if data_lower.contains("authentication required")
        || data_lower.contains("auth required")
        || data_lower.contains("no authentication method selected")
    {
        return true;
    }
    err.code == ErrorCode::AUTH_REQUIRED
        && (msg_lower.contains("auth") || data_lower.contains("auth"))
}

fn auth_required_detail(reason: &str, had_auth_attempt: bool) -> Option<String> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !had_auth_attempt
        && (trimmed.contains("No authentication method selected")
            || trimmed.eq_ignore_ascii_case("Authentication required"))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn extract_first_http_url(line: &str) -> Option<String> {
    let start = match (line.find("https://"), line.find("http://")) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let rest = &line[start..];
    let raw: String = rest
        .chars()
        .take_while(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\'' | '<' | '>'))
        .collect();
    let trimmed = raw.trim_end_matches(['.', ',', ';', ')', ']']);
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn map_permission_kind(kind: PermissionOptionKind) -> RemotePermissionKind {
    match kind {
        PermissionOptionKind::AllowOnce => RemotePermissionKind::AllowOnce,
        PermissionOptionKind::AllowAlways => RemotePermissionKind::AllowAlways,
        PermissionOptionKind::RejectOnce => RemotePermissionKind::RejectOnce,
        PermissionOptionKind::RejectAlways => RemotePermissionKind::RejectAlways,
        _ => RemotePermissionKind::Other,
    }
}

fn permission_tool_kind_label(kind: Option<ToolKind>) -> Option<String> {
    let label = match kind? {
        ToolKind::Execute => "Run",
        ToolKind::Edit => "Edit",
        ToolKind::Read => "Read",
        ToolKind::Search => "Search",
        ToolKind::Delete => "Delete",
        ToolKind::Move => "Move",
        ToolKind::Fetch => "Fetch",
        ToolKind::SwitchMode => "Mode",
        _ => return None,
    };
    Some(label.to_string())
}

fn extract_permission_detail(fields: &ToolCallUpdateFields, title: &str) -> Option<String> {
    if let Some(raw_input) = &fields.raw_input {
        for key in ["command", "cmd", "path", "file_path"] {
            if let Some(val) = raw_input.get(key).and_then(|v| v.as_str()) {
                let trimmed = val.trim();
                if !trimmed.is_empty() && !title.contains(trimmed) {
                    return Some(trimmed.chars().take(240).collect());
                }
            }
        }
    }
    if let Some(locations) = &fields.locations {
        let joined: Vec<String> = locations
            .iter()
            .map(|loc| loc.path.display().to_string())
            .filter(|path| !path.is_empty() && !title.contains(path.as_str()))
            .take(3)
            .collect();
        if !joined.is_empty() {
            return Some(joined.join(", "));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_agy_launch_args_only_when_root_and_missing_uid() {
        let cmd = "/root/.aera/agent-bins/antigravity-acp/1.5.2/agy_acp_server.par";
        assert_eq!(
            normalize_agent_launch_args(cmd, &[], true),
            vec!["--uid=".to_string()]
        );
        assert_eq!(
            normalize_agent_launch_args(cmd, &[], false),
            Vec::<String>::new()
        );
        assert_eq!(
            normalize_agent_launch_args(cmd, &["--uid=nobody".to_string()], true),
            vec!["--uid=nobody".to_string()]
        );
        assert_eq!(
            normalize_agent_launch_args(
                "/root/.aera/agent-bins/claude-code-acp/1.0.0/claude-code-acp",
                &[],
                true,
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn captures_bounded_stderr_tail_and_formats_connection_error() {
        let buf = Mutex::new(VecDeque::new());
        push_stderr_line(&buf, "   ");
        assert!(take_stderr_tail(&buf).is_none());

        for idx in 0..25 {
            push_stderr_line(&buf, &format!("line {idx}"));
        }
        let tail = take_stderr_tail(&buf).expect("non-empty tail");
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), MAX_STDERR_LINES);
        assert_eq!(lines.first().copied(), Some("line 5"));
        assert_eq!(lines.last().copied(), Some("line 24"));

        let err = agent_client_protocol::Error::internal_error().data("incoming_transport_closed");
        let formatted = format_acp_connection_error(&err, Some(&tail));
        assert!(
            formatted
                .starts_with("ACP connection error: Internal error: incoming_transport_closed")
        );
        assert!(formatted.contains("\n\nStderr:\nline 5"));
        assert!(formatted.contains("line 24"));
    }
}
