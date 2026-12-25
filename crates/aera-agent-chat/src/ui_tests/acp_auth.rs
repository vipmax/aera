use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::SessionId;
use gpui::{Modifiers, TestAppContext, TestBackgroundExecutorExt as _};

use crate::acp_client::{AcpAuthMethod, AcpAuthMethodKind, AcpCommand, AcpEvent};
use crate::chat_view::{ChatView, bind_chat_keys};
use crate::model::ChatSessionModel;
use crate::text_input;

fn sample_auth_methods() -> Vec<AcpAuthMethod> {
    vec![
        AcpAuthMethod {
            id: "oauth-personal".to_string(),
            name: "Log in with Google".to_string(),
            description: Some("Sign in with your Google account".to_string()),
            kind: AcpAuthMethodKind::Agent,
        },
        AcpAuthMethod {
            id: "gemini-api-key".to_string(),
            name: "Gemini API key".to_string(),
            description: Some("Requires GEMINI_API_KEY env var".to_string()),
            kind: AcpAuthMethodKind::Agent,
        },
        AcpAuthMethod {
            id: "cli-term".to_string(),
            name: "Terminal Sign-In".to_string(),
            description: None,
            kind: AcpAuthMethodKind::Terminal {
                args: vec!["login".to_string()],
                env: BTreeMap::new(),
            },
        },
    ]
}

#[gpui::test]
fn test_acp_auth_empty_state_flow_url_copy_cancel_error_and_connect(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });
    let cx = &mut cx;

    // Emit AuthRequired while chat is empty -> centered empty auth state appears.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::AuthRequired {
                    agent_name: Some("Google Antigravity".to_string()),
                    methods: sample_auth_methods(),
                    error: None,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(!v.acp.is_connecting);
        assert!(v.acp.is_auth_required());
        assert!(!v.acp.is_authenticating());
        assert!(!v.can_send(cx));
    });
    assert!(cx.debug_bounds("acp-auth-empty-state").is_some());
    assert!(cx.debug_bounds("acp-auth-top-banner").is_none());
    let method_0_bounds = cx
        .debug_bounds("acp-auth-method-0")
        .expect("primary method card bounds");
    assert!(cx.debug_bounds("acp-auth-method-1").is_some());
    assert!(cx.debug_bounds("acp-auth-error").is_none());

    // Clicking method 0 sends Authenticate command and enters waiting state.
    cx.simulate_click(method_0_bounds.center(), Modifiers::default());
    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(AcpCommand::Authenticate { ref method_id }) if method_id == "oauth-personal"
    ));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).acp.is_authenticating());
    });
    assert!(cx.debug_bounds("acp-auth-cancel").is_some());

    // Emitting OAuth URL renders Open Browser + Copy Sign-In Link actions.
    let oauth_url = "https://accounts.google.com/o/oauth2/v2/auth?state=test123".to_string();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(AcpEvent::AuthUrl(oauth_url.clone()), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("acp-auth-open-browser").is_some());
    let copy_bounds = cx
        .debug_bounds("acp-auth-copy-url")
        .expect("copy url button bounds");

    // Clicking Copy writes URL to clipboard.
    cx.simulate_click(copy_bounds.center(), Modifiers::default());
    assert_eq!(
        cx.read(|app| app.read_clipboard(gpui::ClipboardKind::Standard))
            .and_then(|item| item.text()),
        Some(oauth_url)
    );

    // Clicking Cancel sends AcpCommand::Cancel, resets waiting state cleanly, and preserves methods.
    let cancel_bounds = cx
        .debug_bounds("acp-auth-cancel")
        .expect("cancel button bounds");
    cx.simulate_click(cancel_bounds.center(), Modifiers::default());
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::Cancel)));
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_authenticating());
        assert!(v.acp.is_auth_required());
        assert!(
            v.acp.auth.as_ref().and_then(|a| a.error.as_ref()).is_none(),
            "deliberate cancel should not show an error banner"
        );
    });
    assert!(cx.debug_bounds("acp-auth-error").is_none());
    assert!(cx.debug_bounds("acp-auth-method-0").is_some());

    // Terminal method shows clear unsupported error rather than hanging.
    let (cmd_tx2, cmd_rx2) = async_channel::unbounded::<AcpCommand>();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.acp.cmd_tx = Some(cmd_tx2);
            v.authenticate("cli-term".to_string(), cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_authenticating());
        assert!(
            v.acp
                .auth
                .as_ref()
                .and_then(|a| a.error.as_deref())
                .is_some_and(|e| e.contains("terminal sign-in"))
        );
    });
    assert!(cmd_rx2.try_recv().is_err());
    assert!(cx.debug_bounds("acp-auth-error").is_some());

    // Auth failure displays error, then succeeding + Connected dismisses auth UI.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.authenticate("gemini-api-key".to_string(), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(matches!(
        cmd_rx2.try_recv(),
        Ok(AcpCommand::Authenticate { ref method_id }) if method_id == "gemini-api-key"
    ));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::AuthFailed("GEMINI_API_KEY env var is not set".to_string()),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).acp.is_authenticating());
    });
    assert!(cx.debug_bounds("acp-auth-error").is_some());

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.authenticate("oauth-personal".to_string(), cx);
            v.handle_acp_event(AcpEvent::AuthSucceeded, cx);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("sess-after-auth"),
                    agent_name: Some("Google Antigravity".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_auth_required());
        assert!(!v.acp.is_connecting);
        assert_eq!(v.model.session_id.0.as_ref(), "sess-after-auth");
    });
    assert!(cx.debug_bounds("acp-auth-empty-state").is_none());
}

