use gpui::{Focusable as _, ListOffset, Pixels, TestAppContext, px};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::model::BlockKind;
use crate::text_input;

#[gpui::test]
fn test_gpui_chat_renders_scrolls_and_toggles_group(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);

    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        focus.focus(window, cx);
        window.draw(cx).clear(cx);

        let initial_len = view.read(cx).model.items.len();
        assert!(initial_len > 20);
        assert!(view.read(cx).is_at_bottom());

        // Expand `worked (9 shells)` and verify ListState & model grow cleanly, then collapse back
        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind == BlockKind::ToolGroup && b.tool_title == "worked (9 shells)")
            .expect("worked (9 shells) exists");

        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).model.items.len(), initial_len + 9);

        // Collapse back
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).model.items.len(), initial_len);

        // Scroll to middle -> sticky avatar activates for that turn
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: group_ix + 3,
                offset_in_item: px(10.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let sticky = view.read(cx).compute_sticky_avatar();
        assert!(sticky.is_sticking);

        // Step-by-step scroll monotonicity test: while scrolling down, no turn's visible
        // avatar Y coordinate may jump downward (`curr_y > prev_y + 0.5px`).
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let mut prev_pos: Option<(i32, Pixels)> = None;
        for _ in 0..220 {
            let state = view.read(cx).compute_sticky_avatar();
            if let Some(tid) = state.active_turn_id {
                let vp = view.read(cx).list_state.viewport_bounds();
                let y = if state.is_sticking {
                    state.sticky_y
                } else if let Some(first_ix) = view.read(cx).model.turn_first_index(tid) {
                    if let Some(b) = view.read(cx).list_state.bounds_for_item(first_ix) {
                        (b.origin.y - vp.origin.y) + if first_ix == 0 { px(14.) } else { px(0.) }
                    } else {
                        state.sticky_y
                    }
                } else {
                    state.sticky_y
                };

                if let Some((prev_tid, prev_y)) = prev_pos
                    && prev_tid == tid
                {
                    assert!(
                        y <= prev_y + px(0.5),
                        "avatar for turn {tid} jumped downward from {prev_y:?} to {y:?}"
                    );
                }
                prev_pos = Some((tid, y));
            }
            view.update(cx, |v, cx| {
                v.list_state.scroll_by(px(3.));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        }

        // Expand, scroll to bottom -> collapse near bottom -> no blank tail / invalid offset
        view.update(cx, |v, cx| {
            v.toggle_expanded(group_ix, cx);
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).is_at_bottom());

        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        let max_after_collapse = view.read(cx).list_state.max_offset_for_scrollbar().y;
        let offset_after_collapse = view.read(cx).current_scroll_y();
        assert!(
            offset_after_collapse <= max_after_collapse + px(1.),
            "scroll offset {offset_after_collapse:?} exceeded max {max_after_collapse:?}"
        );
        assert!(view.read(cx).is_at_bottom());
    });

    // Simulate real text input + Enter into PromptInput
    cx.simulate_input("Hello GPUI");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).input_state.read(cx).value(), "Hello GPUI");
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).model.is_streaming);
        assert_eq!(view.read(cx).input_state.read(cx).value(), "");
    });
}

#[gpui::test]
fn test_cross_block_mouse_selection_and_copy(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    let (first_pt, second_pt) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let vp = view.read(cx).list_state.viewport_bounds();
        let blocks = view.read(cx).rendered_texts.borrow();
        let mut sorted: Vec<_> = blocks
            .iter()
            .filter(|b| {
                let y = b.bounds.center().y;
                y > vp.top() + px(2.) && y < vp.bottom() - px(2.) && b.bounds.size.width > px(44.)
            })
            .collect();
        sorted.sort_by_key(|b| b.idx);
        assert!(sorted.len() >= 2, "expected >=2 visible text blocks");
        let a = sorted[0].bounds;
        let b = sorted[sorted.len() - 1].bounds;
        (
            gpui::point(a.left() + px(4.), a.center().y),
            gpui::point(b.left() + px(40.), b.center().y),
        )
    });

    cx.simulate_mouse_down(
        first_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        second_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        second_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sel = view.read(cx).selection.expect("selection should be active");
        assert_ne!(sel.anchor.item_id, sel.focus.item_id);
    });

    cx.simulate_keystrokes("cmd-c");
    cx.update(|_, cx| {
        let clip = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .expect("clipboard should contain copied selection");
        assert!(
            clip.contains('\n'),
            "expected multi-block clipboard text, got: {clip:?}"
        );
    });

    // A simple click + release followed by moving the mouse (without holding button)
    // must clear the old selection and NOT drag-select on subsequent hover movement.
    cx.simulate_mouse_down(
        first_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        first_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(second_pt, None, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).is_selecting);
        assert!(
            view.read(cx).selection.is_none(),
            "moving mouse without holding button must not select text"
        );
    });
}

