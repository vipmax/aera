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
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(400.))
                .with_uniform_item_height(px(48.));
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
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(400.))
                .with_uniform_item_height(px(48.));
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
        let _ = v
            .model
            .begin_user_and_agent_turn("Alpha line one.\nBeta line two.\nGamma line three.");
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
        assert_eq!(
            segs.len(),
            3,
            "two quotes should split text into 3 segments"
        );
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
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(400.))
                .with_uniform_item_height(px(48.));
        view.is_top_aligned = true;
        view
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.is_top_aligned,
            "chat must start top-aligned without overflow"
        );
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
        assert!(v.list_state.logical_scroll_top().item_ix > v.model.items.len());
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
            v.list_state.logical_scroll_top().item_ix > v.model.items.len(),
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

#[gpui::test]
fn test_multibuffer_tool_inline_quote_multiline_and_composer_sync(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::model::{AuthorRole, BlockKind, ChatBlockItem, ToolDiff};
    use aera_multibuffer::{DisplayPoint, Selection};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v.model.items.clear();
        v.model.items.push(ChatBlockItem {
            id: 9001,
            kind: BlockKind::ToolCall,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: true,
            markdown: String::new(),
            raw_text: String::new(),
            code_lang: "Edit".to_string(),
            tool_id: "tool-1".to_string(),
            tool_title: "Edit src/demo.rs".to_string(),
            tool_status: "completed".to_string(),
            tool_detail: String::new(),
            tool_diffs: vec![ToolDiff::new(
                "src/demo.rs",
                Some("fn demo() {\n    let a = 1;\n    let b = 2;\n}".to_string()),
                "fn demo() {\n    let a = 10;\n    let b = 20;\n}".to_string(),
            )],
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: true,
        });
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let mb_view = cx.update(|_, cx| {
        let v = view.read(cx);
        let (_, mb) = v
            .tool_multibuffers
            .borrow()
            .get(&9001)
            .expect("tool multibuffer must be cached after render")
            .clone();
        assert!(mb.read(cx).inline_quote_enabled);
        mb
    });

    // Select two lines inside the tool multibuffer (`let a = 10;` .. `let b = 20;`).
    cx.update(|window, cx| {
        mb_view.update(cx, |mb, cx| {
            let line2_row = (0..mb.display_map.total_display_lines())
                .find(|&r| {
                    mb.code_line_text(r)
                        .is_some_and(|t| t.contains("let a = 10"))
                })
                .expect("line 2 row");
            let line3_row = (line2_row + 1..mb.display_map.total_display_lines())
                .find(|&r| {
                    mb.code_line_text(r)
                        .is_some_and(|t| t.contains("let b = 20"))
                })
                .expect("line 3 row");
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(line2_row, 4),
                head: DisplayPoint::new(line3_row, 14),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Type 'w' while selected -> opens 1-line inline quote slot below last selected line.
    cx.simulate_keystrokes("w");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.inline_quote_drafts.len(), 1);
        let draft = &v.inline_quote_drafts[0];
        assert!(draft.source_label.contains("src/demo.rs:"));
        assert_eq!(draft.input.read(cx).value(), "w");
        assert_eq!(draft.composer_input.read(cx).value(), "w");
        assert!(draft.input.focus_handle(cx).is_focused(window));

        let mb = mb_view.read(cx);
        assert_eq!(mb.inline_quote_slots.len(), 1);
        assert_eq!(mb.inline_quote_slots[0].block.height_in_lines, 1);
    });

    // Continue typing and press Shift+Enter twice -> height grows from 1 -> 2 -> 3 lines
    // and mirrors to composer_input.
    cx.simulate_keystrokes("h y shift-enter l i n e 2 shift-enter l i n e 3");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "why\nline2\nline3");
        assert_eq!(draft.composer_input.read(cx).value(), "why\nline2\nline3");
        assert_eq!(
            mb_view.read(cx).inline_quote_slots[0].block.height_in_lines,
            3
        );
    });

    // Editing in the bottom composer mirrors back into the multibuffer inline quote & shrinks height.
    cx.update(|window, cx| {
        let comp = view.read(cx).inline_quote_drafts[0].composer_input.clone();
        comp.update(cx, |inp, cx| {
            inp.set_value("single", cx);
        });
        window.focus(&comp.focus_handle(cx), cx);
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "single");
        assert_eq!(
            mb_view.read(cx).inline_quote_slots[0].block.height_in_lines,
            1
        );
    });

    // Enter submits the code quote with file:lines context and clears the multibuffer slot.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).inline_quote_drafts.is_empty());
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(t.text.contains("> `src/demo.rs:"));
            assert!(t.text.contains("let a = 10;"));
            assert!(t.text.ends_with("\n\nsingle"));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_multibuffer_inline_quote_escape_dismisses_and_restores_focus(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::model::{AuthorRole, BlockKind, ChatBlockItem, ToolDiff};
    use aera_multibuffer::{DisplayPoint, Selection};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v.model.items.clear();
        v.model.items.push(ChatBlockItem {
            id: 9002,
            kind: BlockKind::ToolCall,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: true,
            markdown: String::new(),
            raw_text: String::new(),
            code_lang: "Edit".to_string(),
            tool_id: "tool-2".to_string(),
            tool_title: "Edit src/lib.rs".to_string(),
            tool_status: "completed".to_string(),
            tool_detail: String::new(),
            tool_diffs: vec![ToolDiff::new(
                "src/lib.rs",
                None,
                "pub fn hello() {\n    println!(\"hi\");\n}".to_string(),
            )],
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: true,
        });
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| window.draw(cx).clear(cx));

    let mb_view = cx.update(|_, cx| {
        view.read(cx)
            .tool_multibuffers
            .borrow()
            .get(&9002)
            .expect("cached mb")
            .1
            .clone()
    });

    cx.update(|window, cx| {
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("x");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).inline_quote_drafts.len(), 1);
        assert_eq!(mb_view.read(cx).inline_quote_slots.len(), 1);
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).inline_quote_drafts.is_empty());
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        assert!(mb_view.read(cx).focus_handle.is_focused(window));
    });
}

