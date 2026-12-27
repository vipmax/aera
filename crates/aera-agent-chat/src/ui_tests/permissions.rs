use gpui::{TestAppContext, TestBackgroundExecutorExt as _, px};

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
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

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
fn test_permission_card_reduces_preceding_agent_row_gap(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpEvent, PermissionKind, PermissionOptionChoice};
    use crate::model::ChatBlockItem;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.model.items.push(
            ChatBlockItem::tool_group(7001, 1, 1, "working (1 tool)").with_turn_bounds(true, true),
        );
        v.list_state.reset(v.model.items.len() + 1);
        v
    });
    let cx = &mut cx;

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
                    session_id: None,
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
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.is_streaming = true;
        v
    });
    let cx = &mut cx;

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
                    session_id: None,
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
    let (_panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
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
fn test_permission_card_keyboard_navigation_shortcuts_and_escape(cx: &mut TestAppContext) {
    use crate::acp_client::{PermissionKind, PermissionOptionChoice};
    use crate::chat_view::PendingPermission;
    use gpui::Focusable as _;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    let compact_opts = || {
        vec![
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
        ]
    };

    // 1. Inline permission card: Tab from empty composer focuses permission card at primary allow option (1),
    //    Left/Right/Tab/Shift-Tab cycle options, Enter confirms selected option and returns focus to composer.
    let (tx1, rx1) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.permission_selected_idx = None;
            v.queue.pending_permission = Some(PendingPermission {
                title: "Run cargo test?".to_string(),
                tool_kind: Some("Run".to_string()),
                detail: Some("cargo test".to_string()),
                options: compact_opts(),
                reply: tx1,
            });
            v.remeasure_composer_row();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // While typing in main composer, digits go into composer (do NOT confirm permission!).
    cx.simulate_input("1");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.pending_permission.is_some());
        assert_eq!(v.input_state.read(cx).value(), "1");
    });
    cx.simulate_keystrokes("backspace");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).input_state.read(cx).value(), "");
    });

    // Tab from empty composer focuses the permission card at primary option ("once", index 1).
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.queue.permission_focus_handle.is_focused(window),
            "Tab from empty composer must focus pending permission card"
        );
        assert_eq!(v.resolved_permission_selected_index(), Some(1));
    });

    // Right -> 2 ("reject"), Right -> wraps to 0 ("always"), Shift+Tab -> wraps back to 2, Left -> 1 ("once").
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).resolved_permission_selected_index(), Some(2));
    });
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).resolved_permission_selected_index(), Some(0));
    });
    cx.simulate_keystrokes("shift-tab");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).resolved_permission_selected_index(), Some(2));
    });
    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).resolved_permission_selected_index(), Some(1));
    });

    // Enter confirms "once" and restores focus to main composer input!
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.pending_permission.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });
    assert_eq!(rx1.try_recv().ok(), Some(Some("once".to_string())));

    // 2. Stacked permission card: Up from composer enters bottom option, Up/Down move between stacked rows,
    //    Space confirms selected option.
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
    let (tx2, rx2) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.permission_selected_idx = None;
            v.queue.pending_permission = Some(PendingPermission {
                title: "How should I commit?".to_string(),
                tool_kind: None,
                detail: None,
                options: long_opts,
                reply: tx2,
            });
            v.remeasure_composer_row();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.permission_focus_handle.is_focused(window));
        assert_eq!(v.resolved_permission_selected_index(), Some(3));
    });
    cx.simulate_keystrokes("up up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).resolved_permission_selected_index(), Some(1));
    });
    cx.simulate_keystrokes("space");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.pending_permission.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });
    assert_eq!(rx2.try_recv().ok(), Some(Some("o2".to_string())));

    // 3. Quick digit key `3` while permission card is focused triggers option 3 ("reject").
    let (tx3, rx3) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.permission_selected_idx = None;
            v.queue.pending_permission = Some(PendingPermission {
                title: "Delete temp file?".to_string(),
                tool_kind: Some("Edit".to_string()),
                detail: None,
                options: compact_opts(),
                reply: tx3,
            });
            let focus = v.queue.permission_focus_handle.clone();
            window.focus(&focus, cx);
            v.remeasure_composer_row();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("3");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.pending_permission.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });
    assert_eq!(rx3.try_recv().ok(), Some(Some("reject".to_string())));

    // 4. Escape on focused permission card dismisses/denies (replies None) and restores focus to composer.
    let (tx4, rx4) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.permission_selected_idx = None;
            v.queue.pending_permission = Some(PendingPermission {
                title: "Push branch?".to_string(),
                tool_kind: Some("Run".to_string()),
                detail: None,
                options: compact_opts(),
                reply: tx4,
            });
            let focus = v.queue.permission_focus_handle.clone();
            window.focus(&focus, cx);
            v.remeasure_composer_row();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.pending_permission.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });
    assert_eq!(rx4.try_recv().ok(), Some(None));

    // 5. Quick digit key `1` while ChatView is focused (and no selection) triggers option 1 ("always").
    let (tx5, rx5) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.queue.permission_selected_idx = None;
            v.queue.pending_permission = Some(PendingPermission {
                title: "Read config?".to_string(),
                tool_kind: Some("Read".to_string()),
                detail: None,
                options: compact_opts(),
                reply: tx5,
            });
            v.selection_state.selection = None;
            window.focus(&v.focus_handle, cx);
            v.remeasure_composer_row();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("1");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.pending_permission.is_none());
    });
    assert_eq!(rx5.try_recv().ok(), Some(Some("always".to_string())));
}