#[gpui::test]
fn test_double_click_and_drag_selects_by_words(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    let (p1, p2) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let blocks = view.read(cx).rendered_texts.borrow();
        let blk = blocks
            .iter()
            .filter(|b| b.plain.split_whitespace().count() >= 3)
            .max_by_key(|b| b.plain.len())
            .expect("expected a multi-word text block");
        let y = blk.bounds.top() + px(8.);
        (
            gpui::point(blk.bounds.left() + px(6.), y),
            gpui::point(blk.bounds.left() + px(140.), y),
        )
    });

    cx.simulate_event(gpui::MouseDownEvent {
        position: p1,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_move(p2, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(p2, gpui::MouseButton::Left, gpui::Modifiers::default());

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sel = view.read(cx).selection.expect("word selection active");
        let text = sel.extract_text(&view.read(cx).model.items);
        assert!(
            text.contains(' '),
            "double-click + drag should expand across multiple whole words, got: {text:?}"
        );
    });
}

#[gpui::test]
fn test_autoscroll_while_selecting_past_viewport_edges(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    let (start_pt, above_vp, below_vp, scroll_before_up) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let blocks = view.read(cx).rendered_texts.borrow();
        let mut sorted: Vec<_> = blocks.iter().collect();
        sorted.sort_by_key(|b| b.idx);
        let mid = sorted[sorted.len() / 2];
        let vp = view.read(cx).list_state.viewport_bounds();
        let scroll_y = view.read(cx).current_scroll_y();
        (
            gpui::point(mid.bounds.left() + px(10.), mid.bounds.center().y),
            gpui::point(mid.bounds.left() + px(10.), vp.top() - px(40.)),
            gpui::point(mid.bounds.left() + px(10.), vp.bottom() + px(40.)),
            scroll_y,
        )
    });

    cx.simulate_mouse_down(
        start_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        above_vp,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scroll_after_up = view.read(cx).current_scroll_y();
        assert!(
            scroll_after_up < scroll_before_up,
            "dragging above viewport should scroll up: before={scroll_before_up:?}, after={scroll_after_up:?}"
        );
    });

    let scroll_before_down = cx.update(|_, cx| view.read(cx).current_scroll_y());
    cx.simulate_mouse_move(
        below_vp,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scroll_after_down = view.read(cx).current_scroll_y();
        assert!(
            scroll_after_down > scroll_before_down,
            "dragging below viewport should scroll down: before={scroll_before_down:?}, after={scroll_after_down:?}"
        );
    });
    cx.simulate_mouse_up(
        below_vp,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
}

#[gpui::test]
fn test_sticky_avatar_survives_toggle_expanded_at_bottom(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    let thought_ix = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            let (_seq, ops) = v.model.begin_user_and_agent_turn("check sticky");
            v.apply_ops(ops);
            let ops2 = v.model.apply_acp_notification(
                agent_client_protocol::v1::schema::SessionNotification::new(
                    sid,
                    agent_client_protocol::v1::schema::SessionUpdate::AgentThoughtChunk(
                        agent_client_protocol::v1::schema::ContentChunk::new(
                            agent_client_protocol::v1::schema::ContentBlock::Text(
                                agent_client_protocol::v1::schema::TextContent::new(
                                    "Analyzing sticky avatar after toggle...",
                                ),
                            ),
                        )
                        .message_id("th-test"),
                    ),
                ),
            );
            v.apply_ops(ops2);
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);

        view.read(cx)
            .model
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Thought)
            .expect("expected a Thought block near the bottom")
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(thought_ix, cx));
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).last_render_sticky.is_sticking,
            "sticky avatar must not disappear on frame 1 right after toggle_expanded"
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sticky = view.read(cx).compute_sticky_avatar();
        assert!(
            sticky.is_sticking,
            "sticky avatar must remain active after toggling Thought near bottom"
        );
        assert_eq!(view.read(cx).last_render_sticky, sticky);
    });

    let wheel_pt = cx.update(|_, cx| view.read(cx).list_state.viewport_bounds().center());
    cx.simulate_event(gpui::ScrollEvent {
        position: wheel_pt,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(240.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            !view.read(cx).is_at_bottom(),
            "scrolling up via mouse wheel must leave the bottom"
        );
        assert!(
            view.read(cx).compute_sticky_avatar().is_sticking,
            "sticky avatar must remain active while scrolled up"
        );
    });
}

#[gpui::test]
fn test_1000_tool_calls_scroll_and_collapse(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| v.append_stress_tools(1000, cx));
        window.draw(cx).clear(cx);

        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::ToolGroup)
            .expect("1000-tool group present");
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);

        let count = view.read(cx).model.items.len();
        assert!(count > 1000);

        // Scroll into the middle of the 1000 tool calls -> sticky avatar stays active
        let mid_ix = count - 500;
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: mid_ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).compute_sticky_avatar().is_sticking);

        // Collapse the 1000-tool group cleanly
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).model.items.len(), count - 1000);
    });
}

#[gpui::test]
fn test_double_escape_stops_streaming_agent(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);
    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);

        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("hello", cx);
            });
            v.submit_input(cx);
        });
        assert!(view.read(cx).model.is_streaming);
    });

    cx.simulate_keystrokes("escape");
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(!v.model.is_streaming, "escape must stop the agent");
        assert!(v.toast.is_none());
    });
}

