//! Real ACP client subprocess transport and session loop.
//!
//! Uses `agent_client_protocol::Client::v1()` over `AcpAgent` (stdio JSON-RPC)
//! and bridges commands/events with GPUI via `async_channel`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ContentBlock, FileSystemCapabilities,
    InitializeRequest, LoadSessionRequest, NewSessionRequest, PermissionOptionKind, PromptRequest,
    ReadTextFileRequest, ReadTextFileResponse, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigId, SessionConfigKind,
    SessionConfigOption as AcpSchemaConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionConfigValueId, SessionId,
    SessionNotification, SetSessionConfigOptionRequest, ToolCallUpdateFields, ToolKind,
    WriteTextFileRequest, WriteTextFileResponse,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent};
use futures::FutureExt as _;

use crate::acp_registry::InstalledAgent;
use crate::model::{ConfigOptionValue, SessionConfigOption};

#[derive(Debug, Clone)]
pub struct AcpLaunchConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub resume_session_id: Option<String>,
}

impl AcpLaunchConfig {
    pub fn from_installed(agent: &InstalledAgent, cwd: PathBuf) -> Self {
        Self {
            command: agent.command.clone(),
            args: agent.args.clone(),
            env: agent.resolved_env(),
            cwd,
            resume_session_id: None,
        }
    }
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
    SendPrompt(Vec<ContentBlock>),
    Cancel,
    SetConfigOption { config_id: String, value: String },
    Shutdown,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AcpEvent {
    Connected {
        session_id: SessionId,
        agent_name: Option<String>,
        config_options: Vec<SessionConfigOption>,
    },
    Notification(SessionNotification),
    FsWrite {
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
    PermissionPrompt {
        title: String,
        tool_kind: Option<String>,
        detail: Option<String>,
        options: Vec<PermissionOptionChoice>,
        reply: async_channel::Sender<Option<String>>,
    },
    ConfigOptionsUpdated(Vec<SessionConfigOption>),
    TurnFinished {
        stop_reason: String,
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

pub async fn run_acp_connection(
    config: AcpLaunchConfig,
    cmd_rx: async_channel::Receiver<AcpCommand>,
    event_tx: async_channel::Sender<AcpEvent>,
) {
    let agent_cfg = AcpAgentConfig::new(config.command)
        .args(config.args)
        .envs(config.env);
    let agent = AcpAgent::new(agent_cfg);

    let notif_tx = event_tx.clone();
    let fs_tx = event_tx.clone();
    let perm_tx = event_tx.clone();
    let conn_tx = event_tx.clone();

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
            let capabilities = ClientCapabilities::new().fs(
                FileSystemCapabilities::new()
                    .read_text_file(true)
                    .write_text_file(true),
            );
            let init_resp = connection
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1).client_capabilities(capabilities),
                )
                .block_task()
                .await?;

            let agent_name = init_resp.agent_info.map(|info| info.name);
            let supports_load = init_resp.agent_capabilities.load_session;

            let (session_id, config_options) = if let Some(ref resume_id) = config.resume_session_id
                && supports_load
            {
                let req = LoadSessionRequest::new(SessionId::new(resume_id.clone()), config.cwd.clone());
                if let Ok(resp) = connection.send_request(req).block_task().await { (
                    SessionId::new(resume_id.clone()),
                    resp.config_options
                        .as_deref()
                        .map_or_default(convert_acp_config_options),
                ) } else {
                    let new_resp = connection
                        .send_request(NewSessionRequest::new(config.cwd))
                        .block_task()
                        .await?;
                    let opts = new_resp
                        .config_options
                        .as_deref()
                        .map_or_default(convert_acp_config_options);
                    (new_resp.session_id, opts)
                }
            } else {
                let new_sess_resp = connection
                    .send_request(NewSessionRequest::new(config.cwd))
                    .block_task()
                    .await?;
                let opts = new_sess_resp
                    .config_options
                    .as_deref()
                    .map_or_default(convert_acp_config_options);
                (new_sess_resp.session_id, opts)
            };

            let _ = conn_tx
                .send(AcpEvent::Connected {
                    session_id: session_id.clone(),
                    agent_name,
                    config_options,
                })
                .await;

            while let Ok(cmd) = cmd_rx.recv().await {
                match cmd {
                    AcpCommand::Shutdown => break,
                    AcpCommand::Cancel => {
                        let _ = connection
                            .send_notification(CancelNotification::new(session_id.clone()));
                    }
                    AcpCommand::SetConfigOption { config_id, value } => {
                        let req = SetSessionConfigOptionRequest::new(
                            session_id.clone(),
                            SessionConfigId::new(config_id),
                            SessionConfigOptionValue::from(SessionConfigValueId::new(value)),
                        );
                        match connection.send_request(req).block_task().await {
                            Ok(resp) => {
                                let converted = convert_acp_config_options(&resp.config_options);
                                let _ = conn_tx
                                    .send(AcpEvent::ConfigOptionsUpdated(converted))
                                    .await;
                            }
                            Err(err) => {
                                let _ = conn_tx
                                    .send(AcpEvent::Error(format!(
                                        "Failed to update config option: {err}"
                                    )))
                                    .await;
                            }
                        }
                    }
                    AcpCommand::SendPrompt(blocks) => {
                        let req = PromptRequest::new(session_id.clone(), blocks);
                        let prompt_raw = std::pin::pin!(connection.send_request(req).block_task());
                        let mut prompt_fut = prompt_raw.fuse();
                        let mut shutdown = false;

                        loop {
                            let cmd_raw = std::pin::pin!(cmd_rx.recv());
                            let mut cmd_fut = cmd_raw.fuse();
                            futures::select! {
                                res = prompt_fut => {
                                    match res {
                                        Ok(resp) => {
                                            let _ = conn_tx
                                                .send(AcpEvent::TurnFinished {
                                                    stop_reason: format!("{:?}", resp.stop_reason),
                                                })
                                                .await;
                                        }
                                        Err(err) => {
                                            let _ = conn_tx
                                                .send(AcpEvent::Error(format!("Prompt error: {err}")))
                                                .await;
                                        }
                                    }
                                    break;
                                }
                                next_cmd = cmd_fut => {
                                    match next_cmd {
                                        Ok(AcpCommand::Cancel) => {
                                            let _ = connection.send_notification(
                                                CancelNotification::new(session_id.clone())
                                            );
                                        }
                                        Ok(AcpCommand::Shutdown) | Err(_) => {
                                            let _ = connection.send_notification(
                                                CancelNotification::new(session_id.clone())
                                            );
                                            shutdown = true;
                                            break;
                                        }
                                        Ok(AcpCommand::SetConfigOption { config_id, value }) => {
                                            let req = SetSessionConfigOptionRequest::new(
                                                session_id.clone(),
                                                SessionConfigId::new(config_id),
                                                SessionConfigOptionValue::from(SessionConfigValueId::new(value)),
                                            );
                                            let _ = connection.send_request(req).block_task().await;
                                        }
                                        Ok(AcpCommand::SendPrompt(_)) => {}
                                    }
                                }
                            }
                        }

                        if shutdown {
                            break;
                        }
                    }
                }
            }

            Ok(())
        })
        .await;

    if let Err(err) = result {
        let _ = event_tx
            .send(AcpEvent::Error(format!("ACP connection error: {err}")))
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
