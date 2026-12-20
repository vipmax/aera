use gpui::{Focusable as _, TestAppContext, px};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::text_input;

#[gpui::test]
fn test_permission_card_layout_and_cancellation(cx: &mut TestAppContext) {
    use crate::acp_client::{PermissionKind, PermissionOptionChoice};
    use crate::chat_view::{
        PendingPermission, primary_allow_option_index, should_stack_permission_options,
    };

    let compact_opts = vec![
        PermissionOptionChoice {
            option_id: "always".to_string(),
            name: "Allow always".to_string(),
            kind: PermissionKind::AllowAlways,
        },
        PermissionOptionChoice {
            option_id: "once".to_string(),
            name: "Allow once".to_string(),
            kind: PermissionKind::AllowOnce,
        },
        PermissionOptionChoice {
            option_id: "reject".to_string(),
            name: "Reject".to_string(),
            kind: PermissionKind::RejectOnce,
        },
    ];
    assert!(!should_stack_permission_options(&compact_opts));
    assert_eq!(primary_allow_option_index(&compact_opts), Some(1));

    let long_opts = vec![
        PermissionOptionChoice {
            option_id: "o1".to_string(),
            name: "Commit everything in a single clean commit (without draft icons)".to_string(),
            kind: PermissionKind::AllowOnce,
        },
        PermissionOptionChoice {
            option_id: "o2".to_string(),
            name: "Split changes into 2-3 logical commits".to_string(),
            kind: PermissionKind::AllowOnce,
        },
        PermissionOptionChoice {
            option_id: "o3".to_string(),
            name: "Include all files including draft icons".to_string(),
            kind: PermissionKind::AllowOnce,
        },
        PermissionOptionChoice {
            option_id: "o4".to_string(),
            name: "No, I will commit manually".to_string(),
            kind: PermissionKind::RejectOnce,
        },
    ];
    assert!(should_stack_permission_options(&long_opts));
    assert_eq!(primary_allow_option_index(&long_opts), Some(0));

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    let (view, cx) = cx.add_window_view(ChatView::new);

    let composer_ix = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).model.items.len()
    });
    let base_composer_h = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(composer_ix)
            .expect("base composer bounds")
            .size
            .height
    });

    let (tx1, rx1) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.pending_permission = Some(PendingPermission {
                title: "Run cargo test --workspace?".to_string(),
                tool_kind: Some("Run".to_string()),
                detail: Some("cargo test --workspace".to_string()),
                options: compact_opts,
                reply: tx1,
            });
            v.remeasure_composer_row();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let with_perm_h = view
            .read(cx)
            .row_bounds(composer_ix)
            .expect("composer bounds with permission")
            .size
            .height;
        assert!(
            with_perm_h > base_composer_h + px(60.),
            "permission card should expand inline row above composer: base={base_composer_h:?}, with_perm={with_perm_h:?}"
        );
        view.update(cx, |v, cx| {
            v.respond_permission(Some("once".to_string()), cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.pending_permission.is_none());
        let restored_h = view
            .read(cx)
            .row_bounds(composer_ix)
            .expect("restored composer bounds")
            .size
            .height;
        assert_eq!(restored_h, base_composer_h);
    });
    assert_eq!(rx1.try_recv().ok(), Some(Some("once".to_string())));

    let (tx2, rx2) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.pending_permission = Some(PendingPermission {
                title: "Commit changes on main?".to_string(),
                tool_kind: None,
                detail: None,
                options: long_opts,
                reply: tx2,
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        view.update(cx, super::super::chat_view::ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.pending_permission.is_none());
    });
    assert_eq!(rx2.try_recv().ok(), Some(None));
}