#[gpui::test]
fn test_expand_and_collapse_short_chat_tool_group_has_no_scroll_jump_or_top_void(
    cx: &mut TestAppContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut model = crate::model::ChatSessionModel::default();
        let sid = model.session_id.clone();
        model.begin_user_and_agent_turn("check short chat");
        for i in 0..10 {
            let tid = format!("short-t-{i}");
            model.apply_acp_notification(
                agent_client_protocol::v1::schema::SessionNotification::new(
                    sid.clone(),
                    agent_client_protocol::v1::schema::SessionUpdate::ToolCall(
                        agent_client_protocol::v1::schema::ToolCall::new(tid, format!("cmd {i}"))
                            .kind(agent_client_protocol::v1::schema::ToolKind::Execute)
                            .status(agent_client_protocol::v1::schema::ToolCallStatus::Completed),
                    ),
                ),
            );
        }
        model.finish_acp_turn("end_turn");
        let mut view = ChatView::new(window, cx);
        view.model = model;
        let total = view.model.items.len() + 1;
        view.list_state =
            gpui::ListState::new(total, gpui::ListAlignment::Top, px(400.)).measure_all();
        view.is_top_aligned = true;
        view
    });

    let group_ix = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).current_scroll_y(), px(0.));
        view.read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind == BlockKind::ToolGroup)
            .expect("tool group present")
    });

    // Expanding a collapsed group in a short chat must not yank scroll to bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx).current_scroll_y(),
            px(0.),
            "expanding tool group from top must not yank scroll downward"
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx).current_scroll_y(),
            px(0.),
            "scroll must remain at top after deferred draw"
        );
    });

    // Collapsing it back must keep row 0 flush at viewport top with zero blank void.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        let vp = view.read(cx).list_state.viewport_bounds();
        let row0 = view
            .read(cx)
            .row_bounds(0)
            .expect("row 0 must be rendered immediately at top");
        assert!(
            (row0.origin.y - vp.origin.y).abs() <= px(1.),
            "row 0 jumped downward leaving top void: row0={:?}, vp={:?}",
            row0.origin.y,
            vp.origin.y
        );
        assert_eq!(view.read(cx).current_scroll_y(), px(0.));
    });
}

