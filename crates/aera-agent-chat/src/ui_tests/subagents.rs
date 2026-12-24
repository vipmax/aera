use std::path::PathBuf;

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, ErrorStopReason, IdleStateUpdate, IdleStopReason,
    RunningStateUpdate, SessionCancelCapabilities, SessionId, SessionMessage, SessionMessageChunk,
    SessionNotification, SessionUpdate, StateUpdate, SubagentSessionCapabilities, SubagentUpdate,
    TextContent, ToolCall, ToolCallStatus, ToolKind,
};
use gpui::TestAppContext;

use crate::acp_client::{AcpCommand, AcpEvent, PermissionKind, PermissionOptionChoice};
use crate::chat_view::{ChatView, bind_chat_keys};
use crate::model::{BlockKind, SubagentWorkState, ToolStatus};
use crate::text_input;

#[gpui::test]
fn subagent_announcement_routing_cancellation_permissions_and_persistence(cx: &mut TestAppContext) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_chat_keys(cx);
    });

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    cx.update(|_, cx| {
        view.update(cx, |v, _| {
            v.acp.is_acp = true;
            v.acp.cmd_tx = Some(cmd_tx);
            v.model.session_id = SessionId::new("root_1");
            v.turn_diff.working_dir = Some(PathBuf::from("/workspace/repo"));
        });
    });

    // 1. Announce child subagent on parent session with cancel capability and Running state.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let announce = SessionNotification::new(
                "root_1",
                SessionUpdate::SubagentUpdate(
                    SubagentUpdate::new("child_1")
                        .title("Test investigator")
                        .description("Investigates flaky tests")
                        .cwd(PathBuf::from("/workspace/repo/.worktrees/wt-tests"))
                        .capabilities(
                            SubagentSessionCapabilities::new()
                                .cancel(SessionCancelCapabilities::new()),
                        )
                        .state(StateUpdate::Running(RunningStateUpdate::new())),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(announce), cx);
        });
    });

    cx.read(|cx| {
        let root = view.read(cx);
        assert!(root.has_subagents());
        assert!(root.has_any_running_subagent());
        let summaries = root.subagent_summaries();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].title, "Test investigator");
        assert!(summaries[0].can_cancel);
        assert_eq!(summaries[0].state, SubagentWorkState::Running);
        assert!(
            root.model
                .items
                .iter()
                .any(|i| i.kind() == BlockKind::SubagentCard),
            "parent stream must display an in-stream SubagentCard"
        );
    });

    // 2. Route session_message + chunk + tool_call + agent_message_chunk to child_1.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let incoming = SessionNotification::new(
                "child_1",
                SessionUpdate::SessionMessage(
                    SessionMessage::new("msg_1")
                        .sender_session_id(SessionId::new("root_1"))
                        .recipient_session_id(SessionId::new("child_1"))
                        .content(vec![ContentBlock::Text(TextContent::new(
                            "Investigate integration test latency.",
                        ))]),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(incoming), cx);

            let extra_chunk = SessionNotification::new(
                "child_1",
                SessionUpdate::SessionMessageChunk(SessionMessageChunk::new(
                    "msg_1",
                    ContentBlock::Text(TextContent::new("\nFocus on macOS.")),
                )),
            );
            v.handle_acp_event(AcpEvent::Notification(extra_chunk), cx);

            let tool = SessionNotification::new(
                "child_1",
                SessionUpdate::ToolCall(
                    ToolCall::new("tc_1", "cargo test --workspace")
                        .kind(ToolKind::Execute)
                        .status(ToolCallStatus::InProgress),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(tool), cx);

            let reply_chunk = SessionNotification::new(
                "child_1",
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Found 2 slow tests."),
                ))),
            );
            v.handle_acp_event(AcpEvent::Notification(reply_chunk), cx);
        });
    });

    let child_view = cx.read(|cx| {
        let root = view.read(cx);
        let child = root
            .subagent_chat("child_1")
            .expect("child ChatView exists");
        let child_ref = child.read(cx);
        assert!(child_ref.is_subagent());
        let role = child_ref.subagent_role().expect("subagent role");
        assert_eq!(role.title, "Test investigator");
        assert!(role.differs_from_parent_cwd);
        assert!(
            child_ref
                .model
                .items
                .iter()
                .any(|i| i.kind() == BlockKind::SessionMessage),
            "child transcript should hold incoming SessionMessage"
        );
        let msg_text = child_ref
            .model
            .items
            .iter()
            .find_map(|i| i.as_session_message().map(|m| m.markdown.clone()))
            .expect("session message");
        assert!(msg_text.contains("Investigate integration test latency."));
        assert!(msg_text.contains("Focus on macOS."));

        // Parent's card should reflect child's tool count.
        let card = root
            .model
            .items
            .iter()
            .find_map(|i| i.as_subagent_card())
            .expect("parent card");
        assert_eq!(card.tool_count, 1);
        child
    });

    // 3. Route a permission request for child_1; verify cross-surfacing on parent and single-reply resolution.
    let (perm_tx, perm_rx) = async_channel::bounded(1);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::PermissionPrompt {
                    session_id: Some(SessionId::new("child_1")),
                    title: "Run cargo test".to_string(),
                    tool_kind: Some("Run".to_string()),
                    detail: None,
                    options: vec![PermissionOptionChoice {
                        option_id: "allow-once".to_string(),
                        name: "Allow once".to_string(),
                        kind: PermissionKind::AllowOnce,
                    }],
                    reply: perm_tx,
                },
                cx,
            );
        });
    });

    cx.read(|cx| {
        let root = view.read(cx);
        assert!(root.has_any_subagent_needs_approval());
        assert!(root.first_pending_subagent_permission(cx).is_some());
        assert!(child_view.read(cx).has_pending_permission());
    });

    // Respond via child_view and verify deferred root sync clears approval state.
    cx.update(|_, cx| {
        child_view.update(cx, |cv, cx| {
            cv.respond_permission(Some("allow-once".to_string()), cx);
        });
    });
    cx.run_until_parked();

    assert_eq!(
        perm_rx.try_recv().ok(),
        Some(Some("allow-once".to_string()))
    );
    cx.read(|cx| {
        let root = view.read(cx);
        assert!(!root.has_any_subagent_needs_approval());
        assert!(root.first_pending_subagent_permission(cx).is_none());
    });

    // 4. Cancel child_1 via cancel_subagent -> sends AcpCommand::CancelSession("child_1")
    //    and marks unfinished child tool calls locally as Cancelled.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.cancel_subagent("child_1", cx);
        });
    });
    match cmd_rx.try_recv().ok() {
        Some(AcpCommand::CancelSession(sid)) => assert_eq!(sid.0.as_ref(), "child_1"),
        other => panic!("expected CancelSession(child_1), got {other:?}"),
    }
    cx.update(|_, cx| {
        child_view.update(cx, |cv, cx| {
            if let Some(group_idx) = cv
                .model
                .items
                .iter()
                .position(|i| i.kind() == BlockKind::ToolGroup)
            {
                cv.toggle_expanded(group_idx, cx);
            }
        });
    });
    cx.read(|cx| {
        let child_ref = child_view.read(cx);
        let tc = child_ref
            .model
            .items
            .iter()
            .find_map(|i| i.as_tool_call())
            .expect("child tool call");
        assert_eq!(tc.status, ToolStatus::Cancelled);
    });

    // 5. Announce a nested grandchild with error outcome, then test persistence round-trip.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let grandchild = SessionNotification::new(
                "child_1",
                SessionUpdate::SubagentUpdate(
                    SubagentUpdate::new("grandchild_1")
                        .title("Log parser")
                        .state(StateUpdate::Idle(IdleStateUpdate::new().stop_reason(
                            IdleStopReason::Error(ErrorStopReason::new().error(
                                agent_client_protocol::v1::schema::Error::new(
                                    -32000,
                                    "Rate limited",
                                ),
                            )),
                        ))),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(grandchild), cx);
        });
    });

    let persisted_json = cx.read(|cx| {
        let persisted = view.read(cx).to_persisted_session(cx);
        assert_eq!(persisted.subagents.len(), 2);
        serde_json::to_string(&persisted).expect("serialize persisted")
    });

    let (restored, mut cx) = cx.add_window_view(|window, cx| {
        ChatView::new(window, cx).with_restored_items("root_1", &persisted_json, cx)
    });
    cx.read(|cx| {
        let r = restored.read(cx);
        let sums = r.subagent_summaries();
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[0].session_id, "child_1");
        assert_eq!(sums[0].depth, 0);
        assert!(
            !sums[0].can_cancel,
            "restored sessions must not grant cancel"
        );
        assert_eq!(sums[1].session_id, "grandchild_1");
        assert_eq!(sums[1].depth, 1);
        assert!(sums[1].state.is_error());
        assert_eq!(sums[1].state.error_message(), Some("Rate limited"));

        let restored_child = r.subagent_chat("child_1").expect("restored child view");
        assert!(
            restored_child
                .read(cx)
                .model
                .items
                .iter()
                .any(|i| i.kind() == BlockKind::SessionMessage)
        );
    });

    // 6. Disconnecting transitions running children to Disconnected and clears can_cancel.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
    });
    cx.read(|cx| {
        let sums = view.read(cx).subagent_summaries();
        assert_eq!(sums[0].state, SubagentWorkState::Disconnected);
        assert!(!sums[0].can_cancel);
        assert!(
            sums[1].state.is_error(),
            "terminal error outcome must survive disconnect"
        );
    });
}
