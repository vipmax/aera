//! End-to-end tests for `aera-remote` over localhost Unix sockets and stdio pipes.
//!
//! Uses `CARGO_BIN_EXE_aera-remote` and an isolated `TempDir` (`AERA_REMOTE_HOME`),
//! never touching `~/aera/` or `~/.ssh/`.

#![cfg(unix)]

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead as _, Write as _};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use aera_remote::client::{
    ClientOptions, ConnectionState, IncomingStreamMsg, LocalProxyTransport, ProxySpawnMode,
    ProxyTransportFactory, ProxyTransportProcess, RemoteHostClient, RemoteHostConfig,
};
use aera_remote::protocol::command::RemoteCommand;
use aera_remote::protocol::rpc::{
    RemoteError, RemoteErrorCode, RemotePlatform, RpcRequest, RpcResponse,
};
use aera_remote::protocol::stream::{
    AcpLifecyclePayload, AcpPermissionReqPayload, RemoteConfigOption, ReplayCompletePayload,
    StreamEventTag,
};
use aera_remote::protocol::{
    DAEMON_VERSION, EXIT_CODE_SERVER_NOT_RUNNING, FrameCodec, FrameKind, PROTOCOL_VERSION,
};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, ContentBlock, ContentChunk, Implementation, InitializeResponse,
    PermissionOption, PermissionOptionId, PermissionOptionKind, PromptResponse,
    RequestPermissionRequest, SessionId, SessionNotification, SessionUpdate, StopReason,
    TextContent, ToolCallId, ToolCallUpdate, ToolCallUpdateFields,
};

fn aera_remote_bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_aera-remote"))
}

fn mock_agent_command(log_path: &Path) -> (String, Vec<String>, BTreeMap<String, String>) {
    let exe = std::env::current_exe()
        .expect("current test exe")
        .to_string_lossy()
        .to_string();
    let args = vec![
        "--exact".to_string(),
        "mock_acp_agent_entrypoint".to_string(),
        "--nocapture".to_string(),
    ];
    let mut env = BTreeMap::new();
    env.insert("AERA_MOCK_ACP_AGENT".to_string(), "1".to_string());
    env.insert(
        "AERA_MOCK_AGENT_LOG".to_string(),
        log_path.to_string_lossy().to_string(),
    );
    (exe, args, env)
}

fn build_client(
    home_dir: &Path,
    identifier: &str,
    options: ClientOptions,
) -> Arc<RemoteHostClient> {
    let mut env_overrides = BTreeMap::new();
    env_overrides.insert(
        "AERA_REMOTE_HOME".to_string(),
        home_dir.to_string_lossy().to_string(),
    );
    let transport = Arc::new(LocalProxyTransport {
        binary_path: aera_remote_bin(),
        identifier: identifier.to_string(),
        socket_dir: Some(home_dir.join("run").join(identifier)),
        env_overrides,
    });
    RemoteHostClient::connect(RemoteHostConfig::local_test(identifier), transport, options)
        .expect("connect client")
}

fn kill_pid(pid: u32) {
    let status = std::process::Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .expect("invoke kill");
    assert!(status.success(), "kill -KILL {pid} failed: {status}");
}

async fn wait_for_connected_event(rx: &async_channel::Receiver<IncomingStreamMsg>) -> u64 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !rem.is_zero(),
            "timed out waiting for AcpLifecycle::Connected"
        );
        let msg = tokio::time::timeout(rem, rx.recv())
            .await
            .expect("recv timeout")
            .expect("stream open");
        if let IncomingStreamMsg::Event {
            seq,
            tag: StreamEventTag::AcpLifecycle,
            payload,
        } = msg
            && let Ok(AcpLifecyclePayload::Connected { .. }) = serde_json::from_slice(&payload)
        {
            return seq;
        }
    }
}

fn extract_chunk_text(payload: &[u8]) -> Option<String> {
    let notif: SessionNotification = serde_json::from_slice(payload).ok()?;
    if let SessionUpdate::AgentMessageChunk(chunk) = notif.update
        && let ContentBlock::Text(text) = chunk.content
    {
        return Some(text.text);
    }
    None
}

/// Entry point invoked inside a child process when `AERA_MOCK_ACP_AGENT=1`.
#[test]
fn mock_acp_agent_entrypoint() {
    if std::env::var_os("AERA_MOCK_ACP_AGENT").is_none() {
        return;
    }
    run_mock_acp_agent();
    std::process::exit(0);
}