#[gpui::test]
fn test_message_queue_layout_reorder_edit_and_clear(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    let base_composer_ix = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).model.items.len()
    });
    let base_composer_h = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(base_composer_ix)
            .expect("base composer bounds")
            .size
            .height
    });

    // Start first streaming turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.update(|_, cx| view.read(cx).model.is_streaming));

    // Queue first follow-up (text + image) and second follow-up (text).
    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 199, 153, 255]));
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .expect("encode test png");

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("queued one", cx);
                input.insert_image_bytes(
                    png_bytes,
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("queued two", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.input_state.read(cx).parts().is_empty());
        assert_eq!(v.queue.queued_prompts.len(), 2);
        let composer_ix = v.model.items.len();
        let with_queue_h = v
            .row_bounds(composer_ix)
            .expect("composer bounds with queue")
            .size
            .height;
        assert!(
            with_queue_h > base_composer_h + px(50.),
            "queue card should expand inline row above composer: base={base_composer_h:?}, with_queue={with_queue_h:?}"
        );
    });

    // Reorder second queued item to top.
    let second_id = cx.update(|_, cx| view.read(cx).queue.queued_prompts[1].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.move_queued_prompt_up(second_id, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts[0].id, second_id);
        let first_parts = v.queue.queued_prompts[0].parts(cx);
        let second_parts = v.queue.queued_prompts[1].parts(cx);
        assert!(
            matches!(first_parts.as_slice(), [text_input::PromptPart::Text(t)] if t == "queued two")
        );
        assert!(matches!(
            second_parts.as_slice(),
            [text_input::PromptPart::Text(t), text_input::PromptPart::Image(_)] if t == "queued one"
        ));
    });

    // Direct in-place editing of queued item containing text + image without overwriting main composer draft.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("draft tail", cx);
            });
            let focus = v.queue.queued_prompts[1].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 2);
        assert!(
            v.queue.queued_prompts[1]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_eq!(v.input_state.read(cx).value(), "draft tail");
    });

    // Typing directly updates the queued item in place; Enter returns focus to main composer without duplicating.
    cx.simulate_keystrokes("space e d i t e d enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 2);
        let edited_parts = v.queue.queued_prompts[1].parts(cx);
        assert!(
            matches!(
                edited_parts.as_slice(),
                [
                    text_input::PromptPart::Text(t1),
                    text_input::PromptPart::Image(_),
                    text_input::PromptPart::Text(t2),
                ] if t1 == "queued one" && t2 == "edited"
            ),
            "unexpected edited_parts: {edited_parts:?}"
        );
        assert_eq!(v.input_state.read(cx).value(), "draft tail");
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });

    // Escape inside a focused queued message returns focus to main composer without cancelling streaming turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let focus = v.queue.queued_prompts[0].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).queue.queued_prompts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.model.is_streaming,
            "Escape in queued input must not cancel active streaming turn"
        );
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        let input_state = v.input_state.clone();
        input_state.update(cx, |input, cx| input.set_value("", cx));
        window.draw(cx).clear(cx);
    });

    cx.update(|window, cx| {
        view.update(cx, super::super::chat_view::ChatView::clear_queued_prompts);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        let restored_h = v
            .row_bounds(v.model.items.len())
            .expect("restored composer bounds")
            .size
            .height;
        assert_eq!(restored_h, base_composer_h);
    });
}