#[gpui::test]
fn test_multiline_run_command_renders_as_single_line_row(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut model = crate::model::ChatSessionModel::default();
        let sid = model.session_id.clone();
        model.begin_user_and_agent_turn("run multiline python");
        model.apply_acp_notification(
            agent_client_protocol::v1::schema::SessionNotification::new(
                sid.clone(),
                agent_client_protocol::v1::schema::SessionUpdate::ToolCall(
                    agent_client_protocol::v1::schema::ToolCall::new("sl-1", "ls -la")
                        .kind(agent_client_protocol::v1::schema::ToolKind::Execute)
                        .status(agent_client_protocol::v1::schema::ToolCallStatus::Completed),
                ),
            ),
        );
        model.apply_acp_notification(
            agent_client_protocol::v1::schema::SessionNotification::new(
                sid.clone(),
                agent_client_protocol::v1::schema::SessionUpdate::ToolCall(
                    agent_client_protocol::v1::schema::ToolCall::new(
                        "ml-1",
                        "python3 - <<'PY'\nfrom pathlib import Path\n\nroot = Path(\"/tmp/a\")\nprint(root)\nPY",
                    )
                    .kind(agent_client_protocol::v1::schema::ToolKind::Execute)
                    .status(agent_client_protocol::v1::schema::ToolCallStatus::Completed),
                ),
            ),
        );
        model.apply_acp_notification(
            agent_client_protocol::v1::schema::SessionNotification::new(
                sid,
                agent_client_protocol::v1::schema::SessionUpdate::ToolCall(
                    agent_client_protocol::v1::schema::ToolCall::new("sl-2", "pwd")
                        .kind(agent_client_protocol::v1::schema::ToolKind::Execute)
                        .status(agent_client_protocol::v1::schema::ToolCallStatus::Completed),
                ),
            ),
        );
        model.finish_acp_turn("end_turn");
        let mut view = ChatView::new(window, cx);
        view.model = model;
        let total = view.model.items.len() + 1;
        view.list_state =
            gpui::ListState::new(total, gpui::ListAlignment::Top, px(400.)).measure_all();
        view.is_top_aligned = true;
        view
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind == BlockKind::ToolGroup)
            .expect("tool group present");
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);

        let sl_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind == BlockKind::ToolCall && b.tool_id == "sl-1")
            .expect("single-line tool call present");
        let ml_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind == BlockKind::ToolCall && b.tool_id == "ml-1")
            .expect("multiline tool call present");
        let sl_h = view
            .read(cx)
            .row_bounds(sl_ix)
            .expect("sl bounds")
            .size
            .height;
        let ml_h = view
            .read(cx)
            .row_bounds(ml_ix)
            .expect("ml bounds")
            .size
            .height;
        assert_eq!(
            ml_h, sl_h,
            "multiline tool command header height {ml_h:?} should match single-line {sl_h:?}"
        );
    });
}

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
            v.pending_permission = Some(PendingPermission {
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
            v.respond_permission(Some("once".to_string()), cx)
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).pending_permission.is_none());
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
            v.pending_permission = Some(PendingPermission {
                title: "Commit changes on main?".to_string(),
                tool_kind: None,
                detail: None,
                options: long_opts,
                reply: tx2,
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| v.cancel_turn(cx));
        window.draw(cx).clear(cx);
        assert!(view.read(cx).pending_permission.is_none());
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
        assert_eq!(v.queued_prompts.len(), 2);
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
    let second_id = cx.update(|_, cx| view.read(cx).queued_prompts[1].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.move_queued_prompt_up(second_id, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queued_prompts[0].id, second_id);
        let (first_summary, _) =
            crate::chat_view::summarize_queued_parts(&v.queued_prompts[0].parts);
        let (second_summary, imgs) =
            crate::chat_view::summarize_queued_parts(&v.queued_prompts[1].parts);
        assert_eq!(first_summary.as_ref(), "queued two");
        assert_eq!(second_summary.as_ref(), "queued one");
        assert_eq!(imgs.len(), 1);
    });

    // Edit queued item containing text + image in main input while stashing existing draft.
    let img_item_id = cx.update(|_, cx| view.read(cx).queued_prompts[1].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("draft tail", cx);
            });
            v.edit_queued_prompt(img_item_id, window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queued_prompts.len(), 1);
        assert!(v.stashed_input_draft.is_some());
        let parts = v.input_state.read(cx).parts();
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], text_input::PromptPart::Text(t) if t == "queued one"));
        assert!(matches!(&parts[1], text_input::PromptPart::Image(_)));
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });

    // Finishing the edit and submitting re-queues the edited message and restores the stashed draft.
    cx.simulate_keystrokes("space e d i t e d enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.stashed_input_draft.is_none());
        assert_eq!(v.queued_prompts.len(), 2);
        let (summary, imgs) = crate::chat_view::summarize_queued_parts(&v.queued_prompts[1].parts);
        assert_eq!(summary.as_ref(), "queued one edited");
        assert_eq!(imgs.len(), 1);
        assert_eq!(v.input_state.read(cx).value(), "draft tail");

        // Editing another item and clicking Restore brings the draft back cleanly.
        v.input_state.clone().update(cx, |_, _| {});
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.edit_queued_prompt(second_id, window, cx));
        window.draw(cx).clear(cx);
        assert!(view.read(cx).stashed_input_draft.is_some());

        view.update(cx, |v, cx| v.restore_stashed_draft(window, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.stashed_input_draft.is_none());
        assert_eq!(v.input_state.read(cx).value(), "draft tail");
        let input_state = v.input_state.clone();
        input_state.update(cx, |input, cx| input.set_value("", cx));
        window.draw(cx).clear(cx);
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.clear_queued_prompts(cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queued_prompts.is_empty());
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
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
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
        assert_eq!(view.read(cx).queued_prompts.len(), 2);
    });

    // Cancel turn -> queue must stay paused (not dropped and not auto-sent).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.cancel_turn(cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert_eq!(v.queued_prompts.len(), 2);
    });
    assert!(matches!(cmd_rx.try_recv().ok(), Some(AcpCommand::Cancel)));
    assert!(
        cmd_rx.try_recv().is_err(),
        "paused queue must not auto-dispatch on cancel"
    );

    // Manually resume next queued item ("Send next").
    let first_queued_id = cx.update(|_, cx| view.read(cx).queued_prompts[0].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.send_queued_prompt_now(first_queued_id, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        assert_eq!(v.queued_prompts.len(), 1);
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
        assert!(v.queued_prompts.is_empty());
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
fn test_inline_quote_expands_paragraph_pushes_text_down_and_submits(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::quote::extract_focused_quote;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) =
        cx.add_window_view(|window, cx| {
            let mut v = ChatView::new(window, cx);
            v.acp_cmd_tx = Some(cmd_tx);
            v.is_acp_session = true;
            // Inject a multiline text block followed by a trailing block so we can verify
            // both intra-block text splitting and downstream row pushing.
            let mut ops = v.model.begin_user_and_agent_turn(
            "Line one has target phrase here.\nLine two stays below.\nLine three at bottom.",
        ).1;
            let _ = v.model.finish_acp_turn("end_turn");
            let ops2 = v
                .model
                .begin_user_and_agent_turn("Trailing message below.")
                .1;
            let _ = v.model.finish_acp_turn("end_turn");
            ops.extend(ops2);
            v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
            v
        });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Locate the multiline block and the trailing block right after it.
    let (target_ix, target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text.contains("Line one has target phrase here."))
            .expect("multiline block exists");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        let e = s + "target phrase".len();
        (ix, id, s, e)
    });

    // Scroll so target_ix and target_ix + 1 are clearly visible inside the viewport.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.selection.is_some());
    });

    let (before_row_h, before_seg_count) = cx.update(|_, cx| {
        let v = view.read(cx);
        let row_h = v
            .row_bounds(target_ix)
            .expect("target row bounds")
            .size
            .height;
        let seg_count = v
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .count();
        (row_h, seg_count)
    });
    assert_eq!(before_seg_count, 1);

    // Open the inline quote composer from the selection.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.open_inline_quote_from_selection(window, cx));
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.selection.is_none());
        assert_eq!(v.inline_quote_drafts.len(), 1);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.selected_text, "target phrase");
        assert_eq!(draft.context_text, "Line one has target phrase here.");
        assert!(
            draft.input.focus_handle(cx).is_focused(window),
            "inline quote input should be focused immediately"
        );

        let after_row = v.row_bounds(target_ix).expect("expanded target row bounds");
        assert!(
            after_row.size.height > before_row_h + px(40.),
            "row height must expand for inline composer (before={before_row_h:?}, after={:?})",
            after_row.size.height
        );

        let next_row = v.row_bounds(target_ix + 1).expect("trailing row bounds");
        assert!(
            next_row.origin.y >= after_row.bottom() - px(1.),
            "subsequent row must be pushed below expanded row"
        );

        let segs: Vec<_> = v
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .cloned()
            .collect();
        assert_eq!(
            segs.len(),
            2,
            "multiline block must split into top and bottom segments"
        );
        assert_eq!(segs[0].base_offset, 0);
        assert!(segs[0].plain.contains("Line one"));
        assert!(segs[1].base_offset > 0);
        assert!(segs[1].plain.contains("Line two"));
        assert!(
            segs[1].bounds.top() > segs[0].bounds.bottom() + px(35.),
            "bottom segment must be pushed downward past inline composer"
        );
    });

    // Type a comment and press Enter to submit.
    cx.simulate_keystrokes("e x p l a i n space t h i s enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        let restored_row_h = v
            .row_bounds(target_ix)
            .map(|b| b.size.height)
            .unwrap_or(before_row_h);
        assert!(
            (restored_row_h - before_row_h).abs() <= px(2.),
            "row height should shrink back after submit (before={before_row_h:?}, restored={restored_row_h:?})"
        );
        assert!(
            v.model.items.iter().any(|b| {
                b.kind == BlockKind::Quote && extract_focused_quote(&b.raw_text).is_some()
            }),
            "submitted prompt should render as a focused Quote block"
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Line one has target phrase here.\n> (Focused on: \"target phrase\")\n\nexplain this"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_escape_and_queue_during_streaming(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(ChatView::new);

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Start streaming an agent turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("first prompt", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).model.is_streaming);
    });

    let (target_ix, target_id, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let (ix, item) = v
            .model
            .items
            .iter()
            .enumerate()
            .find(|(_, b)| {
                b.kind == BlockKind::Text && plain_text_for_item(b).is_some_and(|p| p.len() > 8)
            })
            .expect("text block");
        (ix, item.id, 6usize)
    });

    // Select and open an inline quote while streaming, then press Escape inside it.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).inline_quote_drafts.len(), 1);
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.inline_quote_drafts.is_empty(),
            "Escape inside inline quote must dismiss the quote draft"
        );
        assert!(
            v.model.is_streaming,
            "Escape inside inline quote must NOT cancel active streaming turn"
        );
    });

    // Re-open inline quote while streaming, type comment + Enter -> should enqueue cleanly.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("q u e u e d space n o t e enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert_eq!(v.queued_prompts.len(), 1);
        match &v.queued_prompts[0].parts[0] {
            text_input::PromptPart::Text(t) => {
                assert!(t.contains("> (Focused on:"));
                assert!(t.ends_with("queued note"));
            }
            other => panic!("expected text prompt part, got {other:?}"),
        }
    });
}