#[gpui::test]
fn test_acp_auth_top_banner_queues_and_dispatches_after_login(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let saved_items = serde_json::json!([
        {
            "author": "User",
            "kind": "Text",
            "text": "Earlier prompt"
        },
        {
            "author": "Agent",
            "kind": "Text",
            "text": "Earlier response"
        }
    ])
    .to_string();

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx).with_restored_items("prev-sess", &saved_items, cx);
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::AuthRequired {
                    agent_name: Some("Google Antigravity".to_string()),
                    methods: sample_auth_methods(),
                    error: Some("Session credentials expired.".to_string()),
                },
                cx,
            );
            v.input_state.update(cx, |input, cx| {
                input.set_value("queued while signed out", cx);
            });
            assert!(!v.can_send(cx), "cannot send directly before signing in");
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });

    assert!(
        cmd_rx.try_recv().is_err(),
        "prompt must stay queued until authenticated and connected"
    );
    assert_eq!(
        cx.update(|_, cx| view.read(cx).queue.queued_prompts.len()),
        1
    );
    assert!(cx.debug_bounds("acp-auth-top-banner").is_some());
    assert!(cx.debug_bounds("acp-auth-empty-state").is_none());

    let banner_method = cx
        .debug_bounds("acp-auth-banner-method-0")
        .expect("top banner method button bounds");
    cx.simulate_click(banner_method.center(), Modifiers::default());
    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(AcpCommand::Authenticate { ref method_id }) if method_id == "oauth-personal"
    ));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::AuthUrl("https://accounts.google.com/o/oauth2/v2/auth".to_string()),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("acp-auth-banner-open").is_some());
    assert!(cx.debug_bounds("acp-auth-banner-cancel").is_some());

    // `cancel_turn` also cancels active authentication cleanly.
    cx.update(|window, cx| {
        view.update(cx, ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_authenticating());
        assert!(v.acp.is_auth_required());
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::Cancel)));

    // Simulate reconnect -> AuthSucceeded -> Connected -> queued prompt dispatches automatically.
    let (cmd_tx2, cmd_rx2) = async_channel::unbounded::<AcpCommand>();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.acp.cmd_tx = Some(cmd_tx2);
            v.handle_acp_event(AcpEvent::AuthSucceeded, cx);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("prev-sess"),
                    agent_name: Some("Google Antigravity".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_auth_required());
        assert!(v.queue.queued_prompts.is_empty());
    });
    assert!(matches!(cmd_rx2.try_recv(), Ok(AcpCommand::SendPrompt(_))));
    assert!(cx.debug_bounds("acp-auth-top-banner").is_none());
}

#[gpui::test]
fn test_acp_auth_pending_method_dispatches_on_reconnect(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.acp.auth = Some(crate::chat_view::AcpAuthState {
                agent_name: Some("Google Antigravity".to_string()),
                methods: sample_auth_methods(),
                is_authenticating: true,
                auth_url: None,
                error: None,
                pending_method_id: Some("oauth-personal".to_string()),
            });
            v.handle_acp_event(
                AcpEvent::AuthRequired {
                    agent_name: Some("Google Antigravity".to_string()),
                    methods: sample_auth_methods(),
                    error: None,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).acp.is_authenticating());
    });

    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(AcpCommand::Authenticate { ref method_id }) if method_id == "oauth-personal"
    ));
}

