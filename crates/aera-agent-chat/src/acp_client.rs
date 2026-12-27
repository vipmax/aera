//! Real ACP client subprocess transport and session loop.
//!
//! Uses `agent_client_protocol::Client::v1()` over `AcpAgent` (stdio JSON-RPC)
//! and bridges commands/events with GPUI via `async_channel`.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthMethod, AuthMethodId, AuthenticateRequest, CancelNotification, ClientCapabilities,
    ClientSessionCapabilities, CompactionCapabilities, CompleteElicitationNotification,
    ContentBlock, CreateElicitationRequest, CreateElicitationResponse, ElicitationAction,
    ElicitationCapabilities, ElicitationFormCapabilities, ElicitationUrlCapabilities,
    FileSystemCapabilities, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    NoticeCapabilities, PermissionOptionKind, PromptRequest, PromptResponse, ReadTextFileRequest,
    ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigId, SessionConfigKind,
    SessionConfigOption as AcpSchemaConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionConfigValueId, SessionId,
    SessionNotification, SetSessionConfigOptionRequest, SubagentCapabilities, SystemPrompt,
    SystemPromptMode, TextContent, ToolCallUpdateFields, ToolKind, WriteTextFileRequest,
    WriteTextFileResponse,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, ErrorCode, LineDirection};
use futures::stream::{FuturesUnordered, StreamExt as _};
use serde::{Deserialize, Serialize};

use crate::acp_registry::InstalledAgent;
use crate::elicitation::{
    ElicitationDecision, ElicitationRequestData, elicitation_request_session_id,
    from_acp_elicitation_request, to_acp_elicitation_response,
};
use crate::model::{ConfigOptionValue, SessionConfigOption};

/// How client-provided instructions are combined with an ACP agent's built-in prompt.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSystemPromptMode {
    #[default]
    Append,
    Override,
}

/// Custom system instructions configured by the user for ACP agent sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSystemPromptConfig {
    pub text: String,
    pub mode: AgentSystemPromptMode,
}

/// Bridges an `AcpLaunchConfig` onto a remote host daemon via `aera-remote`.
pub trait RemoteAcpConnector: Send + Sync {
    fn spawn_remote_connection(
        &self,
        config: AcpLaunchConfig,
        cmd_rx: async_channel::Receiver<AcpCommand>,
        event_tx: async_channel::Sender<AcpEvent>,
    ) -> futures::future::BoxFuture<'static, ()>;
}

#[derive(Clone, Default)]
pub enum AcpTransport {
    #[default]
    Local,
    Remote(Arc<dyn RemoteAcpConnector>),
}

impl std::fmt::Debug for AcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local => f.write_str("AcpTransport::Local"),
            Self::Remote(_) => f.write_str("AcpTransport::Remote(..)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AcpLaunchConfig {
    pub agent_id: Option<String>,
    pub agent_version: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub remote_cwd: Option<String>,
    pub resume_session_id: Option<String>,
    pub attach_session_id: Option<(String, u64)>,
    pub system_prompt: Option<AgentSystemPromptConfig>,
    pub transport: AcpTransport,
}

impl AcpLaunchConfig {
    pub fn from_installed(agent: &InstalledAgent, cwd: PathBuf) -> Self {
        let version = agent.version.trim();
        Self {
            agent_id: Some(agent.id.clone()),
            agent_version: (!version.is_empty()).then(|| version.to_string()),
            command: agent.command.clone(),
            args: agent.args.clone(),
            env: agent.resolved_env(),
            cwd,
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: AcpTransport::Local,
        }
    }

    /// Applies any provider-specific profile launch flags and default environment
    /// variables declared in [`crate::acp_profiles::ProfileSpec`] to this config.
    pub fn resolve_profile_launch(&mut self) {
        crate::acp_profiles::apply_launch_spec(
            self.agent_id.as_deref(),
            &self.command,
            &mut self.args,
            &mut self.env,
        );
    }

    fn into_local_agent_config(mut self) -> Result<AcpAgentConfig, String> {
        self.resolve_profile_launch();
        let command = crate::shell_env::resolve_command_and_env(&self.command, &mut self.env)?;
        Ok(AcpAgentConfig::new(command).args(self.args).envs(self.env))
    }
}

pub fn parse_session_notification_json(bytes: &[u8]) -> Result<SessionNotification, String> {
    serde_json::from_slice(bytes).map_err(|e| e.to_string())
}

pub fn parse_config_options_value(value: &serde_json::Value) -> Vec<SessionConfigOption> {
    let raw: Vec<AcpSchemaConfigOption> = serde_json::from_value(value.clone()).unwrap_or_default();
    convert_acp_config_options(&raw)
}

pub fn serialize_prompt_blocks(blocks: &[ContentBlock]) -> Result<Vec<serde_json::Value>, String> {
    blocks
        .iter()
        .map(|b| serde_json::to_value(b).map_err(|e| e.to_string()))
        .collect()
}