#[gpui::test]
fn test_standalone_multibuffer_inline_quote_routes_to_active_chat(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v
    });

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/editor.rs",
        vec!["let x = 1;".into(), "let y = 2;".into()],
        1,
        0,
        0,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/editor.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (mb_view, cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(2, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("n o t e shift-enter m o r e");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mb = mb_view.read(cx);
        assert_eq!(mb.inline_quote_slots.len(), 1);
        assert_eq!(mb.inline_quote_slots[0].block.height_in_lines, 2);
        let chat = chat_view.read(cx);
        assert_eq!(chat.inline_quote_drafts.len(), 1);
        assert_eq!(
            chat.inline_quote_drafts[0].composer_input.read(cx).value(),
            "note\nmore"
        );
    });

    cx2.simulate_keystrokes("enter");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        assert!(chat_view.read(cx).inline_quote_drafts.is_empty());
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(t.text.contains("> `src/editor.rs:1-2`"));
            assert!(t.text.ends_with("\n\nnote\nmore"));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_multibuffer_multiple_inline_quotes_preserve_top_to_bottom_order(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v
    });

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/order.rs",
        vec![
            "    let upper = 1;".into(),
            "    let mid = 2;".into(),
            "let lower = 3;".into(),
        ],
        1,
        0,
        0,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/order.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (mb_view, cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        // Create the LOWER quote first with start_col = 0 (smaller column than upper quote!).
        // Display line 0 is header, lines 1..=3 are code lines 1..=3.
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(3, 0),
                head: DisplayPoint::new(3, 14),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("s e c o n d");

    cx2.update(|window, cx| {
        // Now create the UPPER quote on line 1 with start_col = 4 (> 0).
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 4),
                head: DisplayPoint::new(1, 18),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("f i r s t");

    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mb = mb_view.read(cx);
        assert_eq!(mb.inline_quote_slots.len(), 2);
        let chat = chat_view.read(cx);
        let ordered = chat.ordered_inline_quote_drafts();
        assert_eq!(ordered.len(), 2);
        assert_eq!(ordered[0].source_label.as_ref(), "src/order.rs:1");
        assert_eq!(ordered[0].input.read(cx).value(), "first");
        assert_eq!(ordered[1].source_label.as_ref(), "src/order.rs:3");
        assert_eq!(ordered[1].input.read(cx).value(), "second");
    });

    cx2.simulate_keystrokes("enter");
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            let pos_first = t.text.find("src/order.rs:1").expect("upper quote");
            let pos_second = t.text.find("src/order.rs:3").expect("lower quote");
            assert!(
                pos_first < pos_second,
                "expected upper quote before lower quote, got:\n{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quotes_and_input_survive_acp_connected_history_replay(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::model::{AuthorRole, ChatBlockItem, ToolDiff};
    use crate::selection::plain_text_for_item;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallStatus, ToolKind,
    };
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (chat_view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.is_acp_session = true;
        v.is_connecting = true;
        v.pending_replay_clear = true;
        v.model.items.clear();
        v.model.items.push(ChatBlockItem {
            id: 5001,
            kind: BlockKind::Text,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::User,
            is_first_in_turn: true,
            is_last_in_turn: true,
            markdown: "check file".to_string(),
            raw_text: "check file".to_string(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        v.model.items.push(ChatBlockItem {
            id: 5000,
            kind: BlockKind::ToolGroup,
            turn_id: 2,
            group_id: 1,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: false,
            markdown: String::new(),
            raw_text: "worked (1 edit)".to_string(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: "worked (1 edit)".to_string(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: true,
        });
        v.model.items.push(ChatBlockItem {
            id: 5002,
            kind: BlockKind::ToolCall,
            turn_id: 2,
            group_id: 1,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: false,
            markdown: String::new(),
            raw_text: String::new(),
            code_lang: "Edit".to_string(),
            tool_id: "tool-edit-1".to_string(),
            tool_title: "Edit src/lib.rs".to_string(),
            tool_status: "completed".to_string(),
            tool_detail: String::new(),
            tool_diffs: vec![ToolDiff::new(
                "src/lib.rs",
                None,
                "pub fn demo() {\n    let x = 1;\n}".to_string(),
            )],
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: true,
        });
        v.model.items.push(ChatBlockItem {
            id: 5003,
            kind: BlockKind::Text,
            turn_id: 2,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: true,
            markdown: "Let me inspect that code carefully.".to_string(),
            raw_text: "Let me inspect that code carefully.".to_string(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Standalone MultiBufferView (like the Editor panel).
    let mut standalone_mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/editor.rs",
        vec!["fn main() {}".into(), "    println!(\"ok\");".into()],
        1,
        0,
        0,
    );
    let buf_id = standalone_mb.add_buffer(buf);
    standalone_mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/editor.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let standalone_dm = Arc::new(DisplayMap::new(standalone_mb));
    let standalone_theme = Arc::new(MultiBufferTheme::default());
    let (standalone_view, cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(standalone_dm, standalone_theme, cx).with_inline_quote_enabled(true)
    });
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(
            &standalone_view,
            move |mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        let _ =
                            chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                    });
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        for &id in ids {
                            chat.detach_or_dismiss_inline_quote(id, cx);
                        }
                    });
                }
                _ => {}
            },
        )
        .detach();
        standalone_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 9),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx2.simulate_keystrokes("e d i t o r");
    cx.update(|_, cx| {
        assert_eq!(
            chat_view.read(cx).inline_quote_drafts.len(),
            1,
            "step 1 standalone"
        )
    });

    // Tool MultiBufferView quote on item 5002.
    let old_tool_mb = cx.update(|_, cx| {
        chat_view
            .read(cx)
            .tool_multibuffers
            .borrow()
            .get(&5002)
            .expect("cached tool mb")
            .1
            .clone()
    });
    cx.update(|window, cx| {
        old_tool_mb.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 13),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("t o o l");
    cx.update(|_, cx| {
        assert_eq!(
            chat_view.read(cx).inline_quote_drafts.len(),
            2,
            "step 2 tool"
        )
    });

    // Chat text block quote on item 5003 + main composer input text.
    cx.update(|window, cx| {
        let len = plain_text_for_item(&chat_view.read(cx).model.items[3])
            .expect("plain text")
            .len();
        chat_view.update(cx, |v, cx| {
            v.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: 5003,
                    offset: 0,
                },
                focus: crate::selection::TextAnchor {
                    item_id: 5003,
                    offset: len,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            v.input_state
                .update(cx, |inp, cx| inp.insert_text_at_cursor("main draft", cx));
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("c h a t");

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(chat_view.read(cx).inline_quote_drafts.len(), 3);
    });

    // Simulate ACP replay + Connected arriving while agent was "Loading...".
    cx.update(|window, cx| {
        let sid = SessionId::new("resumed-1");
        let replay_notifs = vec![
            SessionNotification::new(
                sid.clone(),
                SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("check file"),
                ))),
            ),
            SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new("tool-edit-1", "Edit src/lib.rs")
                        .kind(ToolKind::Edit)
                        .status(ToolCallStatus::Completed),
                ),
            ),
            SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Let me inspect that code carefully."),
                ))),
            ),
        ];
        chat_view.update(cx, |v, cx| {
            for n in replay_notifs {
                v.handle_acp_event(AcpEvent::Notification(n), cx);
            }
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: sid,
                    agent_name: Some("Mock".to_string()),
                    config_options: Vec::new(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    cx.update(|_, cx| {
        let chat = chat_view.read(cx);
        assert!(!chat.is_connecting);
        assert!(!chat.pending_replay_clear);
        assert_eq!(chat.inline_quote_drafts.len(), 3);
        assert_eq!(chat.input_state.read(cx).value(), "main draft");

        let standalone_draft = chat
            .inline_quote_drafts
            .iter()
            .find(|d| d.item_id == u64::MAX)
            .expect("standalone draft preserved");
        assert_eq!(standalone_draft.input.read(cx).value(), "editor");
        assert_eq!(standalone_view.read(cx).inline_quote_slots.len(), 1);

        let tool_item_id = chat
            .model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::ToolCall && b.tool_id == "tool-edit-1")
            .expect("replayed tool item")
            .id;
        let tool_draft = chat
            .inline_quote_drafts
            .iter()
            .find(|d| {
                d.multibuffer
                    .as_ref()
                    .is_some_and(|mb| mb.item_id == Some(tool_item_id))
            })
            .expect("tool draft remapped to new item id");
        assert_eq!(tool_draft.input.read(cx).value(), "tool");

        let new_tool_mb = chat
            .tool_multibuffers
            .borrow()
            .get(&tool_item_id)
            .expect("new tool mb created on render")
            .1
            .clone();
        assert_eq!(new_tool_mb.read(cx).inline_quote_slots.len(), 1);
        assert_eq!(
            tool_draft
                .multibuffer
                .as_ref()
                .and_then(|mb| mb.mb_view.upgrade()),
            Some(new_tool_mb.clone())
        );

        let text_item_id = chat
            .model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::Text && b.author == AuthorRole::Agent)
            .expect("replayed agent text item")
            .id;
        let chat_draft = chat
            .inline_quote_drafts
            .iter()
            .find(|d| d.multibuffer.is_none() && d.item_id == text_item_id)
            .expect("chat text draft remapped");
        assert_eq!(chat_draft.input.read(cx).value(), "chat");

        let composer_ix = chat.model.items.len();
        assert!(
            chat.row_bounds(composer_ix).is_some(),
            "composer row should remain visible after replay"
        );
    });

    // Verify dynamic mb_view sync still resizes the recreated tool MultiBufferView slot.
    cx.update(|_, cx| {
        let tool_item_id = chat_view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::ToolCall && b.tool_id == "tool-edit-1")
            .expect("replayed tool item")
            .id;
        let tool_input = chat_view
            .read(cx)
            .inline_quote_drafts
            .iter()
            .find(|d| d.item_id == tool_item_id)
            .expect("tool draft")
            .input
            .clone();
        tool_input.update(cx, |inp, cx| inp.insert_text_at_cursor("\nline 2", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let tool_item_id = chat_view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::ToolCall && b.tool_id == "tool-edit-1")
            .expect("replayed tool item")
            .id;
        window.draw(cx).clear(cx);
        let new_tool_mb = chat_view
            .read(cx)
            .tool_multibuffers
            .borrow()
            .get(&tool_item_id)
            .expect("new tool mb")
            .1
            .clone();
        assert_eq!(
            new_tool_mb.read(cx).inline_quote_slots[0]
                .block
                .height_in_lines,
            2
        );
    });
}