#[gpui::test]
fn test_acp_connected_with_different_session_id_isolates_and_clears_previous_session(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let saved_items = serde_json::to_string(&[
        crate::model::ChatBlockItem::text(
            1,
            1,
            crate::model::AuthorRole::User,
            crate::model::TextKind::Paragraph,
            "Old session prompt",
            None,
        )
        .with_turn_bounds(true, true),
        crate::model::ChatBlockItem::text(
            2,
            2,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "Old session reply",
            None,
        )
        .with_turn_bounds(true, true),
    ])
    .expect("serialize saved items");

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx).with_restored_items("old-sess", &saved_items, cx);
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.launch_config = Some(crate::acp_client::AcpLaunchConfig {
            agent_id: None,
            agent_version: None,
            command: "test".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: Some("old-sess".to_string()),
            attach_session_id: None,
            system_prompt: None,
            transport: crate::acp_client::AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let old_item_id = v.model.items[1].id;
            v.render_cache
                .pressed_tool_row
                .set(Some((old_item_id, true)));
            // Create two attached inline quote drafts: one empty, one with text.
            let len = crate::selection::plain_text_for_item(&v.model.items[1])
                .expect("plain text")
                .len();
            v.selection_state.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: old_item_id,
                    offset: 0,
                },
                focus: crate::selection::TextAnchor {
                    item_id: old_item_id,
                    offset: len,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            v.queue.inline_quote_drafts[0]
                .input
                .update(cx, |inp, cx| inp.insert_text_at_cursor("keep my draft", cx));
            v.selection_state.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: old_item_id,
                    offset: 0,
                },
                focus: crate::selection::TextAnchor {
                    item_id: old_item_id,
                    offset: 3,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            assert_eq!(v.queue.inline_quote_drafts.len(), 2);

            let new_sid = SessionId::new("new-sess");
            v.acp.replay_buffer.push(SessionNotification::new(
                new_sid.clone(),
                SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Brand new prompt"),
                ))),
            ));
            v.acp.replay_buffer.push(SessionNotification::new(
                new_sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Brand new reply"),
                ))),
            ));
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: new_sid,
                    agent_name: Some("Agent".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    cx.update(|_, cx| {
        let v = view.read(cx);
        assert_eq!(v.model.session_id.0.as_ref(), "new-sess");
        assert_eq!(
            v.acp
                .launch_config
                .as_ref()
                .and_then(|c| c.resume_session_id.as_deref()),
            Some("new-sess")
        );
        let texts: Vec<&str> = v
            .model
            .items
            .iter()
            .map(crate::model::ChatBlockItem::raw_text)
            .collect();
        assert_eq!(texts, vec!["Brand new prompt", "Brand new reply"]);
        assert!(v.render_cache.pressed_tool_row.get().is_none());
        // Empty attached draft dropped; non-empty draft detached safely instead of attaching to new session's item.
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        assert_eq!(v.queue.inline_quote_drafts[0].item_id, u64::MAX);
    });
}

#[gpui::test]
fn test_acp_disconnected_shows_reconnect_banner_and_retries_on_click(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.launch_config = Some(crate::acp_client::AcpLaunchConfig {
            agent_id: None,
            agent_version: None,
            command: "nonexistent-aera-test-agent".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: crate::acp_client::AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    // Simulate initial connection failure (e.g. Wi-Fi off during session setup).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Error("ACP connection error: network unreachable".to_string()),
                cx,
            );
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.acp.is_disconnected());
        assert!(!v.acp.is_connecting);
        assert!(v.acp.cmd_tx.is_none());
        assert_eq!(v.model.status_text, "Disconnected");
    });

    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_some());
    let reconnect_bounds = cx
        .debug_bounds("acp-reconnect-btn")
        .expect("reconnect button bounds");
    let items_before = cx.update(|_, cx| view.read(cx).model.items.len());

    // Clicking Reconnect invokes `retry_connection` -> `spawn_acp_connection` (which fails on the
    // nonexistent test binary and transitions cleanly back to disconnected with a new error item).
    cx.simulate_click(reconnect_bounds.center(), Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.items.len() > items_before);
        assert!(v.acp.is_disconnected());
        assert!(!v.acp.is_connecting);
    });
    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_some());
}