#[gpui::test]
fn test_multiple_inline_quotes_order_and_code_block_push_down(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        let _ = v.model.begin_user_and_agent_turn(
            "Alpha line one.\nBeta line two.\nGamma line three.",
        );
        let _ = v.model.finish_acp_turn("end_turn");
        {
            use agent_client_protocol::v1::schema::{
                ContentChunk, SessionNotification, SessionUpdate, TextContent,
            };
            let _ = v.model.begin_user_and_agent_turn("show code");
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                v.model.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("```rust\nlet alpha = 1;\nlet beta = 2;\n```"),
                ))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (text_ix, text_id, alpha_range, beta_range, code_ix, code_id, code_range) =
        cx.update(|_, cx| {
            let v = view.read(cx);
            let t_ix = v
                .model
                .items
                .iter()
                .position(|b| b.raw_text.contains("Alpha line one."))
                .expect("text block");
            let t_id = v.model.items[t_ix].id;
            let t_plain = plain_text_for_item(&v.model.items[t_ix]).expect("plain");
            let a_s = t_plain.find("Alpha").expect("Alpha");
            let b_s = t_plain.find("Beta").expect("Beta");

            let c_ix = v
                .model
                .items
                .iter()
                .rposition(|b| b.kind == BlockKind::Code)
                .expect("code block");
            let c_id = v.model.items[c_ix].id;
            let c_plain = plain_text_for_item(&v.model.items[c_ix]).expect("code plain");
            let c_s = c_plain.find("let beta = 2;").expect("let beta");

            (
                t_ix,
                t_id,
                a_s..a_s + "Alpha".len(),
                b_s..b_s + "Beta".len(),
                c_ix,
                c_id,
                c_s..c_s + "let beta = 2;".len(),
            )
        });

    let before_code_h = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(code_ix)
            .expect("code row bounds")
            .size
            .height
    });

    // Open Beta first, then Alpha (reverse order) -> plan & submit must order Alpha before Beta.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(text_ix);
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: text_id,
                    offset: beta_range.start,
                },
                focus: TextAnchor {
                    item_id: text_id,
                    offset: beta_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("s e c o n d");

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: text_id,
                    offset: alpha_range.start,
                },
                focus: TextAnchor {
                    item_id: text_id,
                    offset: alpha_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("f i r s t");

    // Also open an inline quote on the Code block.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(code_ix);
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: code_id,
                    offset: code_range.start,
                },
                focus: TextAnchor {
                    item_id: code_id,
                    offset: code_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let segs: Vec<_> = v
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == text_id)
            .cloned()
            .collect();
        assert_eq!(segs.len(), 3, "two quotes should split text into 3 segments");
        assert!(segs[0].plain.contains("Alpha"));
        assert!(segs[1].plain.contains("Beta"));
        assert!(segs[2].plain.contains("Gamma"));
        assert!(segs[1].bounds.top() > segs[0].bounds.bottom() + px(35.));
        assert!(segs[2].bounds.top() > segs[1].bounds.bottom() + px(35.));

        let after_code_h = v
            .row_bounds(code_ix)
            .expect("expanded code row bounds")
            .size
            .height;
        assert!(after_code_h > before_code_h + px(40.));
    });

    cx.simulate_keystrokes("c o d e space n o t e enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "focus should return to main composer after submitting inline quotes"
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            let pos_alpha = t.text.find("Focused on: \"Alpha\"").expect("Alpha quote");
            let pos_beta = t.text.find("Focused on: \"Beta\"").expect("Beta quote");
            let pos_code = t.text.find("let beta = 2;").expect("Code quote");
            assert!(pos_alpha < pos_beta && pos_beta < pos_code);
            assert!(t.text.contains("first"));
            assert!(t.text.contains("second"));
            assert!(t.text.contains("code note"));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_mirrors_in_bottom_composer_bidirectionally(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        {
            use agent_client_protocol::v1::schema::{
                ContentChunk, SessionNotification, SessionUpdate, TextContent,
            };
            let _ = v.model.begin_user_and_agent_turn("explain");
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                v.model.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Mirror quote phrase inside agent response."),
                ))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (target_ix, target_id, sel_range, composer_ix, base_composer_h) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text.contains("Mirror quote phrase"))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain");
        let s = plain.find("quote phrase").expect("quote phrase");
        let c_ix = v.model.items.len();
        let c_h = v
            .row_bounds(c_ix)
            .expect("base composer bounds")
            .size
            .height;
        (ix, id, s..s + "quote phrase".len(), c_ix, c_h)
    });

    // Open inline quote -> bottom composer row must expand with mirrored badge + input.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_range.start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.inline_quote_drafts.len(), 1);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.source_label.as_ref(), "Agent response");
        let after_composer_h = v
            .row_bounds(composer_ix)
            .expect("mirrored composer bounds")
            .size
            .height;
        assert!(
            after_composer_h > base_composer_h + px(24.),
            "bottom composer must grow for mirrored quote badge + input (base={base_composer_h:?}, after={after_composer_h:?})"
        );
    });

    // Type in the inline card input -> mirrored composer_input must match.
    cx.simulate_keystrokes("h e l l o");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "hello");
        assert_eq!(draft.composer_input.read(cx).value(), "hello");

        // Now focus the mirrored composer_input at the bottom and edit from there.
        let focus = draft.composer_input.focus_handle(cx);
        window.focus(&focus, cx);
    });

    cx.simulate_keystrokes("space w o r l d enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        let restored_composer_h = v
            .row_bounds(v.model.items.len())
            .expect("restored composer bounds")
            .size
            .height;
        assert!(
            (restored_composer_h - base_composer_h).abs() <= px(2.),
            "bottom composer should shrink back after submit (base={base_composer_h:?}, restored={restored_composer_h:?})"
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Mirror quote phrase inside agent response.\n> (Focused on: \"quote phrase\")\n\nhello world"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}


#[gpui::test]
fn test_inline_quote_newline_anchors_top_when_bottom_pinned(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        for i in 0..8 {
            let _ = v
                .model
                .begin_user_and_agent_turn(&format!("Filler prompt {i}"));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        {
            use agent_client_protocol::v1::schema::{
                ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
            };
            let _ = v.model.begin_user_and_agent_turn(
                "Target first line.\nTarget second line.\nTarget third line.\nTarget fourth line.",
            );
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                v.model.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Trailing agent paragraph below."),
                ))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v.scroll_to_end();
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.is_top_aligned, "chat must overflow viewport");
        assert!(v.is_at_bottom(), "chat must start pinned at bottom");
        assert!(
            v.list_state.logical_scroll_top().item_ix > v.model.items.len(),
            "list_state must start bottom-pinned (scroll_anchor == None)"
        );
    });

    let (target_id, sel_start, sel_end, initial_top_y, initial_row_top_y) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text.contains("Target first line."))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain");
        let s = plain.find("first line").expect("first line");
        let e = s + "first line".len();
        let top_y = v
            .rendered_texts
            .borrow()
            .iter()
            .find(|b| b.item_id == id)
            .expect("rendered text")
            .bounds
            .top();
        let row_top_y = v.row_bounds(ix).expect("row bounds").top();
        (id, s, e, top_y, row_top_y)
    });

    // Opening inline quote while bottom-pinned must anchor the top and push trailing lines down.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    let tail_y_after_open = cx.update(|_, cx| {
        let v = view.read(cx);
        let segs: Vec<_> = v
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .cloned()
            .collect();
        assert_eq!(segs.len(), 2);
        assert!(
            (segs[0].bounds.top() - initial_top_y).abs() <= px(1.5),
            "top line must stay anchored when opening inline quote (before={initial_top_y:?}, after={:?})",
            segs[0].bounds.top()
        );
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.id == target_id)
            .expect("target ix");
        let after_row_top_y = v.row_bounds(ix).expect("row bounds").top();
        assert!(
            (after_row_top_y - initial_row_top_y).abs() <= px(1.5),
            "target row top must stay anchored (before={initial_row_top_y:?}, after={after_row_top_y:?})"
        );
        segs[1].bounds.top()
    });

    // Adding multiple newlines in the inline quote must NOT scroll upward; top stays pinned, tail shifts down.
    cx.simulate_keystrokes("shift-enter a shift-enter b shift-enter c");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "\na\nb\nc");

        let segs: Vec<_> = v
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .cloned()
            .collect();
        assert_eq!(segs.len(), 2);
        assert!(
            (segs[0].bounds.top() - initial_top_y).abs() <= px(1.5),
            "adding newlines in inline quote must anchor top line instead of scrolling up (initial={initial_top_y:?}, now={:?})",
            segs[0].bounds.top()
        );
        assert!(
            segs[1].bounds.top() > tail_y_after_open + px(30.),
            "trailing lines below inline quote must shift downward (after_open={tail_y_after_open:?}, now={:?})",
            segs[1].bounds.top()
        );

        let vp = v.list_state.viewport_bounds();
        let card = v
            .inline_quote_bounds(draft.id)
            .expect("inline quote card bounds");
        assert!(
            card.bottom() <= vp.bottom() + px(1.5),
            "inline quote card must remain within viewport bottom (card={:?}, vp={:?})",
            card.bottom(),
            vp.bottom()
        );

        // Scroll down to the bottom composer (like a user clicking it), focus composer_input, and draw.
        let focus = draft.composer_input.focus_handle(cx);
        view.update(cx, |v, _| {
            v.scroll_to_end();
        });
        window.draw(cx).clear(cx);
        window.focus(&focus, cx);
    });

    cx.simulate_keystrokes("shift-enter d shift-enter e");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let d = &v.inline_quote_drafts[0];
        assert_eq!(d.composer_input.read(cx).value(), "\na\nb\nc\nd\ne");
        let composer = v
            .row_bounds(v.model.items.len())
            .expect("composer row bounds");
        assert!(
            composer.bottom() <= vp.bottom() + px(1.5),
            "editing mirrored composer_input must keep composer row visible (composer={:?}, vp={:?})",
            composer.bottom(),
            vp.bottom()
        );
    });
}