pub fn acp_session_id(id: impl Into<String>) -> SessionId {
    SessionId::new(id.into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpAuthMethodKind {
    Agent,
    Terminal {
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: AcpAuthMethodKind,
}

pub(crate) fn convert_auth_methods(raw: &[AuthMethod]) -> Vec<AcpAuthMethod> {
    raw.iter()
        .map(|method| match method {
            AuthMethod::Agent(agent) => AcpAuthMethod {
                id: agent.id.0.to_string(),
                name: agent.name.clone(),
                description: agent.description.clone(),
                kind: AcpAuthMethodKind::Agent,
            },
            AuthMethod::Terminal(term) => AcpAuthMethod {
                id: term.id.0.to_string(),
                name: term.name.clone(),
                description: term.description.clone(),
                kind: AcpAuthMethodKind::Terminal {
                    args: term.args.clone(),
                    env: term
                        .env
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                },
            },
            _ => AcpAuthMethod {
                id: method.id().0.to_string(),
                name: method.name().to_string(),
                description: method.description().map(str::to_string),
                kind: AcpAuthMethodKind::Agent,
            },
        })
        .collect()
}

pub(crate) fn fallback_auth_methods(methods: Vec<AcpAuthMethod>) -> Vec<AcpAuthMethod> {
    if methods.is_empty() {
        vec![AcpAuthMethod {
            id: "default".to_string(),
            name: "Authenticate".to_string(),
            description: None,
            kind: AcpAuthMethodKind::Agent,
        }]
    } else {
        methods
    }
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

pub(crate) fn format_acp_error(err: &agent_client_protocol::Error) -> String {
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

pub(crate) fn is_auth_required_error(err: &agent_client_protocol::Error) -> bool {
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

pub(crate) fn extract_first_http_url(line: &str) -> Option<String> {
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

pub(crate) fn resolve_acp_system_prompt(
    cfg: Option<&AgentSystemPromptConfig>,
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
            AgentSystemPromptMode::Override if supports_override => SystemPromptMode::Override,
            AgentSystemPromptMode::Append | AgentSystemPromptMode::Override => {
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

pub(crate) fn prepend_fallback_system_prompt(
    prompt: &str,
    mut blocks: Vec<ContentBlock>,
) -> Vec<ContentBlock> {
    let wrapped = format!("<system-instructions>\n{prompt}\n</system-instructions>");
    blocks.insert(0, ContentBlock::Text(TextContent::new(wrapped)));
    blocks
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Other,
}

#[derive(Debug, Clone)]
pub struct PermissionOptionChoice {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionKind,
}

#[derive(Debug, Clone)]
pub enum AcpCommand {
    Authenticate { method_id: String },
    SendPrompt(Vec<ContentBlock>),
    Cancel,
    CancelSession(SessionId),
    SetConfigOption { config_id: String, value: String },
    Shutdown,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AcpEvent {
    AuthRequired {
        agent_name: Option<String>,
        methods: Vec<AcpAuthMethod>,
        error: Option<String>,
    },
    AuthUrl(String),
    AuthFailed(String),
    AuthSucceeded,
    Connected {
        session_id: SessionId,
        agent_name: Option<String>,
        config_options: Vec<SessionConfigOption>,
        supports_embedded_context: bool,
    },
    /// Wire ACP session ID when distinct from the host/daemon session ID (e.g. remote ACP).
    RootSessionAlias(SessionId),
    Notification(SessionNotification),
    FsWrite {
        session_id: Option<SessionId>,
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
    PermissionPrompt {
        session_id: Option<SessionId>,
        title: String,
        tool_kind: Option<String>,
        detail: Option<String>,
        options: Vec<PermissionOptionChoice>,
        reply: async_channel::Sender<Option<String>>,
    },
    ElicitationPrompt {
        session_id: Option<SessionId>,
        request: ElicitationRequestData,
        reply: async_channel::Sender<ElicitationDecision>,
    },
    ElicitationCompleted {
        elicitation_id: String,
    },
    ConfigOptionsUpdated(Vec<SessionConfigOption>),
    TurnFinished {
        stop_reason: String,
    },
    ConcurrentPromptRejected {
        message: String,
    },
    StreamingChanged(bool),
    SeqUpdated(u64),
    Reconnecting {
        attempt: u8,
    },
    Error(String),
    Disconnected,
}

pub fn convert_acp_config_options(raw: &[AcpSchemaConfigOption]) -> Vec<SessionConfigOption> {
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
                            .map(|o| ConfigOptionValue {
                                value: o.value.0.to_string(),
                                name: o.name.clone(),
                            })
                            .collect(),
                        SessionConfigSelectOptions::Grouped(groups) => groups
                            .iter()
                            .flat_map(|g| {
                                g.options.iter().map(|o| ConfigOptionValue {
                                    value: o.value.0.to_string(),
                                    name: o.name.clone(),
                                })
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    Some(SessionConfigOption {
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

struct InitializedAgent {
    agent_name: Option<String>,
    supports_load: bool,
    supports_embedded_context: bool,
    advertised_methods: Vec<AcpAuthMethod>,
    native_system_prompt: Option<SystemPrompt>,
    fallback_prompt: Option<String>,
}

struct EstablishedSession {
    session_id: SessionId,
    config_options: Vec<SessionConfigOption>,
    pending_fallback_prompt: Option<String>,
}

enum EstablishSessionError {
    AuthRequired(String),
    Fatal(agent_client_protocol::Error),
}

async fn initialize_connection(
    connection: &ConnectionTo<Agent>,
    system_prompt: Option<&AgentSystemPromptConfig>,
) -> Result<InitializedAgent, agent_client_protocol::Error> {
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
    let (native_system_prompt, fallback_prompt) =
        resolve_acp_system_prompt(system_prompt, supports_system_prompt, supports_override);

    Ok(InitializedAgent {
        agent_name,
        supports_load: init_resp.agent_capabilities.load_session,
        supports_embedded_context: init_resp
            .agent_capabilities
            .prompt_capabilities
            .embedded_context,
        advertised_methods: convert_auth_methods(&init_resp.auth_methods),
        native_system_prompt,
        fallback_prompt,
    })
}

async fn establish_session(
    connection: &ConnectionTo<Agent>,
    config: &AcpLaunchConfig,
    init: &InitializedAgent,
) -> Result<EstablishedSession, EstablishSessionError> {
    if let Some(ref resume_id) = config.resume_session_id {
        if !init.supports_load {
            return Err(EstablishSessionError::Fatal(
                agent_client_protocol::Error::new(
                    ErrorCode::METHOD_NOT_FOUND,
                    format!("Agent does not support resuming session {resume_id}"),
                ),
            ));
        }
        let mut req =
            LoadSessionRequest::new(SessionId::new(resume_id.clone()), config.cwd.clone());
        if let Some(sys) = init.native_system_prompt.clone() {
            req = req.system_prompt(sys);
        }
        return match connection.send_request(req).block_task().await {
            Ok(resp) => Ok(EstablishedSession {
                session_id: SessionId::new(resume_id.clone()),
                config_options: resp
                    .config_options
                    .as_deref()
                    .map_or_default(convert_acp_config_options),
                pending_fallback_prompt: None,
            }),
            Err(err) if is_auth_required_error(&err) => {
                Err(EstablishSessionError::AuthRequired(format_acp_error(&err)))
            }
            Err(err) => Err(EstablishSessionError::Fatal(
                agent_client_protocol::Error::new(
                    err.code,
                    format!(
                        "Failed to resume session {resume_id}: {}",
                        format_acp_error(&err)
                    ),
                ),
            )),
        };
    }

    let mut new_req = NewSessionRequest::new(config.cwd.clone());
    if let Some(sys) = init.native_system_prompt.clone() {
        new_req = new_req.system_prompt(sys);
    }
    match connection.send_request(new_req).block_task().await {
        Ok(new_resp) => Ok(EstablishedSession {
            session_id: new_resp.session_id,
            config_options: new_resp
                .config_options
                .as_deref()
                .map_or_default(convert_acp_config_options),
            pending_fallback_prompt: init.fallback_prompt.clone(),
        }),
        Err(err) if is_auth_required_error(&err) => {
            Err(EstablishSessionError::AuthRequired(format_acp_error(&err)))
        }
        Err(err) => Err(EstablishSessionError::Fatal(err)),
    }
}

enum AuthOutcome {
    RetrySession,
    Shutdown,
}

enum AuthRequestOutcome {
    Succeeded,
    Failed(String),
    Shutdown,
}

async fn run_authenticate_request(
    connection: &ConnectionTo<Agent>,
    method_id: String,
    cmd_rx: &async_channel::Receiver<AcpCommand>,
    auth_active: &AtomicBool,
) -> AuthRequestOutcome {
    auth_active.store(true, Ordering::Relaxed);
    let auth_fut = connection
        .send_request(AuthenticateRequest::new(AuthMethodId::new(method_id)))
        .block_task();
    tokio::pin!(auth_fut);

    let outcome = loop {
        tokio::select! {
            res = &mut auth_fut => {
                break match res {
                    Ok(_) => AuthRequestOutcome::Succeeded,
                    Err(err) => AuthRequestOutcome::Failed(format_acp_error(&err)),
                };
            }
            next_cmd = cmd_rx.recv() => {
                match next_cmd {
                    Ok(AcpCommand::Shutdown | AcpCommand::Cancel) | Err(_) => {
                        break AuthRequestOutcome::Shutdown;
                    }
                    Ok(
                        AcpCommand::Authenticate { .. }
                        | AcpCommand::CancelSession(_)
                        | AcpCommand::SendPrompt(_)
                        | AcpCommand::SetConfigOption { .. },
                    ) => {}
                }
            }
        }
    };
    auth_active.store(false, Ordering::Relaxed);
    outcome
}

async fn wait_for_authentication(
    connection: &ConnectionTo<Agent>,
    cmd_rx: &async_channel::Receiver<AcpCommand>,
    conn_tx: &async_channel::Sender<AcpEvent>,
    auth_active: &AtomicBool,
    had_auth_attempt: &mut bool,
) -> AuthOutcome {
    loop {
        let Ok(cmd) = cmd_rx.recv().await else {
            return AuthOutcome::Shutdown;
        };
        match cmd {
            AcpCommand::Shutdown => return AuthOutcome::Shutdown,
            AcpCommand::Authenticate { method_id } => {
                match run_authenticate_request(connection, method_id, cmd_rx, auth_active).await {
                    AuthRequestOutcome::Succeeded => {
                        *had_auth_attempt = true;
                        let _ = conn_tx.send(AcpEvent::AuthSucceeded).await;
                        return AuthOutcome::RetrySession;
                    }
                    AuthRequestOutcome::Failed(err) => {
                        let _ = conn_tx.send(AcpEvent::AuthFailed(err)).await;
                    }
                    AuthRequestOutcome::Shutdown => return AuthOutcome::Shutdown,
                }
            }
            AcpCommand::Cancel
            | AcpCommand::CancelSession(_)
            | AcpCommand::SendPrompt(_)
            | AcpCommand::SetConfigOption { .. } => {}
        }
    }
}

async fn establish_authenticated_session(
    connection: &ConnectionTo<Agent>,
    config: &AcpLaunchConfig,
    init: &InitializedAgent,
    cmd_rx: &async_channel::Receiver<AcpCommand>,
    conn_tx: &async_channel::Sender<AcpEvent>,
    auth_active: &AtomicBool,
) -> Result<Option<EstablishedSession>, agent_client_protocol::Error> {
    let mut had_auth_attempt = false;
    loop {
        match establish_session(connection, config, init).await {
            Ok(session) => return Ok(Some(session)),
            Err(EstablishSessionError::Fatal(err)) => return Err(err),
            Err(EstablishSessionError::AuthRequired(reason)) => {
                let methods = fallback_auth_methods(init.advertised_methods.clone());
                let detail = auth_required_detail(&reason, had_auth_attempt);
                let _ = conn_tx
                    .send(AcpEvent::AuthRequired {
                        agent_name: init.agent_name.clone(),
                        methods,
                        error: detail,
                    })
                    .await;
                if matches!(
                    wait_for_authentication(
                        connection,
                        cmd_rx,
                        conn_tx,
                        auth_active,
                        &mut had_auth_attempt,
                    )
                    .await,
                    AuthOutcome::Shutdown
                ) {
                    return Ok(None);
                }
            }
        }
    }
}

enum PromptCompletion {
    TurnFinished(String),
    PromptError(String),
    ConcurrentRejected(String),
    Pending,
}

#[derive(Default)]
struct PromptTracker {
    in_flight: Vec<u64>,
    next_gen: u64,
    active_gen: Option<u64>,
    completed_stop_reason: Option<String>,
    cancel_requested: bool,
}

impl PromptTracker {
    fn is_idle(&self) -> bool {
        self.in_flight.is_empty()
    }

    fn start(&mut self) -> u64 {
        self.cancel_requested = false;
        self.completed_stop_reason = None;
        self.next_gen = self.next_gen.wrapping_add(1);
        let prompt_gen = self.next_gen;
        self.active_gen = Some(prompt_gen);
        self.in_flight.push(prompt_gen);
        prompt_gen
    }

    fn mark_cancel_requested(&mut self) {
        if !self.is_idle() {
            self.cancel_requested = true;
        }
    }

    fn finish(
        &mut self,
        prompt_gen: u64,
        result: Result<PromptResponse, agent_client_protocol::Error>,
    ) -> PromptCompletion {
        self.in_flight.retain(|&g| g != prompt_gen);
        let is_active = self.active_gen == Some(prompt_gen);

        if self.in_flight.is_empty() {
            self.active_gen = None;
            self.cancel_requested = false;
            if let Some(reason) = self.completed_stop_reason.take() {
                return PromptCompletion::TurnFinished(reason);
            }
            return match result {
                Ok(resp) => PromptCompletion::TurnFinished(format!("{:?}", resp.stop_reason)),
                Err(err) => PromptCompletion::PromptError(format_acp_error(&err)),
            };
        }

        if !is_active {
            return PromptCompletion::Pending;
        }

        match result {
            Ok(resp) => {
                self.completed_stop_reason = Some(format!("{:?}", resp.stop_reason));
                PromptCompletion::Pending
            }
            Err(err) => {
                self.active_gen = self.in_flight.last().copied();
                if self.cancel_requested {
                    PromptCompletion::Pending
                } else {
                    PromptCompletion::ConcurrentRejected(format_acp_error(&err))
                }
            }
        }
    }
}

async fn run_session_loop(
    connection: &ConnectionTo<Agent>,
    session_id: SessionId,
    mut pending_fallback_prompt: Option<String>,
    cmd_rx: &async_channel::Receiver<AcpCommand>,
    conn_tx: &async_channel::Sender<AcpEvent>,
) {
    let mut in_flight_prompts = FuturesUnordered::new();
    let mut in_flight_configs = FuturesUnordered::new();
    let mut prompts = PromptTracker::default();

    loop {
        tokio::select! {
            next_cmd = cmd_rx.recv() => {
                match next_cmd {
                    Err(_) | Ok(AcpCommand::Shutdown) => {
                        if !prompts.is_idle() {
                            let _ = connection
                                .send_notification(CancelNotification::new(session_id.clone()));
                        }
                        break;
                    }
                    Ok(AcpCommand::Cancel) => {
                        prompts.mark_cancel_requested();
                        let _ = connection
                            .send_notification(CancelNotification::new(session_id.clone()));
                    }
                    Ok(AcpCommand::CancelSession(target_sid)) => {
                        let _ = connection.send_notification(CancelNotification::new(target_sid));
                    }
                    Ok(AcpCommand::SetConfigOption { config_id, value }) => {
                        let req = SetSessionConfigOptionRequest::new(
                            session_id.clone(),
                            SessionConfigId::new(config_id),
                            SessionConfigOptionValue::from(SessionConfigValueId::new(value)),
                        );
                        in_flight_configs.push(connection.send_request(req).block_task());
                    }
                    Ok(AcpCommand::SendPrompt(blocks)) => {
                        let blocks = match pending_fallback_prompt.take() {
                            Some(prompt) => prepend_fallback_system_prompt(&prompt, blocks),
                            None => blocks,
                        };
                        let prompt_gen = prompts.start();
                        let req = PromptRequest::new(session_id.clone(), blocks);
                        let req_fut = connection.send_request(req).block_task();
                        in_flight_prompts.push(async move { (prompt_gen, req_fut.await) });
                    }
                    Ok(AcpCommand::Authenticate { .. }) => {}
                }
            }
            Some((prompt_gen, res)) = in_flight_prompts.next(), if !in_flight_prompts.is_empty() => {
                match prompts.finish(prompt_gen, res) {
                    PromptCompletion::TurnFinished(stop_reason) => {
                        let _ = conn_tx.send(AcpEvent::TurnFinished { stop_reason }).await;
                    }
                    PromptCompletion::PromptError(err) => {
                        let _ = conn_tx
                            .send(AcpEvent::Error(format!("Prompt error: {err}")))
                            .await;
                    }
                    PromptCompletion::ConcurrentRejected(message) => {
                        let _ = conn_tx
                            .send(AcpEvent::ConcurrentPromptRejected { message })
                            .await;
                    }
                    PromptCompletion::Pending => {}
                }
            }
            Some(config_res) = in_flight_configs.next(), if !in_flight_configs.is_empty() => {
                match config_res {
                    Ok(resp) => {
                        let converted = convert_acp_config_options(&resp.config_options);
                        let _ = conn_tx
                            .send(AcpEvent::ConfigOptionsUpdated(converted))
                            .await;
                    }
                    Err(err) => {
                        // Do not tear down an active streaming turn if the agent
                        // rejects mid-turn config updates.
                        if prompts.is_idle() {
                            let _ = conn_tx
                                .send(AcpEvent::Error(format!(
                                    "Failed to update config option: {}",
                                    format_acp_error(&err)
                                )))
                                .await;
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn drive_acp_connection(
    connection: ConnectionTo<Agent>,
    config: AcpLaunchConfig,
    cmd_rx: async_channel::Receiver<AcpCommand>,
    conn_tx: async_channel::Sender<AcpEvent>,
    auth_active: Arc<AtomicBool>,
) -> Result<(), agent_client_protocol::Error> {
    let init = initialize_connection(&connection, config.system_prompt.as_ref()).await?;
    let Some(session) = establish_authenticated_session(
        &connection,
        &config,
        &init,
        &cmd_rx,
        &conn_tx,
        &auth_active,
    )
    .await?
    else {
        return Ok(());
    };

    let _ = conn_tx
        .send(AcpEvent::Connected {
            session_id: session.session_id.clone(),
            agent_name: init.agent_name,
            config_options: session.config_options,
            supports_embedded_context: init.supports_embedded_context,
        })
        .await;

    run_session_loop(
        &connection,
        session.session_id,
        session.pending_fallback_prompt,
        &cmd_rx,
        &conn_tx,
    )
    .await;

    Ok(())
}

pub async fn run_acp_connection(
    config: AcpLaunchConfig,
    cmd_rx: async_channel::Receiver<AcpCommand>,
    event_tx: async_channel::Sender<AcpEvent>,
) {
    if let AcpTransport::Remote(connector) = config.transport.clone() {
        connector
            .spawn_remote_connection(config, cmd_rx, event_tx)
            .await;
        return;
    }

    let agent_cfg = match config.clone().into_local_agent_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = event_tx.send(AcpEvent::Error(err)).await;
            let _ = event_tx.send(AcpEvent::Disconnected).await;
            return;
        }
    };
    let auth_active = Arc::new(AtomicBool::new(false));
    let auth_active_dbg = Arc::clone(&auth_active);
    let dbg_tx = event_tx.clone();
    let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
    let stderr_tail_dbg = Arc::clone(&stderr_tail);
    let agent = AcpAgent::new(agent_cfg).with_debug(move |line, direction| {
        if direction == LineDirection::Stderr {
            push_stderr_line(&stderr_tail_dbg, line);
            if auth_active_dbg.load(Ordering::Relaxed)
                && let Some(url) = extract_first_http_url(line)
            {
                let _ = dbg_tx.try_send(AcpEvent::AuthUrl(url));
            }
        }
    });

    let notif_tx = event_tx.clone();
    let elicit_complete_tx = event_tx.clone();
    let fs_tx = event_tx.clone();
    let perm_tx = event_tx.clone();
    let elicit_tx = event_tx.clone();
    let conn_tx = event_tx.clone();
    let auth_active_conn = Arc::clone(&auth_active);

    let result = agent_client_protocol::Client
        .v1()
        .name("aera")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                if std::env::var_os("AERA_ACP_DEBUG").is_some()
                    && matches!(
                        notification.update,
                        agent_client_protocol::v1::schema::SessionUpdate::ToolCall(_)
                            | agent_client_protocol::v1::schema::SessionUpdate::ToolCallUpdate(_)
                    )
                {
                    eprintln!("[AERA_ACP_DEBUG] {notification:?}");
                }
                let _ = notif_tx.send(AcpEvent::Notification(notification)).await;
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            async move |notification: CompleteElicitationNotification, _cx| {
                let _ = elicit_complete_tx
                    .send(AcpEvent::ElicitationCompleted {
                        elicitation_id: notification.elicitation_id.0.to_string(),
                    })
                    .await;
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: CreateElicitationRequest, responder, _cx| {
                let session_id = elicitation_request_session_id(&request);
                let Some(parsed) = from_acp_elicitation_request(&request) else {
                    return responder
                        .respond(CreateElicitationResponse::new(ElicitationAction::Decline));
                };
                let (reply_tx, reply_rx) = async_channel::bounded(1);
                if elicit_tx
                    .send(AcpEvent::ElicitationPrompt {
                        session_id,
                        request: parsed,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    return responder
                        .respond(CreateElicitationResponse::new(ElicitationAction::Cancel));
                }
                let decision = reply_rx.recv().await.unwrap_or(ElicitationDecision::Cancel);
                responder.respond(to_acp_elicitation_response(decision))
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
                let options: Vec<PermissionOptionChoice> = request
                    .options
                    .iter()
                    .map(|opt| PermissionOptionChoice {
                        option_id: opt.option_id.0.to_string(),
                        name: opt.name.clone(),
                        kind: map_permission_kind(opt.kind),
                    })
                    .collect();

                let (reply_tx, reply_rx) = async_channel::bounded(1);
                if perm_tx
                    .send(AcpEvent::PermissionPrompt {
                        session_id: Some(request.session_id.clone()),
                        title,
                        tool_kind,
                        detail,
                        options,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    return responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    ));
                }

                match reply_rx.recv().await {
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
                let raw = read_text_file(&request.path).await?;
                let content = slice_file_lines(&raw, request.line, request.limit);
                responder.respond(ReadTextFileResponse::new(content))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: WriteTextFileRequest, responder, _cx| {
                let old_text = write_text_file(&request.path, &request.content).await?;
                let _ = fs_tx
                    .send(AcpEvent::FsWrite {
                        session_id: Some(request.session_id.clone()),
                        path: request.path.to_string_lossy().to_string(),
                        old_text,
                        new_text: request.content,
                    })
                    .await;
                responder.respond(WriteTextFileResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            drive_acp_connection(connection, config, cmd_rx, conn_tx, auth_active_conn).await
        })
        .await;

    if let Err(err) = result {
        let tail = take_stderr_tail(&stderr_tail);
        let _ = event_tx
            .send(AcpEvent::Error(format_acp_connection_error(
                &err,
                tail.as_deref(),
            )))
            .await;
    }
    let _ = event_tx.send(AcpEvent::Disconnected).await;
}

async fn read_text_file(path: &Path) -> Result<String, agent_client_protocol::Error> {
    let owned_path = path.to_path_buf();
    let result = crate::acp_registry::run_on_tokio(async move {
        tokio::fs::read_to_string(&owned_path)
            .await
            .map_err(|err| err.to_string())
    })
    .await
    .and_then(|inner| inner);

    result.map_err(|err| {
        agent_client_protocol::Error::internal_error()
            .data(format!("Failed to read {}: {err}", path.display()))
    })
}

async fn write_text_file(
    path: &Path,
    content: &str,
) -> Result<Option<String>, agent_client_protocol::Error> {
    let owned_path = path.to_path_buf();
    let owned_content = content.to_string();
    let result = crate::acp_registry::run_on_tokio(async move {
        let old_text = tokio::fs::read_to_string(&owned_path).await.ok();
        let parent = owned_path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(parent) = parent {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        tokio::fs::write(&owned_path, &owned_content)
            .await
            .map(|()| old_text)
            .map_err(|err| err.to_string())
    })
    .await
    .and_then(|inner| inner);

    result.map_err(|err| {
        agent_client_protocol::Error::internal_error()
            .data(format!("Failed to write {}: {err}", path.display()))
    })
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

fn map_permission_kind(kind: PermissionOptionKind) -> PermissionKind {
    match kind {
        PermissionOptionKind::AllowOnce => PermissionKind::AllowOnce,
        PermissionOptionKind::AllowAlways => PermissionKind::AllowAlways,
        PermissionOptionKind::RejectOnce => PermissionKind::RejectOnce,
        PermissionOptionKind::RejectAlways => PermissionKind::RejectAlways,
        _ => PermissionKind::Other,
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
    use agent_client_protocol::v1::schema::{
        AgentCapabilities, AuthMethodAgent, AuthMethodTerminal, AuthenticateResponse,
        Implementation, InitializeResponse, NewSessionResponse,
    };
    use agent_client_protocol::{ByteStreams, Client};
    use futures::{AsyncReadExt, Stream as _};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt as _, BufReader};

    #[test]
    fn resolves_local_antigravity_cli_gemini_dir_from_profile_spec() {
        let mut env = BTreeMap::new();
        env.insert(
            "GEMINI_HOME".to_string(),
            "/Users/alice/aera/profiles/antigravity-acp-work".to_string(),
        );
        let mut cfg = AcpLaunchConfig {
            agent_id: Some("antigravity-acp-work".to_string()),
            agent_version: Some("1.5.29".to_string()),
            command: "/Users/alice/aera/bin/antigravity-acp/1.5.29/antigravity".to_string(),
            args: vec!["acp".to_string(), "--process-per-session".to_string()],
            env: env.clone(),
            cwd: PathBuf::from("/Users/alice/repo"),
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: AcpTransport::Local,
        };
        cfg.resolve_profile_launch();
        assert_eq!(
            cfg.args,
            vec![
                "acp".to_string(),
                "--process-per-session".to_string(),
                "--gemini-dir".to_string(),
                "/Users/alice/aera/profiles/antigravity-acp-work".to_string(),
            ]
        );
        assert_eq!(
            cfg.env
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );

        let mut legacy_cfg = AcpLaunchConfig {
            agent_id: Some("antigravity-acp".to_string()),
            agent_version: Some("1.5.2".to_string()),
            command: "/Users/alice/aera/bin/antigravity-acp/1.5.2/agy_acp_server.par".to_string(),
            args: Vec::new(),
            env,
            cwd: PathBuf::from("/Users/alice/repo"),
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: AcpTransport::Local,
        };
        legacy_cfg.resolve_profile_launch();
        assert_eq!(legacy_cfg.args, Vec::<String>::new());
        assert!(
            !legacy_cfg
                .env
                .contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
        );
    }

    #[test]
    fn captures_bounded_stderr_tail_and_formats_connection_error() {
        let buf = Mutex::new(VecDeque::new());
        push_stderr_line(&buf, "  \n ");
        assert!(take_stderr_tail(&buf).is_none());

        for idx in 0..25 {
            push_stderr_line(&buf, &format!("stderr {idx}"));
        }
        let tail = take_stderr_tail(&buf).expect("non-empty tail");
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), MAX_STDERR_LINES);
        assert_eq!(lines.first().copied(), Some("stderr 5"));
        assert_eq!(lines.last().copied(), Some("stderr 24"));

        let err = agent_client_protocol::Error::internal_error().data("incoming_transport_closed");
        let formatted = format_acp_connection_error(&err, Some(&tail));
        assert!(
            formatted
                .starts_with("ACP connection error: Internal error: incoming_transport_closed")
        );
        assert!(formatted.contains("\n\nStderr:\nstderr 5"));
        assert!(formatted.contains("stderr 24"));
    }

    #[test]
    fn resolve_acp_system_prompt_ignores_empty_or_whitespace() {
        let empty = AgentSystemPromptConfig {
            text: "   \n\t ".to_string(),
            mode: AgentSystemPromptMode::Append,
        };
        assert_eq!(resolve_acp_system_prompt(None, true, true), (None, None));
        assert_eq!(
            resolve_acp_system_prompt(Some(&empty), true, true),
            (None, None)
        );
        assert_eq!(
            resolve_acp_system_prompt(Some(&empty), false, false),
            (None, None)
        );
    }

    #[test]
    fn resolve_acp_system_prompt_uses_native_when_supported() {
        let append_cfg = AgentSystemPromptConfig {
            text: "  Be concise  ".to_string(),
            mode: AgentSystemPromptMode::Append,
        };
        let (native, fallback) = resolve_acp_system_prompt(Some(&append_cfg), true, false);
        assert!(fallback.is_none());
        let native = native.expect("native system prompt");
        assert_eq!(native.mode, SystemPromptMode::Append);
        assert_eq!(
            native.content,
            vec![ContentBlock::Text(TextContent::new("Be concise"))]
        );

        let override_cfg = AgentSystemPromptConfig {
            text: "Custom role".to_string(),
            mode: AgentSystemPromptMode::Override,
        };
        let (native_ov, _) = resolve_acp_system_prompt(Some(&override_cfg), true, true);
        assert_eq!(
            native_ov.expect("override").mode,
            SystemPromptMode::Override
        );

        let (native_downgraded, _) = resolve_acp_system_prompt(Some(&override_cfg), true, false);
        assert_eq!(
            native_downgraded.expect("downgraded to append").mode,
            SystemPromptMode::Append
        );
    }

    #[test]
    fn resolve_acp_system_prompt_falls_back_when_unsupported() {
        let cfg = AgentSystemPromptConfig {
            text: "  Always respond in Russian  ".to_string(),
            mode: AgentSystemPromptMode::Override,
        };
        let (native, fallback) = resolve_acp_system_prompt(Some(&cfg), false, false);
        assert!(native.is_none());
        assert_eq!(fallback.as_deref(), Some("Always respond in Russian"));

        let blocks = prepend_fallback_system_prompt(
            fallback.as_deref().expect("fallback"),
            vec![ContentBlock::Text(TextContent::new("hello"))],
        );
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            blocks[0],
            ContentBlock::Text(TextContent::new(
                "<system-instructions>\nAlways respond in Russian\n</system-instructions>"
            ))
        );
        assert_eq!(blocks[1], ContentBlock::Text(TextContent::new("hello")));
    }

    #[test]
    fn detects_auth_required_errors_and_formats_messages() {
        let auth_code =
            agent_client_protocol::Error::new(ErrorCode::AUTH_REQUIRED, "Authentication required")
                .data(serde_json::json!({
                    "message": "No authentication method selected."
                }));
        assert!(is_auth_required_error(&auth_code));
        assert_eq!(
            format_acp_error(&auth_code),
            "No authentication method selected."
        );
        assert!(
            auth_required_detail(&format_acp_error(&auth_code), false).is_none(),
            "generic initial prompt should not show a red error banner"
        );
        assert!(
            auth_required_detail(&format_acp_error(&auth_code), true).is_some(),
            "post-attempt retry should surface detail"
        );

        let missing_env = agent_client_protocol::Error::new(
            ErrorCode::AUTH_REQUIRED,
            "auth.type is set to 'gemini-api-key' but GEMINI_API_KEY env var is not set",
        );
        assert!(is_auth_required_error(&missing_env));
        assert!(auth_required_detail(&format_acp_error(&missing_env), false).is_some());

        let non_auth_server = agent_client_protocol::Error::new(
            ErrorCode::AUTH_REQUIRED,
            "Internal server error: file not found",
        );
        assert!(!is_auth_required_error(&non_auth_server));

        let msg_only = agent_client_protocol::Error::new(
            ErrorCode::new(-1),
            "Please complete authentication required for session",
        );
        assert!(is_auth_required_error(&msg_only));
    }

    #[test]
    fn converts_and_falls_back_auth_methods() {
        let converted = convert_auth_methods(&[
            AuthMethod::Agent(
                AuthMethodAgent::new("oauth-personal", "Log in with Google")
                    .description("Use Google account"),
            ),
            AuthMethod::Terminal(AuthMethodTerminal::new("cli-login", "Terminal Login")),
        ]);
        assert_eq!(converted.len(), 2);
        assert_eq!(converted[0].id, "oauth-personal");
        assert_eq!(converted[0].name, "Log in with Google");
        assert_eq!(
            converted[0].description.as_deref(),
            Some("Use Google account")
        );
        assert_eq!(converted[0].kind, AcpAuthMethodKind::Agent);
        assert!(matches!(
            converted[1].kind,
            AcpAuthMethodKind::Terminal { .. }
        ));

        let fb = fallback_auth_methods(Vec::new());
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0].id, "default");
        assert_eq!(fb[0].name, "Authenticate");
    }

    #[test]
    fn extracts_oauth_urls_from_stderr_lines() {
        let line = "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?response_type=code&state=abc123\n";
        assert_eq!(
            extract_first_http_url(line).as_deref(),
            Some("https://accounts.google.com/o/oauth2/v2/auth?response_type=code&state=abc123")
        );
        assert_eq!(
            extract_first_http_url("Visit <http://127.0.0.1:8080/login?next=/done>.").as_deref(),
            Some("http://127.0.0.1:8080/login?next=/done")
        );
        assert_eq!(extract_first_http_url("No url on this line"), None);
    }

    struct ChannelStream {
        rx: futures::channel::mpsc::UnboundedReceiver<Vec<u8>>,
        tx: futures::channel::mpsc::UnboundedSender<Vec<u8>>,
        buf: Vec<u8>,
        pos: usize,
    }
    impl futures::AsyncRead for ChannelStream {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            out: &mut [u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.pos < self.buf.len() {
                let n = (self.buf.len() - self.pos).min(out.len());
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                return std::task::Poll::Ready(Ok(n));
            }
            match std::pin::Pin::new(&mut self.rx).poll_next(cx) {
                std::task::Poll::Ready(Some(chunk)) => {
                    self.buf = chunk;
                    self.pos = 0;
                    let n = self.buf.len().min(out.len());
                    out[..n].copy_from_slice(&self.buf[..n]);
                    self.pos = n;
                    std::task::Poll::Ready(Ok(n))
                }
                std::task::Poll::Ready(None) => std::task::Poll::Ready(Ok(0)),
                std::task::Poll::Pending => std::task::Poll::Pending,
            }
        }
    }
    impl futures::AsyncWrite for ChannelStream {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            let _ = self.tx.unbounded_send(buf.to_vec());
            std::task::Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            self.tx.close_channel();
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn drive_acp_connection_handles_auth_required_then_connects() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async {
            let (client_to_agent, agent_from_client) = tokio::io::duplex(64 * 1024);
            let (agent_to_client, client_from_agent) = tokio::io::duplex(64 * 1024);

            let (c_read, _c_write) = tokio::io::split(client_from_agent);
            let (_a_read_unused, c_tx) = tokio::io::split(client_to_agent);
            let (a_read, _a_write_unused) = tokio::io::split(agent_from_client);
            let (_a_read2, a_write) = tokio::io::split(agent_to_client);

            // Spawn a mock JSON-RPC ACP agent speaking raw stdio lines.
            let agent_task = tokio::spawn(async move {
                let mut reader = BufReader::new(a_read).lines();
                let mut writer = a_write;
                let mut authed = false;
                while let Ok(Some(line)) = reader.next_line().await {
                    let req: serde_json::Value = serde_json::from_str(&line).expect("valid json");
                    let id = req.get("id").cloned();
                    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    let reply = match method {
                        "initialize" => serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": InitializeResponse::new(ProtocolVersion::V1)
                                .agent_info(Implementation::new("test-agent", "1.0.0").title("Test Agent"))
                                .agent_capabilities(AgentCapabilities::new())
                                .auth_methods(vec![AuthMethod::Agent(
                                    AuthMethodAgent::new("oauth-personal", "Log in with Google")
                                        .description("Google account"),
                                )])
                        }),
                        "session/new" => {
                            if authed {
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": NewSessionResponse::new(SessionId::new("sess-auth-1"))
                                })
                            } else {
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": {
                                        "code": -32000,
                                        "message": "Authentication required",
                                        "data": { "message": "No authentication method selected." }
                                    }
                                })
                            }
                        }
                        "authenticate" => {
                            let mid = req
                                .pointer("/params/methodId")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if mid == "bad-method" {
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32000, "message": "Invalid credentials" }
                                })
                            } else {
                                authed = true;
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": AuthenticateResponse::new()
                                })
                            }
                        }
                        _ => continue,
                    };
                    let mut raw = serde_json::to_string(&reply).expect("serialize reply");
                    raw.push('\n');
                    writer.write_all(raw.as_bytes()).await.expect("write reply");
                    writer.flush().await.expect("flush");
                }
            });

            // Bridge tokio AsyncRead/AsyncWrite to futures AsyncRead/AsyncWrite via futures::channel::mpsc.
            let (in_tx, in_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            let (out_tx, mut out_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();

            tokio::spawn(async move {
                let mut reader = c_read;
                let mut buf = [0u8; 4096];
                while let Ok(n) = tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if in_tx.unbounded_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(async move {
                let mut writer = c_tx;
                while let Some(chunk) = futures::StreamExt::next(&mut out_rx).await {
                    if writer.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
            });



            let stream = ChannelStream {
                rx: in_rx,
                tx: out_tx,
                buf: Vec::new(),
                pos: 0,
            };
            let (r, w) = stream.split();
            let transport = ByteStreams::new(w, r);

            let (cmd_tx, cmd_rx) = async_channel::unbounded();
            let (event_tx, event_rx) = async_channel::unbounded();
            let auth_active = Arc::new(AtomicBool::new(false));
            let config = AcpLaunchConfig {
                agent_id: None,
                agent_version: None,
                command: "test".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: PathBuf::from("/tmp"),
                remote_cwd: None,
                resume_session_id: None,
                attach_session_id: None,
                system_prompt: None,
                transport: AcpTransport::Local,
            };

            let conn_task = tokio::spawn(async move {
                Client
                    .v1()
                    .name("aera-test")
                    .connect_with(transport, |connection| async move {
                        drive_acp_connection(connection, config, cmd_rx, event_tx, auth_active).await
                    })
                    .await
            });

            let ev1 = event_rx.recv().await.expect("auth required event");
            match ev1 {
                AcpEvent::AuthRequired {
                    agent_name,
                    methods,
                    error,
                } => {
                    assert_eq!(agent_name.as_deref(), Some("Test Agent"));
                    assert_eq!(methods.len(), 1);
                    assert_eq!(methods[0].id, "oauth-personal");
                    assert!(error.is_none());
                }
                other => panic!("expected AuthRequired, got {other:?}"),
            }

            // Test failed attempt keeps us in the auth loop.
            cmd_tx
                .send(AcpCommand::Authenticate {
                    method_id: "bad-method".to_string(),
                })
                .await
                .expect("send command");
            let ev2 = event_rx.recv().await.expect("auth failed event");
            assert!(matches!(ev2, AcpEvent::AuthFailed(_)));

            // Test successful auth retries session/new and connects.
            cmd_tx
                .send(AcpCommand::Authenticate {
                    method_id: "oauth-personal".to_string(),
                })
                .await
                .expect("send command");
            let ev3 = event_rx.recv().await.expect("auth succeeded event");
            assert!(matches!(ev3, AcpEvent::AuthSucceeded));

            let ev4 = event_rx.recv().await.expect("connected event");
            match ev4 {
                AcpEvent::Connected { session_id, .. } => {
                    assert_eq!(session_id.0.as_ref(), "sess-auth-1");
                }
                other => panic!("expected Connected, got {other:?}"),
            }

            cmd_tx.send(AcpCommand::Shutdown).await.expect("send shutdown");
            let res = conn_task.await.expect("join conn task");
            assert!(res.is_ok(), "unexpected error: {res:?}");
            agent_task.abort();
        });
    }

    #[test]
    fn drive_acp_connection_fails_on_resume_error_without_creating_new_session() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        for supports_load in [true, false] {
            rt.block_on(async {
                let (client_to_agent, agent_from_client) = tokio::io::duplex(64 * 1024);
                let (agent_to_client, client_from_agent) = tokio::io::duplex(64 * 1024);

                let (c_read, _c_write) = tokio::io::split(client_from_agent);
                let (_a_read_unused, c_tx) = tokio::io::split(client_to_agent);
                let (a_read, _a_write_unused) = tokio::io::split(agent_from_client);
                let (_a_read2, a_write) = tokio::io::split(agent_to_client);

                let new_called = Arc::new(AtomicBool::new(false));
                let load_called = Arc::new(AtomicBool::new(false));
                let new_called_ref = Arc::clone(&new_called);
                let load_called_ref = Arc::clone(&load_called);

                let agent_task = tokio::spawn(async move {
                    let mut reader = BufReader::new(a_read).lines();
                    let mut writer = a_write;
                    while let Ok(Some(line)) = reader.next_line().await {
                        let req: serde_json::Value =
                            serde_json::from_str(&line).expect("valid json");
                        let id = req.get("id").cloned();
                        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
                        let reply = match method {
                            "initialize" => serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": InitializeResponse::new(ProtocolVersion::V1)
                                    .agent_info(Implementation::new("test-agent", "1.0.0"))
                                    .agent_capabilities(AgentCapabilities::new().load_session(supports_load))
                            }),
                            "session/load" => {
                                load_called_ref.store(true, Ordering::Relaxed);
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": {
                                        "code": -32001,
                                        "message": "Session not found"
                                    }
                                })
                            }
                            "session/new" => {
                                new_called_ref.store(true, Ordering::Relaxed);
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": NewSessionResponse::new(SessionId::new("fresh-unexpected"))
                                })
                            }
                            _ => continue,
                        };
                        let mut raw = serde_json::to_string(&reply).expect("serialize reply");
                        raw.push('\n');
                        writer.write_all(raw.as_bytes()).await.expect("write reply");
                        writer.flush().await.expect("flush");
                    }
                });

                let (in_tx, in_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
                let (out_tx, mut out_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();

                tokio::spawn(async move {
                    let mut reader = c_read;
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
                        if n == 0 || in_tx.unbounded_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                });
                tokio::spawn(async move {
                    let mut writer = c_tx;
                    while let Some(chunk) = futures::StreamExt::next(&mut out_rx).await {
                        if writer.write_all(&chunk).await.is_err() {
                            break;
                        }
                        let _ = writer.flush().await;
                    }
                });

                let stream = ChannelStream {
                    rx: in_rx,
                    tx: out_tx,
                    buf: Vec::new(),
                    pos: 0,
                };
                let (r, w) = stream.split();
                let transport = ByteStreams::new(w, r);

                let (_cmd_tx, cmd_rx) = async_channel::unbounded();
                let (event_tx, event_rx) = async_channel::unbounded();
                let auth_active = Arc::new(AtomicBool::new(false));
                let config = AcpLaunchConfig {
                    agent_id: None,
                    agent_version: None,
                    command: "test".to_string(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    cwd: PathBuf::from("/tmp"),
                    remote_cwd: None,
                    resume_session_id: Some("missing-sess".to_string()),
                    attach_session_id: None,
                    system_prompt: None,
                    transport: AcpTransport::Local,
                };

                let conn_task = tokio::spawn(async move {
                    Client
                        .v1()
                        .name("aera-test")
                        .connect_with(transport, |connection| async move {
                            drive_acp_connection(connection, config, cmd_rx, event_tx, auth_active)
                                .await
                        })
                        .await
                });

                let res = conn_task.await.expect("join conn task");
                let err = res.expect_err("resume failure must error instead of creating new session");
                if supports_load {
                    assert!(load_called.load(Ordering::Relaxed));
                    assert!(err.message.contains("Failed to resume session missing-sess"));
                } else {
                    assert!(!load_called.load(Ordering::Relaxed));
                    assert!(err.message.contains("does not support resuming session missing-sess"));
                }
                assert!(
                    !new_called.load(Ordering::Relaxed),
                    "must never fall back to session/new when resume_session_id is set"
                );
                assert!(event_rx.try_recv().is_err());
                agent_task.abort();
            });
        }
    }

    #[test]
    fn acp_client_advertises_elicitation_and_roundtrips_form_request() {
        use crate::elicitation::ElicitationValue;
        use agent_client_protocol::v1::schema::{
            ElicitationFormMode, ElicitationSchema, ElicitationSessionScope, EnumOption,
            StringPropertySchema,
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async {
            let (client_to_agent, agent_from_client) = tokio::io::duplex(64 * 1024);
            let (agent_to_client, client_from_agent) = tokio::io::duplex(64 * 1024);

            let (c_read, _c_write) = tokio::io::split(client_from_agent);
            let (_a_read_unused, c_tx) = tokio::io::split(client_to_agent);
            let (a_read, _a_write_unused) = tokio::io::split(agent_from_client);
            let (_a_read2, a_write) = tokio::io::split(agent_to_client);

            let (caps_tx, caps_rx) = async_channel::bounded(1);
            let (elicit_resp_tx, elicit_resp_rx) = async_channel::bounded(1);

            let agent_task = tokio::spawn(async move {
                let mut reader = BufReader::new(a_read).lines();
                let mut writer = a_write;
                while let Ok(Some(line)) = reader.next_line().await {
                    let msg: serde_json::Value = serde_json::from_str(&line).expect("valid json");
                    if let Some(method) = msg.get("method").and_then(|m| m.as_str()) {
                        let id = msg.get("id").cloned();
                        let reply = match method {
                            "initialize" => {
                                let caps = msg
                                    .pointer("/params/clientCapabilities/elicitation")
                                    .cloned()
                                    .unwrap_or(serde_json::Value::Null);
                                let _ = caps_tx.send(caps).await;
                                serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": InitializeResponse::new(ProtocolVersion::V1)
                                        .agent_info(Implementation::new("elicit-agent", "1.0.0"))
                                        .agent_capabilities(AgentCapabilities::new())
                                })
                            }
                            "session/new" => {
                                let resp = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": NewSessionResponse::new(SessionId::new("sess-elicit"))
                                });
                                let mut bytes = serde_json::to_vec(&resp).expect("serialize");
                                bytes.push(b'\n');
                                writer.write_all(&bytes).await.expect("write session/new");
                                writer.flush().await.expect("flush");

                                // Immediately send an `elicitation/create` request to the client.
                                let schema = ElicitationSchema::new().property(
                                    "mode",
                                    StringPropertySchema::new()
                                        .title("Choose mode")
                                        .one_of(vec![
                                            EnumOption::new("fast", "Fast"),
                                            EnumOption::new("safe", "Safe"),
                                        ]),
                                    true,
                                );
                                let req = CreateElicitationRequest::new(
                                    ElicitationFormMode::new(
                                        ElicitationSessionScope::new("sess-elicit"),
                                        schema,
                                    ),
                                    "Pick an option",
                                );
                                let rpc_req = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 99,
                                    "method": "elicitation/create",
                                    "params": req
                                });
                                let mut req_bytes =
                                    serde_json::to_vec(&rpc_req).expect("serialize req");
                                req_bytes.push(b'\n');
                                writer.write_all(&req_bytes).await.expect("write elicit");
                                writer.flush().await.expect("flush");
                                continue;
                            }
                            _ => serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                        };
                        let mut bytes = serde_json::to_vec(&reply).expect("serialize reply");
                        bytes.push(b'\n');
                        if writer.write_all(&bytes).await.is_err() {
                            break;
                        }
                        let _ = writer.flush().await;
                    } else if msg.get("id") == Some(&serde_json::json!(99)) {
                        let _ = elicit_resp_tx.send(msg).await;
                        let complete = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "elicitation/complete",
                            "params": CompleteElicitationNotification::new("elic_url_1")
                        });
                        let mut cbytes = serde_json::to_vec(&complete).expect("serialize complete");
                        cbytes.push(b'\n');
                        let _ = writer.write_all(&cbytes).await;
                        let _ = writer.flush().await;
                    }
                }
            });

            let (in_tx, in_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            let (out_tx, mut out_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            tokio::spawn(async move {
                let mut reader = c_read;
                let mut buf = [0u8; 4096];
                while let Ok(n) = tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
                    if n == 0 || in_tx.unbounded_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(async move {
                let mut writer = c_tx;
                while let Some(chunk) = futures::StreamExt::next(&mut out_rx).await {
                    if writer.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
            });

            let stream = ChannelStream {
                rx: in_rx,
                tx: out_tx,
                buf: Vec::new(),
                pos: 0,
            };
            let (r, w) = stream.split();
            let transport = ByteStreams::new(w, r);

            let (cmd_tx, cmd_rx) = async_channel::unbounded();
            let (event_tx, event_rx) = async_channel::unbounded();
            let elicit_tx = event_tx.clone();
            let elicit_complete_tx = event_tx.clone();
            let auth_active = Arc::new(AtomicBool::new(false));
            let config = AcpLaunchConfig {
                agent_id: None,
                agent_version: None,
                command: "test".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: PathBuf::from("/tmp"),
                remote_cwd: None,
                resume_session_id: None,
                attach_session_id: None,
                system_prompt: None,
                transport: AcpTransport::Local,
            };

            let conn_task = tokio::spawn(async move {
                Client
                    .v1()
                    .name("aera-test")
                    .on_receive_notification(
                        async move |notification: CompleteElicitationNotification, _cx| {
                            let _ = elicit_complete_tx
                                .send(AcpEvent::ElicitationCompleted {
                                    elicitation_id: notification.elicitation_id.0.to_string(),
                                })
                                .await;
                            Ok(())
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |request: CreateElicitationRequest, responder, _cx| {
                            let session_id = elicitation_request_session_id(&request);
                            let Some(parsed) = from_acp_elicitation_request(&request) else {
                                return responder.respond(CreateElicitationResponse::new(
                                    ElicitationAction::Decline,
                                ));
                            };
                            let (reply_tx, reply_rx) = async_channel::bounded(1);
                            let _ = elicit_tx
                                .send(AcpEvent::ElicitationPrompt {
                                    session_id,
                                    request: parsed,
                                    reply: reply_tx,
                                })
                                .await;
                            let decision =
                                reply_rx.recv().await.unwrap_or(ElicitationDecision::Cancel);
                            responder.respond(to_acp_elicitation_response(decision))
                        },
                        agent_client_protocol::on_receive_request!(),
                    )
                    .connect_with(transport, |connection| async move {
                        drive_acp_connection(connection, config, cmd_rx, event_tx, auth_active)
                            .await
                    })
                    .await
            });

            let caps = caps_rx.recv().await.expect("caps received");
            assert!(
                caps.get("form").is_some(),
                "expected elicitation.form capability"
            );
            assert!(
                caps.get("url").is_some(),
                "expected elicitation.url capability"
            );

            // Wait for ElicitationPrompt event and respond with Accept.
            let mut got_complete = false;
            for _ in 0..10 {
                let ev = event_rx.recv().await.expect("event");
                match ev {
                    AcpEvent::ElicitationPrompt { request, reply, .. } => {
                        assert_eq!(request.message(), "Pick an option");
                        reply
                            .send(ElicitationDecision::Accept(BTreeMap::from([(
                                "mode".to_string(),
                                ElicitationValue::String("fast".to_string()),
                            )])))
                            .await
                            .expect("send decision");
                    }
                    AcpEvent::ElicitationCompleted { elicitation_id } => {
                        assert_eq!(elicitation_id, "elic_url_1");
                        got_complete = true;
                        break;
                    }
                    _ => {}
                }
            }
            assert!(got_complete, "expected ElicitationCompleted event");

            let resp = elicit_resp_rx.recv().await.expect("elicit response");
            assert_eq!(
                resp.pointer("/result/action"),
                Some(&serde_json::json!("accept"))
            );
            assert_eq!(
                resp.pointer("/result/content/mode"),
                Some(&serde_json::json!("fast"))
            );

            let _ = cmd_tx.send(AcpCommand::Shutdown).await;
            let _ = conn_task.await;
            agent_task.abort();
        });
    }

    #[test]
    fn drive_acp_connection_hands_off_concurrent_prompt_without_premature_turn_finish() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async {
            let (client_to_agent, agent_from_client) = tokio::io::duplex(64 * 1024);
            let (agent_to_client, client_from_agent) = tokio::io::duplex(64 * 1024);

            let (c_read, _c_write) = tokio::io::split(client_from_agent);
            let (_a_read_unused, c_tx) = tokio::io::split(client_to_agent);
            let (a_read, _a_write_unused) = tokio::io::split(agent_from_client);
            let (_a_read2, a_write) = tokio::io::split(agent_to_client);

            let (prompt1_seen_tx, prompt1_seen_rx) = async_channel::bounded::<()>(1);
            let (finish_prompt2_tx, finish_prompt2_rx) = async_channel::bounded::<()>(1);

            let agent_task = tokio::spawn(async move {
                let mut reader = BufReader::new(a_read).lines();
                let mut writer = a_write;
                let mut pending_prompt1_id: Option<serde_json::Value> = None;
                let mut prompt_count = 0u32;

                while let Ok(Some(line)) = reader.next_line().await {
                    let req: serde_json::Value = serde_json::from_str(&line).expect("valid json");
                    let id = req.get("id").cloned();
                    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    match method {
                        "initialize" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": InitializeResponse::new(ProtocolVersion::V1)
                                    .agent_info(Implementation::new("antigravity", "1.6.4"))
                                    .agent_capabilities(AgentCapabilities::new())
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                        }
                        "session/new" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": NewSessionResponse::new(SessionId::new("sess-bg-1"))
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                        }
                        "session/prompt" => {
                            prompt_count += 1;
                            if prompt_count == 1 {
                                // Hold prompt #1 open (simulating background task wait).
                                pending_prompt1_id = id;
                                let _ = prompt1_seen_tx.send(()).await;
                            } else if prompt_count == 2 {
                                // Hand off like `agy acp`: resolve #1 immediately with end_turn,
                                // then resolve #2 only after the test signals completion.
                                if let Some(p1_id) = pending_prompt1_id.take() {
                                    let reply1 = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": p1_id,
                                        "result": { "stopReason": "end_turn" }
                                    });
                                    let mut raw =
                                        serde_json::to_string(&reply1).expect("serialize");
                                    raw.push('\n');
                                    writer.write_all(raw.as_bytes()).await.expect("write");
                                    writer.flush().await.expect("flush");
                                }
                                let _ = finish_prompt2_rx.recv().await;
                                let reply2 = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "stopReason": "end_turn" }
                                });
                                let mut raw = serde_json::to_string(&reply2).expect("serialize");
                                raw.push('\n');
                                writer.write_all(raw.as_bytes()).await.expect("write");
                                writer.flush().await.expect("flush");
                            }
                        }
                        _ => {}
                    }
                }
            });

            let (in_tx, in_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            let (out_tx, mut out_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();

            tokio::spawn(async move {
                let mut reader = c_read;
                let mut buf = [0u8; 4096];
                while let Ok(n) = tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
                    if n == 0 || in_tx.unbounded_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(async move {
                let mut writer = c_tx;
                while let Some(chunk) = futures::StreamExt::next(&mut out_rx).await {
                    if writer.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
            });

            let stream = ChannelStream {
                rx: in_rx,
                tx: out_tx,
                buf: Vec::new(),
                pos: 0,
            };
            let (r, w) = stream.split();
            let transport = ByteStreams::new(w, r);

            let (cmd_tx, cmd_rx) = async_channel::unbounded();
            let (event_tx, event_rx) = async_channel::unbounded();
            let auth_active = Arc::new(AtomicBool::new(false));
            let config = AcpLaunchConfig {
                agent_id: None,
                agent_version: None,
                command: "test".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: PathBuf::from("/tmp"),
                remote_cwd: None,
                resume_session_id: None,
                attach_session_id: None,
                system_prompt: None,
                transport: AcpTransport::Local,
            };

            let conn_task = tokio::spawn(async move {
                Client
                    .v1()
                    .name("aera-test")
                    .connect_with(transport, |connection| async move {
                        drive_acp_connection(connection, config, cmd_rx, event_tx, auth_active)
                            .await
                    })
                    .await
            });

            assert!(matches!(
                event_rx.recv().await.expect("connected"),
                AcpEvent::Connected { .. }
            ));

            cmd_tx
                .send(AcpCommand::SendPrompt(vec![ContentBlock::Text(
                    TextContent::new("start bg task"),
                )]))
                .await
                .expect("send prompt 1");
            prompt1_seen_rx.recv().await.expect("agent saw prompt 1");

            // Send concurrent prompt #2 while #1 is still open.
            cmd_tx
                .send(AcpCommand::SendPrompt(vec![ContentBlock::Text(
                    TextContent::new("follow up"),
                )]))
                .await
                .expect("send prompt 2");

            // Prompt #1 resolves immediately, but no premature TurnFinished should be emitted.
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            assert!(
                event_rx.try_recv().is_err(),
                "superseded prompt #1 must not emit TurnFinished while #2 is active"
            );

            // Now let prompt #2 finish.
            finish_prompt2_tx.send(()).await.expect("release prompt 2");
            match tokio::time::timeout(std::time::Duration::from_secs(2), event_rx.recv())
                .await
                .expect("TurnFinished timeout")
                .expect("TurnFinished event")
            {
                AcpEvent::TurnFinished { stop_reason } => {
                    assert!(stop_reason.eq_ignore_ascii_case("EndTurn"));
                }
                other => panic!("expected TurnFinished, got {other:?}"),
            }

            let _ = cmd_tx.send(AcpCommand::Shutdown).await;
            let _ = conn_task.await;
            agent_task.abort();
        });
    }

    #[test]
    fn drive_acp_connection_reports_concurrent_prompt_rejected_and_keeps_first_turn() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async {
            let (client_to_agent, agent_from_client) = tokio::io::duplex(64 * 1024);
            let (agent_to_client, client_from_agent) = tokio::io::duplex(64 * 1024);

            let (c_read, _c_write) = tokio::io::split(client_from_agent);
            let (_a_read_unused, c_tx) = tokio::io::split(client_to_agent);
            let (a_read, _a_write_unused) = tokio::io::split(agent_from_client);
            let (_a_read2, a_write) = tokio::io::split(agent_to_client);

            let (prompt1_seen_tx, prompt1_seen_rx) = async_channel::bounded::<()>(1);
            let (finish_prompt1_tx, finish_prompt1_rx) = async_channel::bounded::<()>(1);

            let agent_task = tokio::spawn(async move {
                let mut reader = BufReader::new(a_read).lines();
                let mut writer = a_write;
                let mut pending_prompt1_id: Option<serde_json::Value> = None;
                let mut prompt_count = 0u32;

                while let Ok(Some(line)) = reader.next_line().await {
                    let req: serde_json::Value = serde_json::from_str(&line).expect("valid json");
                    let id = req.get("id").cloned();
                    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    match method {
                        "initialize" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": InitializeResponse::new(ProtocolVersion::V1)
                                    .agent_info(Implementation::new("strict-v1", "1.0.0"))
                                    .agent_capabilities(AgentCapabilities::new())
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                        }
                        "session/new" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": NewSessionResponse::new(SessionId::new("sess-strict-1"))
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                        }
                        "session/prompt" => {
                            prompt_count += 1;
                            if prompt_count == 1 {
                                pending_prompt1_id = id;
                                let _ = prompt1_seen_tx.send(()).await;
                            } else if prompt_count == 2 {
                                // Reject concurrent prompt #2 while keeping #1 alive.
                                let err_reply = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": {
                                        "code": -32000,
                                        "message": "Prompt already in progress"
                                    }
                                });
                                let mut raw = serde_json::to_string(&err_reply).expect("serialize");
                                raw.push('\n');
                                writer.write_all(raw.as_bytes()).await.expect("write");
                                writer.flush().await.expect("flush");

                                let _ = finish_prompt1_rx.recv().await;
                                if let Some(p1_id) = pending_prompt1_id.take() {
                                    let reply1 = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": p1_id,
                                        "result": { "stopReason": "end_turn" }
                                    });
                                    let mut raw =
                                        serde_json::to_string(&reply1).expect("serialize");
                                    raw.push('\n');
                                    writer.write_all(raw.as_bytes()).await.expect("write");
                                    writer.flush().await.expect("flush");
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });

            let (in_tx, in_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            let (out_tx, mut out_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();

            tokio::spawn(async move {
                let mut reader = c_read;
                let mut buf = [0u8; 4096];
                while let Ok(n) = tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
                    if n == 0 || in_tx.unbounded_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(async move {
                let mut writer = c_tx;
                while let Some(chunk) = futures::StreamExt::next(&mut out_rx).await {
                    if writer.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
            });

            let stream = ChannelStream {
                rx: in_rx,
                tx: out_tx,
                buf: Vec::new(),
                pos: 0,
            };
            let (r, w) = stream.split();
            let transport = ByteStreams::new(w, r);

            let (cmd_tx, cmd_rx) = async_channel::unbounded();
            let (event_tx, event_rx) = async_channel::unbounded();
            let auth_active = Arc::new(AtomicBool::new(false));
            let config = AcpLaunchConfig {
                agent_id: None,
                agent_version: None,
                command: "test".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: PathBuf::from("/tmp"),
                remote_cwd: None,
                resume_session_id: None,
                attach_session_id: None,
                system_prompt: None,
                transport: AcpTransport::Local,
            };

            let conn_task = tokio::spawn(async move {
                Client
                    .v1()
                    .name("aera-test")
                    .connect_with(transport, |connection| async move {
                        drive_acp_connection(connection, config, cmd_rx, event_tx, auth_active)
                            .await
                    })
                    .await
            });

            assert!(matches!(
                event_rx.recv().await.expect("connected"),
                AcpEvent::Connected { .. }
            ));

            cmd_tx
                .send(AcpCommand::SendPrompt(vec![ContentBlock::Text(
                    TextContent::new("turn 1"),
                )]))
                .await
                .expect("send prompt 1");
            prompt1_seen_rx.recv().await.expect("agent saw prompt 1");

            cmd_tx
                .send(AcpCommand::SendPrompt(vec![ContentBlock::Text(
                    TextContent::new("turn 2 rejected"),
                )]))
                .await
                .expect("send prompt 2");

            match tokio::time::timeout(std::time::Duration::from_secs(2), event_rx.recv())
                .await
                .expect("rejection timeout")
                .expect("rejection event")
            {
                AcpEvent::ConcurrentPromptRejected { message } => {
                    assert!(message.contains("Prompt already in progress"));
                }
                other => panic!("expected ConcurrentPromptRejected, got {other:?}"),
            }

            finish_prompt1_tx.send(()).await.expect("release prompt 1");
            match tokio::time::timeout(std::time::Duration::from_secs(2), event_rx.recv())
                .await
                .expect("TurnFinished timeout")
                .expect("TurnFinished event")
            {
                AcpEvent::TurnFinished { stop_reason } => {
                    assert!(stop_reason.eq_ignore_ascii_case("EndTurn"));
                }
                other => panic!("expected TurnFinished for prompt 1, got {other:?}"),
            }

            let _ = cmd_tx.send(AcpCommand::Shutdown).await;
            let _ = conn_task.await;
            agent_task.abort();
        });
    }

    #[test]
    fn drive_acp_connection_preserves_out_of_order_active_ok_and_ignores_mid_turn_config_err() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async {
            let (client_to_agent, agent_from_client) = tokio::io::duplex(64 * 1024);
            let (agent_to_client, client_from_agent) = tokio::io::duplex(64 * 1024);

            let (c_read, _c_write) = tokio::io::split(client_from_agent);
            let (_a_read_unused, c_tx) = tokio::io::split(client_to_agent);
            let (a_read, _a_write_unused) = tokio::io::split(agent_from_client);
            let (_a_read2, a_write) = tokio::io::split(agent_to_client);

            let (prompt1_seen_tx, prompt1_seen_rx) = async_channel::bounded::<()>(1);
            let (config_failed_tx, config_failed_rx) = async_channel::bounded::<()>(1);

            let agent_task = tokio::spawn(async move {
                let mut reader = BufReader::new(a_read).lines();
                let mut writer = a_write;
                let mut pending_prompt1_id: Option<serde_json::Value> = None;
                let mut prompt_count = 0u32;

                while let Ok(Some(line)) = reader.next_line().await {
                    let req: serde_json::Value = serde_json::from_str(&line).expect("valid json");
                    let id = req.get("id").cloned();
                    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    match method {
                        "initialize" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": InitializeResponse::new(ProtocolVersion::V1)
                                    .agent_info(Implementation::new("ooo-agent", "1.0.0"))
                                    .agent_capabilities(AgentCapabilities::new())
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                        }
                        "session/new" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": NewSessionResponse::new(SessionId::new("sess-ooo-1"))
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                        }
                        "session/set_config_option" => {
                            let reply = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32000, "message": "Cannot change model mid-turn" }
                            });
                            let mut raw = serde_json::to_string(&reply).expect("serialize");
                            raw.push('\n');
                            writer.write_all(raw.as_bytes()).await.expect("write");
                            writer.flush().await.expect("flush");
                            let _ = config_failed_tx.send(()).await;
                        }
                        "session/prompt" => {
                            prompt_count += 1;
                            if prompt_count == 1 {
                                pending_prompt1_id = id;
                                let _ = prompt1_seen_tx.send(()).await;
                            } else if prompt_count == 2 {
                                // Resolve Prompt #2 FIRST with EndTurn, then Prompt #1 with Cancelled.
                                let reply2 = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "stopReason": "end_turn" }
                                });
                                let mut raw = serde_json::to_string(&reply2).expect("serialize");
                                raw.push('\n');
                                writer.write_all(raw.as_bytes()).await.expect("write");
                                writer.flush().await.expect("flush");

                                if let Some(p1_id) = pending_prompt1_id.take() {
                                    let reply1 = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": p1_id,
                                        "result": { "stopReason": "cancelled" }
                                    });
                                    let mut raw =
                                        serde_json::to_string(&reply1).expect("serialize");
                                    raw.push('\n');
                                    writer.write_all(raw.as_bytes()).await.expect("write");
                                    writer.flush().await.expect("flush");
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });

            let (in_tx, in_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            let (out_tx, mut out_rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();

            tokio::spawn(async move {
                let mut reader = c_read;
                let mut buf = [0u8; 4096];
                while let Ok(n) = tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
                    if n == 0 || in_tx.unbounded_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            tokio::spawn(async move {
                let mut writer = c_tx;
                while let Some(chunk) = futures::StreamExt::next(&mut out_rx).await {
                    if writer.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
            });

            let stream = ChannelStream {
                rx: in_rx,
                tx: out_tx,
                buf: Vec::new(),
                pos: 0,
            };
            let (r, w) = stream.split();
            let transport = ByteStreams::new(w, r);

            let (cmd_tx, cmd_rx) = async_channel::unbounded();
            let (event_tx, event_rx) = async_channel::unbounded();
            let auth_active = Arc::new(AtomicBool::new(false));
            let config = AcpLaunchConfig {
                agent_id: None,
                agent_version: None,
                command: "test".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: PathBuf::from("/tmp"),
                remote_cwd: None,
                resume_session_id: None,
                attach_session_id: None,
                system_prompt: None,
                transport: AcpTransport::Local,
            };

            let conn_task = tokio::spawn(async move {
                Client
                    .v1()
                    .name("aera-test")
                    .connect_with(transport, |connection| async move {
                        drive_acp_connection(connection, config, cmd_rx, event_tx, auth_active)
                            .await
                    })
                    .await
            });

            assert!(matches!(
                event_rx.recv().await.expect("connected"),
                AcpEvent::Connected { .. }
            ));

            cmd_tx
                .send(AcpCommand::SendPrompt(vec![ContentBlock::Text(
                    TextContent::new("turn 1"),
                )]))
                .await
                .expect("send prompt 1");
            prompt1_seen_rx.recv().await.expect("agent saw prompt 1");

            // Mid-turn SetConfigOption failure must NOT emit a fatal AcpEvent::Error.
            cmd_tx
                .send(AcpCommand::SetConfigOption {
                    config_id: "model".to_string(),
                    value: "fast".to_string(),
                })
                .await
                .expect("send set_config_option");
            config_failed_rx
                .recv()
                .await
                .expect("agent rejected config option");

            // Send Prompt #2 which resolves with EndTurn BEFORE Prompt #1 resolves with Cancelled.
            cmd_tx
                .send(AcpCommand::SendPrompt(vec![ContentBlock::Text(
                    TextContent::new("turn 2"),
                )]))
                .await
                .expect("send prompt 2");

            match tokio::time::timeout(std::time::Duration::from_secs(2), event_rx.recv())
                .await
                .expect("TurnFinished timeout")
                .expect("TurnFinished event")
            {
                AcpEvent::TurnFinished { stop_reason } => {
                    assert!(
                        stop_reason.eq_ignore_ascii_case("EndTurn"),
                        "out-of-order active EndTurn must not be overwritten by late Cancelled: {stop_reason}"
                    );
                }
                other => panic!("expected TurnFinished(EndTurn), got {other:?}"),
            }

            let _ = cmd_tx.send(AcpCommand::Shutdown).await;
            let _ = conn_task.await;
            agent_task.abort();
        });
    }
}