#[gpui::test]
fn test_acp_disconnected_submit_enqueues_and_reconnects_then_dispatches(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.launch_config = Some(crate::acp_client::AcpLaunchConfig {
            agent_id: None,
            agent_version: None,
            command: "nonexistent-aera-test-agent".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: crate::acp_client::AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Error("ACP connection error: SSL EOF".to_string()),
                cx,
            );
            v.handle_acp_event(AcpEvent::Disconnected, cx);
            v.input_state.update(cx, |input, cx| {
                input.set_value("check the diff please", cx);
            });
            assert!(
                v.can_send(cx),
                "send should remain enabled when launch_config allows reconnecting"
            );
            v.submit_input(cx);
            assert!(v.acp.is_connecting);
            assert_eq!(v.queue.queued_prompts.len(), 1);
            assert!(v.input_state.read(cx).parts().is_empty());

            // Swap in a controlled channel before simulating successful reconnect.
            v.acp.tasks.clear();
        });
        window.draw(cx).clear(cx);
    });

    let (cmd_tx2, cmd_rx2) = async_channel::unbounded::<AcpCommand>();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.acp.cmd_tx = Some(cmd_tx2);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("reconnected-sess"),
                    agent_name: Some("Google Antigravity".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_connecting);
        assert!(!v.acp.is_disconnected());
        assert!(v.queue.queued_prompts.is_empty());
        assert_eq!(v.model.session_id.0.as_ref(), "reconnected-sess");
    });

    assert!(matches!(cmd_rx2.try_recv(), Ok(AcpCommand::SendPrompt(_))));
}

#[gpui::test]
fn test_acp_disconnected_without_launch_config_shows_toast_and_keeps_input(
    cx: &mut TestAppContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = None;
        v.acp.launch_config = None;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("hello", cx);
            });
            assert!(!v.can_send(cx));
            v.submit_input(cx);
            assert_eq!(v.overlays.toast.as_deref(), Some("Agent disconnected"));
            assert!(v.queue.queued_prompts.is_empty());
            assert!(!v.input_state.read(cx).parts().is_empty());
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_none());
}

#[gpui::test]
fn test_acp_error_clears_pending_permission_and_loading_placeholder(cx: &mut TestAppContext) {
    use crate::acp_client::{PermissionKind, PermissionOptionChoice};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });
    let cx = &mut cx;

    let (perm_tx, perm_rx) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("run tool", cx);
            });
            v.submit_input(cx);
            assert!(
                v.model
                    .items
                    .iter()
                    .any(crate::model::ChatBlockItem::is_loading)
            );
            v.handle_acp_event(
                AcpEvent::PermissionPrompt {
                    session_id: None,
                    title: "Run tool?".to_string(),
                    tool_kind: None,
                    detail: None,
                    options: vec![PermissionOptionChoice {
                        option_id: "allow".to_string(),
                        name: "Allow".to_string(),
                        kind: PermissionKind::AllowOnce,
                    }],
                    reply: perm_tx,
                },
                cx,
            );
            assert!(v.queue.pending_permission.is_some());

            // Simulate prompt failing mid-turn while permission card is still open.
            v.handle_acp_event(AcpEvent::Error("Prompt error: timeout".to_string()), cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert!(v.queue.pending_permission.is_none());
        assert!(
            !v.model
                .items
                .iter()
                .any(crate::model::ChatBlockItem::is_loading)
        );
        assert!(
            v.model
                .items
                .iter()
                .any(|item| item.raw_text().contains("Prompt error: timeout"))
        );
    });
    assert_eq!(perm_rx.try_recv(), Ok(None));
}

#[gpui::test]
fn test_acp_closed_cmd_tx_on_send_recovers_streaming_state_and_shows_reconnect(
    cx: &mut TestAppContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    drop(cmd_rx);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.launch_config = Some(crate::acp_client::AcpLaunchConfig {
            agent_id: None,
            agent_version: None,
            command: "nonexistent-aera-test-agent".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: crate::acp_client::AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("hello into dead pipe", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert!(v.acp.cmd_tx.is_none());
        assert!(v.acp.is_disconnected());
        assert!(
            !v.model
                .items
                .iter()
                .any(crate::model::ChatBlockItem::is_loading)
        );
        assert_eq!(v.model.status_text, "Disconnected");
    });
    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_some());
}