#[gpui::test]
fn test_type_to_quote_from_chat_selection_preserves_copy_search_and_navigation(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::ContentBlock;
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        let _ = v
            .model
            .begin_user_and_agent_turn("Alpha line with target phrase inside.\nSecond line below.");
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (target_ix, target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text.contains("target phrase"))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        let e = s + "target phrase".len();
        (ix, id, s, e)
    });

    // Focus chat-viewport with an active selection.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("floating-quote-pill").is_none(),
        "floating Quote icon/pill must not be rendered for selection"
    );

    // Navigation keys and leading space must NOT start inline quoting.
    cx.simulate_keystrokes("up down left right space");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert!(v.selection.is_some());
    });

    // Cmd+C must still copy the selected chat text without opening a quote.
    cx.simulate_keystrokes("cmd-c");
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert!(v.selection.is_some());
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("clipboard text from Cmd+C");
        assert_eq!(copied, "target phrase");
    });

    // Cmd+F must open search and accept typing into search.input without starting a quote.
    cx.simulate_keystrokes("cmd-f q u e r y");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.search.open);
        assert!(v.inline_quote_drafts.is_empty());
        assert_eq!(v.search.input.read(cx).value(), "query");
        assert!(v.search.input.focus_handle(cx).is_focused(window));
    });

    // Escape closes search and returns focus to chat-viewport.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.search.open);
        assert!(v.focus_handle.is_focused(window));
        assert!(v.selection.is_some());
        assert!(v.inline_quote_drafts.is_empty());
    });

    // Typing regular text while chat text is selected must immediately start inline quoting
    // and capture the very first keystroke plus subsequent keystrokes without dropping/duplicating.
    cx.simulate_keystrokes("shift-n");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection.is_none());
        assert_eq!(v.inline_quote_drafts.len(), 1);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.selected_text, "target phrase");
        assert!(draft.input.focus_handle(cx).is_focused(window));
        assert_eq!(draft.input.read(cx).value(), "N");
        assert_eq!(draft.composer_input.read(cx).value(), "N");
    });

    cx.simulate_keystrokes("o t e space 1 enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Alpha line with target phrase inside.\n> (Focused on: \"target phrase\")\n\nNote 1"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }

    // If selection exists but focus is inside the bottom input_state (or Escape clears selection),
    // typing goes to input_state / does not trigger quoting.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            let focus = v.input_state.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("a b c");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert_eq!(v.input_state.read(cx).value(), "abc");
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection.is_none());
        assert!(v.inline_quote_drafts.is_empty());
    });
}