#[gpui::test]
fn test_multibuffer_set_display_map_preserves_and_prunes_chat_drafts(cx: &mut TestAppContext) {
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (chat_view, cx) = cx.add_window_view(ChatView::new);

    let mut mb1 = MultiBuffer::new();
    let buf1 = Buffer::new("src/keep.rs", vec!["let keep = 1;".into()], 1, 0, 0);
    let id1 = mb1.add_buffer(buf1);
    mb1.add_excerpt(Excerpt::new(
        id1,
        "src/keep.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm1 = Arc::new(DisplayMap::new(mb1));
    let theme = Arc::new(MultiBufferTheme::default());
    let (mb_view, cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm1, theme, cx).with_inline_quote_enabled(true)
    });
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(
            &mb_view,
            move |mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        let _ =
                            chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                    });
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        for &id in ids {
                            chat.detach_or_dismiss_inline_quote(id, cx);
                        }
                    });
                }
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        chat.remap_inline_quotes(remapped, cx);
                    });
                }
                _ => {}
            },
        )
        .detach();
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 13),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx2.simulate_keystrokes("k e e p");

    // Refresh DisplayMap with src/keep.rs still present -> draft & input survive.
    let mut mb2 = MultiBuffer::new();
    let buf2 = Buffer::new(
        "src/keep.rs",
        vec!["// header".into(), "let keep = 1;".into()],
        1,
        0,
        0,
    );
    let id2 = mb2.add_buffer(buf2);
    mb2.add_excerpt(Excerpt::new(
        id2,
        "src/keep.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm2 = Arc::new(DisplayMap::new(mb2));
    cx2.update(|window, cx| {
        mb_view.update(cx, |v, cx| v.set_display_map(dm2, cx));
        window.draw(cx).clear(cx);
    });
    cx2.run_until_parked();
    cx2.update(|_, cx| {
        assert_eq!(mb_view.read(cx).inline_quote_slots.len(), 1);
        assert_eq!(chat_view.read(cx).inline_quote_drafts.len(), 1);
        let chat = chat_view.read(cx);
        assert_eq!(chat.inline_quote_drafts[0].input.read(cx).value(), "keep");
        assert_eq!(
            chat.inline_quote_drafts[0].source_label.as_ref(),
            "src/keep.rs:2"
        );
        let mb_target = chat.inline_quote_drafts[0]
            .multibuffer
            .as_ref()
            .expect("multibuffer target");
        assert_eq!(mb_target.start_code_offset, 1);
        assert_eq!(mb_target.start_lineno, Some(2));
    });

    // Refresh DisplayMap with src/keep.rs removed -> slot removed, non-empty draft stays detached in composer!
    let mut mb3 = MultiBuffer::new();
    let buf3 = Buffer::new("src/other.rs", vec!["// gone".into()], 1, 0, 0);
    let id3 = mb3.add_buffer(buf3);
    mb3.add_excerpt(Excerpt::new(
        id3,
        "src/other.rs",
        FileDiffStatus::Added,
        0..1,
        None,
        true,
    ));
    let dm3 = Arc::new(DisplayMap::new(mb3));
    cx2.update(|_, cx| {
        mb_view.update(cx, |v, cx| v.set_display_map(dm3, cx));
    });
    cx2.run_until_parked();
    cx2.update(|_, cx| {
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        let chat = chat_view.read(cx);
        assert_eq!(chat.inline_quote_drafts.len(), 1);
        assert_eq!(
            chat.inline_quote_drafts[0].composer_input.read(cx).value(),
            "keep"
        );
        assert!(
            chat.inline_quote_drafts[0]
                .multibuffer
                .as_ref()
                .is_some_and(|m| m.detached)
        );
    });

    // Dismiss the detached draft, then create an empty draft on src/other.rs and remove src/other.rs -> empty draft is dismissed.
    cx2.update(|window, cx| {
        let draft_id = chat_view.read(cx).inline_quote_drafts[0].id;
        chat_view.update(cx, |c, cx| c.dismiss_inline_quote(draft_id, None, cx));
        assert!(chat_view.read(cx).inline_quote_drafts.is_empty());

        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 7),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx2.simulate_keystrokes("x backspace");
    cx2.run_until_parked();
    let dm4 = Arc::new(DisplayMap::new(MultiBuffer::new()));
    cx2.update(|_, cx| {
        mb_view.update(cx, |v, cx| v.set_display_map(dm4, cx));
    });
    cx2.run_until_parked();
    cx2.update(|_, cx| {
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        assert!(chat_view.read(cx).inline_quote_drafts.is_empty());
    });
}

#[gpui::test]
fn test_multibuffer_inline_quote_wrapped_line_does_not_flicker_height(cx: &mut TestAppContext) {
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (chat_view, cx) = cx.add_window_view(ChatView::new);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new("src/wrap.rs", vec!["let wrapped = 1;".into()], 1, 0, 0);
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/wrap.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (mb_view, cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("a");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let input = chat_view.read(cx).inline_quote_drafts[0].input.clone();
        let long = "word ".repeat(60);
        input.update(cx, |inp, cx| inp.set_value(long, cx));
        window.draw(cx).clear(cx);
    });
    cx2.run_until_parked();
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let h = mb_view.read(cx).inline_quote_slots[0].block.height_in_lines;
        assert!(h >= 2, "expected wrapped line to grow slot height, got {h}");
    });

    // Typing another character on the wrapped line must NOT drop height back to 1 before paint.
    cx2.simulate_keystrokes("z");
    cx2.update(|_, cx| {
        let h = mb_view.read(cx).inline_quote_slots[0].block.height_in_lines;
        assert!(
            h >= 2,
            "typing on a wrapped single-newline comment must not reset height to 1 (got {h})"
        );
    });
}