#[gpui::test]
fn test_message_queue_pause_on_cancel_and_auto_dispatch(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });

    // Submit initial turn over ACP channel.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    let first_cmd = cmd_rx.try_recv().expect("first command sent");
    assert!(matches!(first_cmd, AcpCommand::SendPrompt(_)));

    // Queue two follow-up prompts while streaming.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("follow up A", cx);
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("follow up B", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 2);
    });

    // Cancel turn -> queue must stay paused (not dropped and not auto-sent).
    cx.update(|window, cx| {
        view.update(cx, super::super::chat_view::ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert_eq!(v.queue.queued_prompts.len(), 2);
    });
    assert!(matches!(cmd_rx.try_recv().ok(), Some(AcpCommand::Cancel)));
    assert!(
        cmd_rx.try_recv().is_err(),
        "paused queue must not auto-dispatch on cancel"
    );

    // Manually resume next queued item ("Send next").
    let first_queued_id = cx.update(|_, cx| view.read(cx).queue.queued_prompts[0].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.send_queued_prompt_now(first_queued_id, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        assert_eq!(v.queue.queued_prompts.len(), 1);
    });
    match cmd_rx
        .try_recv()
        .expect("manual send_queued_prompt_now command")
    {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "follow up A"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }

    // Natural turn completion must auto-dispatch the remaining queued item.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        assert!(v.model.is_streaming);
    });
    match cmd_rx.try_recv().expect("auto-dispatched queued prompt") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "follow up B"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_message_queue_auto_dispatch_focus_restore(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });

    // Start turn 1 and queue two prompts.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("queued focused", cx);
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("queued unfocused", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 2);
    });

    // Focus the first queued item while streaming, then finish the active turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let focus = v.queue.queued_prompts[0].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).queue.queued_prompts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );

        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 1);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "auto-dispatching a focused queued item must restore focus to main composer"
        );
    });

    // Now focus the chat viewport (simulating focus elsewhere, e.g. search/other panel) and finish the turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).focus_handle.is_focused(window));

        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        assert!(
            v.focus_handle.is_focused(window),
            "auto-dispatching an unfocused queued item must not steal focus"
        );
        assert!(!v.input_state.focus_handle(cx).is_focused(window));
    });
}

#[gpui::test]
fn test_permission_card_reduces_preceding_agent_row_gap(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpEvent, PermissionKind, PermissionOptionChoice};
    use crate::model::ChatBlockItem;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.model.items.push(
            ChatBlockItem::tool_group(7001, 1, 1, "working (1 tool)").with_turn_bounds(true, true),
        );
        v.list_state.reset(v.model.items.len() + 1);
        v
    });

    let without_perm_h = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx)
            .row_bounds(0)
            .expect("tool group row bounds without permission")
            .size
            .height
    });

    let (tx, _rx) = async_channel::bounded(1);
    let with_perm_h = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::PermissionPrompt {
                    title: "Question?".to_string(),
                    tool_kind: None,
                    detail: None,
                    options: vec![PermissionOptionChoice {
                        option_id: "o1".to_string(),
                        name: "Yes".to_string(),
                        kind: PermissionKind::AllowOnce,
                    }],
                    reply: tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        view.read(cx)
            .row_bounds(0)
            .expect("tool group row bounds with permission")
            .size
            .height
    });

    assert!(
        with_perm_h <= without_perm_h - px(12.),
        "preceding agent row should drop extra min_h/last-in-turn padding before permission card: without={without_perm_h:?}, with={with_perm_h:?}"
    );

    let restored_h = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.respond_permission(Some("o1".to_string()), cx);
        });
        window.draw(cx).clear(cx);
        view.read(cx)
            .row_bounds(0)
            .expect("tool group row bounds after permission dismissed")
            .size
            .height
    });
    assert_eq!(restored_h, without_perm_h);
}