#[gpui::test]
fn test_short_streaming_chat_inline_quote_overflow_does_not_yank_scroll(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut model = crate::model::ChatSessionModel::default();
        let sid = model.session_id.clone();
        model.begin_user_and_agent_turn("Top target phrase in short streaming chat.");
        // Fill enough short blocks so the chat still fits inside the viewport (`is_top_aligned`)
        // but overflows once an inline quote card expands near the top.
        let filler = (0..24)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(filler),
            ))),
        ));
        assert!(model.is_streaming);

        let mut view = ChatView::new(window, cx);
        view.model = model;
        let total = view.model.items.len() + 1;
        view.list_state =
            gpui::ListState::new(total, gpui::ListAlignment::Top, px(400.)).measure_all();
        view.is_top_aligned = true;
        view
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.is_top_aligned, "chat must start top-aligned without overflow");
        assert!(v.model.is_streaming, "chat must be actively streaming");
    });

    let (target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let item = &v.model.items[0];
        let plain = plain_text_for_item(item).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        (item.id, s, s + "target phrase".len())
    });

    // Open an inline quote on the top message and grow it with newlines so total content overflows.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes(
        "a shift-enter b shift-enter c shift-enter d shift-enter e shift-enter f shift-enter g shift-enter h shift-enter i shift-enter j shift-enter k shift-enter l",
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.is_top_aligned,
            "inline quote expansion should overflow short chat into bottom-aligned list"
        );
        let vp = v.list_state.viewport_bounds();
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(
            v.current_scroll_y(),
            px(0.),
            "growing top inline quote in short streaming chat must not yank scroll downward (scroll_y={:?}, vp={vp:?})",
            v.current_scroll_y()
        );
        let card = v
            .inline_quote_bounds(draft.id)
            .expect("active inline quote card must stay rendered inside viewport");
        assert!(
            card.top() >= vp.top() - px(1.) && card.bottom() <= vp.bottom() + px(1.),
            "active inline quote card must remain visible instead of yanking scroll to bottom (card={card:?}, vp={vp:?})"
        );
    });
}