#[gpui::test]
fn test_multibuffer_cross_file_inline_quote_formats_both_files(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v
    });

    let mut mb = MultiBuffer::new();
    let b1 = Buffer::new(
        "src/first.rs",
        vec!["fn one() {}".into(), "let a = 1;".into()],
        1,
        0,
        0,
    );
    let id1 = mb.add_buffer(b1);
    mb.add_excerpt(Excerpt::new(
        id1,
        "src/first.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let b2 = Buffer::new("src/second.rs", vec!["let b = 2;".into()], 1, 0, 0);
    let id2 = mb.add_buffer(b2);
    mb.add_excerpt(Excerpt::new(
        id2,
        "src/second.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (mb_view, cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        // Display lines: 0=hdr(first), 1="fn one()", 2="let a = 1;", 3=hdr(second), 4="let b = 2;"
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(2, 0),
                head: DisplayPoint::new(4, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("c h e c k");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let chat = chat_view.read(cx);
        assert_eq!(
            chat.inline_quote_drafts[0].source_label.as_ref(),
            "src/first.rs:2 – src/second.rs:1"
        );
    });

    cx2.simulate_keystrokes("enter");
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(
                t.text.contains("> `src/first.rs:2 – src/second.rs:1`"),
                "unexpected quote header:
{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_terminal_inline_quote_sync_detach_escape_and_submit(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::quote::{TerminalInlineQuoteRequest, TerminalQuoteCallbacks};
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v
    });

    let height_updates = Arc::new(Mutex::new(Vec::<(u64, usize)>::new()));
    let removed_slots = Arc::new(Mutex::new(Vec::<u64>::new()));
    let focus_calls = Arc::new(AtomicUsize::new(0));

    let make_callbacks = || {
        let h = height_updates.clone();
        let r = removed_slots.clone();
        let f = focus_calls.clone();
        TerminalQuoteCallbacks {
            set_height: Arc::new(move |id, lines, _| h.lock().expect("lock").push((id, lines))),
            remove_slot: Arc::new(move |id, _| r.lock().expect("lock").push(id)),
            focus_source: Arc::new(move |_, _| {
                f.fetch_add(1, Ordering::Relaxed);
            }),
        }
    };

    let make_req = |cmd: &str, initial_char: &str| TerminalInlineQuoteRequest {
        tab_id: 1,
        start_block_id: 10,
        start_line_idx: 2,
        start_col: 14,
        end_block_id: 10,
        end_line_idx: 2,
        end_col: 30,
        command: cmd.to_string(),
        working_directory: "/repo".to_string(),
        selected_text: "mismatched types".to_string(),
        context_text: "error[E0308]: mismatched types".to_string(),
        initial_char: initial_char.to_string(),
        line_height: 17.0,
    };

    // 1. Open terminal quote -> syncs composer, invokes set_height on newline, preserves on detach.
    let opened1 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(make_req("cargo check", "w"), cb, cx)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let chat = chat_view.read(cx);
        assert_eq!(chat.inline_quote_drafts.len(), 1);
        let d = &chat.inline_quote_drafts[0];
        assert_eq!(d.source_label.as_ref(), "Terminal • $ cargo check");
        assert_eq!(d.input.read(cx).value(), "w");
        assert_eq!(d.composer_input.read(cx).value(), "w");

        d.input
            .clone()
            .update(cx, |inp, cx| inp.insert_text_at_cursor("\nline2", cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let d = &chat_view.read(cx).inline_quote_drafts[0];
        assert_eq!(d.composer_input.read(cx).value(), "w\nline2");
        assert_eq!(
            *height_updates.lock().expect("lock"),
            vec![(opened1.slot_id, 2)]
        );

        d.composer_input
            .clone()
            .update(cx, |inp, cx| inp.insert_text_at_cursor("!", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let d = &chat_view.read(cx).inline_quote_drafts[0];
        assert_eq!(d.input.read(cx).value(), "w\nline2!");

        // Detach (simulating Cmd+K / closing terminal tab) keeps non-empty comment in composer.
        chat_view.update(cx, |c, cx| {
            c.detach_or_dismiss_inline_quote(opened1.slot_id, cx)
        });
        let chat = chat_view.read(cx);
        assert_eq!(chat.inline_quote_drafts.len(), 1);
        assert!(
            chat.inline_quote_drafts[0]
                .terminal
                .as_ref()
                .is_some_and(|t| t.detached)
        );
        assert_eq!(
            chat.inline_quote_drafts[0].composer_input.read(cx).value(),
            "w\nline2!"
        );

        // Detached slot is ignored by focus_inline_quote_slot and does not invoke callbacks on dismiss.
        assert!(
            chat_view
                .update(cx, |c, cx| c.focus_inline_quote_slot(
                    opened1.slot_id,
                    "x",
                    cx
                ))
                .is_none()
        );
        chat_view.update(cx, |c, cx| {
            c.dismiss_inline_quote(opened1.slot_id, Some(window), cx)
        });
        assert!(chat_view.read(cx).inline_quote_drafts.is_empty());
    });
    assert!(removed_slots.lock().expect("lock").is_empty());
    assert_eq!(focus_calls.load(Ordering::Relaxed), 0);

    // 2. Dismissing active terminal slot invokes remove_slot + focus_source.
    let opened2 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(make_req("cargo build", "a"), cb, cx)
        })
    });
    cx.update(|window, cx| {
        chat_view.update(cx, |c, cx| {
            c.dismiss_inline_quote(opened2.slot_id, Some(window), cx)
        });
        assert!(chat_view.read(cx).inline_quote_drafts.is_empty());
    });
    assert_eq!(*removed_slots.lock().expect("lock"), vec![opened2.slot_id]);
    assert_eq!(focus_calls.load(Ordering::Relaxed), 1);

    // 3. Re-focusing active slot appends typed text and submitting formats terminal blockquote + clears slot.
    let opened3 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(make_req("cargo test", "w"), cb, cx)
        })
    });
    cx.update(|_, cx| {
        let focus = chat_view.update(cx, |c, cx| {
            c.focus_inline_quote_slot(opened3.slot_id, "hy?", cx)
        });
        assert!(focus.is_some());
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(
            chat_view.read(cx).inline_quote_drafts[0]
                .composer_input
                .read(cx)
                .value(),
            "why?"
        );
        chat_view.update(cx, |c, cx| c.submit_inline_quotes(cx));
    });
    assert_eq!(
        *removed_slots.lock().expect("lock"),
        vec![opened2.slot_id, opened3.slot_id]
    );
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(
                t.text.contains("> Terminal (`/repo`): `$ cargo test`\n> error[E0308]: mismatched types\n> (Focused on: \"mismatched types\")\n\nwhy?"),
                "unexpected terminal prompt:\n{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_edited_files_card_is_optional_and_uses_turn_diff_backend(cx: &mut TestAppContext) {
    use crate::chat_view::{ReviewDiffsRequested, WorkingTreeChanged};
    use crate::model::BlockKind;
    use crate::text_input::PromptPart;
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallContent, ToolCallId,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct MockTurnDiffBackend {
        reverted_calls: Mutex<usize>,
        restored_calls: Mutex<usize>,
    }

    impl TurnDiffBackend for MockTurnDiffBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(1u64))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            Some(EditedFilesSummary {
                files: vec![
                    EditedFileItem {
                        path: "src/main.rs".to_string(),
                        additions: 1,
                        deletions: 1,
                    },
                    EditedFileItem {
                        path: "src/helper.rs".to_string(),
                        additions: 1,
                        deletions: 0,
                    },
                ],
                raw_diff: Some(
                    "diff --git a/src/helper.rs b/src/helper.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/helper.rs\n@@ -0,0 +1,1 @@\n+pub fn help() -> i32 { 42 }\n"
                        .to_string(),
                ),
                can_revert: true,
                ..Default::default()
            })
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            summary: &mut EditedFilesSummary,
        ) -> bool {
            *self.reverted_calls.lock().expect("lock") += 1;
            summary.is_reverted = true;
            true
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            summary: &mut EditedFilesSummary,
        ) -> bool {
            *self.restored_calls.lock().expect("lock") += 1;
            summary.is_reverted = false;
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    // 1. Without a TurnDiffBackend, finishing a turn with tool calls/diffs skips EditedFiles completely.
    let (plain_view, cx) = cx.add_window_view(ChatView::new);
    cx.update(|window, cx| {
        plain_view.update(cx, |v, cx| {
            let (_, mut ops) = v
                .model
                .begin_user_parts_and_agent_turn(&[PromptPart::Text("edit".to_string())]);
            let prev_turn = v.model.active_streaming_turn_id();
            let sid = SessionId::new("s-no-backend");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::ToolCall(
                    ToolCall::new(ToolCallId::new("tc-1"), "Write src/main.rs").content(vec![
                        ToolCallContent::Diff(agent_client_protocol::v1::schema::Diff::new(
                            "src/main.rs",
                            "new",
                        )),
                    ]),
                ),
            )));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.finalize_turn_diff(prev_turn, false, cx);
            assert!(
                !v.model
                    .items
                    .iter()
                    .any(|b| b.kind == BlockKind::EditedFiles),
                "EditedFiles card must not be created when turn_diff_backend is None"
            );
        });
        window.draw(cx).clear(cx);
    });

    // 2. With a TurnDiffBackend configured, cards render and delegate Review/Undo/Redo cleanly.
    let backend = Arc::new(MockTurnDiffBackend {
        reverted_calls: Mutex::new(0),
        restored_calls: Mutex::new(0),
    });
    let summary = backend
        .compute_summary(Path::new("/tmp"), &TurnDiffSnapshot::new(1u64))
        .expect("summary");

    let backend_dyn: Arc<dyn TurnDiffBackend> = backend.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        ChatView::new(window, cx).with_turn_diff_backend(Some(backend_dyn))
    });

    let review_events: Arc<Mutex<Vec<ReviewDiffsRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let wt_changes: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let review_events_sub = review_events.clone();
    let wt_changes_sub = wt_changes.clone();

    let card_id = cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            review_events_sub.lock().expect("lock").push(ev.clone());
        })
        .detach();
        cx.subscribe(&view, move |_, _: &WorkingTreeChanged, _| {
            *wt_changes_sub.lock().expect("lock") += 1;
        })
        .detach();

        let id = view.update(cx, |v, cx| {
            let (_, mut ops) = v
                .model
                .begin_user_parts_and_agent_turn(&[PromptPart::Text("edit".to_string())]);
            let turn_id = v.model.active_streaming_turn_id().expect("turn");
            let sid = SessionId::new("s-ui-ef");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Done editing."),
                ))),
            )));
            ops.extend(v.model.upsert_edited_files_for_turn(turn_id, summary));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            cx.notify();
            v.model
                .items
                .iter()
                .find(|b| b.kind == BlockKind::EditedFiles)
                .expect("edited files block")
                .id
        });
        window.draw(cx).clear(cx);
        id
    });

    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.review_edited_files(card_id, Some("src/helper.rs".to_string()), cx);
        });
    });
    let events = review_events.lock().expect("lock");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].focus_path.as_deref(), Some("src/helper.rs"));
    assert_eq!(events[0].turn_label.as_deref(), Some("edit"));
    assert!(events[0].turn_key.is_some());
    assert!(!events[0].is_live_update);
    assert!(
        events[0]
            .raw_patch
            .as_deref()
            .is_some_and(|p| p.contains("src/helper.rs"))
    );
    drop(events);

    let rev_before = cx.update(|_, cx| view.read(cx).model.metadata_revision);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.toggle_revert_edited_files(card_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let card = v
            .model
            .items
            .iter()
            .find(|b| b.id == card_id)
            .expect("card");
        assert!(card.edited_files.as_ref().expect("summary").is_reverted);
        assert!(v.model.metadata_revision > rev_before);
    });
    assert_eq!(*wt_changes.lock().expect("lock"), 1);
    assert_eq!(*backend.reverted_calls.lock().expect("lock"), 1);

    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.toggle_revert_edited_files(card_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let card = v
            .model
            .items
            .iter()
            .find(|b| b.id == card_id)
            .expect("card");
        assert!(!card.edited_files.as_ref().expect("summary").is_reverted);
    });
    assert_eq!(*wt_changes.lock().expect("lock"), 2);
    assert_eq!(*backend.restored_calls.lock().expect("lock"), 1);
}

#[gpui::test]
fn test_live_turn_diff_emits_review_update_and_turn_label(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::chat_view::ReviewDiffsRequested;
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallId,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct LiveBackend {
        step: Mutex<usize>,
    }

    impl TurnDiffBackend for LiveBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(1u64))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            let step = *self.step.lock().expect("lock");
            let mut files = vec![EditedFileItem {
                path: "src/a.rs".to_string(),
                additions: 1,
                deletions: 0,
            }];
            let mut raw = String::from(
                "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,2 @@\n a\n+b\n",
            );
            if step >= 1 {
                files.push(EditedFileItem {
                    path: "src/b.rs".to_string(),
                    additions: 2,
                    deletions: 0,
                });
                raw.push_str(
                    "diff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1,1 +1,3 @@\n x\n+y\n+z\n",
                );
            }
            Some(EditedFilesSummary {
                files,
                raw_diff: Some(raw),
                can_revert: true,
                ..Default::default()
            })
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let temp_dir =
        std::env::temp_dir().join(format!("aera-live-review-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let backend = Arc::new(LiveBackend {
        step: Mutex::new(0),
    });
    let backend_dyn: Arc<dyn TurnDiffBackend> = backend.clone();
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let review_events: Arc<Mutex<Vec<ReviewDiffsRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let review_events_sub = review_events.clone();

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_working_dir(Some(temp_dir.clone()))
            .with_turn_diff_backend(Some(backend_dyn));
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });

    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            review_events_sub.lock().expect("lock").push(ev.clone());
        })
        .detach();
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("fix bug\nplease", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    // Simulate a tool call during streaming -> triggers live diff & ReviewDiffsRequested { is_live_update: true }
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-live");
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::ToolCall(ToolCall::new(ToolCallId::new("t1"), "Edit src/a.rs")),
            ));
            v.apply_ops(ops);
            v.schedule_live_turn_diff(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    // Second edit during streaming -> updates card and emits a second live Review update
    *backend.step.lock().expect("lock") = 1;
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-live");
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::ToolCall(ToolCall::new(ToolCallId::new("t2"), "Edit src/b.rs")),
            ));
            v.apply_ops(ops);
            v.schedule_live_turn_diff(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    let events = review_events.lock().expect("lock");
    assert_eq!(events.len(), 2);
    assert!(events[0].is_live_update);
    assert_eq!(events[0].turn_label.as_deref(), Some("fix bug please"));
    assert!(
        events[0]
            .raw_patch
            .as_deref()
            .is_some_and(|p| p.contains("src/a.rs"))
    );
    assert!(events[1].is_live_update);
    assert_eq!(events[1].turn_key, events[0].turn_key);
    assert!(
        events[1]
            .raw_patch
            .as_deref()
            .is_some_and(|p| p.contains("src/b.rs"))
    );
    drop(events);

    // Finish turn without new edits -> summary unchanged, no duplicate live update emitted
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-live");
            let prev_turn = v.model.active_streaming_turn_id();
            let mut ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Done."),
                ))),
            ));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.finalize_turn_diff(prev_turn, true, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert_eq!(review_events.lock().expect("lock").len(), 2);

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_inline_images_match_size_and_position_between_input_and_chat(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });

    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(320, 180, image::Rgba([90, 160, 230, 255]));
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .expect("encode test png");
    let (expected_w, expected_h) = crate::text_input::fit_inline_image_size(320, 180);

    // 1. Measure inline image bounds while sitting in the composer input.
    let composer_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("look at this:", cx);
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
        });
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1, "expected 1 inline image in composer");
        bounds[0]
    });

    assert!((f32::from(composer_bounds.size.width) - expected_w).abs() <= 1.0);
    assert!((f32::from(composer_bounds.size.height) - expected_h).abs() <= 1.0);

    // 2. Submit message and measure inline image bounds rendered in chat history.
    let chat_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.submit_input(cx);
        });
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1, "expected 1 inline image in chat");
        bounds[0]
    });

    assert!(
        (f32::from(chat_bounds.size.width) - f32::from(composer_bounds.size.width)).abs() <= 1.0,
        "width mismatch: composer={:?}, chat={:?}",
        composer_bounds.size,
        chat_bounds.size
    );
    assert!(
        (f32::from(chat_bounds.size.height) - f32::from(composer_bounds.size.height)).abs() <= 1.0,
        "height mismatch: composer={:?}, chat={:?}",
        composer_bounds.size,
        chat_bounds.size
    );
    assert!(
        (f32::from(chat_bounds.origin.x) - f32::from(composer_bounds.origin.x)).abs() <= 1.0,
        "horizontal alignment mismatch: composer_x={:?}, chat_x={:?}",
        composer_bounds.origin.x,
        chat_bounds.origin.x
    );
}