#[gpui::test]
fn test_agent_attention_events_for_turn_finish_queue_error_and_permission(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::acp_client::{AcpCommand, AcpEvent, PermissionKind, PermissionOptionChoice};
    use crate::chat_view::{AgentAttentionReason, AgentAttentionRequested};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.is_streaming = true;
        v
    });

    assert!(
        !view.read_with(cx, |v, _| v.notifications_enabled),
        "per-chat sound notifications must be disabled by default"
    );

    let events: Rc<RefCell<Vec<(AgentAttentionReason, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &AgentAttentionRequested, _| {
            events_sub.borrow_mut().push((ev.reason, ev.sound_enabled));
        })
        .detach();
    });

    let (perm_tx, _perm_rx) = async_channel::bounded(1);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::PermissionPrompt {
                    title: "Run command?".to_string(),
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
        });
    });
    assert_eq!(
        *events.borrow(),
        vec![(AgentAttentionReason::PermissionRequested, false)]
    );
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.respond_permission(Some("allow".to_string()), cx);
            v.toggle_notifications(cx);
        });
    });

    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(AcpEvent::Error("boom".to_string()), cx);
        });
    });
    assert_eq!(
        *events.borrow(),
        vec![
            (AgentAttentionReason::PermissionRequested, false),
            (AgentAttentionReason::TurnFailed, true),
        ]
    );

    // Queue a prompt while streaming, then finish the current turn: must auto-dispatch without emitting TurnFinished.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.model.is_streaming = true;
            v.input_state.update(cx, |input, cx| {
                input.set_value("queued follow-up", cx);
            });
            v.submit_input(cx);
            assert_eq!(v.queue.queued_prompts.len(), 1);
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));
    assert_eq!(
        events.borrow().len(),
        2,
        "must not emit TurnFinished while queued prompt auto-dispatched"
    );

    // Cancelled turn should not emit TurnFinished.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "cancelled".to_string(),
                },
                cx,
            );
        });
    });
    assert_eq!(events.borrow().len(), 2);

    // Final idle turn completion emits TurnFinished.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
    });
    assert_eq!(
        *events.borrow(),
        vec![
            (AgentAttentionReason::PermissionRequested, false),
            (AgentAttentionReason::TurnFailed, true),
            (AgentAttentionReason::TurnFinished, true),
        ]
    );
}

#[gpui::test]
fn test_agent_session_store_forwards_attention_events(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::AppContext as _;

    use crate::chat_view::{AgentAttentionReason, AgentAttentionRequested};
    use crate::{AgentPanel, AgentSessionStore};

    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (_panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let events: Rc<RefCell<Vec<(AgentAttentionReason, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();

    let chat = window.update(|window, cx| {
        cx.subscribe(&store, move |_, ev: &AgentAttentionRequested, _| {
            events_sub.borrow_mut().push((ev.reason, ev.sound_enabled));
        })
        .detach();
        let id = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        store
            .read(cx)
            .sessions()
            .iter()
            .find(|s| s.id == id)
            .expect("mock session")
            .chat
            .clone()
    });

    cx.update(|cx| {
        chat.update(cx, |v, cx| {
            v.toggle_notifications(cx);
            v.input_state
                .update(cx, |input, cx| input.set_value("hello mock", cx));
            v.submit_input(cx);
        });
    });
    for _ in 0..30 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(250));
        cx.run_until_parked();
        if !chat.read_with(cx, |v, _| v.model.is_streaming) {
            break;
        }
    }

    assert_eq!(
        *events.borrow(),
        vec![(AgentAttentionReason::TurnFinished, true)]
    );
}

