use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::SessionId;
use gpui::{Modifiers, TestAppContext};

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
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });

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
        cx.read_from_clipboard().and_then(|item| item.text()),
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

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx).with_restored_items("prev-sess", &saved_items);
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });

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
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = ChatSessionModel::default();
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });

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