#[gpui::test]
fn test_user_message_checkpoint_restore_and_undo_restore(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::chat_view::WorkingTreeChanged;
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct MockCheckpointBackend {
        current_state: Mutex<String>,
        restore_calls: Mutex<Vec<String>>,
    }

    impl TurnDiffBackend for MockCheckpointBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            let state = self.current_state.lock().expect("lock").clone();
            Some(TurnDiffSnapshot::new(state))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            None
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn snapshot_to_checkpoint(&self, snapshot: &TurnDiffSnapshot) -> Option<serde_json::Value> {
            let state = snapshot.downcast_ref::<String>()?;
            Some(serde_json::json!({ "state": state }))
        }

        fn restore_checkpoint(&self, _working_dir: &Path, checkpoint: &serde_json::Value) -> bool {
            let Some(state) = checkpoint.get("state").and_then(|v| v.as_str()) else {
                return false;
            };
            *self.current_state.lock().expect("lock") = state.to_string();
            self.restore_calls
                .lock()
                .expect("lock")
                .push(state.to_string());
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let temp_dir = std::env::temp_dir().join(format!("aera-cp-ui-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);

    let backend = Arc::new(MockCheckpointBackend {
        current_state: Mutex::new("initial".to_string()),
        restore_calls: Mutex::new(Vec::new()),
    });
    let backend_dyn: Arc<dyn TurnDiffBackend> = backend.clone();
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let wt_changes: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let wt_changes_sub = wt_changes.clone();

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_working_dir(Some(temp_dir.clone()))
            .with_turn_diff_backend(Some(backend_dyn));
        v.acp_cmd_tx = Some(cmd_tx);
        v.is_acp_session = true;
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });

    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, _: &WorkingTreeChanged, _| {
            *wt_changes_sub.lock().expect("lock") += 1;
        })
        .detach();
    });

    // Submit prompt 1 while working tree is "initial".
    let turn1_id = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("first prompt", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        view.read(cx)
            .model
            .last_user_turn_id()
            .expect("user turn 1")
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    // Attach an EditedFiles summary for agent turn 1 and finish ACP turn 1.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let agent_turn = v.model.active_streaming_turn_id().expect("agent turn");
            let ef_ops = v.model.upsert_edited_files_for_turn(
                agent_turn,
                EditedFilesSummary {
                    files: vec![crate::turn_diff::EditedFileItem {
                        path: "src/lib.rs".to_string(),
                        additions: 3,
                        deletions: 1,
                    }],
                    can_revert: true,
                    ..Default::default()
                },
            );
            v.apply_ops(ef_ops);
            let ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(ops);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let cp = view
            .read(cx)
            .model
            .checkpoint_for_turn(turn1_id)
            .expect("checkpoint should be attached to user turn 1");
        assert_eq!(cp.snapshot, serde_json::json!({ "state": "initial" }));
        assert!(cp.undo_restore_snapshot.is_none());
    });
    *backend.current_state.lock().expect("lock") = "after_turn_1".to_string();

    // Open checkpoint menu via open_checkpoint_menu, then dismiss with Esc.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.input_state.focus_handle(cx), cx);
            v.open_checkpoint_menu(turn1_id, gpui::point(px(40.), px(40.)), cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).checkpoint_menu.is_some());
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).checkpoint_menu.is_none());
    });

    // Restore checkpoint for turn 1 -> moves backend state back to "initial" and stores "after_turn_1" for Undo Restore.
    let rev_before = cx.update(|_, cx| view.read(cx).model.metadata_revision);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.restore_checkpoint_for_turn(turn1_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cp = v.model.checkpoint_for_turn(turn1_id).expect("checkpoint");
        assert_eq!(cp.snapshot, serde_json::json!({ "state": "initial" }));
        assert_eq!(
            cp.undo_restore_snapshot,
            Some(serde_json::json!({ "state": "after_turn_1" }))
        );
        assert!(v.model.metadata_revision > rev_before);
        assert_eq!(v.model.user_checkpoints_snapshot().len(), 1);
        let ef = v
            .model
            .items
            .iter()
            .find(|b| b.kind == crate::model::BlockKind::EditedFiles)
            .and_then(|b| b.edited_files.as_ref())
            .expect("edited files block");
        assert!(ef.checkpoint_reverted);
        assert_eq!(ef.display_title(), "1 file (Reverted)");
        assert!(!ef.can_undo_or_redo());
    });
    assert_eq!(
        backend.current_state.lock().expect("lock").as_str(),
        "initial"
    );
    assert_eq!(*wt_changes.lock().expect("lock"), 1);

    // Undo Restore -> brings backend state back to "after_turn_1" and clears undo_restore_snapshot.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.undo_restore_checkpoint_for_turn(turn1_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cp = v.model.checkpoint_for_turn(turn1_id).expect("checkpoint");
        assert!(cp.undo_restore_snapshot.is_none());
        let ef = v
            .model
            .items
            .iter()
            .find(|b| b.kind == crate::model::BlockKind::EditedFiles)
            .and_then(|b| b.edited_files.as_ref())
            .expect("edited files block");
        assert!(!ef.checkpoint_reverted);
        assert_eq!(ef.display_title(), "Edited 1 file");
        assert!(ef.can_undo_or_redo());
    });
    assert_eq!(
        backend.current_state.lock().expect("lock").as_str(),
        "after_turn_1"
    );
    assert_eq!(*wt_changes.lock().expect("lock"), 2);
    assert_eq!(
        *backend.restore_calls.lock().expect("lock"),
        vec!["initial".to_string(), "after_turn_1".to_string()]
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_custom_layout_widths_cap_text_and_tool_blocks_independently(cx: &mut TestAppContext) {
    use crate::chat_view::{ChatLayoutWidths, MAX_CHAT_CONTENT_WIDTH, MIN_CHAT_CONTENT_WIDTH};
    use crate::model::{AuthorRole, BlockKind, ChatBlockItem};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let long_text = "word ".repeat(60);
        let long_code = "let value_with_long_name = compute_something_interesting_across_width(arg1, arg2, arg3, arg4, arg5);".to_string();
        v.model.items.push(ChatBlockItem {
            id: 5001,
            kind: BlockKind::Text,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: false,
            markdown: long_text.clone(),
            raw_text: long_text,
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        v.model.items.push(ChatBlockItem {
            id: 5002,
            kind: BlockKind::Code,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: true,
            markdown: String::new(),
            raw_text: long_code,
            code_lang: "rust".to_string(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let vp = view.read(cx).list_state.viewport_bounds();
        assert!(
            vp.size.width > px(700.),
            "expected wide test viewport, got {:?}",
            vp.size.width
        );

        // Out-of-range / non-finite values are clamped cleanly.
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(120.0),
                    tool_max_width: Some(f32::NAN),
                },
                cx,
            );
        });
        assert_eq!(
            view.read(cx).layout_widths,
            ChatLayoutWidths {
                text_max_width: Some(MIN_CHAT_CONTENT_WIDTH),
                tool_max_width: None,
            }
        );

        // Apply distinct text vs tool/code caps.
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(380.0),
                    tool_max_width: Some(620.0),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        let av = view.read(cx).avatar_size;
        let expected_left = vp.left() + px(18.0 + av + 14.0);
        let blocks = view.read(cx).rendered_texts.borrow();
        let text_bounds = blocks
            .iter()
            .find(|b| b.item_id == 5001)
            .expect("rendered text bounds")
            .bounds;
        let code_bounds = blocks
            .iter()
            .find(|b| b.item_id == 5002)
            .expect("rendered code bounds")
            .bounds;

        assert!(
            (text_bounds.left() - expected_left).abs() <= px(1.0),
            "expected left-aligned text {:?}, got {:?}",
            expected_left,
            text_bounds.left()
        );
        assert!(
            text_bounds.size.width <= px(380.0),
            "text width {:?} exceeded 380px cap",
            text_bounds.size.width
        );
        assert!(
            code_bounds.size.width > px(400.0) && code_bounds.size.width <= px(620.0),
            "expected code block width in (400, 620], got {:?}",
            code_bounds.size.width
        );
        drop(blocks);

        // Reset back to Full width -> text expands past 500px.
        view.update(cx, |v, cx| {
            v.set_layout_widths(ChatLayoutWidths::default(), cx);
        });
        window.draw(cx).clear(cx);
        let full_text_bounds = view
            .read(cx)
            .rendered_texts
            .borrow()
            .iter()
            .find(|b| b.item_id == 5001)
            .expect("full text bounds")
            .bounds;
        assert!(
            full_text_bounds.size.width > px(500.0),
            "expected full-width text > 500px, got {:?}",
            full_text_bounds.size.width
        );

        // Upper bound clamping check.
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(5000.0),
                    tool_max_width: Some(5000.0),
                },
                cx,
            );
        });
        assert_eq!(
            view.read(cx).layout_widths,
            ChatLayoutWidths {
                text_max_width: Some(MAX_CHAT_CONTENT_WIDTH),
                tool_max_width: Some(MAX_CHAT_CONTENT_WIDTH),
            }
        );
    });
}