#[gpui::test]
fn test_queued_prompt_renders_quote_cards_when_unfocused_and_edits_on_focus(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::chat_view::queue::QueuedPreviewBlock;
    use crate::model::{AuthorRole, BlockKind};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });

    // Start active streaming turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value("turn one", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));

    // Enqueue a prompt containing a quoted list item and a focused inline quote marker.
    let quoted_body = concat!(
        "> - Когда в хвосте инерции скорость падает меньше 1 px на кадр, при округлении до целых пикселей появляются заметные «ступеньки» (1px, 0, 1px, 0, 0, 1px).\n",
        "> (Focused on: \"появляются заметные «ступеньки»\")\n",
        "\n",
        "а вот эта штука у нас есть???"
    );
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value(quoted_body, cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 1);
        let q = &v.queue.queued_prompts[0];
        assert!(q.has_quotes(cx));
        assert!(
            !q.input.focus_handle(cx).is_focused(window),
            "queued prompt starts unfocused"
        );
        assert!(
            q.input.read(cx).segment_layouts.is_empty(),
            "unfocused queued quote must render formatted preview rather than raw PromptInput"
        );
        let cache = q.preview_cache.borrow();
        let cache = cache.as_ref().expect("preview cache populated");
        assert_eq!(cache.blocks.len(), 2);
        match &cache.blocks[0] {
            QueuedPreviewBlock::Quote { plain, highlights } => {
                assert!(!plain.contains('>'));
                assert!(!plain.contains("(Focused on:"));
                assert!(plain.starts_with("- Когда в хвосте инерции"));
                assert!(
                    highlights.len() >= 2,
                    "focused phrase should produce distinct highlight runs"
                );
            }
            other => panic!("expected Quote preview block, got {other:?}"),
        }
        match &cache.blocks[1] {
            QueuedPreviewBlock::Paragraph { plain, .. } => {
                assert_eq!(plain.as_ref(), "а вот эта штука у нас есть???");
            }
            other => panic!("expected Paragraph preview block, got {other:?}"),
        }
    });

    // Focusing the queued item switches to PromptInput for in-place editing; Escape returns to preview.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let focus = v.queue.queued_prompts[0].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let q = &v.queue.queued_prompts[0];
        assert!(q.input.focus_handle(cx).is_focused(window));
        assert!(
            !q.input.read(cx).segment_layouts.is_empty(),
            "focused queued quote must render editable PromptInput"
        );
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        assert!(
            !v.queue.queued_prompts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
    });

    // Finishing the active turn dispatches raw markdown intact into model items.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        let user_blocks: Vec<_> = v
            .model
            .items
            .iter()
            .filter(|b| b.author == AuthorRole::User)
            .collect();
        let last_two = &user_blocks[user_blocks.len() - 2..];
        assert_eq!(last_two[0].kind(), BlockKind::Quote);
        assert_eq!(last_two[1].kind(), BlockKind::Text);
        assert_eq!(last_two[1].raw_text(), "а вот эта штука у нас есть???");
    });

    match cmd_rx.try_recv() {
        Ok(AcpCommand::SendPrompt(blocks)) => match &blocks[0] {
            ContentBlock::Text(t) => assert_eq!(t.text, quoted_body),
            other => panic!("expected text content block, got {other:?}"),
        },
        other => panic!("expected dispatched SendPrompt, got {other:?}"),
    }
}