#[gpui::test]
fn test_inline_quote_escape_restores_tail_follow_when_started_at_bottom(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        for i in 0..8 {
            let _ = v
                .model
                .begin_user_and_agent_turn(&format!("Filler turn {i}"));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        let _ = v
            .model
            .begin_user_and_agent_turn("Streaming target phrase near bottom.");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v.scroll_to_end();
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.is_top_aligned);
        assert!(v.is_at_bottom());
        assert!(v.model.is_streaming);
        assert!(v.list_state.logical_scroll_top().item_ix >= v.model.items.len() + 1);
    });

    let (target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let item = v
            .model
            .items
            .iter()
            .rfind(|b| b.raw_text.contains("Streaming target phrase"))
            .expect("target item");
        let plain = plain_text_for_item(item).expect("plain");
        let s = plain.find("target phrase").expect("target phrase");
        (item.id, s, s + "target phrase".len())
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).inline_quote_drafts.len(), 1);
    });

    // Dismissing the inline quote with Escape must restore bottom tail-follow.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.inline_quote_drafts.is_empty());
        assert!(
            v.list_state.logical_scroll_top().item_ix >= v.model.items.len() + 1,
            "dismissing inline quote opened from bottom must restore tail-following"
        );
    });

    // Further streamed chunks must keep the chat pinned at the bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            let extra = (0..10)
                .map(|i| format!("Streamed line {i}"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(extra),
                ))),
            ));
            v.apply_ops(ops);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.is_at_bottom(),
            "chat must keep auto-scrolling to bottom after Escape from inline quote"
        );
    });
}