#[gpui::test]
fn test_markdown_table_layout_tool_width_and_2d_selection(cx: &mut TestAppContext) {
    use crate::chat_view::ChatLayoutWidths;
    use crate::model::{AuthorRole, BlockKind, ChatBlockItem};
    use crate::selection::hit_test_blocks;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        // Narrow table: should shrink-wrap cleanly instead of stretching across tool_max_width.
        v.model.items.push(ChatBlockItem {
            id: 6001,
            kind: BlockKind::Table,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: false,
            markdown: "| Key | Val |\n| :--- | ---: |\n| alpha | 10 |\n| beta | 200 |".into(),
            raw_text: String::new(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        // Wide 10-col table: should use tool_max_width (620px) and scroll horizontally without
        // crushing columns into tiny slivers.
        v.model.items.push(ChatBlockItem {
            id: 6002,
            kind: BlockKind::Table,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: false,
            markdown: "| C1 | C2 | C3 | C4 | C5 | C6 | C7 | C8 | C9 | C10 |\n|---|---|---|---|---|---|---|---|---|---|\n| alpha_one | beta_two | gamma_three | delta_four | epsilon_five | zeta_six | eta_seven | theta_eight | iota_nine | kappa_ten |".into(),
            raw_text: String::new(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        // Long-description table: prose cells wrap cleanly around max_w(420px) without forcing scroll.
        v.model.items.push(ChatBlockItem {
            id: 6003,
            kind: BlockKind::Table,
            turn_id: 1,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: true,
            markdown: format!(
                "| Setting | Description |\n|---|---|\n| `tool_width` | {} |",
                "Controls max width for tables and code blocks ".repeat(4).trim()
            ),
            raw_text: String::new(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        });
        v.layout_widths = ChatLayoutWidths {
            text_max_width: Some(380.0),
            tool_max_width: Some(620.0),
        }
        .clamped();
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });

    let (wide_c1_center, wide_c10_left_before) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);

        let blocks = view.read(cx).rendered_texts.borrow().clone();
        let narrow_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6001).collect();
        assert_eq!(narrow_cells.len(), 6);

        let narrow_min_x = narrow_cells
            .iter()
            .map(|b| b.bounds.left())
            .min()
            .expect("min x");
        let narrow_max_x = narrow_cells
            .iter()
            .map(|b| b.bounds.right())
            .max()
            .expect("max x");
        assert!(
            narrow_max_x - narrow_min_x < px(240.0),
            "narrow table should shrink-wrap, got span {:?}",
            narrow_max_x - narrow_min_x
        );
        assert!(narrow_cells[1].bounds.left() > narrow_cells[0].bounds.right());
        assert!(narrow_cells[3].bounds.left() > narrow_cells[2].bounds.right());
        assert!(
            (narrow_cells[1].bounds.right() - narrow_cells[5].bounds.right()).abs() <= px(2.0),
            "right-aligned cells should share right edge: {:?} vs {:?}",
            narrow_cells[1].bounds,
            narrow_cells[5].bounds
        );

        // 2D hit-testing: clicking inside col 1 ("10") selects col 1, NOT col 0 ("alpha")!
        let col1_center = narrow_cells[3].bounds.center();
        let hit = hit_test_blocks(&blocks, col1_center).expect("hit col 1");
        assert_eq!(hit.item_id, 6001);
        assert!(
            hit.offset >= narrow_cells[3].base_offset
                && hit.offset <= narrow_cells[3].base_offset + narrow_cells[3].plain.len(),
            "hit should land in cell 3 ('10'), got offset {}",
            hit.offset
        );

        // Wide 10-col table preserves readable single-line cell widths (> 620px total) inside scroll viewport.
        let wide_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6002).collect();
        assert_eq!(wide_cells.len(), 20);
        let wide_span = wide_cells
            .iter()
            .map(|b| b.bounds.right())
            .max()
            .expect("max")
            - wide_cells
                .iter()
                .map(|b| b.bounds.left())
                .min()
                .expect("min");
        assert!(
            wide_span > px(700.0),
            "10-col table grid should keep natural column widths and scroll, got span {:?}",
            wide_span
        );
        assert!(
            wide_cells[10].bounds.size.height < px(24.0),
            "wide table cell should not crush-wrap, got height {:?}",
            wide_cells[10].bounds.size.height
        );

        // Long prose cell wraps cleanly around max_w(420px).
        let wrapped_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6003).collect();
        assert_eq!(wrapped_cells.len(), 4);
        assert!(
            wrapped_cells[3].bounds.size.width <= px(421.0),
            "long prose cell should wrap within 420px, got {:?}",
            wrapped_cells[3].bounds.size.width
        );
        assert!(
            wrapped_cells[3].bounds.size.height > px(30.0),
            "long prose cell should wrap across multiple lines, got {:?}",
            wrapped_cells[3].bounds.size.height
        );

        // Search finds matches across table cells.
        view.update(cx, |v, cx| {
            v.search.open = true;
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("beta", cx));
        });

        (wide_cells[0].bounds.center(), wide_cells[9].bounds.left())
    });

    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let search_res = v.search.results.as_ref().expect("table search results");
        assert_eq!(search_res.matches.len(), 2);
        assert_eq!(search_res.matches[0].item_idx, 0);
        assert_eq!(search_res.matches[1].item_idx, 1);
    });

    // Horizontal wheel event over the 10-col table scrolls it horizontally (proving the frame is
    // narrower than the grid content due to tool_max_width clamping).
    cx.simulate_event(gpui::ScrollEvent {
        position: wide_c1_center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let blocks = view.read(cx).rendered_texts.borrow();
        let wide_c10_left_after = blocks
            .iter()
            .filter(|b| b.item_id == 6002)
            .nth(9)
            .expect("C10")
            .bounds
            .left();
        assert!(
            wide_c10_left_after < wide_c10_left_before - px(50.),
            "horizontal scroll should shift wide table cells left: before={:?}, after={:?}",
            wide_c10_left_before,
            wide_c10_left_after
        );
    });

    // Mouse selection across columns + Copy produces clean TSV.
    let (start_pt, end_pt) = view.read_with(cx, |v, _| {
        let blocks = v.rendered_texts.borrow();
        let narrow_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6001).collect();
        let p0 = gpui::Point::new(
            narrow_cells[2].bounds.left() + px(1.),
            narrow_cells[2].bounds.center().y,
        );
        let p1 = gpui::Point::new(
            narrow_cells[5].bounds.right() + px(2.),
            narrow_cells[5].bounds.center().y,
        );
        (p0, p1)
    });
    cx.simulate_mouse_down(
        start_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(end_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(end_pt, gpui::MouseButton::Left, gpui::Modifiers::default());

    let selected_tsv = view.read_with(cx, |v, _| {
        v.selection
            .map(|s| s.extract_text(&v.model.items))
            .unwrap_or_default()
    });
    assert_eq!(selected_tsv, "alpha\t10\nbeta\t200");

    // Inline quote draft can be opened from table selection and renders below the table card.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).inline_quote_drafts.len(), 1);
        assert_eq!(
            view.read(cx).inline_quote_drafts[0].selected_text,
            "alpha\t10\nbeta\t200"
        );
    });
}