#[gpui::test]
fn test_acp_double_cancel_turn_within_600ms_clears_loading_placeholder(cx: &mut TestAppContext) {
    use std::time::Duration;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("slow request", cx);
            });
            v.submit_input(cx);
            assert!(v.model.is_streaming);
            assert!(v.model.has_loading_placeholder());

            // First cancel preserves Loading for up to 600ms while waiting for ACP cancelled chunk.
            v.cancel_turn(cx);
            assert!(!v.model.is_streaming);
            assert!(v.model.has_loading_placeholder());
            assert!(v.acp.cancel_cleanup_task.is_some());
        });
        window.draw(cx).clear(cx);
    });

    // Second cancel within 600ms must immediately clear Loading instead of stranding it forever.
    cx.background_executor()
        .advance_clock(Duration::from_millis(100));
    cx.update(|window, cx| {
        view.update(cx, ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.has_loading_placeholder());
        assert!(
            !v.model
                .items
                .iter()
                .any(crate::model::ChatBlockItem::is_loading)
        );
        assert!(v.acp.cancel_cleanup_task.is_none());
    });

    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));
    assert!(matches!(cmd_rx.try_recv().ok(), Some(AcpCommand::Cancel)));
    assert!(matches!(cmd_rx.try_recv().ok(), Some(AcpCommand::Cancel)));
}

#[gpui::test]
fn test_acp_resume_session_load_error_populates_banner_without_mutating_items(
    cx: &mut TestAppContext,
) {
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let saved_items = serde_json::to_string(&vec![
        ChatBlockItem::text(
            1,
            1,
            AuthorRole::User,
            TextKind::Paragraph,
            "Saved prompt",
            None,
        )
        .with_turn_bounds(true, true),
        ChatBlockItem::text(
            2,
            2,
            AuthorRole::Agent,
            TextKind::Paragraph,
            "Saved response",
            None,
        )
        .with_turn_bounds(true, true),
    ])
    .expect("serialize saved items");

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx).with_restored_items("saved-sess", &saved_items, cx);
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.pending_replay_clear = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.launch_config = Some(crate::acp_client::AcpLaunchConfig {
            agent_id: None,
            agent_version: None,
            command: "nonexistent-aera-test-agent".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: Some("saved-sess".to_string()),
            attach_session_id: None,
            system_prompt: None,
            transport: crate::acp_client::AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    let items_before = cx.update(|_, cx| view.read(cx).model.items.len());
    assert_eq!(items_before, 2);

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Error("session/load failed: session expired".to_string()),
                cx,
            );
            assert_eq!(v.model.items.len(), items_before);
            assert_eq!(v.model.status_text, "Failed to resume session");
            assert_eq!(
                v.acp.disconnect_error.as_deref(),
                Some("session/load failed: session expired")
            );
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.model.items.len(),
            items_before,
            "failed resume must not append error blocks into saved transcript"
        );
        assert!(v.acp.is_disconnected());
        assert_eq!(
            v.acp.disconnect_error.as_deref(),
            Some("session/load failed: session expired")
        );
    });
    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_some());

    // Subsequent successful reconnect clears disconnect_error.
    let (cmd_tx2, _cmd_rx2) = async_channel::unbounded::<AcpCommand>();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.acp.cmd_tx = Some(cmd_tx2);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("saved-sess"),
                    agent_name: Some("Agent".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).acp.disconnect_error.is_none());
    });
}

#[gpui::test]
fn test_acp_remote_connector_early_exit_clears_loading_state(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpLaunchConfig, AcpTransport, RemoteAcpConnector};
    use std::sync::Arc;

    #[derive(Debug)]
    struct SilentDropConnector;

    impl RemoteAcpConnector for SilentDropConnector {
        fn spawn_remote_connection(
            &self,
            _config: AcpLaunchConfig,
            _cmd_rx: async_channel::Receiver<AcpCommand>,
            _event_tx: async_channel::Sender<AcpEvent>,
        ) -> futures::future::BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let cfg = AcpLaunchConfig {
        agent_id: Some("antigravity-acp".to_string()),
        agent_version: None,
        command: "antigravity".to_string(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: std::path::PathBuf::from("remote://agy/root/flow"),
        remote_cwd: Some("/root/flow".to_string()),
        resume_session_id: None,
        attach_session_id: None,
        system_prompt: None,
        transport: AcpTransport::Remote(Arc::new(SilentDropConnector)),
    };

    let (view, mut cx) = cx.add_window_view(|window, cx| ChatView::new_acp(cfg, window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_connecting, "Loading state must not hang forever");
        assert!(v.acp.is_disconnected());
        assert!(
            !v.model.items.is_empty(),
            "error block should explain early exit"
        );
    });
}