#[gpui::test]
fn test_elicitation_form_validation_submit_and_queue_gating(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::chat_view::{AgentAttentionReason, AgentAttentionRequested};
    use crate::elicitation::{
        ElicitationChoice, ElicitationDecision, ElicitationField, ElicitationFieldKind,
        ElicitationRequestData, ElicitationValue,
    };

    cx.update(crate::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });

    let attention: Rc<RefCell<Vec<AgentAttentionReason>>> = Rc::new(RefCell::new(Vec::new()));
    let attention_sub = attention.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &AgentAttentionRequested, _| {
            attention_sub.borrow_mut().push(ev.reason);
        })
        .detach();
    });

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "Pick your setup".into(),
        title: Some("Role Config".into()),
        description: Some("Select options below".into()),
        fields: vec![
            ElicitationField {
                key: "scope".into(),
                title: "Scope".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![
                        ElicitationChoice {
                            value: "local".into(),
                            title: "Local".into(),
                            description: Some("Project only".into()),
                        },
                        ElicitationChoice {
                            value: "global".into(),
                            title: "Global".into(),
                            description: None,
                        },
                    ],
                    default: None,
                },
            },
            ElicitationField {
                key: "features".into(),
                title: "Features".into(),
                description: None,
                required: false,
                kind: ElicitationFieldKind::MultiSelect {
                    choices: vec![
                        ElicitationChoice {
                            value: "avatar".into(),
                            title: "Avatar".into(),
                            description: None,
                        },
                        ElicitationChoice {
                            value: "prompt".into(),
                            title: "System Prompt".into(),
                            description: None,
                        },
                    ],
                    min_items: None,
                    max_items: None,
                    default: vec!["prompt".into()],
                },
            },
            ElicitationField {
                key: "enabled".into(),
                title: "Enable immediately".into(),
                description: None,
                required: false,
                kind: ElicitationFieldKind::Boolean { default: false },
            },
            ElicitationField {
                key: "name".into(),
                title: "Role Name".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::Text {
                    format_hint: None,
                    min_length: Some(2),
                    max_length: None,
                    default: None,
                },
            },
        ],
    };

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).has_pending_elicitation());
        assert!(view.read(cx).has_pending_permission());
    });
    assert_eq!(
        *attention.borrow(),
        vec![AgentAttentionReason::PermissionRequested]
    );

    // Submitting a chat prompt while elicitation is open queues it instead of dispatching.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value("queued follow-up", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 1);
    });
    assert!(cmd_rx.try_recv().is_err());

    // Submitting form before filling required fields shows validation error and keeps card open.
    cx.update(|window, cx| {
        view.update(cx, ChatView::submit_elicitation);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.has_pending_elicitation());
        assert!(
            v.queue
                .pending_elicitation
                .as_ref()
                .and_then(|e| e.validation_error.as_ref())
                .is_some()
        );
    });
    assert!(reply_rx.try_recv().is_err());

    // Fill fields and submit.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.select_elicitation_single("scope".into(), "local".into(), cx);
            v.toggle_elicitation_multi("features".into(), "avatar".into(), cx);
            v.set_elicitation_bool("enabled".into(), true, cx);
            if let Some(input) = v
                .queue
                .pending_elicitation
                .as_ref()
                .and_then(|e| e.text_inputs.get("name"))
                .cloned()
            {
                input.update(cx, |ti, cx| ti.set_value("Reviewer", cx));
            }
            v.submit_elicitation(cx);
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
        assert!(view.read(cx).queue.queued_prompts.is_empty());
    });

    match reply_rx.try_recv().expect("elicitation reply") {
        ElicitationDecision::Accept(map) => {
            assert_eq!(
                map.get("scope"),
                Some(&ElicitationValue::String("local".into()))
            );
            assert_eq!(
                map.get("features"),
                Some(&ElicitationValue::StringArray(vec![
                    "avatar".into(),
                    "prompt".into()
                ]))
            );
            assert_eq!(map.get("enabled"), Some(&ElicitationValue::Boolean(true)));
            assert_eq!(
                map.get("name"),
                Some(&ElicitationValue::String("Reviewer".into()))
            );
        }
        other => panic!("expected Accept, got {other:?}"),
    }
    // Queued prompt drained automatically once elicitation resolved.
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));
}

#[gpui::test]
fn test_elicitation_url_auto_completes_and_cancel_clears(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{ElicitationDecision, ElicitationRequestData};

    cx.update(crate::init);
    let (view, cx) = cx.add_window_view(ChatView::new);

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: ElicitationRequestData::Url {
                        elicitation_id: "elic-url-9".into(),
                        message: "Complete OAuth in browser".into(),
                        url: "https://example.com/auth".into(),
                    },
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).has_pending_elicitation());
    });

    // Server sends ElicitationCompleted notification -> auto-accepts and dismisses card.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationCompleted {
                    elicitation_id: "elic-url-9".into(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
    });
    assert!(matches!(
        reply_rx.try_recv(),
        Ok(ElicitationDecision::Accept(_))
    ));

    // Disconnecting while an elicitation is pending cancels it cleanly.
    let (reply_tx2, reply_rx2) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: ElicitationRequestData::Url {
                        elicitation_id: "elic-url-10".into(),
                        message: "Sign in".into(),
                        url: "https://example.com/auth2".into(),
                    },
                    reply: reply_tx2,
                },
                cx,
            );
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
    });
    assert_eq!(reply_rx2.try_recv().ok(), Some(ElicitationDecision::Cancel));
}

