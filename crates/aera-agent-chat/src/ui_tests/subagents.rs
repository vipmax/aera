use std::path::PathBuf;

use agent_client_protocol::v1::schema::{
    ConfigOptionUpdate, ContentBlock, ContentChunk, ErrorStopReason, IdleStateUpdate,
    IdleStopReason, RunningStateUpdate, SessionCancelCapabilities, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelectOption, SessionId, SessionMessage,
    SessionMessageChunk, SessionNotification, SessionUpdate, StateUpdate,
    SubagentSessionCapabilities, SubagentUpdate, TextContent, ToolCall, ToolCallStatus, ToolKind,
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

#[gpui::test]
fn session_messages_hide_empty_promote_chunks_prune_on_restore_and_collapse_in_parent(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_chat_keys(cx);
    });

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.acp.is_acp = true;
            v.model.session_id = SessionId::new("root_1");

            // Announce subagent.
            let announce = SessionNotification::new(
                "root_1",
                SessionUpdate::SubagentUpdate(
                    SubagentUpdate::new("child_1")
                        .title("Reviewer")
                        .state(StateUpdate::Running(RunningStateUpdate::new())),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(announce), cx);

            // 1. Metadata-only (encrypted/opaque) SessionMessage without content must stay hidden.
            let opaque_outgoing = SessionNotification::new(
                "root_1",
                SessionUpdate::SessionMessage(
                    SessionMessage::new("call_1:to:child_1")
                        .sender_session_id(SessionId::new("root_1"))
                        .recipient_session_id(SessionId::new("child_1")),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(opaque_outgoing), cx);

            // 2. Metadata-only SessionMessage followed by a chunk must promote with metadata intact.
            let pending_reply = SessionNotification::new(
                "root_1",
                SessionUpdate::SessionMessage(
                    SessionMessage::new("reply_1")
                        .sender_session_id(SessionId::new("child_1"))
                        .recipient_session_id(SessionId::new("root_1")),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(pending_reply), cx);
        });
    });

    cx.read(|cx| {
        let root = view.read(cx);
        assert!(
            !root
                .model
                .items
                .iter()
                .any(|i| i.kind() == BlockKind::SessionMessage),
            "empty/opaque session messages must not appear in visible items"
        );
    });

    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let reply_chunk = SessionNotification::new(
                "root_1",
                SessionUpdate::SessionMessageChunk(SessionMessageChunk::new(
                    "reply_1",
                    ContentBlock::Text(TextContent::new("Looks **good**:\n\n```text\nok\n```")),
                )),
            );
            v.handle_acp_event(AcpEvent::Notification(reply_chunk), cx);

            // Incoming prompt on child from parent should start expanded.
            let child_prompt = SessionNotification::new(
                "child_1",
                SessionUpdate::SessionMessage(
                    SessionMessage::new("prompt_1")
                        .sender_session_id(SessionId::new("root_1"))
                        .recipient_session_id(SessionId::new("child_1"))
                        .content(vec![ContentBlock::Text(TextContent::new(
                            "Review this diff.",
                        ))]),
                ),
            );
            v.handle_acp_event(AcpEvent::Notification(child_prompt), cx);
        });
    });

    let parent_msg_idx = cx.read(|cx| {
        let root = view.read(cx);
        let msg_items: Vec<(usize, &_)> = root
            .model
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.kind() == BlockKind::SessionMessage)
            .collect();
        assert_eq!(
            msg_items.len(),
            1,
            "only promoted non-empty message is visible"
        );
        let (idx, item) = msg_items[0];
        let msg = item.as_session_message().expect("session message");
        assert_eq!(msg.message_id, "reply_1");
        assert_eq!(msg.sender_session_id.as_deref(), Some("child_1"));
        assert_eq!(msg.sender_label.as_deref(), Some("Reviewer"));
        assert!(!msg.is_outgoing);
        assert!(
            !root.is_session_message_expanded(item),
            "parent SessionMessage must default to collapsed"
        );

        let child = root.subagent_chat("child_1").expect("child view");
        let child_ref = child.read(cx);
        let child_msg = child_ref
            .model
            .items
            .iter()
            .find(|i| i.kind() == BlockKind::SessionMessage)
            .expect("child incoming session message");
        assert!(
            child_ref.is_session_message_expanded(child_msg),
            "child incoming prompt from parent must default to expanded"
        );
        idx
    });

    // Toggling expands the parent SessionMessage.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.toggle_expanded(parent_msg_idx, cx);
        });
    });
    cx.read(|cx| {
        let root = view.read(cx);
        assert!(root.is_session_message_expanded(&root.model.items[parent_msg_idx]));
    });

    // Clearing content via an explicit empty array removes it from visible items.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let clear = SessionNotification::new(
                "root_1",
                SessionUpdate::SessionMessage(SessionMessage::new("reply_1").content(Vec::new())),
            );
            v.handle_acp_event(AcpEvent::Notification(clear), cx);
        });
    });
    cx.read(|cx| {
        let root = view.read(cx);
        assert!(
            !root
                .model
                .items
                .iter()
                .any(|i| i.kind() == BlockKind::SessionMessage),
            "cleared SessionMessage must be removed from visible items"
        );
    });

    // Legacy persisted sessions containing empty SessionMessage blocks prune them on restore.
    let mut persisted = cx.read(|cx| view.read(cx).to_persisted_session(cx));
    persisted
        .items
        .push(crate::model::ChatBlockItem::session_message(
            999,
            1,
            crate::model::SessionMessageBlock {
                message_id: "legacy_empty".to_string(),
                sender_session_id: Some("root_1".to_string()),
                recipient_session_id: Some("child_1".to_string()),
                sender_message_id: None,
                recipient_message_id: None,
                sender_label: None,
                recipient_label: Some("Reviewer".to_string()),
                is_outgoing: true,
                markdown: String::new(),
            },
        ));
    let json = serde_json::to_string(&persisted).expect("serialize legacy persisted session");
    let (restored, cx) = cx.add_window_view(|window, cx| {
        ChatView::new(window, cx).with_restored_items("root_1", &json, cx)
    });
    cx.read(|cx| {
        let r = restored.read(cx);
        assert!(
            !r.model
                .items
                .iter()
                .any(|i| i.kind() == BlockKind::SessionMessage),
            "legacy empty SessionMessage must be pruned on restore"
        );
    });
}