#[gpui::test]
fn test_image_viewer_modal_from_prompt_input_zoom_pan_copy_and_remove_button(
    cx: &mut TestAppContext,
) {
    use crate::image_viewer::ZoomMode;
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, cx) = cx.add_window_view(ChatView::new);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img = image::RgbaImage::from_pixel(2400, 1800, image::Rgba([45, 130, 210, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // 1. Insert into PromptInput and verify clicking "x" removes without opening viewer.
    let first_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
        });
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::text_input::take_recorded_image_bounds()[0]
    });

    let rm_pt = gpui::point(first_bounds.right() - px(10.), first_bounds.top() + px(10.));
    cx.simulate_click(rm_pt, gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(
            v.image_viewer.is_none(),
            "clicking remove must not open viewer"
        );
        assert!(
            v.input_state.read(cx).images().is_empty(),
            "image should be removed"
        );
    });

    // 2. Re-insert and click the thumbnail body to open the viewer.
    let thumb_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
        });
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::text_input::take_recorded_image_bounds()[0]
    });

    cx.simulate_click(thumb_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let viewer = view.read_with(cx, |v, _| {
        v.image_viewer.clone().expect("viewer should be open")
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.natural_size(), (1568, 1176));
        assert_eq!(m.zoom_mode(), ZoomMode::Fit);
        assert!(m.current_scale() < 1.0);
    });

    // 3. Keyboard zoom: +, -, 1 (1:1), 0 (Fit), and Cmd+C copy.
    cx.simulate_keystrokes("=");
    viewer.read_with(cx, |m, _| {
        assert!(matches!(m.zoom_mode(), ZoomMode::Custom(_)));
    });
    cx.simulate_keystrokes("1");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.zoom_mode(), ZoomMode::Custom(1.0));
    });

    // Drag to pan while at 1:1 (1200x900 > default test window stage).
    let drag_start = gpui::point(px(300.), px(300.));
    let drag_end = gpui::point(px(360.), px(330.));
    cx.simulate_mouse_down(
        drag_start,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        drag_end,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        drag_end,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    viewer.read_with(cx, |m, _| {
        assert!(
            m.pan().x.abs() > 1.0 || m.pan().y.abs() > 1.0,
            "drag should pan zoomed image"
        );
    });

    // Scroll wheel zooms around cursor.
    let before_scroll_scale = viewer.read_with(cx, |m, _| m.current_scale());
    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(380.), px(320.)),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 2.0)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    viewer.read_with(cx, |m, _| {
        assert!(
            m.current_scale() > before_scroll_scale,
            "scroll up should zoom in"
        );
    });

    // Copy image to clipboard.
    cx.simulate_keystrokes("cmd-c");
    viewer.read_with(cx, |m, _| {
        assert!(m.is_copied());
    });
    let clip = cx
        .update(|_, cx| cx.read_from_clipboard())
        .expect("clipboard item");
    assert!(matches!(
        clip.entries().first(),
        Some(gpui::ClipboardEntry::Image(_))
    ));

    // Reset to Fit with "0" then close with Escape.
    cx.simulate_keystrokes("0");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.zoom_mode(), ZoomMode::Fit);
        assert_eq!(m.pan(), gpui::Point::default());
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.image_viewer.is_none(), "Escape should close image viewer");
    });
}

#[gpui::test]
fn test_image_viewer_modal_from_chat_message_and_external_mode(cx: &mut TestAppContext) {
    use crate::image_viewer::OpenImageViewerRequested;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, cx) = cx.add_window_view(ChatView::new);

    let img = image::RgbaImage::from_pixel(800, 600, image::Rgba([210, 90, 60, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let chat_img_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
        });
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1);
        bounds[0]
    });

    // Click submitted chat image -> opens fallback modal.
    cx.simulate_click(chat_img_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, cx| {
        let viewer = v
            .image_viewer
            .as_ref()
            .expect("chat image should open viewer");
        assert_eq!(viewer.read(cx).natural_size(), (800, 600));
    });

    // Clicking backdrop outside the image frame closes the modal.
    cx.simulate_click(gpui::point(px(16.), px(120.)), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.image_viewer.is_none(),
            "clicking backdrop should close viewer"
        );
    });

    // External mode emits OpenImageViewerRequested instead of opening local viewer.
    let captured: Arc<Mutex<Vec<OpenImageViewerRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = captured.clone();
    let _sub = cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_external_image_viewer(true, cx);
        });
        cx.subscribe(&view, move |_, ev: &OpenImageViewerRequested, _| {
            captured_ref.lock().expect("lock").push(ev.clone());
        })
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_click(chat_img_bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.image_viewer.is_none(),
            "external mode must not open local modal"
        );
    });
    let events = captured.lock().expect("lock");
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].width, events[0].height), (800, 600));
}

#[gpui::test]
fn test_inline_chat_image_zoom_gestures_and_pill_remeasure_chat_flow(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });

    let img = image::RgbaImage::from_pixel(640, 480, image::Rgba([60, 140, 220, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // Seed several earlier messages so list is scrollable, plus an image and a following reply.
    let (img_item_id, follow_ix) = cx.update(|window, cx| {
        let res = view.update(cx, |v, cx| {
            let sid = SessionId::new("s-inline-zoom");
            for i in 0..8 {
                let (_, mut ops) =
                    v.model
                        .begin_user_parts_and_agent_turn(&[text_input::PromptPart::Text(format!(
                            "Earlier message #{i} with enough lines\nline 2\nline 3"
                        ))]);
                ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(format!("Earlier reply #{i}\nmore text\nthird line")),
                    ))),
                )));
                ops.extend(v.model.finish_acp_turn("end_turn"));
                v.apply_ops(ops);
            }

            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Message below the image"),
                ))),
            ));
            v.apply_ops(ops);
            let finish_ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(finish_ops);
            let img_id = v
                .model
                .items
                .iter()
                .rev()
                .find(|b| b.kind == crate::model::BlockKind::Image)
                .expect("image item")
                .id;
            let follow_ix = v.model.items.len() - 1;
            (img_id, follow_ix)
        });
        window.draw(cx).clear(cx);
        res
    });

    let (base_bounds, _follow_row_before) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let img_b = crate::text_input::take_recorded_image_bounds()
            .pop()
            .expect("image bounds");
        let row_b = view
            .read(cx)
            .row_bounds(follow_ix)
            .expect("follow row bounds");
        (img_b, row_b)
    });

    // 1. Plain ScrollEvent over the image scrolls the chat list and does NOT zoom the image.
    let scroll_top_before = view.read_with(cx, |v, _| v.list_state.logical_scroll_top());
    cx.simulate_event(gpui::ScrollEvent {
        position: base_bounds.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 2.0)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let after_plain_scroll = crate::text_input::take_recorded_image_bounds()
            .pop()
            .expect("image bounds after plain scroll");
        assert!(
            (f32::from(after_plain_scroll.size.width) - f32::from(base_bounds.size.width)).abs()
                <= 1.0,
            "plain scroll must not zoom inline image"
        );
        let v = view.read(cx);
        assert!(
            (v.inline_image_zoom(img_item_id) - 1.0).abs() < 0.001,
            "plain scroll must keep zoom at 1.0"
        );
        assert_ne!(
            v.list_state.logical_scroll_top(),
            scroll_top_before,
            "plain scroll over image must scroll chat list"
        );
        // Scroll back to bottom so the image and following row are both in view.
        view.update(cx, |v, _| v.scroll_to_end());
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
    });

    let (img_before_zoom, follow_before_zoom) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        (
            crate::text_input::take_recorded_image_bounds()
                .pop()
                .expect("img bounds"),
            view.read(cx).row_bounds(follow_ix).expect("follow row"),
        )
    });

    // 2. Cmd+Scroll over the image zooms it in place and pushes the following message row down.
    cx.simulate_event(gpui::ScrollEvent {
        position: img_before_zoom.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
        modifiers: gpui::Modifiers {
            platform: true,
            ..gpui::Modifiers::default()
        },
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    let (img_after_cmd_scroll, follow_after_cmd_scroll) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        (
            crate::text_input::take_recorded_image_bounds()
                .pop()
                .expect("zoomed img bounds"),
            view.read(cx)
                .row_bounds(follow_ix)
                .expect("follow row after zoom"),
        )
    });

    assert!(
        img_after_cmd_scroll.size.width > img_before_zoom.size.width + px(20.),
        "Cmd+Scroll should widen inline image: before={:?}, after={:?}",
        img_before_zoom.size,
        img_after_cmd_scroll.size
    );
    assert!(
        img_after_cmd_scroll.size.height > img_before_zoom.size.height + px(15.),
        "Cmd+Scroll should heighten inline image: before={:?}, after={:?}",
        img_before_zoom.size,
        img_after_cmd_scroll.size
    );
    assert!(
        follow_after_cmd_scroll.origin.y > follow_before_zoom.origin.y + px(10.)
            || img_after_cmd_scroll.origin.y < img_before_zoom.origin.y - px(10.),
        "growing inline image should remeasure chat list layout cleanly"
    );

    // 3. Trackpad PinchEvent zooms further.
    let zoom_before_pinch = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    cx.simulate_event(gpui::PinchEvent {
        position: img_after_cmd_scroll.center(),
        delta: 0.25,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    let img_after_pinch = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::text_input::take_recorded_image_bounds()
            .pop()
            .expect("pinched img bounds")
    });
    let zoom_after_pinch = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    assert!(zoom_after_pinch > zoom_before_pinch);

    // 4. Clicking the {pct}% reset pill restores 100% size without opening ImageViewerModal.
    let reset_pt = gpui::point(
        img_after_pinch.right() - px(44.),
        img_after_pinch.bottom() - px(17.),
    );
    cx.simulate_click(reset_pt, gpui::Modifiers::default());
    cx.run_until_parked();
    let (img_after_reset, follow_row_after_reset) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        (
            crate::text_input::take_recorded_image_bounds()
                .pop()
                .expect("reset img bounds"),
            view.read(cx)
                .row_bounds(follow_ix)
                .expect("follow row after reset"),
        )
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.image_viewer.is_none(),
            "zoom pill click must not open modal"
        );
        assert!(
            (v.inline_image_zoom(img_item_id) - 1.0).abs() < 0.001,
            "reset pill should restore zoom to 1.0"
        );
    });
    assert!(
        (f32::from(img_after_reset.size.width) - f32::from(base_bounds.size.width)).abs() <= 1.0,
        "reset should restore base image width: base={:?}, reset={:?}",
        base_bounds.size,
        img_after_reset.size
    );
    assert!(
        (f32::from(follow_row_after_reset.origin.y) - f32::from(follow_before_zoom.origin.y)).abs()
            <= 2.0,
        "reset should restore following row y: before={:?}, after={:?}",
        follow_before_zoom.origin.y,
        follow_row_after_reset.origin.y
    );

    // 4b. Hovering reveals pill and clicking + then - zooms in and snaps back to 1.0.
    let plus_pt = gpui::point(
        img_after_reset.right() - px(17.),
        img_after_reset.bottom() - px(17.),
    );
    cx.simulate_mouse_move(plus_pt, None, gpui::Modifiers::default());
    cx.simulate_click(plus_pt, gpui::Modifiers::default());
    let img_after_plus = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::text_input::take_recorded_image_bounds()
            .pop()
            .expect("img bounds after +")
    });
    let zoom_after_plus = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    assert!(
        (zoom_after_plus - 1.25).abs() < 0.02,
        "+ pill click should step zoom to ~1.25, got {zoom_after_plus}"
    );
    assert!(img_after_plus.size.width > img_after_reset.size.width + px(20.));

    let minus_pt = gpui::point(
        img_after_plus.right() - px(74.),
        img_after_plus.bottom() - px(17.),
    );
    cx.simulate_mouse_move(minus_pt, None, gpui::Modifiers::default());
    cx.simulate_click(minus_pt, gpui::Modifiers::default());
    let img_after_minus = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::text_input::take_recorded_image_bounds()
            .pop()
            .expect("img bounds after -")
    });
    view.read_with(cx, |v, _| {
        assert!(v.image_viewer.is_none(), "pill buttons must not open modal");
        assert!(
            (v.inline_image_zoom(img_item_id) - 1.0).abs() < 0.001,
            "- pill click from 1.25 should snap back to 1.0"
        );
    });
    let _ = img_after_minus;

    // 5. Clicking the image body still opens ImageViewerModal.
    cx.simulate_click(img_after_reset.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, cx| {
        let viewer = v
            .image_viewer
            .as_ref()
            .expect("image body click opens modal");
        assert_eq!(viewer.read(cx).natural_size(), (640, 480));
    });
}