#[gpui::test]
fn test_remote_delta_attach_mid_turn_continues_existing_tool_group_and_streaming_state(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpLaunchConfig, AcpTransport, RemoteAcpConnector};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallStatus, ToolKind,
    };
    use std::sync::Arc;

    #[derive(Debug)]
    struct ScriptedDeltaAttachConnector {
        event_tx_slot: Arc<std::sync::Mutex<Option<async_channel::Sender<AcpEvent>>>>,
    }

    impl RemoteAcpConnector for ScriptedDeltaAttachConnector {
        fn spawn_remote_connection(
            &self,
            _config: AcpLaunchConfig,
            _cmd_rx: async_channel::Receiver<AcpCommand>,
            event_tx: async_channel::Sender<AcpEvent>,
        ) -> futures::future::BoxFuture<'static, ()> {
            *self.event_tx_slot.lock().expect("lock tx") = Some(event_tx);
            Box::pin(async {})
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let mut pre = ChatSessionModel::default();
    let _ = pre.begin_user_and_agent_turn("что за проект");
    pre.apply_acp_notification(SessionNotification::new(
        SessionId::new("rsess-1"),
        SessionUpdate::ToolCall(
            ToolCall::new("sh-1", "ls -la")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed),
        ),
    ));
    let saved_items = pre.serialize_items();

    let tx_slot = Arc::new(std::sync::Mutex::new(None));
    let connector = Arc::new(ScriptedDeltaAttachConnector {
        event_tx_slot: Arc::clone(&tx_slot),
    });
    let cfg = AcpLaunchConfig {
        agent_id: Some("antigravity-acp".to_string()),
        agent_version: None,
        command: "antigravity".to_string(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: std::path::PathBuf::from("remote://agy/root/flow"),
        remote_cwd: Some("/root/flow".to_string()),
        resume_session_id: None,
        attach_session_id: Some(("rsess-1".to_string(), 5)),
        system_prompt: None,
        transport: AcpTransport::Remote(connector),
    };

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        ChatView::new_acp(cfg, window, cx).with_restored_items("rsess-1", &saved_items, cx)
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let event_tx = tx_slot
        .lock()
        .expect("lock")
        .clone()
        .expect("connector started");

    // Simulate delta replay from remote daemon while the turn is still streaming.
    for (seq, i) in (6u64..=9).zip(1..=4) {
        let _ = event_tx.try_send(AcpEvent::SeqUpdated(seq));
        let _ = event_tx.try_send(AcpEvent::Notification(SessionNotification::new(
            SessionId::new("rsess-1"),
            SessionUpdate::ToolCall(
                ToolCall::new(format!("rd-{i}"), format!("Read file_{i}.py"))
                    .kind(ToolKind::Read)
                    .status(ToolCallStatus::Completed),
            ),
        )));
    }
    let _ = event_tx.try_send(AcpEvent::Connected {
        session_id: SessionId::new("rsess-1"),
        agent_name: Some("Antigravity ACP Server".to_string()),
        config_options: Vec::new(),
        supports_embedded_context: false,
    });
    let _ = event_tx.try_send(AcpEvent::StreamingChanged(true));
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        assert_eq!(v.acp_last_seq(), 9);
        let groups: Vec<_> = v
            .model
            .items
            .iter()
            .filter(|b| b.kind() == crate::model::BlockKind::ToolGroup)
            .collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].tool_title(), "Worked (1 shell, 4 reads)");
    });

    // Final assistant text + TurnFinished arrive live on the same turn.
    let _ = event_tx.try_send(AcpEvent::SeqUpdated(10));
    let _ = event_tx.try_send(AcpEvent::Notification(SessionNotification::new(
        SessionId::new("rsess-1"),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Это 4MQTT Flow.",
        )))),
    )));
    let _ = event_tx.try_send(AcpEvent::TurnFinished {
        stop_reason: "end_turn".to_string(),
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        let groups: Vec<_> = v
            .model
            .items
            .iter()
            .filter(|b| b.kind() == crate::model::BlockKind::ToolGroup)
            .collect();
        assert_eq!(groups.len(), 1);
        let reply = v.model.items.last().expect("reply");
        assert_eq!(reply.turn_id, groups[0].turn_id);
        assert!(!reply.is_first_in_turn);
        assert_eq!(v.model.counts().1, 5);
    });
}