fn run_mock_acp_agent() {
    let log_path = std::env::var_os("AERA_MOCK_AGENT_LOG").map(std::path::PathBuf::from);
    let append_log = |line: &str| {
        if let Some(ref p) = log_path
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
        {
            let _ = writeln!(f, "{line}");
        }
    };

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock().lines();
    let mut writer = stdout.lock();

    let send_json = |writer: &mut std::io::StdoutLock<'_>, val: &serde_json::Value| {
        let mut s = serde_json::to_string(val).expect("serialize json");
        s.push('\n');
        writer.write_all(s.as_bytes()).expect("write stdout");
        writer.flush().expect("flush stdout");
    };

    let session_id = SessionId::new("mock-acp-sess-1");

    while let Some(Ok(line)) = reader.next() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");

        match method {
            "initialize" => {
                let resp = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": InitializeResponse::new(ProtocolVersion::V1)
                        .agent_info(Implementation::new("mock-agent", "0.1.0").title("Mock Agent"))
                        .agent_capabilities(AgentCapabilities::new())
                });
                send_json(&mut writer, &resp);
            }
            "session/new" => {
                let resp = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "sessionId": session_id,
                        "configOptions": [{
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "currentValue": "m1",
                            "options": [
                                {"value": "m1", "name": "Model One"},
                                {"value": "m2", "name": "Model Two"}
                            ]
                        }]
                    }
                });
                send_json(&mut writer, &resp);
            }
            "session/set_config_option" => {
                let value = req
                    .pointer("/params/value")
                    .and_then(|v| v.as_str())
                    .unwrap_or("m1");
                let resp = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "configOptions": [{
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "currentValue": value,
                            "options": [
                                {"value": "m1", "name": "Model One"},
                                {"value": "m2", "name": "Model Two"}
                            ]
                        }]
                    }
                });
                send_json(&mut writer, &resp);
            }
            "session/prompt" => {
                let prompt_text = req
                    .pointer("/params/prompt/0/text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                append_log(&format!("PROMPT:{prompt_text}"));

                if let Some(count_str) = prompt_text.strip_prefix("STREAM:") {
                    let count: usize = count_str.parse().unwrap_or(20);
                    for i in 1..=count {
                        let notif = SessionNotification::new(
                            session_id.clone(),
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new(format!("chunk-{i}"))),
                            )),
                        );
                        let msg = serde_json::json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": notif,
                        });
                        send_json(&mut writer, &msg);
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    let resp = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": PromptResponse::new(StopReason::EndTurn),
                    });
                    send_json(&mut writer, &resp);
                } else if prompt_text.starts_with("PERM:") {
                    // Delay slightly so client can kill proxy before permission arrives.
                    std::thread::sleep(Duration::from_millis(120));

                    let perm_req_id = 9001;
                    let perm_req = RequestPermissionRequest::new(
                        session_id.clone(),
                        ToolCallUpdate::new(
                            ToolCallId::new("tc-1"),
                            ToolCallUpdateFields::new().title("Execute test action"),
                        ),
                        vec![
                            PermissionOption::new(
                                PermissionOptionId::new("allow_once"),
                                "Allow Once",
                                PermissionOptionKind::AllowOnce,
                            ),
                            PermissionOption::new(
                                PermissionOptionId::new("reject_once"),
                                "Reject",
                                PermissionOptionKind::RejectOnce,
                            ),
                        ],
                    );
                    let rpc_req = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": perm_req_id,
                        "method": "session/request_permission",
                        "params": perm_req,
                    });
                    send_json(&mut writer, &rpc_req);

                    // Wait for permission response from supervisor.
                    let mut chosen = "unknown".to_string();
                    for next_line in reader.by_ref() {
                        let Ok(next_line) = next_line else {
                            break;
                        };
                        let Ok(reply) = serde_json::from_str::<serde_json::Value>(&next_line)
                        else {
                            continue;
                        };
                        if reply.get("id").and_then(serde_json::Value::as_i64) == Some(perm_req_id)
                        {
                            if let Some(opt) = reply
                                .pointer("/result/outcome/optionId")
                                .and_then(|v| v.as_str())
                            {
                                chosen = opt.to_string();
                            }
                            break;
                        }
                    }
                    append_log(&format!("PERM_REPLY:{chosen}"));

                    let notif = SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(format!("perm-outcome:{chosen}")),
                        ))),
                    );
                    let msg = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": notif,
                    });
                    send_json(&mut writer, &msg);

                    let resp = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": PromptResponse::new(StopReason::EndTurn),
                    });
                    send_json(&mut writer, &resp);
                } else {
                    let notif = SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(format!("echo:{prompt_text}")),
                        ))),
                    );
                    let msg = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": notif,
                    });
                    send_json(&mut writer, &msg);
                    let resp = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": PromptResponse::new(StopReason::EndTurn),
                    });
                    send_json(&mut writer, &resp);
                }
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_offline_streaming_reconnect_and_exact_after_seq_replay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("agent.log");
    let (cmd, args, env) = mock_agent_command(&log_path);

    let client = build_client(
        tmp.path(),
        "e2e-replay",
        ClientOptions {
            initial_backoff: Duration::from_millis(80),
            max_backoff: Duration::from_millis(200),
            ..ClientOptions::default()
        },
    );
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let (session_id, _stream_id, ev_rx) = client
        .start_session(
            "mock-agent".to_string(),
            cmd,
            args,
            env,
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("start_session");

    let _ = wait_for_connected_event(&ev_rx).await;

    let blocks_json =
        serde_json::to_string(&vec![ContentBlock::Text(TextContent::new("STREAM:20"))])
            .expect("blocks json");
    let key = client.next_idempotency_key();
    let resp = client
        .call(RpcRequest::SessionSendPrompt {
            idempotency_key: key,
            session_id: session_id.clone(),
            blocks_json,
        })
        .await
        .expect("send prompt");
    assert!(matches!(resp, RpcResponse::Ack));

    let mut received_chunks = Vec::new();
    let mut seen_seqs = HashSet::new();
    let mut last_seq = 0u64;
    let mut killed_proxy = false;
    let mut saw_replay_complete = false;
    let mut saw_turn_finished = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !saw_turn_finished {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !rem.is_zero(),
            "timed out waiting for turn finish; chunks={received_chunks:?}"
        );
        let msg = tokio::time::timeout(rem, ev_rx.recv())
            .await
            .expect("recv timeout")
            .expect("stream open");

        match msg {
            IncomingStreamMsg::Event { seq, tag, payload } => {
                match tag {
                    StreamEventTag::ReplayComplete => {
                        saw_replay_complete = true;
                    }
                    StreamEventTag::AcpRawNotification => {
                        assert!(
                            seq > last_seq,
                            "seq must strictly increase (no duplicates or gaps): got {seq} after {last_seq}"
                        );
                        assert!(seen_seqs.insert(seq), "duplicate seq {seq}");
                        last_seq = seq;

                        if let Some(txt) = extract_chunk_text(&payload) {
                            received_chunks.push(txt);
                        }
                        if received_chunks.len() == 3 && !killed_proxy {
                            killed_proxy = true;
                            let pid = client.current_proxy_pid().expect("proxy pid");
                            kill_pid(pid);
                            // Wait briefly so agent produces chunks while proxy is dead.
                            tokio::time::sleep(Duration::from_millis(120)).await;
                        }
                    }
                    StreamEventTag::AcpLifecycle => {
                        assert!(seq > last_seq);
                        assert!(seen_seqs.insert(seq));
                        last_seq = seq;
                        if let Ok(AcpLifecyclePayload::TurnFinished { .. }) =
                            serde_json::from_slice(&payload)
                        {
                            saw_turn_finished = true;
                        }
                    }
                    _ => {}
                }
            }
            other => panic!("unexpected stream msg: {other:?}"),
        }
    }

    assert!(killed_proxy);
    assert!(
        saw_replay_complete,
        "expected ReplayComplete after reconnect"
    );
    let expected: Vec<String> = (1..=20).map(|i| format!("chunk-{i}")).collect();
    assert_eq!(received_chunks, expected);

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_permission_prompt_survives_offline_and_resumes_on_reply() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("perm_agent.log");
    let (cmd, args, env) = mock_agent_command(&log_path);

    let client = build_client(
        tmp.path(),
        "e2e-perm",
        ClientOptions {
            initial_backoff: Duration::from_millis(80),
            max_backoff: Duration::from_millis(200),
            ..ClientOptions::default()
        },
    );
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let (session_id, _stream_id, ev_rx) = client
        .start_session(
            "mock-agent".to_string(),
            cmd,
            args,
            env,
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("start_session");
    let _ = wait_for_connected_event(&ev_rx).await;

    let blocks_json = serde_json::to_string(&vec![ContentBlock::Text(TextContent::new("PERM:go"))])
        .expect("blocks json");
    let key = client.next_idempotency_key();
    client
        .call(RpcRequest::SessionSendPrompt {
            idempotency_key: key,
            session_id: session_id.clone(),
            blocks_json,
        })
        .await
        .expect("send prompt");

    // Kill proxy immediately BEFORE the agent emits the permission request (120ms delay).
    let pid = client.current_proxy_pid().expect("proxy pid");
    kill_pid(pid);

    let mut saw_perm_req = false;
    let mut saw_outcome_chunk = false;
    let mut saw_turn_finished = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !saw_turn_finished {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for permission flow");
        let msg = tokio::time::timeout(rem, ev_rx.recv())
            .await
            .expect("recv timeout")
            .expect("stream open");

        if let IncomingStreamMsg::Event { tag, payload, .. } = msg {
            match tag {
                StreamEventTag::AcpPermissionReq => {
                    let perm: AcpPermissionReqPayload =
                        serde_json::from_slice(&payload).expect("perm payload");
                    saw_perm_req = true;

                    // Wait until client is back in Connected state before sending reply.
                    client
                        .wait_connected(Duration::from_secs(5))
                        .await
                        .expect("reconnected");

                    let reply_key = client.next_idempotency_key();
                    let reply_res = client
                        .call(RpcRequest::SessionPermissionReply {
                            idempotency_key: reply_key,
                            session_id: session_id.clone(),
                            permission_req_id: perm.permission_req_id,
                            option_id: Some("allow_once".to_string()),
                        })
                        .await
                        .expect("permission reply");
                    assert!(matches!(reply_res, RpcResponse::Ack));
                }
                StreamEventTag::AcpRawNotification => {
                    if let Some(txt) = extract_chunk_text(&payload)
                        && txt == "perm-outcome:allow_once"
                    {
                        saw_outcome_chunk = true;
                    }
                }
                StreamEventTag::AcpLifecycle => {
                    if let Ok(AcpLifecyclePayload::TurnFinished { .. }) =
                        serde_json::from_slice(&payload)
                    {
                        saw_turn_finished = true;
                    }
                }
                _ => {}
            }
        }
    }

    assert!(saw_perm_req);
    assert!(saw_outcome_chunk);
    let log_text = std::fs::read_to_string(&log_path).expect("agent log");
    assert!(log_text.contains("PERM_REPLY:allow_once"));

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_idempotency_key_deduplicates_send_prompt() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("idemp_agent.log");
    let (cmd, args, env) = mock_agent_command(&log_path);

    let client = build_client(tmp.path(), "e2e-idemp", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let (session_id, _stream_id, ev_rx) = client
        .start_session(
            "mock-agent".to_string(),
            cmd,
            args,
            env,
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("start_session");
    let _ = wait_for_connected_event(&ev_rx).await;

    let blocks_json =
        serde_json::to_string(&vec![ContentBlock::Text(TextContent::new("ECHO:once"))])
            .expect("blocks json");
    let same_key = client.next_idempotency_key();

    let r1 = client
        .call(RpcRequest::SessionSendPrompt {
            idempotency_key: same_key,
            session_id: session_id.clone(),
            blocks_json: blocks_json.clone(),
        })
        .await
        .expect("first prompt");
    let r2 = client
        .call(RpcRequest::SessionSendPrompt {
            idempotency_key: same_key,
            session_id: session_id.clone(),
            blocks_json,
        })
        .await
        .expect("duplicate prompt");
    assert!(matches!(r1, RpcResponse::Ack));
    assert!(matches!(r2, RpcResponse::Ack));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for TurnFinished");
        let msg = tokio::time::timeout(rem, ev_rx.recv())
            .await
            .expect("recv")
            .expect("open");
        if let IncomingStreamMsg::Event {
            tag: StreamEventTag::AcpLifecycle,
            payload,
            ..
        } = msg
            && let Ok(AcpLifecyclePayload::TurnFinished { .. }) = serde_json::from_slice(&payload)
        {
            break;
        }
    }

    tokio::time::sleep(Duration::from_millis(80)).await;
    let log_text = std::fs::read_to_string(&log_path).expect("agent log");
    let prompt_count = log_text
        .lines()
        .filter(|l| l.starts_with("PROMPT:ECHO:once"))
        .count();
    assert_eq!(prompt_count, 1, "expected deduplicated prompt execution");

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_separate_clients_and_stale_session_start_idempotency_never_hang() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("multi_client_idemp.log");
    let (cmd, args, env) = mock_agent_command(&log_path);

    // Client 1 starts a session with automatic randomized idempotency key and kills it.
    let client1 = build_client(tmp.path(), "e2e-idemp-restart", ClientOptions::default());
    client1
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("client1 connected");
    let key1 = client1.next_idempotency_key();
    let (sid1, _h1, rx1) = client1
        .start_session(
            "mock-agent".to_string(),
            cmd.clone(),
            args.clone(),
            env.clone(),
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("client1 start_session");
    let _ = wait_for_connected_event(&rx1).await;
    client1.kill_session(&sid1).await.expect("kill sid1");
    client1.shutdown().await;

    // Client 2 (fresh RemoteHostClient against the same live daemon) gets a distinct seed and works.
    let client2 = build_client(tmp.path(), "e2e-idemp-restart", ClientOptions::default());
    client2
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("client2 connected");
    let key2 = client2.next_idempotency_key();
    assert_ne!(
        key1, key2,
        "separate clients must seed distinct idempotency keys"
    );

    let (sid2, _h2, rx2) = client2
        .start_session(
            "mock-agent".to_string(),
            cmd.clone(),
            args.clone(),
            env.clone(),
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("client2 start_session");
    assert_ne!(sid1, sid2);
    let _ = wait_for_connected_event(&rx2).await;

    // Even if a legacy client sends identical `idempotency_key = 1`, once the previous session
    // exits the daemon must start a fresh session rather than returning the dead session.
    let legacy_req = |cmd_path: &str, cmd_args: &[String], cmd_env: &BTreeMap<String, String>| {
        RpcRequest::SessionStart {
            idempotency_key: 1,
            agent_id: "mock-agent".to_string(),
            command: cmd_path.to_string(),
            args: cmd_args.to_vec(),
            env: cmd_env.clone(),
            remote_cwd: tmp.path().to_string_lossy().to_string(),
            resume_session_id: None,
            system_prompt: None,
        }
    };
    let resp_a = client2
        .call(legacy_req(&cmd, &args, &env))
        .await
        .expect("legacy SessionStart 1");
    let sid_a = match resp_a {
        RpcResponse::SessionStarted { session_id, .. } => session_id,
        other => panic!("unexpected response: {other:?}"),
    };
    client2
        .kill_session(&sid_a)
        .await
        .expect("kill legacy sid_a");

    let resp_b = client2
        .call(legacy_req(&cmd, &args, &env))
        .await
        .expect("legacy SessionStart after kill");
    let sid_b = match resp_b {
        RpcResponse::SessionStarted { session_id, .. } => session_id,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_ne!(
        sid_a, sid_b,
        "stale exited SessionStart idempotency entry must not block starting a new session"
    );

    let _ = client2.kill_session(&sid2).await;
    let _ = client2.kill_session(&sid_b).await;
    let _ = client2.call(RpcRequest::ShutdownDaemon).await;
    client2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_daemon_crash_returns_exit_90_and_server_restarted_state() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let socket_dir = tmp.path().join("run").join("e2e-crash");

    let client = build_client(
        tmp.path(),
        "e2e-crash",
        ClientOptions {
            initial_backoff: Duration::from_millis(60),
            max_backoff: Duration::from_millis(120),
            ..ClientOptions::default()
        },
    );
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let initial_boot_id = match client.state() {
        ConnectionState::Connected { daemon_boot_id, .. } => daemon_boot_id,
        other => panic!("expected Connected, got {other:?}"),
    };

    // Read daemon PID from daemon.pid and kill the daemon process.
    let pid_text = std::fs::read_to_string(socket_dir.join("daemon.pid")).expect("daemon.pid");
    let daemon_pid: u32 = pid_text
        .lines()
        .next()
        .expect("pid line")
        .trim()
        .parse()
        .expect("valid pid");
    kill_pid(daemon_pid);

    // Also verify directly that `aera-remote proxy --reconnect` returns exit code 90 when daemon is dead.
    // (Use a separate non-running identifier so it doesn't race the client's auto-cold-start.)
    let status = std::process::Command::new(aera_remote_bin())
        .arg("proxy")
        .arg("--identifier")
        .arg("nonexistent-dead-daemon")
        .arg("--socket-dir")
        .arg(tmp.path().join("run").join("nonexistent-dead-daemon"))
        .arg("--reconnect")
        .env("AERA_REMOTE_HOME", tmp.path())
        .status()
        .expect("run proxy --reconnect");
    assert_eq!(status.code(), Some(EXIT_CODE_SERVER_NOT_RUNNING));

    // Kill the client's proxy too so reconnect runs immediately if it hadn't seen EOF yet.
    if let Some(proxy_pid) = client.current_proxy_pid() {
        let _ = std::process::Command::new("kill")
            .arg("-KILL")
            .arg(proxy_pid.to_string())
            .status();
    }

    // Wait for client to detect ServerRestarted and auto-cold-start a new daemon.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if client.server_restarted_count() >= 1
            && let ConnectionState::Connected { daemon_boot_id, .. } = client.state()
            && daemon_boot_id != initial_boot_id
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for ServerRestarted + new daemon; state={:?}, restarts={}",
            client.state(),
            client.server_restarted_count()
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // Verify ProtocolMismatch handling on Hello.
    let err = client
        .call(RpcRequest::Hello {
            protocol_version: 999,
            client_id: "bad".to_string(),
        })
        .await
        .expect_err("must reject bad protocol");
    assert_eq!(err.code, RemoteErrorCode::ProtocolMismatch);

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[test]
fn e2e_version_and_exec_command_without_shell_escaping() {
    let ver_out = std::process::Command::new(aera_remote_bin())
        .arg("version")
        .output()
        .expect("run version");
    assert!(ver_out.status.success());
    let ver_str = String::from_utf8_lossy(&ver_out.stdout);
    assert!(ver_str.contains(&format!("protocol={PROTOCOL_VERSION}")));
    assert!(ver_str.contains(&format!("version={DAEMON_VERSION}")));

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut env = BTreeMap::new();
    env.insert(
        "AERA_TEST_SECRET".to_string(),
        "s3cr3t 'with' \"quotes\" & spaces".to_string(),
    );
    let cmd = RemoteCommand {
        program: "/bin/sh".to_string(),
        args: vec![
            "-c".to_string(),
            "printf '%s|%s' \"$AERA_TEST_SECRET\" \"$PWD\"".to_string(),
        ],
        env,
        working_dir: Some(tmp.path().to_string_lossy().to_string()),
    };
    let encoded = cmd.encode().expect("encode cmd");

    let mut child = std::process::Command::new(aera_remote_bin())
        .arg("exec")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn exec");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(&encoded)
        .expect("write cmd");
    let out = child.wait_with_output().expect("wait exec");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let canonical_tmp = std::fs::canonicalize(tmp.path()).expect("canonicalize");
    assert!(stdout.contains("s3cr3t 'with' \"quotes\" & spaces|"));
    assert!(stdout.ends_with(&canonical_tmp.to_string_lossy().to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_profile_delta_sync_uploads_missing_pulls_newer_and_enforces_0600() {
    use aera_remote::client::ProfileSyncClient;
    use aera_remote::protocol::profile::ProfileSyncMode;

    let tmp = tempfile::tempdir().expect("tempdir");
    let local_profile_dir = tmp.path().join("local-profile");
    std::fs::create_dir_all(local_profile_dir.join("projects")).expect("mkdir projects");
    std::fs::write(
        local_profile_dir.join(".credentials.json"),
        br#"{"oauth":"fresh-local"}"#,
    )
    .expect("write local creds");
    std::fs::write(
        local_profile_dir.join("projects/skip.jsonl"),
        b"should-not-sync",
    )
    .expect("write skip");

    // Pre-seed remote profile dir inside AERA_REMOTE_HOME with a remote-only file that is newer.
    let remote_profile_dir = tmp.path().join("profiles").join("claude-work");
    std::fs::create_dir_all(&remote_profile_dir).expect("mkdir remote profile");
    std::fs::write(
        remote_profile_dir.join("settings.json"),
        br#"{"remote_setting":true}"#,
    )
    .expect("write remote settings");

    let client = build_client(tmp.path(), "e2e-profile", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    // RemoteOnly must be a complete no-op.
    let noop_report = ProfileSyncClient::sync_profile(
        &client,
        &local_profile_dir,
        "claude-work",
        "claude-code-acp",
        ProfileSyncMode::RemoteOnly,
    )
    .await
    .expect("remote-only noop");
    assert_eq!(noop_report.uploaded, Vec::<String>::new());
    assert_eq!(noop_report.downloaded, Vec::<String>::new());
    assert!(!remote_profile_dir.join(".credentials.json").exists());

    // BidirectionalSync uploads `.credentials.json`, skips `projects/skip.jsonl`, and pulls `settings.json`.
    let report = ProfileSyncClient::sync_profile(
        &client,
        &local_profile_dir,
        "claude-work",
        "claude-code-acp",
        ProfileSyncMode::BidirectionalSync,
    )
    .await
    .expect("bidirectional sync");

    assert_eq!(report.uploaded, vec![".credentials.json".to_string()]);
    assert_eq!(report.downloaded, vec!["settings.json".to_string()]);

    let remote_creds = remote_profile_dir.join(".credentials.json");
    assert_eq!(
        std::fs::read(&remote_creds).expect("read remote creds"),
        br#"{"oauth":"fresh-local"}"#
    );
    assert!(!remote_profile_dir.join("projects/skip.jsonl").exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&remote_creds)
            .expect("stat creds")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "remote credentials must have 0600 permissions");
    }

    assert_eq!(
        std::fs::read(local_profile_dir.join("settings.json")).expect("read pulled settings"),
        br#"{"remote_setting":true}"#
    );

    // Second sync must be an exact zero-transfer delta!
    let report_second = ProfileSyncClient::sync_profile(
        &client,
        &local_profile_dir,
        "claude-work",
        "claude-code-acp",
        ProfileSyncMode::BidirectionalSync,
    )
    .await
    .expect("second sync");
    assert_eq!(report_second.uploaded, Vec::<String>::new());
    assert_eq!(report_second.downloaded, Vec::<String>::new());

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_agent_probe_and_install_from_local_targz_archive() {
    use sha2::{Digest as _, Sha256};

    let tmp = tempfile::tempdir().expect("tempdir");

    // Build a tiny valid .tar.gz containing `bin/demo-agent`.
    let archive_path = tmp.path().join("demo-agent.tar.gz");
    {
        let gz_file = std::fs::File::create(&archive_path).expect("create tar.gz");
        let enc = flate2::write::GzEncoder::new(gz_file, flate2::Compression::default());
        let mut tar = tar::Builder::new(enc);
        let script = b"#!/bin/sh
echo demo-agent-ok
";
        let mut header = tar::Header::new_gnu();
        header.set_size(script.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "bin/demo-agent", &script[..])
            .expect("append entry");
        let enc = tar.into_inner().expect("finish tar");
        enc.finish().expect("finish gz");
    }
    let archive_bytes = std::fs::read(&archive_path).expect("read archive");
    let sha_digest = Sha256::digest(&archive_bytes);
    let mut sha_hex = String::new();
    for b in sha_digest {
        use std::fmt::Write as _;
        let _ = write!(&mut sha_hex, "{b:02x}");
    }

    let client = build_client(tmp.path(), "e2e-installer", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let probe_before = client
        .call(RpcRequest::AgentProbeInstalled {
            agent_ids: vec!["demo-agent".to_string()],
            preferred_cmds: BTreeMap::new(),
        })
        .await
        .expect("probe before");
    match probe_before {
        RpcResponse::AgentProbeResult { installed } => {
            assert_eq!(installed.len(), 1);
            assert!(!installed[0].installed);
        }
        other => panic!("unexpected probe resp: {other:?}"),
    }

    let install_resp = client
        .call(RpcRequest::AgentInstallFromRegistry {
            agent_id: "demo-agent".to_string(),
            version: "1.2.3".to_string(),
            archive_url: format!("file://{}", archive_path.display()),
            cmd_rel_path: "./bin/demo-agent".to_string(),
            expected_sha256: Some(sha_hex),
        })
        .await
        .expect("install from archive");

    let installed_cmd = match install_resp {
        RpcResponse::AgentInstalled {
            agent_id,
            version,
            command,
        } => {
            assert_eq!(agent_id, "demo-agent");
            assert_eq!(version, "1.2.3");
            command
        }
        other => panic!("unexpected install resp: {other:?}"),
    };

    assert!(std::path::Path::new(&installed_cmd).is_file());
    let probe_after = client
        .call(RpcRequest::AgentProbeInstalled {
            agent_ids: vec!["demo-agent".to_string()],
            preferred_cmds: BTreeMap::new(),
        })
        .await
        .expect("probe after");
    match probe_after {
        RpcResponse::AgentProbeResult { installed } => {
            assert!(installed[0].installed);
            assert_eq!(
                installed[0].command.as_deref(),
                Some(installed_cmd.as_str())
            );
        }
        other => panic!("unexpected probe resp: {other:?}"),
    }

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_fs_read_dirs_chunked_read_atomic_write_and_hash_conflict() {
    use sha2::{Digest as _, Sha256};

    let tmp = tempfile::tempdir().expect("tempdir");
    let proj = tmp.path().join("project");
    std::fs::create_dir_all(proj.join("src")).expect("mkdir src");
    std::fs::create_dir_all(proj.join("target/debug")).expect("mkdir target");
    std::fs::create_dir_all(proj.join(".git/objects")).expect("mkdir .git");
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname = \"app\"\n").expect("cargo");
    std::fs::write(proj.join(".hidden"), "secret\n").expect("hidden");
    // > 200 KiB payload to span multiple 64 KiB bulk stream chunks.
    let large_body: Vec<u8> = b"0123456789abcdef\n".repeat(13_000);
    let large_path = proj.join("src/large.txt");
    std::fs::write(&large_path, &large_body).expect("write large");
    std::fs::write(proj.join("bin.dat"), [0_u8, 1, 2, 3, 255]).expect("write bin");

    let client = build_client(tmp.path(), "e2e-fs", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let listings = client
        .fs_read_dirs_batch(vec![
            proj.to_string_lossy().to_string(),
            proj.join("src").to_string_lossy().to_string(),
        ])
        .await
        .expect("read dirs batch");
    assert_eq!(listings.len(), 2);
    let root_names: Vec<&str> = listings[0]
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(root_names, vec!["src", "bin.dat", "Cargo.toml"]);

    let read_large = client
        .fs_read_file(large_path.to_string_lossy().as_ref(), 4 * 1024 * 1024)
        .await
        .expect("read large file");
    assert!(!read_large.is_binary);
    assert_eq!(read_large.bytes, large_body);

    let read_bin = client
        .fs_read_file(
            proj.join("bin.dat").to_string_lossy().as_ref(),
            4 * 1024 * 1024,
        )
        .await
        .expect("read binary file");
    assert!(read_bin.is_binary);

    let stat = client
        .fs_stat(large_path.to_string_lossy().as_ref())
        .await
        .expect("stat");
    assert!(stat.exists);
    assert!(!stat.is_dir);
    assert_eq!(stat.sha256, Some(read_large.sha256));

    // Write with matching expected_sha256 succeeds and returns new SHA-256.
    let updated_v1 = b"updated by user v1\n".repeat(4_500); // > 64 KiB
    let sha_v1 = client
        .fs_write_file(
            large_path.to_string_lossy().as_ref(),
            Some(read_large.sha256),
            &updated_v1,
        )
        .await
        .expect("write with valid sha");
    assert_eq!(std::fs::read(&large_path).expect("disk v1"), updated_v1);
    assert_eq!(sha_v1, <[u8; 32]>::from(Sha256::digest(&updated_v1)));

    // Simulate concurrent agent edit on the remote host.
    let agent_edit = b"edited concurrently by remote agent\n";
    std::fs::write(&large_path, agent_edit).expect("agent write");

    // Stale expected_sha256 must fail with HashConflict without clobbering agent's edit.
    let conflict_err = client
        .fs_write_file(
            large_path.to_string_lossy().as_ref(),
            Some(sha_v1),
            b"stale overwrite\n",
        )
        .await
        .expect_err("must reject stale write");
    assert_eq!(conflict_err.code, RemoteErrorCode::HashConflict);
    assert_eq!(
        std::fs::read(&large_path).expect("disk preserved"),
        agent_edit
    );

    // Force overwrite with expected_sha256: None succeeds.
    let forced = b"force overwrite wins\n";
    let sha_forced = client
        .fs_write_file(large_path.to_string_lossy().as_ref(), None, forced)
        .await
        .expect("force overwrite");
    assert_eq!(std::fs::read(&large_path).expect("disk forced"), forced);
    assert_eq!(sha_forced, <[u8; 32]>::from(Sha256::digest(forced)));

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Aera Test")
        .env("GIT_AUTHOR_EMAIL", "test@aera.dev")
        .env("GIT_COMMITTER_NAME", "Aera Test")
        .env("GIT_COMMITTER_EMAIL", "test@aera.dev")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_remote_git_service_snapshot_diff_worktree_history_and_turn_diff() {
    use aera_remote::protocol::rpc::RemoteComparisonTarget;

    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).expect("mkdir src");
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Aera Test"]);
    run_git(&repo, &["config", "user.email", "test@aera.dev"]);

    std::fs::write(repo.join("README.md"), "# Remote Demo\n").expect("readme");
    std::fs::write(repo.join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").expect("lib");
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial commit"]);

    std::fs::write(repo.join("src/lib.rs"), "pub fn v() -> i32 { 2 }\n").expect("lib v2");
    run_git(&repo, &["add", "src/lib.rs"]);
    run_git(&repo, &["commit", "-m", "bump value to 2"]);
    let head_hash = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_string();

    let client = build_client(tmp.path(), "e2e-git", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    // git_find_root from subdir and canonical comparison
    let canon_repo = std::fs::canonicalize(&repo).expect("canon repo");
    let found_root = client
        .git_find_root(repo.join("src").to_string_lossy().as_ref())
        .await
        .expect("find root")
        .expect("some root");
    assert_eq!(
        std::fs::canonicalize(&found_root).expect("canon found"),
        canon_repo
    );

    let non_repo = tmp.path().join("plain_dir");
    std::fs::create_dir_all(&non_repo).expect("plain dir");
    assert!(
        client
            .git_find_root(non_repo.to_string_lossy().as_ref())
            .await
            .expect("non repo find")
            .is_none()
    );

    // Pre-turn snapshot before unstaged edits
    let repo_str = found_root.clone();
    let pre_snap = client
        .git_turn_snapshot(&repo_str)
        .await
        .expect("turn snapshot");

    // Apply unstaged modification + untracked file
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub fn v() -> i32 { 42 }\n// turn edit\n",
    )
    .expect("edit lib");
    std::fs::write(repo.join("notes.txt"), "untracked line\n").expect("untracked");

    let snap_bytes = client
        .git_load_snapshot(&repo_str, RemoteComparisonTarget::Head)
        .await
        .expect("load snapshot");
    let snap_text = String::from_utf8_lossy(&snap_bytes);
    assert!(
        snap_text.contains("src/lib.rs"),
        "snapshot missing lib.rs: {snap_text}"
    );
    assert!(snap_text.contains("+pub fn v() -> i32 { 42 }"));
    assert!(
        snap_text.contains("notes.txt"),
        "snapshot missing untracked file"
    );

    let file_diff_bytes = client
        .git_load_file_diff(&repo_str, "src/lib.rs")
        .await
        .expect("load file diff");
    let file_diff_text = String::from_utf8_lossy(&file_diff_bytes);
    assert!(file_diff_text.contains("+pub fn v() -> i32 { 42 }"));

    // Turn diff -> revert -> restore cycle
    let turn_diff = client
        .git_turn_diff(&repo_str, pre_snap)
        .await
        .expect("turn diff")
        .expect("non-empty turn diff");
    assert!(turn_diff.can_revert);
    assert!(turn_diff.files.iter().any(|f| f.path == "src/lib.rs"));
    let backend_state = turn_diff.backend_state.clone().expect("backend state");

    let reverted = client
        .git_turn_revert(&repo_str, backend_state, false, Vec::new(), Vec::new())
        .await
        .expect("turn revert");
    assert!(reverted.ok && reverted.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("src/lib.rs")).expect("after revert"),
        "pub fn v() -> i32 { 2 }\n"
    );
    assert!(!repo.join("notes.txt").exists());

    let restored = client
        .git_turn_restore(
            &repo_str,
            reverted.backend_state.expect("reverted state"),
            true,
            turn_diff.raw_diff,
            Vec::new(),
        )
        .await
        .expect("turn restore");
    assert!(restored.ok && !restored.is_reverted);
    assert!(
        std::fs::read_to_string(repo.join("src/lib.rs"))
            .expect("after restore")
            .contains("42")
    );

    // Branch metadata + worktree create/remove
    let (current_branch, branches, worktrees) = client
        .git_load_branch_metadata(&repo_str)
        .await
        .expect("branch meta");
    assert_eq!(current_branch, "main");
    assert!(branches.contains(&"main".to_string()));
    assert_ne!(worktrees.len(), 0);

    let wt_path = client
        .git_create_worktree(&repo_str, "wt-feature", None)
        .await
        .expect("create worktree");
    assert!(Path::new(&wt_path).is_dir());
    let (_, branches_after, worktrees_after) = client
        .git_load_branch_metadata(&repo_str)
        .await
        .expect("branch meta after");
    assert!(branches_after.contains(&"wt-feature".to_string()));
    assert!(worktrees_after.len() >= 2);

    client
        .git_remove_worktree(&repo_str, &wt_path, true)
        .await
        .expect("remove worktree");
    assert!(!Path::new(&wt_path).exists());

    // Commit history + single commit + search + commit files
    let (commits, has_more) = client
        .git_read_commits(&repo_str, 0, 10)
        .await
        .expect("read commits");
    assert!(!has_more);
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].summary, "bump value to 2");

    let single = client
        .git_single_commit(&repo_str, &head_hash, true)
        .await
        .expect("single commit")
        .expect("commit exists");
    assert_eq!(single.files_changed, 1);
    assert_eq!(single.additions, 1);
    assert_eq!(single.deletions, 1);

    let searched = client
        .git_search_commits(&repo_str, "initial", 10)
        .await
        .expect("search commits");
    assert_eq!(searched.len(), 1);
    assert_eq!(searched[0].summary, "initial commit");

    let files = client
        .git_read_commit_files(&repo_str, &head_hash)
        .await
        .expect("commit files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src/lib.rs");

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_remote_watcher_debounce_and_offline_reconnect_coalescing() {
    use aera_remote::protocol::stream::RemoteRepoWatchEvent;

    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path().join("watched_repo");
    std::fs::create_dir_all(&repo).expect("mkdir");
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Aera Test"]);
    run_git(&repo, &["config", "user.email", "test@aera.dev"]);
    std::fs::write(repo.join("base.txt"), "base\n").expect("base");
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);

    let client = build_client(
        tmp.path(),
        "e2e-watch",
        ClientOptions {
            initial_backoff: Duration::from_millis(400),
            max_backoff: Duration::from_millis(400),
            ..ClientOptions::default()
        },
    );
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let repo_str = repo.to_string_lossy().to_string();
    let (handle, ev_rx) = client.watch_start(&repo_str).await.expect("watch_start");

    // Give notify watcher a moment to arm, then burst 3 file writes inside debounce window
    tokio::time::sleep(Duration::from_millis(60)).await;
    std::fs::write(repo.join("a.txt"), "one\n").expect("write a");
    std::fs::write(repo.join("b.txt"), "two\n").expect("write b");
    std::fs::write(repo.join("a.txt"), "three\n").expect("write a2");

    let mut saw_a = false;
    let mut saw_b = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(saw_a && saw_b) {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !rem.is_zero(),
            "timed out waiting for debounced FilesChanged"
        );
        let ev = tokio::time::timeout(rem, ev_rx.recv())
            .await
            .expect("recv timeout")
            .expect("watch channel open");
        if let RemoteRepoWatchEvent::FilesChanged { paths } = ev {
            if paths.iter().any(|p| p == "a.txt") {
                saw_a = true;
            }
            if paths.iter().any(|p| p == "b.txt") {
                saw_b = true;
            }
        }
    }

    // Drain any trailing event before killing proxy
    while ev_rx.try_recv().is_ok() {}

    // Kill proxy so client enters Reconnecting (400ms backoff), then edit files while daemon has 0 watch subscribers.
    let proxy_pid = client.current_proxy_pid().expect("proxy pid");
    kill_pid(proxy_pid);

    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::write(repo.join("offline_a.txt"), "offline1\n").expect("offline a");
    std::fs::write(repo.join("offline_b.txt"), "offline2\n").expect("offline b");

    // Wait for daemon notify debounce (~120ms) to mark offline_dirty strictly before 400ms backoff wakes up.
    tokio::time::sleep(Duration::from_millis(200)).await;

    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("reconnected");

    let mut saw_git_state_changed = false;
    let reconnect_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !saw_git_state_changed {
        let rem = reconnect_deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !rem.is_zero(),
            "timed out waiting for coalesced GitStateChanged after reconnect"
        );
        let ev = tokio::time::timeout(rem, ev_rx.recv())
            .await
            .expect("recv timeout")
            .expect("watch channel open");
        if matches!(ev, RemoteRepoWatchEvent::GitStateChanged) {
            saw_git_state_changed = true;
        }
    }

    client.watch_stop(&handle).await.expect("watch_stop");
    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_remote_streaming_project_search_and_cancel_request() {
    use aera_remote::protocol::stream::RemoteSearchStreamEvent;

    let tmp = tempfile::tempdir().expect("tempdir");
    let proj = tmp.path().join("search_proj");
    std::fs::create_dir_all(proj.join("src")).expect("mkdir src");
    std::fs::create_dir_all(proj.join("target")).expect("mkdir target");

    for i in 0..40 {
        std::fs::write(
            proj.join(format!("src/file_{i:02}.rs")),
            format!("fn item_{i}() {{\n    let x = \"needle_token_alpha\";\n}}\n"),
        )
        .expect("write src file");
    }
    // Ignored target/ dir must not be searched
    std::fs::write(proj.join("target/ignored.rs"), "needle_token_alpha\n").expect("write target");

    let client = build_client(tmp.path(), "e2e-search", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let (_req_id, _stream_id, ev_rx) = client
        .project_search_stream(RpcRequest::ProjectSearch {
            root: proj.to_string_lossy().to_string(),
            query: "needle_token_alpha".to_string(),
            case_sensitive: true,
            whole_word: true,
            is_regex: false,
            include_pattern: "*.rs".to_string(),
            exclude_pattern: String::new(),
            context_lines: 1,
            max_file_size: 1024 * 1024,
            max_matches: 1000,
            update_paths: None,
        })
        .await
        .expect("start streaming search");

    let mut matched_paths = Vec::new();
    let mut done_event = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while let Some(rem) = deadline
        .checked_duration_since(tokio::time::Instant::now())
        .filter(|d| !d.is_zero())
    {
        match tokio::time::timeout(rem, ev_rx.recv()).await {
            Ok(Ok(RemoteSearchStreamEvent::Batch { files, .. })) => {
                for f in files {
                    matched_paths.push(f.rel_path);
                }
            }
            Ok(Ok(ev @ RemoteSearchStreamEvent::Done { .. })) => {
                done_event = Some(ev);
                break;
            }
            Ok(Err(_)) | Err(_) => break,
        }
    }

    assert_eq!(matched_paths.len(), 40);
    assert!(!matched_paths.iter().any(|p| p.contains("target/")));
    match done_event.expect("Done event") {
        RemoteSearchStreamEvent::Done {
            total_files_matched,
            regex_error,
            ..
        } => {
            assert_eq!(total_files_matched, 40);
            assert!(regex_error.is_none());
        }
        RemoteSearchStreamEvent::Batch { .. } => unreachable!(),
    }

    // Also test cooperative CancelRequest over a larger corpus
    for i in 0..400 {
        std::fs::write(
            proj.join(format!("src/bulk_{i:03}.txt")),
            "line a\nline b\ncancel_me_token\n".repeat(20),
        )
        .expect("write bulk");
    }
    let (cancel_req_id, cancel_stream_id, cancel_rx) = client
        .project_search_stream(RpcRequest::ProjectSearch {
            root: proj.to_string_lossy().to_string(),
            query: "cancel_me_token".to_string(),
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            include_pattern: String::new(),
            exclude_pattern: String::new(),
            context_lines: 2,
            max_file_size: 1024 * 1024,
            max_matches: 5000,
            update_paths: None,
        })
        .await
        .expect("start cancellable search");

    client.cancel_search(cancel_req_id, cancel_stream_id).await;
    // Channel must close or finish promptly without hanging
    let drain = tokio::time::timeout(Duration::from_secs(3), async {
        while cancel_rx.recv().await.is_ok() {}
    })
    .await;
    assert!(
        drain.is_ok(),
        "cancelled search stream should close promptly"
    );

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_session_attach_after_head_preserves_config_options_and_agent_name() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("attach_cfg_agent.log");
    let (cmd, args, env) = mock_agent_command(&log_path);

    let client = build_client(tmp.path(), "e2e-attach-cfg", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let (session_id, _stream_id, ev_rx) = client
        .start_session(
            "mock-agent".to_string(),
            cmd,
            args,
            env,
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("start_session");

    let _ = wait_for_connected_event(&ev_rx).await;

    let set_resp = client
        .call(RpcRequest::SessionSetConfig {
            session_id: session_id.clone(),
            config_id: "model".to_string(),
            value: "m2".to_string(),
        })
        .await
        .expect("set config");
    assert!(matches!(set_resp, RpcResponse::Ack));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let head_seq_after_update = loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for AcpConfigUpdated");
        let msg = tokio::time::timeout(rem, ev_rx.recv())
            .await
            .expect("recv timeout")
            .expect("stream open");
        if let IncomingStreamMsg::Event {
            seq,
            tag: StreamEventTag::AcpConfigUpdated,
            payload,
        } = msg
        {
            let opts: Vec<RemoteConfigOption> =
                serde_json::from_slice(&payload).expect("decode AcpConfigUpdated");
            assert_eq!(opts.len(), 1);
            assert_eq!(opts[0].current_value, "m2");
            break seq;
        }
    };

    // Re-attach starting at `head_seq_after_update` so zero WAL events are replayed;
    // ReplayComplete must still deliver current agent_name and config_options.
    let (_attach_stream_id, attach_rx) = client
        .attach_session(session_id, head_seq_after_update)
        .await
        .expect("attach_session");

    let msg = tokio::time::timeout(Duration::from_secs(5), attach_rx.recv())
        .await
        .expect("replay complete timeout")
        .expect("attach stream open");
    match msg {
        IncomingStreamMsg::Event {
            tag: StreamEventTag::ReplayComplete,
            payload,
            ..
        } => {
            let rc: ReplayCompletePayload =
                serde_json::from_slice(&payload).expect("decode ReplayCompletePayload");
            assert_eq!(rc.after_seq, head_seq_after_update);
            assert_eq!(rc.head_seq, head_seq_after_update);
            assert_eq!(rc.agent_name.as_deref(), Some("Mock Agent"));
            assert_eq!(rc.config_options.len(), 1);
            assert_eq!(rc.config_options[0].id, "model");
            assert_eq!(rc.config_options[0].current_value, "m2");
        }
        other => panic!("expected ReplayComplete, got {other:?}"),
    }

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[derive(Debug)]
struct ScriptedUpgradeTransport {
    legacy_mode: &'static str,
    shutdown_seen: Arc<std::sync::atomic::AtomicBool>,
    real: LocalProxyTransport,
    seen_modes: std::sync::Mutex<Vec<ProxySpawnMode>>,
}

impl ProxyTransportFactory for ScriptedUpgradeTransport {
    fn spawn_proxy(
        &self,
        mode: ProxySpawnMode,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        if let Ok(mut guard) = self.seen_modes.lock() {
            guard.push(mode);
        }
        if mode == ProxySpawnMode::Normal {
            let legacy_mode = self.legacy_mode;
            let shutdown_seen = Arc::clone(&self.shutdown_seen);
            return Box::pin(async move {
                let (proc, mut server) = ProxyTransportProcess::in_memory(64 * 1024);

                tokio::spawn(async move {
                    let mut codec = FrameCodec::new();
                    while let Ok(Some((hdr, payload))) = codec.read_frame(&mut server).await {
                        if hdr.kind != FrameKind::Request {
                            continue;
                        }
                        let Ok(req) = serde_json::from_slice::<RpcRequest>(payload) else {
                            continue;
                        };
                        match req {
                            RpcRequest::Hello { .. } => {
                                if legacy_mode == "protocol_mismatch" {
                                    let err = RemoteError::new(
                                        RemoteErrorCode::ProtocolMismatch,
                                        "protocol mismatch from legacy daemon",
                                    );
                                    let bytes = serde_json::to_vec(&err).expect("encode err");
                                    let _ = codec
                                        .write_frame(
                                            &mut server,
                                            FrameKind::Error,
                                            hdr.id,
                                            false,
                                            &bytes,
                                        )
                                        .await;
                                } else {
                                    let resp = RpcResponse::HelloAck {
                                        daemon_version: "0.0.0-legacy".to_string(),
                                        daemon_boot_id: 42,
                                        remote_home: "/tmp".to_string(),
                                        platform: RemotePlatform::current(),
                                        active_sessions: Vec::new(),
                                    };
                                    let bytes = serde_json::to_vec(&resp).expect("encode ack");
                                    let _ = codec
                                        .write_frame(
                                            &mut server,
                                            FrameKind::Response,
                                            hdr.id,
                                            false,
                                            &bytes,
                                        )
                                        .await;
                                }
                            }
                            RpcRequest::ShutdownDaemon => {
                                shutdown_seen.store(true, std::sync::atomic::Ordering::Release);
                                let bytes =
                                    serde_json::to_vec(&RpcResponse::Ack).expect("encode ack");
                                let _ = codec
                                    .write_frame(
                                        &mut server,
                                        FrameKind::Response,
                                        hdr.id,
                                        false,
                                        &bytes,
                                    )
                                    .await;
                                break;
                            }
                            _ => {}
                        }
                    }
                });

                Ok(proc)
            });
        }
        self.real.spawn_proxy(mode)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_normal_connect_preserves_live_session_and_replace_daemon_restarts_daemon() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("preserve_session.log");
    let (cmd, args, env) = mock_agent_command(&log_path);

    let identifier = "e2e-preserve-replace";
    let socket_dir = tmp.path().join("run").join(identifier);

    // 1. Connect normally and start a live ACP session.
    let client1 = build_client(tmp.path(), identifier, ClientOptions::default());
    client1
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("client1 connected");
    let boot_id_1 = match client1.state() {
        ConnectionState::Connected { daemon_boot_id, .. } => daemon_boot_id,
        other => panic!("expected Connected, got {other:?}"),
    };
    let pid_1: u32 = std::fs::read_to_string(socket_dir.join("daemon.pid"))
        .expect("read pid1")
        .lines()
        .next()
        .expect("pid1 line")
        .trim()
        .parse()
        .expect("parse pid1");

    let (session_id, _stream_id, ev_rx1) = client1
        .start_session(
            "mock-agent".to_string(),
            cmd,
            args,
            env,
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("start_session");
    let _ = wait_for_connected_event(&ev_rx1).await;

    // Disconnect client1 (simulating Aera app restart while daemon stays alive).
    client1.shutdown().await;

    // 2. Reconnect as a fresh client (Normal mode): must reuse the SAME daemon and live ACP session.
    let client2 = build_client(tmp.path(), identifier, ClientOptions::default());
    client2
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("client2 connected");
    let boot_id_2 = match client2.state() {
        ConnectionState::Connected { daemon_boot_id, .. } => daemon_boot_id,
        other => panic!("expected Connected, got {other:?}"),
    };
    assert_eq!(
        boot_id_2, boot_id_1,
        "normal connect must reuse running daemon"
    );

    let sessions = client2.list_sessions().await.expect("list_sessions");
    assert!(
        sessions.iter().any(|s| s.session_id == session_id),
        "live ACP session must survive client restart"
    );
    let (_attach_stream, attach_rx) = client2
        .attach_session(session_id.clone(), 0)
        .await
        .expect("attach_session");
    let _ = wait_for_connected_event(&attach_rx).await;
    client2.shutdown().await;

    // 3. Spawn `proxy --replace-daemon`: must kill old daemon process and launch a fresh boot_id.
    let mut env_overrides = BTreeMap::new();
    env_overrides.insert(
        "AERA_REMOTE_HOME".to_string(),
        tmp.path().to_string_lossy().to_string(),
    );
    let replace_transport = Arc::new(LocalProxyTransport {
        binary_path: aera_remote_bin(),
        identifier: identifier.to_string(),
        socket_dir: Some(socket_dir.clone()),
        env_overrides,
    });
    let replaced_proc = replace_transport
        .spawn_proxy(ProxySpawnMode::ReplaceDaemon)
        .await
        .expect("spawn --replace-daemon");

    let replace_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let new_pid_ready = std::fs::read_to_string(socket_dir.join("daemon.pid"))
            .ok()
            .and_then(|s| s.lines().next().and_then(|l| l.trim().parse::<u32>().ok()))
            .is_some_and(|pid| pid != pid_1);
        if new_pid_ready && socket_dir.join("stdin.sock").exists() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < replace_deadline,
            "timed out waiting for --replace-daemon to replace daemon pid {pid_1}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    drop(replaced_proc);

    let client3 = build_client(tmp.path(), identifier, ClientOptions::default());
    client3
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("client3 connected");
    let boot_id_3 = match client3.state() {
        ConnectionState::Connected { daemon_boot_id, .. } => daemon_boot_id,
        other => panic!("expected Connected, got {other:?}"),
    };
    assert_ne!(
        boot_id_3, boot_id_1,
        "--replace-daemon must start a new daemon"
    );
    let pid_3: u32 = std::fs::read_to_string(socket_dir.join("daemon.pid"))
        .expect("read pid3")
        .lines()
        .next()
        .expect("pid3 line")
        .trim()
        .parse()
        .expect("parse pid3");
    assert_ne!(pid_3, pid_1);

    let _ = client3.call(RpcRequest::ShutdownDaemon).await;
    client3.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_outdated_daemon_and_protocol_mismatch_trigger_shutdown_and_replace_daemon() {
    for (legacy_mode, identifier) in [
        ("outdated_version", "e2e-upgrade-version"),
        ("protocol_mismatch", "e2e-upgrade-protocol"),
    ] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shutdown_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut env_overrides = BTreeMap::new();
        env_overrides.insert(
            "AERA_REMOTE_HOME".to_string(),
            tmp.path().to_string_lossy().to_string(),
        );
        let transport = Arc::new(ScriptedUpgradeTransport {
            legacy_mode,
            shutdown_seen: Arc::clone(&shutdown_seen),
            real: LocalProxyTransport {
                binary_path: aera_remote_bin(),
                identifier: identifier.to_string(),
                socket_dir: Some(tmp.path().join("run").join(identifier)),
                env_overrides,
            },
            seen_modes: std::sync::Mutex::new(Vec::new()),
        });

        let client = RemoteHostClient::connect(
            RemoteHostConfig::local_test(identifier),
            transport.clone(),
            ClientOptions::default(),
        )
        .expect("connect");

        client
            .wait_connected(Duration::from_secs(5))
            .await
            .expect("client should upgrade and connect");
        assert!(
            shutdown_seen.load(std::sync::atomic::Ordering::Acquire),
            "{legacy_mode}: expected client to send ShutdownDaemon before replacing"
        );
        let modes = transport.seen_modes.lock().expect("lock").clone();
        assert_eq!(
            modes,
            vec![ProxySpawnMode::Normal, ProxySpawnMode::ReplaceDaemon],
            "{legacy_mode}: unexpected spawn sequence"
        );

        let _ = client.call(RpcRequest::ShutdownDaemon).await;
        client.shutdown().await;
    }
}

#[derive(Debug)]
struct FailOnceTransport {
    fail_once: std::sync::atomic::AtomicBool,
    real: LocalProxyTransport,
}

impl ProxyTransportFactory for FailOnceTransport {
    fn spawn_proxy(
        &self,
        mode: ProxySpawnMode,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        if self
            .fail_once
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Box::pin(async { anyhow::bail!("simulated initial connect failure") });
        }
        self.real.spawn_proxy(mode)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_force_reconnect_wakes_backoff_immediately() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let identifier = "e2e-force-reconnect-backoff";
    let mut env_overrides = BTreeMap::new();
    env_overrides.insert(
        "AERA_REMOTE_HOME".to_string(),
        tmp.path().to_string_lossy().to_string(),
    );
    let transport = Arc::new(FailOnceTransport {
        fail_once: std::sync::atomic::AtomicBool::new(true),
        real: LocalProxyTransport {
            binary_path: aera_remote_bin(),
            identifier: identifier.to_string(),
            socket_dir: Some(tmp.path().join("run").join(identifier)),
            env_overrides,
        },
    });

    let client = RemoteHostClient::connect(
        RemoteHostConfig::local_test(identifier),
        transport,
        ClientOptions {
            initial_backoff: Duration::from_secs(30),
            max_backoff: Duration::from_secs(30),
            ..ClientOptions::default()
        },
    )
    .expect("connect");

    let mut state_rx = client.subscribe_state();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if matches!(&*state_rx.borrow(), ConnectionState::Reconnecting { .. }) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected client to enter Reconnecting state"
        );
        tokio::time::timeout(Duration::from_secs(1), state_rx.changed())
            .await
            .expect("state change")
            .expect("channel open");
    }

    let started = std::time::Instant::now();
    client.force_reconnect();
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("force_reconnect must wake backoff sleep immediately");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "reconnected in {:?}, should not wait for 30s backoff",
        started.elapsed()
    );

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[derive(Debug)]
struct DropFirstPingTransport;

impl ProxyTransportFactory for DropFirstPingTransport {
    fn spawn_proxy(
        &self,
        _mode: ProxySpawnMode,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        Box::pin(async move {
            let (proc, mut server) = ProxyTransportProcess::in_memory(64 * 1024);

            tokio::spawn(async move {
                let mut read_codec = FrameCodec::new();
                let mut write_codec = FrameCodec::new();
                let mut dropped_first_ping = false;
                while let Ok(Some((hdr, payload))) = read_codec.read_frame(&mut server).await {
                    match hdr.kind {
                        FrameKind::Request => {
                            if let Ok(RpcRequest::Hello { .. }) =
                                serde_json::from_slice::<RpcRequest>(payload)
                            {
                                let resp = RpcResponse::HelloAck {
                                    daemon_version: DAEMON_VERSION.to_string(),
                                    daemon_boot_id: 777,
                                    remote_home: "/tmp".to_string(),
                                    platform: RemotePlatform::current(),
                                    active_sessions: Vec::new(),
                                };
                                let bytes = serde_json::to_vec(&resp).expect("encode ack");
                                let _ = write_codec
                                    .write_frame(
                                        &mut server,
                                        FrameKind::Response,
                                        hdr.id,
                                        false,
                                        &bytes,
                                    )
                                    .await;
                            }
                        }
                        FrameKind::Ping => {
                            if !dropped_first_ping {
                                dropped_first_ping = true;
                                continue;
                            }
                            let _ = write_codec
                                .write_frame(&mut server, FrameKind::Pong, hdr.id, true, payload)
                                .await;
                        }
                        _ => {}
                    }
                }
            });

            Ok(proc)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_degraded_heartbeat_recovers_to_connected_on_pong() {
    let transport = Arc::new(DropFirstPingTransport);

    let client = RemoteHostClient::connect(
        RemoteHostConfig::local_test("e2e-degraded-recover"),
        transport,
        ClientOptions {
            heartbeat_interval: Duration::from_millis(40),
            heartbeat_timeout: Duration::from_millis(60),
            max_missed_heartbeats: 3,
            ..ClientOptions::default()
        },
    )
    .expect("connect");

    client
        .wait_connected(Duration::from_secs(3))
        .await
        .expect("initial connect");

    let mut state_rx = client.subscribe_state();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut saw_degraded = false;
    let mut recovered = false;
    while tokio::time::Instant::now() < deadline {
        if state_rx.changed().await.is_err() {
            break;
        }
        match &*state_rx.borrow() {
            ConnectionState::Degraded { missed_heartbeats } if *missed_heartbeats == 1 => {
                saw_degraded = true;
            }
            ConnectionState::Connected { daemon_boot_id, .. }
                if saw_degraded && *daemon_boot_id == 777 =>
            {
                recovered = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_degraded, "expected transient Degraded state");
    assert!(
        recovered,
        "expected Degraded state to recover back to Connected on next Pong"
    );
    client.shutdown().await;
}

#[derive(Debug)]
struct BlackholePingThenSlowReconnectTransport {
    spawns: std::sync::atomic::AtomicUsize,
}

impl ProxyTransportFactory for BlackholePingThenSlowReconnectTransport {
    fn spawn_proxy(
        &self,
        _mode: ProxySpawnMode,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        let idx = self
            .spawns
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Box::pin(async move {
            if idx > 0 {
                tokio::time::sleep(Duration::from_secs(5)).await;
                anyhow::bail!("simulated sleeping remote host");
            }
            let (proc, mut server) = ProxyTransportProcess::in_memory(64 * 1024);
            tokio::spawn(async move {
                let mut read_codec = FrameCodec::new();
                let mut write_codec = FrameCodec::new();
                while let Ok(Some((hdr, payload))) = read_codec.read_frame(&mut server).await {
                    if hdr.kind == FrameKind::Request
                        && let Ok(RpcRequest::Hello { .. }) =
                            serde_json::from_slice::<RpcRequest>(payload)
                    {
                        let resp = RpcResponse::HelloAck {
                            daemon_version: DAEMON_VERSION.to_string(),
                            daemon_boot_id: 888,
                            remote_home: "/tmp".to_string(),
                            platform: RemotePlatform::current(),
                            active_sessions: Vec::new(),
                        };
                        let bytes = serde_json::to_vec(&resp).expect("encode ack");
                        let _ = write_codec
                            .write_frame(&mut server, FrameKind::Response, hdr.id, false, &bytes)
                            .await;
                    }
                    // Drop all Ping frames to simulate a sleeping remote laptop (TCP blackhole).
                }
            });
            Ok(proc)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_blackholed_heartbeat_publishes_reconnecting_immediately_on_force_reconnect() {
    let transport = Arc::new(BlackholePingThenSlowReconnectTransport {
        spawns: std::sync::atomic::AtomicUsize::new(0),
    });

    let client = RemoteHostClient::connect(
        RemoteHostConfig::local_test("e2e-blackhole-lid-close"),
        transport,
        ClientOptions {
            heartbeat_interval: Duration::from_millis(30),
            heartbeat_timeout: Duration::from_millis(40),
            max_missed_heartbeats: 2,
            ..ClientOptions::default()
        },
    )
    .expect("connect");

    client
        .wait_connected(Duration::from_secs(3))
        .await
        .expect("initial connect");

    let mut state_rx = client.subscribe_state();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut saw_degraded = false;
    let mut saw_reconnecting = false;
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            break;
        }
        match tokio::time::timeout(rem, state_rx.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) | Err(_) => break,
        }
        match &*state_rx.borrow() {
            ConnectionState::Degraded { .. } => {
                saw_degraded = true;
            }
            ConnectionState::Reconnecting { .. } => {
                saw_reconnecting = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_degraded, "expected Degraded state on missed heartbeat");
    assert!(
        saw_reconnecting,
        "expected Reconnecting immediately on force_reconnect while reconnect spawn is pending"
    );
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_acp_detach_after_reconnect_migrates_stream_id_and_cleans_subscription() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let log_path = tmp.path().join("detach_after_reconnect.log");
    let (cmd, args, env) = mock_agent_command(&log_path);
    let client = build_client(
        tmp.path(),
        "e2e-detach-migrated",
        ClientOptions {
            initial_backoff: Duration::from_millis(80),
            max_backoff: Duration::from_millis(200),
            ..ClientOptions::default()
        },
    );
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connected");

    let (session_id, handle, ev_rx) = client
        .start_session(
            "mock-agent".to_string(),
            cmd,
            args,
            env,
            tmp.path().to_string_lossy().to_string(),
            None,
            None,
        )
        .await
        .expect("start_session");
    let _ = wait_for_connected_event(&ev_rx).await;
    let initial_stream_id = handle.current_stream_id();
    assert_eq!(client.active_subscription_count(), 1);

    // Force proxy drop and wait for transparent reconnect + stream re-attach.
    let proxy_pid = client.current_proxy_pid().expect("proxy pid");
    kill_pid(proxy_pid);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while handle.current_stream_id() == initial_stream_id {
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected RemoteSessionHandle stream_id to migrate after reconnect"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_ne!(handle.current_stream_id(), initial_stream_id);
    assert_eq!(client.active_subscription_count(), 1);

    // Detaching must use the migrated stream_id and clear client subscriptions.
    client
        .detach_session(&handle)
        .await
        .expect("detach_session with migrated stream_id");
    assert_eq!(client.active_subscription_count(), 0);
    drop(ev_rx);

    // A subsequent reconnect must not resurrect the detached subscription.
    let proxy_pid_2 = client.current_proxy_pid().expect("proxy pid 2");
    kill_pid(proxy_pid_2);
    tokio::time::sleep(Duration::from_millis(150)).await;
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("reconnected after detach");
    assert_eq!(client.active_subscription_count(), 0);

    let _ = client.kill_session(session_id).await;
    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[derive(Debug)]
struct NoisyStderrProxyTransport {
    binary_path: std::path::PathBuf,
    identifier: String,
    socket_dir: std::path::PathBuf,
    remote_home: std::path::PathBuf,
}

impl ProxyTransportFactory for NoisyStderrProxyTransport {
    fn spawn_proxy(
        &self,
        mode: ProxySpawnMode,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        let bin = self.binary_path.clone();
        let id = self.identifier.clone();
        let sock_dir = self.socket_dir.clone();
        let remote_home = self.remote_home.clone();
        Box::pin(async move {
            let mut mode_flag = "";
            if mode == ProxySpawnMode::Reconnect {
                mode_flag = "--reconnect";
            } else if mode == ProxySpawnMode::ReplaceDaemon {
                mode_flag = "--replace-daemon";
            }
            // Write 256 KiB (> 4x macOS 64 KiB pipe buffer) to stderr before exec'ing proxy.
            // Without continuous stderr draining on the client, this blocks forever on write(2).
            let script = format!(
                "dd if=/dev/zero bs=4096 count=64 2>/dev/null | tr '\\0' 'x' >&2; \
                 exec \"$1\" proxy --identifier \"$2\" --socket-dir \"$3\" {mode_flag}"
            );
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.arg("-c")
                .arg(script)
                .arg("sh")
                .arg(&bin)
                .arg(&id)
                .arg(&sock_dir)
                .env("AERA_REMOTE_HOME", &remote_home)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let mut child = cmd.spawn()?;
            let stdin = child.stdin.take().expect("stdin");
            let stdout = child.stdout.take().expect("stdout");
            Ok(ProxyTransportProcess::from_child(child, stdin, stdout))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_noisy_proxy_stderr_does_not_deadlock_connection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let identifier = "e2e-noisy-stderr";
    let transport = Arc::new(NoisyStderrProxyTransport {
        binary_path: aera_remote_bin(),
        identifier: identifier.to_string(),
        socket_dir: tmp.path().join("run").join(identifier),
        remote_home: tmp.path().to_path_buf(),
    });
    let client = RemoteHostClient::connect(
        RemoteHostConfig::local_test(identifier),
        transport,
        ClientOptions::default(),
    )
    .expect("connect");

    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("256 KiB proxy stderr must not deadlock handshake");

    let target = tmp.path().join("saved-on-quit.txt");
    let sha = client
        .fs_write_file(
            target.to_string_lossy().to_string(),
            None,
            b"persisted cleanly",
        )
        .await
        .expect("write over noisy-stderr proxy");
    assert_ne!(sha, [0u8; 32]);
    assert_eq!(std::fs::read(&target).expect("read"), b"persisted cleanly");

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_pty_persists_across_detach_reattach_and_reconnect_with_replay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace_dir = tmp.path().join("project-pty");
    std::fs::create_dir_all(&workspace_dir).expect("mkdir");
    let cwd = workspace_dir.to_string_lossy().to_string();

    let client = build_client(tmp.path(), "e2e-pty-persist", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connect");

    // 1. Start persistent daemon PTY and verify live output.
    let (handle, rx) = client
        .pty_start(
            cwd.clone(),
            80,
            24,
            Some("/bin/sh".to_string()),
            Some("dev-shell".to_string()),
        )
        .await
        .expect("pty_start");
    let pty_id = handle.pty_id.clone();

    client
        .pty_input(pty_id.clone(), b"echo HELLO_PERSIST_1\n".to_vec())
        .await
        .expect("pty_input 1");

    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !collected.contains("HELLO_PERSIST_1") {
        if let Ok(Ok(IncomingStreamMsg::Event {
            tag: StreamEventTag::PtyOutput,
            payload,
            ..
        })) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            collected.push_str(&String::from_utf8_lossy(&payload));
        }
    }
    assert!(
        collected.contains("HELLO_PERSIST_1"),
        "expected initial live PTY output, got: {collected:?}"
    );

    // 2. Detach (simulating closing Aera) -> PTY must remain alive on the daemon.
    client.pty_detach(&handle).await.expect("pty_detach");
    drop(rx);

    let listed = client
        .pty_list(Some(cwd.clone()))
        .await
        .expect("pty_list after detach");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].pty_id, pty_id);
    assert!(listed[0].running);
    assert_eq!(listed[0].title.as_deref(), Some("dev-shell"));

    // 3. Re-attach from scratch (after_seq = 0) -> ring buffer replays previous output.
    let (handle2, rx2) = client
        .pty_attach(pty_id.clone(), 0, 100, 30)
        .await
        .expect("pty_attach");

    let mut replayed = String::new();
    let mut saw_replay_complete = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_replay_complete {
        if let Ok(Ok(IncomingStreamMsg::Event { tag, payload, .. })) =
            tokio::time::timeout(Duration::from_millis(200), rx2.recv()).await
        {
            match tag {
                StreamEventTag::PtyOutput => {
                    replayed.push_str(&String::from_utf8_lossy(&payload));
                }
                StreamEventTag::ReplayComplete => {
                    saw_replay_complete = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_replay_complete, "expected ReplayComplete on PtyAttach");
    assert!(
        replayed.contains("HELLO_PERSIST_1"),
        "expected ring-buffer replay to include prior output, got: {replayed:?}"
    );

    // 4. Force transport reconnect -> resubscribe_all auto-reattaches the PTY seamlessly.
    client.force_reconnect();
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("reconnected");

    // Wait briefly for resubscribe_all to re-attach the PTY stream.
    tokio::time::sleep(Duration::from_millis(150)).await;
    client
        .pty_input(pty_id.clone(), b"echo HELLO_AFTER_DROP_2\n".to_vec())
        .await
        .expect("pty_input after reconnect");

    let mut after_drop = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !after_drop.contains("HELLO_AFTER_DROP_2") {
        if let Ok(Ok(IncomingStreamMsg::Event {
            tag: StreamEventTag::PtyOutput,
            payload,
            ..
        })) = tokio::time::timeout(Duration::from_millis(200), rx2.recv()).await
        {
            after_drop.push_str(&String::from_utf8_lossy(&payload));
        }
    }
    assert!(
        after_drop.contains("HELLO_AFTER_DROP_2"),
        "expected live output after reconnect, got: {after_drop:?}"
    );

    // 5. Explicit kill terminates the remote PTY and removes it from pty_list.
    client.pty_kill(pty_id).await.expect("pty_kill");
    drop(handle2);
    let listed_after_kill = client
        .pty_list(Some(cwd))
        .await
        .expect("pty_list after kill");
    assert_eq!(listed_after_kill, Vec::new());

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_fs_create_rename_move_and_trash_rpc() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace_dir = tmp.path().join("project-fs-ops");
    std::fs::create_dir_all(&workspace_dir).expect("mkdir");
    let root = workspace_dir.to_string_lossy().to_string();

    let client = build_client(tmp.path(), "e2e-fs-ops", ClientOptions::default());
    client
        .wait_connected(Duration::from_secs(5))
        .await
        .expect("connect");

    // 1. Create nested file and folder over RPC.
    let created_file = client
        .fs_create_file(root.clone(), "docs/draft.md")
        .await
        .expect("fs_create_file");
    assert!(std::path::Path::new(&created_file).is_file());
    assert!(
        client
            .fs_create_file(root.clone(), "docs/draft.md")
            .await
            .is_err()
    );

    let inbox = client
        .fs_create_dir(root.clone(), "inbox")
        .await
        .expect("fs_create_dir");
    assert!(std::path::Path::new(&inbox).is_dir());

    // 2. Rename file in-place.
    let renamed = client
        .fs_rename(&created_file, "plan.md")
        .await
        .expect("fs_rename");
    assert!(!std::path::Path::new(&created_file).exists());
    assert!(std::path::Path::new(&renamed).is_file());

    // 3. Move file into inbox; moving inbox into itself is rejected.
    assert!(client.fs_move(&inbox, &inbox).await.is_err());
    let moved = client.fs_move(&renamed, &inbox).await.expect("fs_move");
    assert!(!std::path::Path::new(&renamed).exists());
    assert!(std::path::Path::new(&moved).is_file());

    // 4. Streaming local file upload (>64 KiB) and lightweight metadata stat (skips SHA-256).
    let local_src = tmp.path().join("stream-src.bin");
    let payload: Vec<u8> = (0..(150 * 1024usize)).map(|i| (i % 251) as u8).collect();
    std::fs::write(&local_src, &payload).expect("write local src");
    let streamed_dest = format!("{inbox}/streamed.bin");
    let uploaded_sha = client
        .fs_write_local_file(&streamed_dest, None, &local_src, payload.len() as u64)
        .await
        .expect("fs_write_local_file");
    assert!(uploaded_sha.is_some());
    assert_eq!(std::fs::read(&streamed_dest).expect("read dest"), payload);

    let meta_stat = client
        .fs_stat_metadata(&streamed_dest)
        .await
        .expect("fs_stat_metadata");
    assert!(meta_stat.exists);
    assert!(!meta_stat.is_dir);
    assert_eq!(meta_stat.size, payload.len() as u64);
    assert!(meta_stat.sha256.is_none());

    // 5. Trashing a missing path returns NotFound cleanly.
    let missing = workspace_dir.join("does-not-exist.txt");
    let err = client
        .fs_trash(missing.to_string_lossy().to_string())
        .await
        .expect_err("missing path trash must fail");
    assert_eq!(
        err.code,
        aera_remote::protocol::rpc::RemoteErrorCode::NotFound
    );

    let _ = client.call(RpcRequest::ShutdownDaemon).await;
    client.shutdown().await;
}