#[gpui::test]
fn test_prompt_input_inline_image_zoom_grows_composer_without_opening_modal(
    cx: &mut TestAppContext,
) {
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });

    let img = image::RgbaImage::from_pixel(400, 300, image::Rgba([90, 180, 120, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let (thumb_before, composer_h_before, img_id) = cx.update(|window, cx| {
        let img_id = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
                input.images()[0].id
            })
        });
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds()[0];
        let comp_h = view
            .read(cx)
            .row_bounds(0)
            .expect("composer row bounds")
            .size
            .height;
        (bounds, comp_h, img_id)
    });

    // 1. Pinch-to-zoom inside PromptInput enlarges the thumbnail and composer row without opening modal.
    cx.simulate_event(gpui::PinchEvent {
        position: thumb_before.center(),
        delta: 0.4,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    let (thumb_after_pinch, composer_h_after) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds()[0];
        let comp_h = view
            .read(cx)
            .row_bounds(0)
            .expect("composer row bounds")
            .size
            .height;
        (bounds, comp_h)
    });

    assert!(
        thumb_after_pinch.size.width > thumb_before.size.width + px(30.),
        "pinch should grow prompt thumbnail: before={:?}, after={:?}",
        thumb_before.size,
        thumb_after_pinch.size
    );
    assert!(
        composer_h_after > composer_h_before + px(20.),
        "composer row should remeasure taller: before={:?}, after={:?}",
        composer_h_before,
        composer_h_after
    );
    view.read_with(cx, |v, cx| {
        assert!(v.image_viewer.is_none());
        assert!(v.input_state.read(cx).image_zoom(img_id) > 1.2);
    });

    // 2. Clicking reset pill on prompt thumbnail restores 100% without opening modal.
    let reset_pt = gpui::point(
        thumb_after_pinch.right() - px(44.),
        thumb_after_pinch.bottom() - px(17.),
    );
    cx.simulate_click(reset_pt, gpui::Modifiers::default());
    cx.run_until_parked();
    let thumb_after_reset = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::text_input::take_recorded_image_bounds()[0]
    });
    view.read_with(cx, |v, cx| {
        assert!(v.image_viewer.is_none());
        assert!((v.input_state.read(cx).image_zoom(img_id) - 1.0).abs() < 0.001);
    });
    assert!(
        (f32::from(thumb_after_reset.size.width) - f32::from(thumb_before.size.width)).abs() <= 1.0
    );

    // 3. Clicking the thumbnail body still opens ImageViewerModal.
    cx.simulate_click(thumb_after_reset.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.image_viewer.is_some());
    });
}

#[gpui::test]
fn test_inline_image_zoom_pill_auto_hides_after_one_second(cx: &mut TestAppContext) {
    use std::io::Cursor;
    use std::time::Duration;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });

    let img = image::RgbaImage::from_pixel(640, 480, image::Rgba([60, 140, 220, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // Seed one submitted chat image and one prompt-input image.
    let (chat_img_id, prompt_img_id) = cx.update(|window, cx| {
        let res = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
            let chat_img_id = v
                .model
                .items
                .iter()
                .rev()
                .find(|b| b.kind == crate::model::BlockKind::Image)
                .expect("chat image item")
                .id;
            let prompt_img_id = v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::Png,
                    window,
                    cx,
                );
                input.images()[0].id
            });
            (chat_img_id, prompt_img_id)
        });
        window.draw(cx).clear(cx);
        res
    });

    let (chat_bounds, prompt_bounds) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds();
        assert_eq!(
            bounds.len(),
            2,
            "expected chat image and prompt image bounds"
        );
        (bounds[0], bounds[1])
    });

    view.read_with(cx, |v, cx| {
        assert!(!v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(
            !v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 1. Pinch-to-zoom shows the pill immediately on both images.
    cx.simulate_event(gpui::PinchEvent {
        position: chat_bounds.center(),
        delta: 0.12,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.simulate_event(gpui::PinchEvent {
        position: prompt_bounds.center(),
        delta: 0.12,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    let (chat_bounds_after, prompt_bounds_after) = cx.update(|window, cx| {
        crate::text_input::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::text_input::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 2);
        (bounds[0], bounds[1])
    });
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom(chat_img_id) > 1.1);
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(v.input_state.read(cx).image_zoom(prompt_img_id) > 1.1);
        assert!(
            v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 2. Before 1 second elapses (800ms), both pills remain visible.
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(
            v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 3. Another zoom resets the 1-second timer: 500ms later (1300ms after first zoom) still visible.
    cx.simulate_event(gpui::PinchEvent {
        position: chat_bounds_after.center(),
        delta: 0.1,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.simulate_event(gpui::PinchEvent {
        position: prompt_bounds_after.center(),
        delta: 0.1,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(
            v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 4. After 1 second without further zooming (+600ms => 1100ms since last zoom), pills hide while zoom stays applied.
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom(chat_img_id) > 1.18);
        assert!(!v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(v.input_state.read(cx).image_zoom(prompt_img_id) > 1.18);
        assert!(
            !v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 5. Explicit reset clears zoom and hides pill immediately.
    view.update(cx, |v, cx| {
        v.zoom_inline_image_by(chat_img_id, 1.1, 0.0, cx);
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        v.reset_inline_image_zoom(chat_img_id, cx);
        assert!(!v.inline_image_zoom_pill_visible(chat_img_id));
        assert!((v.inline_image_zoom(chat_img_id) - 1.0).abs() < 0.001);

        v.input_state.update(cx, |input, cx| {
            input.zoom_image_by(prompt_img_id, 1.1, 0.0, cx);
            assert!(input.image_zoom_pill_visible(prompt_img_id));
            input.reset_image_zoom(prompt_img_id, cx);
            assert!(!input.image_zoom_pill_visible(prompt_img_id));
            assert!((input.image_zoom(prompt_img_id) - 1.0).abs() < 0.001);
        });
    });
}