#[gpui::test]
fn test_acp_initial_connect_error_shows_in_disconnected_banner(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.launch_config = Some(crate::acp_client::AcpLaunchConfig {
            agent_id: Some("codex-acp".to_string()),
            agent_version: Some("2.17.0".to_string()),
            command: "npx".to_string(),
            args: vec![
                "-y".to_string(),
                "@agentclientprotocol/codex-acp@2.17.0".to_string(),
            ],
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: None,
            attach_session_id: None,
            system_prompt: None,
            transport: crate::acp_client::AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Error(crate::shell_env::NPX_NOT_FOUND_MESSAGE.to_string()),
                cx,
            );
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.acp.is_disconnected());
        assert_eq!(
            v.acp.disconnect_error.as_deref(),
            Some(crate::shell_env::NPX_NOT_FOUND_MESSAGE)
        );
    });
    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_some());
}

#[gpui::test]
fn test_compaction_expand_collapse_and_live_session_notices_ui(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        CompactionStatus, CompactionSummaryChunk, CompactionUpdate, ContentBlock, Notice,
        NoticeSeverity, SessionId, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let sid = SessionId::new("sess-compact-notice");

    // 1. Stream compaction + live session notices.
    let mut group_idx = 0usize;
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.model.session_id = sid.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                        "cmp-ui-1",
                        CompactionStatus::InProgress,
                    )),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
                        "cmp-ui-1",
                        ContentBlock::Text(TextContent::new("Kept architecture and open tasks.")),
                    )),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                        "cmp-ui-1",
                        CompactionStatus::Completed,
                    )),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::Notice(
                        Notice::new(NoticeSeverity::Warning, "MCP server unavailable")
                            .description("Continuing without it."),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::Notice(Notice::new(
                        NoticeSeverity::Info,
                        "Using fallback model",
                    )),
                )),
                cx,
            );
            v.scroll_to_end();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.session_notices().len(), 2);
        assert_eq!(v.session_notices()[0].title, "MCP server unavailable");
        assert_eq!(
            v.session_notices()[0].description.as_deref(),
            Some("Continuing without it.")
        );
        group_idx = v
            .model
            .items
            .iter()
            .rposition(|it| {
                it.kind() == crate::model::BlockKind::ToolGroup
                    && it.raw_text() == "Worked (1 compact)"
            })
            .expect("compaction tool group");
    });

    // Notices stack is rendered; expanding the tool group reveals the Compact tool call.
    assert!(cx.debug_bounds("session-notices").is_some());

    let compact_idx = group_idx + 1;
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.toggle_expanded(group_idx, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let tool = v.model.items[compact_idx]
            .as_tool_call()
            .expect("expanded compact tool");
        assert_eq!(tool.badge, crate::model::ToolBadge::Compact);
        assert_eq!(tool.title.as_ref(), "Context compacted");
        assert_eq!(tool.detail, "Kept architecture and open tasks.");
    });

    // Expanding the Compact tool call itself opens its MultiBuffer body without panicking.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.toggle_expanded(compact_idx, cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).model.items[compact_idx].expanded);
    });

    // Clicking dismiss button on first notice (id=1) removes only that notice.
    let dismiss_bounds = cx
        .debug_bounds("session-notice-dismiss-1")
        .expect("notice dismiss button bounds");
    cx.simulate_click(dismiss_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.session_notices().len(), 1);
        assert_eq!(v.session_notices()[0].title, "Using fallback model");
    });

    // Notices are NOT persisted in session history, whereas the Compact tool call IS persisted.
    cx.update(|_, cx| {
        let persisted = view.read(cx).model.to_persisted_session();
        assert!(persisted.items.iter().any(|it| {
            it.as_tool_call()
                .is_some_and(|t| t.badge == crate::model::ToolBadge::Compact)
        }));
    });

    // Switching to a different session clears live notices, and historical replay notices are ignored.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let next_sid = SessionId::new("sess-new");
            v.acp.replay_buffer.push(SessionNotification::new(
                next_sid.clone(),
                SessionUpdate::Notice(Notice::new(NoticeSeverity::Error, "Historical notice")),
            ));
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: next_sid,
                    agent_name: Some("Test".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).session_notices(), []);
    });
}