#[gpui::test]
fn subagent_model_persists_and_session_load_replay_does_not_duplicate_child_messages(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_chat_keys(cx);
    });

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.acp.is_acp = true;
            v.model.session_id = SessionId::new("root_1");

            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "root_1",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("child_1")
                            .title("Review acp subagents")
                            .state(StateUpdate::Running(RunningStateUpdate::new())),
                    ),
                )),
                cx,
            );

            let model_opt = SessionConfigOption::select(
                "model",
                "Model",
                "luna-6",
                vec![SessionConfigSelectOption::new("luna-6", "6 Luna")],
            )
            .category(SessionConfigOptionCategory::Model);

            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "child_1",
                    SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(vec![model_opt])),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "child_1",
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("No substantiated issues found."),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "root_1",
                    SessionUpdate::SubagentUpdate(SubagentUpdate::new("child_1").state(
                        StateUpdate::Idle(
                            IdleStateUpdate::new().stop_reason(IdleStopReason::EndTurn),
                        ),
                    )),
                )),
                cx,
            );
        });
    });

    // Live model label should be reflected in child role, parent card, and sidebar summaries.
    let persisted_json = cx.read(|cx| {
        let root = view.read(cx);
        let child = root.subagent_chat("child_1").expect("child exists");
        assert_eq!(
            child
                .read(cx)
                .subagent_role()
                .and_then(|r| r.model_label.as_deref()),
            Some("6 Luna")
        );
        let card = root
            .model
            .items
            .iter()
            .find_map(|i| i.as_subagent_card())
            .expect("parent subagent card");
        assert_eq!(card.model_label.as_deref(), Some("6 Luna"));
        let sums = root.subagent_summaries();
        assert_eq!(sums[0].model_label.as_deref(), Some("6 Luna"));
        serde_json::to_string(&root.to_persisted_session(cx)).expect("serialize session")
    });

    // Restore from persistence and simulate a `session/load` replay that replays the child
    // transcript and a historical `config_option_update`.
    let (restored, mut cx) = cx.add_window_view(|window, cx| {
        ChatView::new(window, cx).with_restored_items("root_1", &persisted_json, cx)
    });
    cx.read(|cx| {
        let r = restored.read(cx);
        let child = r.subagent_chat("child_1").expect("restored child");
        assert_eq!(
            child
                .read(cx)
                .subagent_role()
                .and_then(|role| role.model_label.as_deref()),
            Some("6 Luna"),
            "persisted subagent model_label must survive restore"
        );
        assert_eq!(
            r.subagent_summaries()[0].model_label.as_deref(),
            Some("6 Luna")
        );
    });

    cx.update(|_, cx| {
        restored.update(cx, |v, cx| {
            v.acp.is_acp = true;
            v.acp.is_connecting = true;
            v.acp.pending_replay_clear = true;
            v.discard_subagents_live_state_for_reconnect(cx);

            let replay_model_opt = SessionConfigOption::select(
                "model",
                "Model",
                "luna-6",
                vec![SessionConfigSelectOption::new("luna-6", "6 Luna")],
            )
            .category(SessionConfigOptionCategory::Model);

            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "root_1",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("child_1")
                            .title("Review acp subagents")
                            .state(StateUpdate::Idle(
                                IdleStateUpdate::new().stop_reason(IdleStopReason::EndTurn),
                            )),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "child_1",
                    SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(vec![
                        replay_model_opt,
                    ])),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "child_1",
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("No substantiated issues found."),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("root_1"),
                    agent_name: Some("Codex".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
    });

    cx.read(|cx| {
        let r = restored.read(cx);
        let child = r.subagent_chat("child_1").expect("replayed child");
        let child_ref = child.read(cx);
        let text_items: Vec<&str> = child_ref
            .model
            .items
            .iter()
            .filter(|i| i.kind() == BlockKind::Text)
            .map(crate::model::ChatBlockItem::markdown)
            .collect();
        assert_eq!(
            text_items,
            vec!["No substantiated issues found."],
            "replaying session/load must replace, not duplicate, child subagent messages"
        );
        assert!(
            child_ref.model.config_options.is_empty(),
            "historical config_option_update must not populate live mutable config_options"
        );
        assert_eq!(
            child_ref
                .subagent_role()
                .and_then(|role| role.model_label.as_deref()),
            Some("6 Luna"),
            "read-only model_label must remain preserved across historical replay"
        );
        let card = r
            .model
            .items
            .iter()
            .find_map(|i| i.as_subagent_card())
            .expect("replayed parent subagent card");
        assert_eq!(card.model_label.as_deref(), Some("6 Luna"));
    });
}

#[gpui::test]
fn subagent_inline_quote_syncs_with_parent_composer_and_submits_to_parent(cx: &mut TestAppContext) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_chat_keys(cx);
    });

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.acp.is_acp = true;
            v.acp.cmd_tx = Some(cmd_tx);
            v.model.session_id = SessionId::new("root_1");

            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "root_1",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("child_1")
                            .title("Review acp subagents updates")
                            .state(StateUpdate::Idle(
                                IdleStateUpdate::new().stop_reason(IdleStopReason::EndTurn),
                            )),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "child_1",
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("No substantiated issues found in the updated branch."),
                    ))),
                )),
                cx,
            );
        });
    });

    let (child_view, child_item_id) = cx.read(|cx| {
        let root = view.read(cx);
        let child = root.subagent_chat("child_1").expect("child exists");
        let item_id = child
            .read(cx)
            .model
            .items
            .iter()
            .find(|i| i.kind() == BlockKind::Text)
            .expect("child text item")
            .id;
        (child, item_id)
    });

    // Open an inline quote from the subagent's text selection.
    cx.update(|window, cx| {
        child_view.update(cx, |cv, cx| {
            let text_idx = cv
                .model
                .items
                .iter()
                .position(|i| i.id == child_item_id)
                .expect("item index");
            let plain = cv.model.items[text_idx].markdown();
            let start = plain.find("substantiated issues").expect("phrase start");
            let end = start + "substantiated issues".len();
            cv.selection_state.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: child_item_id,
                    offset: start,
                },
                focus: crate::selection::TextAnchor {
                    item_id: child_item_id,
                    offset: end,
                },
            });
            cv.open_inline_quote_from_selection(window, cx);
        });
    });

    let inline_input = cx.read(|cx| {
        assert!(
            child_view.read(cx).queue.inline_quote_drafts.is_empty(),
            "subagent inline quote must be owned by root parent, not child"
        );
        assert!(
            child_view
                .read(cx)
                .has_active_inline_quote_for_item(child_item_id, cx),
            "child view must still render the inline quote under its item"
        );
        let root = view.read(cx);
        assert_eq!(root.queue.inline_quote_drafts.len(), 1);
        let draft = &root.queue.inline_quote_drafts[0];
        assert_eq!(draft.source_label.as_ref(), "Review acp subagents updates");
        assert_eq!(draft.selected_text, "substantiated issues");
        assert!(draft.subagent.is_some());
        draft.input.clone()
    });

    // Typing into the subagent's inline box must mirror into the parent composer input.
    cx.update(|_, cx| {
        inline_input.update(cx, |inp, cx| {
            inp.insert_text_at_cursor("check tests too", cx);
        });
    });
    cx.run_until_parked();

    cx.read(|cx| {
        let root = view.read(cx);
        assert_eq!(
            root.queue.inline_quote_drafts[0]
                .composer_input
                .read(cx)
                .value(),
            "check tests too"
        );
    });

    // Pressing Enter inside the subagent's inline box submits directly to the parent agent.
    cx.update(|_, cx| {
        inline_input.update(cx, |_, cx| {
            cx.emit(crate::text_input::SubmitPrompt);
        });
    });
    cx.run_until_parked();

    cx.read(|cx| {
        assert!(view.read(cx).queue.inline_quote_drafts.is_empty());
        assert!(
            !child_view
                .read(cx)
                .has_active_inline_quote_for_item(child_item_id, cx)
        );
    });

    match cmd_rx.try_recv().ok() {
        Some(AcpCommand::SendPrompt(parts)) => {
            let text: String = parts
                .into_iter()
                .filter_map(|p| match p {
                    ContentBlock::Text(t) => Some(t.text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains("From subagent \"Review acp subagents updates\":"));
            assert!(text.contains("> No substantiated issues found in the updated branch."));
            assert!(text.contains("Focused on: \"substantiated issues\""));
            assert!(text.contains("check tests too"));
        }
        other => panic!("expected parent SendPrompt command, got {other:?}"),
    }
}

#[gpui::test]
fn subagent_streaming_hotpath_escape_session_reset_and_remote_alias(cx: &mut TestAppContext) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_chat_keys(cx);
    });

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.acp.is_acp = true;
            v.acp.cmd_tx = Some(cmd_tx);
            v.turn_diff.working_dir = Some(PathBuf::from("/workspace/repo"));
            v.model.session_id = SessionId::new("rsess-1");

            // Simulate remote ACP: daemon ID is `rsess-1`, real wire ACP ID is `wire-root-1`.
            v.handle_acp_event(
                AcpEvent::RootSessionAlias(SessionId::new("wire-root-1")),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "wire-root-1",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("child-fast")
                            .title("Fast Worker")
                            .cwd(PathBuf::from("/workspace/repo"))
                            .state(StateUpdate::Running(RunningStateUpdate::new())),
                    ),
                )),
                cx,
            );
        });
    });

    let (child_view, rev_after_spawn, meta_after_spawn) = cx.read(|cx| {
        let root = view.read(cx);
        // Same cwd as root must be filtered out in summaries thanks to RootSessionAlias.
        let summaries = root.subagent_summaries();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].cwd, None);
        assert_eq!(summaries[0].depth, 0);
        let child = root.subagent_chat("child-fast").expect("child view");
        (
            child,
            root.subagents_revision(),
            root.model.metadata_revision,
        )
    });

    // First text chunk populates `latest_activity`, subsequent chunks must NOT churn
    // `subagents_revision` or `metadata_revision` on every token.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "child-fast",
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("Token 1"),
                    ))),
                )),
                cx,
            );
        });
    });
    let (rev_after_first, meta_after_first) = cx.read(|cx| {
        let root = view.read(cx);
        (root.subagents_revision(), root.model.metadata_revision)
    });

    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            for i in 2..=10 {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        "child-fast",
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(format!(" token {i}")),
                        ))),
                    )),
                    cx,
                );
            }
        });
    });

    cx.read(|cx| {
        let root = view.read(cx);
        assert_eq!(
            root.subagents_revision(),
            rev_after_first,
            "per-token subagent text chunks must not bump subagents_revision"
        );
        assert_eq!(
            root.model.metadata_revision, meta_after_first,
            "per-token subagent text chunks must not bump metadata_revision"
        );
        assert_eq!(rev_after_spawn, rev_after_first);
        assert_eq!(meta_after_spawn, meta_after_first);
    });

    // Escape in a running subagent with `can_cancel = false` must NOT stop it locally.
    cx.update(|window, cx| {
        child_view.update(cx, |cv, cx| {
            cv.clear_selection(&crate::chat_view::ClearSelection, window, cx);
        });
    });
    cx.read(|cx| {
        assert!(
            child_view.read(cx).model.is_streaming,
            "Escape must not locally corrupt child streaming state when can_cancel is false"
        );
    });
    assert!(cmd_rx.try_recv().is_err());

    // Grant `capabilities.cancel`, then Escape must forward `CancelSession` to ACP.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "wire-root-1",
                    SessionUpdate::SubagentUpdate(SubagentUpdate::new("child-fast").capabilities(
                        SubagentSessionCapabilities::new().cancel(SessionCancelCapabilities::new()),
                    )),
                )),
                cx,
            );
        });
        child_view.update(cx, |cv, cx| {
            cv.clear_selection(&crate::chat_view::ClearSelection, window, cx);
        });
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::CancelSession(sid)) if sid.0.as_ref() == "child-fast"
    ));

    // Transitioning Running -> Idle must finalize child model streaming state.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    "wire-root-1",
                    SessionUpdate::SubagentUpdate(SubagentUpdate::new("child-fast").state(
                        StateUpdate::Idle(
                            IdleStateUpdate::new().stop_reason(IdleStopReason::EndTurn),
                        ),
                    )),
                )),
                cx,
            );
        });
    });
    cx.read(|cx| {
        assert!(!child_view.read(cx).model.is_streaming);
    });

    // Reconnecting to a completely different session ID must clear old subagents.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("rsess-new-2"),
                    agent_name: Some("Claude".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
    });
    cx.read(|cx| {
        let root = view.read(cx);
        assert!(!root.has_subagents());
        assert!(root.subagent_chat("child-fast").is_none());
    });
}