#[gpui::test]
fn test_elicitation_wizard_steps_other_option_and_validation_jump(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{
        ElicitationChoice, ElicitationDecision, ElicitationField, ElicitationFieldKind,
        ElicitationRequestData, ElicitationValue,
    };

    cx.update(crate::init);
    let (view, cx) = cx.add_window_view(ChatView::new);

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "The agent has 2 questions.".into(),
        title: None,
        description: None,
        fields: vec![
            ElicitationField {
                key: "q1".into(),
                title: "First question?".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![
                        ElicitationChoice {
                            value: "a".into(),
                            title: "(Recommended) Option A".into(),
                            description: None,
                        },
                        ElicitationChoice {
                            value: "b".into(),
                            title: "Option B".into(),
                            description: None,
                        },
                    ],
                    default: None,
                },
            },
            ElicitationField {
                key: "q1_other".into(),
                title: "Other".into(),
                description: Some("Optional free-form answer to: First question?".into()),
                required: false,
                kind: ElicitationFieldKind::Text {
                    format_hint: None,
                    min_length: None,
                    max_length: None,
                    default: None,
                },
            },
            ElicitationField {
                key: "q2".into(),
                title: "Second question?".into(),
                description: None,
                required: false,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![ElicitationChoice {
                        value: "x".into(),
                        title: "Option X".into(),
                        description: None,
                    }],
                    default: None,
                },
            },
            ElicitationField {
                key: "q2_other".into(),
                title: "Other".into(),
                description: Some("Optional free-form answer to: Second question?".into()),
                required: false,
                kind: ElicitationFieldKind::Text {
                    format_hint: None,
                    min_length: None,
                    max_length: None,
                    default: None,
                },
            },
        ],
    };

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let elicit = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .expect("pending");
        assert!(elicit.paginated);
        assert_eq!(elicit.groups().len(), 2);
        assert_eq!(elicit.current_step, 0);
    });

    // Advance to step 2 without answering required step 1, then hit Submit -> jumps back to step 0!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.next_elicitation_step(cx);
            assert_eq!(
                v.queue.pending_elicitation.as_ref().map(|e| e.current_step),
                Some(1)
            );
            v.submit_elicitation(cx);
        });
        window.draw(cx).clear(cx);
        let elicit = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .expect("still pending");
        assert_eq!(elicit.current_step, 0);
        assert!(elicit.validation_error.is_some());
    });

    // Choose Other on step 0, type custom text, go to step 1, pick Option X, submit.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.activate_elicitation_other("q1".into(), "q1_other", false, Some(window), cx);
            if let Some(input) = v
                .queue
                .pending_elicitation
                .as_ref()
                .and_then(|e| e.text_inputs.get("q1_other"))
                .cloned()
            {
                input.update(cx, |ti, cx| ti.set_value("My custom choice", cx));
            }
            v.next_elicitation_step(cx);
            v.select_elicitation_single("q2".into(), "x".into(), cx);
            v.submit_elicitation(cx);
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
    });

    match reply_rx.try_recv().expect("reply") {
        ElicitationDecision::Accept(map) => {
            assert!(!map.contains_key("q1"));
            assert_eq!(
                map.get("q1_other"),
                Some(&ElicitationValue::String("My custom choice".into()))
            );
            assert_eq!(map.get("q2"), Some(&ElicitationValue::String("x".into())));
            assert!(!map.contains_key("q2_other"));
        }
        other => panic!("expected Accept, got {other:?}"),
    }
}

#[gpui::test]
fn test_elicitation_text_input_blink_does_not_rerender_chat_view(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{ElicitationField, ElicitationFieldKind, ElicitationRequestData};

    cx.update(crate::init);
    let (view, cx) = cx.add_window_view(ChatView::new);

    let (reply_tx, _reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "Enter note".into(),
        title: None,
        description: None,
        fields: vec![ElicitationField {
            key: "note".into(),
            title: "Note".into(),
            description: None,
            required: false,
            kind: ElicitationFieldKind::Text {
                format_hint: None,
                min_length: None,
                max_length: None,
                default: Some("initial".into()),
            },
        }],
    };

    let input = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let inp = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .and_then(|e| e.text_inputs.get("note"))
            .cloned()
            .expect("note input");
        let focus = inp.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        inp
    });

    // Simulate a TextInput caret-blink notify (no text mutation) -> must not notify ChatView.
    let chat_notifies = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let chat_notifies_sub = std::rc::Rc::clone(&chat_notifies);
    let _sub = cx.update(|_, cx| {
        cx.observe(&view, move |_, _| {
            chat_notifies_sub.set(chat_notifies_sub.get() + 1);
        })
    });

    cx.update(|_, cx| {
        input.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    assert_eq!(
        chat_notifies.get(),
        0,
        "caret blink in elicitation TextInput must not trigger ChatView notify"
    );

    // Real text change updates the draft and notifies ChatView once observers flush.
    cx.update(|_, cx| {
        input.update(cx, |ti, cx| ti.set_value("updated", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let val = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .and_then(|e| e.draft.text_values.get("note"))
            .cloned();
        assert_eq!(val.as_deref(), Some("updated"));
    });
    assert!(chat_notifies.get() >= 1);
}

#[gpui::test]
fn test_elicitation_long_question_title_wraps_within_card(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{
        ElicitationChoice, ElicitationField, ElicitationFieldKind, ElicitationRequestData,
    };

    cx.update(crate::init);
    let (view, cx) = cx.add_window_view(ChatView::new);
    cx.simulate_resize(gpui::size(px(640.), px(800.)));

    let (reply_tx, _reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "The agent has a question.".into(),
        title: None,
        description: None,
        fields: vec![ElicitationField {
            key: "q1".into(),
            title: "На ветке main уже было много незакоммиченных правок (всего 36 изменённых файлов, включая storage, inline_image, scroll, удаление docs/plans/* и переименование модулей). Как поступить?".into(),
            description: Some("Длинное описание вопроса, которое тоже должно корректно переноситься внутри карточки и не выходить за её правую границу.".into()),
            required: true,
            kind: ElicitationFieldKind::SingleSelect {
                choices: vec![
                    ElicitationChoice {
                        value: "branch".into(),
                        title: "(Recommended) Закоммитить все текущие изменения в отдельную ветку и запушить её".into(),
                        description: None,
                    },
                    ElicitationChoice {
                        value: "main".into(),
                        title: "Закоммитить все текущие изменения прямо в main и запушить в origin/main".into(),
                        description: None,
                    },
                ],
                default: None,
            },
        }],
    };

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    let card_bounds = cx
        .debug_bounds("elicitation-card")
        .expect("elicitation card bounds");
    let title_bounds = cx
        .debug_bounds("elicit-group-title-0")
        .expect("elicitation group title bounds");
    let desc_bounds = cx
        .debug_bounds("elicit-group-desc-0")
        .expect("elicitation group description bounds");

    assert!(
        title_bounds.right() <= card_bounds.right() && title_bounds.size.height > px(24.),
        "elicitation group title overflowed or failed to wrap: title={title_bounds:?}, card={card_bounds:?}"
    );
    assert!(
        desc_bounds.right() <= card_bounds.right() && desc_bounds.size.height > px(20.),
        "elicitation group description overflowed or failed to wrap: desc={desc_bounds:?}, card={card_bounds:?}"
    );

    // Short required title must stay sized to its text rather than stretching across the card.
    let (reply_tx2, _reply_rx2) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    request: ElicitationRequestData::Form {
                        message: "Question".into(),
                        title: None,
                        description: None,
                        fields: vec![ElicitationField {
                            key: "short".into(),
                            title: "Name?".into(),
                            description: None,
                            required: true,
                            kind: ElicitationFieldKind::Text {
                                format_hint: None,
                                min_length: None,
                                max_length: None,
                                default: None,
                            },
                        }],
                    },
                    reply: reply_tx2,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    let short_card = cx
        .debug_bounds("elicitation-card")
        .expect("short elicitation card bounds");
    let short_title = cx
        .debug_bounds("elicit-group-title-0")
        .expect("short elicitation title bounds");
    assert!(
        short_title.size.width < short_card.size.width * 0.5,
        "short required title should hug its text: title={short_title:?}, card={short_card:?}"
    );
}
