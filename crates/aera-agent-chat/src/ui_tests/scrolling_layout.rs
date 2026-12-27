use gpui::{
    Focusable as _, ListOffset, Pixels, TestAppContext, TestBackgroundExecutorExt as _, px,
};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::model::BlockKind;
use crate::text_input;

#[gpui::test]
fn test_gpui_chat_renders_scrolls_and_toggles_group(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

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
            .position(|b| b.kind() == BlockKind::ToolGroup && b.tool_title() == "Worked (9 shells)")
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

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let (first_pt, second_pt) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let vp = view.read(cx).list_state.viewport_bounds();
        let blocks = view.read(cx).selection_state.rendered_texts.borrow();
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
        let sel = view
            .read(cx)
            .selection_state
            .selection
            .expect("selection should be active");
        assert_ne!(sel.anchor.item_id, sel.focus.item_id);
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|_, cx| {
        let clip = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text())
            .expect("clipboard should contain copied selection");
        assert!(
            clip.contains('\n'),
            "expected multi-block clipboard text, got: {clip:?}"
        );
    });

    // A simple click + release followed by moving the mouse (without holding button)
    // must collapse the old selection to a caret and NOT drag-select on subsequent hover movement.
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
    let caret_after_click = cx.update(|_, cx| view.read(cx).selection_state.selection);
    assert!(
        caret_after_click.is_some_and(|s| s.is_empty()),
        "single click must place a collapsed caret"
    );
    cx.simulate_mouse_move(second_pt, None, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.selection_state.is_selecting);
        assert_eq!(
            v.selection_state.selection, caret_after_click,
            "moving mouse without holding button must not drag-select text"
        );
        assert!(!v.has_non_empty_selection());
    });
}

#[gpui::test]
fn test_double_click_and_drag_selects_by_words(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let (p1, p2) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let blocks = view.read(cx).selection_state.rendered_texts.borrow();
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
        let sel = view
            .read(cx)
            .selection_state
            .selection
            .expect("word selection active");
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

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let (start_pt, above_vp, below_vp, scroll_before_up) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let blocks = view.read(cx).selection_state.rendered_texts.borrow();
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

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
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
            .rposition(|b| b.kind() == BlockKind::ToolGroup && b.tool_title() == "Worked (1 think)")
            .expect("expected a ToolGroup containing the thought near the bottom")
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(thought_ix, cx));
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).scroll.last_render_sticky.is_sticking,
            "sticky avatar must not disappear on frame 1 right after expanding ToolGroup"
        );
        let think_call_ix = thought_ix + 1;
        assert_eq!(
            view.read(cx).model.items[think_call_ix]
                .as_tool_call()
                .map(|t| t.badge),
            Some(crate::model::ToolBadge::Think),
            "expanded group should reveal the Think tool call"
        );
        view.update(cx, |v, cx| v.toggle_expanded(think_call_ix, cx));
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).scroll.last_render_sticky.is_sticking,
            "sticky avatar must not disappear on frame 1 right after toggling Think tool call"
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sticky = view.read(cx).compute_sticky_avatar();
        assert!(
            sticky.is_sticking,
            "sticky avatar must remain active after toggling Think near bottom"
        );
        assert_eq!(view.read(cx).scroll.last_render_sticky, sticky);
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

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| v.append_stress_tools(1000, cx));
        window.draw(cx).clear(cx);

        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .rposition(|b| b.kind() == BlockKind::ToolGroup)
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

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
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
        assert!(v.overlays.toast.is_none());
    });
}

#[gpui::test]
fn test_expand_and_collapse_short_chat_tool_group_has_no_scroll_jump_or_top_void(
    cx: &mut TestAppContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut model = crate::model::ChatSessionModel::default();
        let sid = model.session_id.clone();
        model.begin_user_and_agent_turn("check short chat");
        for i in 0..24 {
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
        view.scroll.is_top_aligned = true;
        view
    });
    let cx = &mut cx;

    let group_ix = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).current_scroll_y(), px(0.));
        view.read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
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

    let (view, mut cx) = cx.add_window_view(|window, cx| {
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
        view.scroll.is_top_aligned = true;
        view
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
            .expect("tool group present");
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);

        let sl_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "sl-1")
            .expect("single-line tool call present");
        let ml_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "ml-1")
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
fn test_sticky_avatar_does_not_flash_over_tall_queued_composer_on_agent_splice(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, SessionNotification, SessionUpdate, TextContent, ToolCall, ToolCallStatus,
        ToolKind,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Start streaming turn and add a tool call + 20 queued prompts so composer exceeds viewport height.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-1", "read file")
                            .kind(ToolKind::Read)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );
            for i in 0..20 {
                v.input_state.update(cx, |input, cx| {
                    input.set_value(format!("queued {i}"), cx);
                });
                v.submit_input(cx);
            }
        });
        window.draw(cx).clear(cx);
        // Second draw lets ListAlignment::Bottom transition settle.
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let composer_ix = v.model.items.len();
        let vp = v.list_state.viewport_bounds();
        let composer_b = v.row_bounds(composer_ix).expect("composer bounds");
        assert!(
            composer_b.origin.y < vp.origin.y,
            "tall queued composer must extend above viewport top: composer={:?}, vp={:?}",
            composer_b.origin.y,
            vp.origin.y
        );
        assert!(
            !v.compute_sticky_avatar().is_sticking,
            "sticky avatar must be inactive while composer covers sticky_top"
        );
    });

    // Append a new Agent text block (splice before composer_row): sticky must NOT flash before or after draw.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(
                        agent_client_protocol::v1::schema::ContentChunk::new(ContentBlock::Text(
                            TextContent::new("streamed reply chunk"),
                        )),
                    ),
                )),
                cx,
            );
        });
        assert!(
            !view.read(cx).compute_sticky_avatar().is_sticking,
            "sticky avatar must not flash on frame 1 immediately after splicing an Agent block"
        );
        window.draw(cx).clear(cx);
        assert!(
            !view.read(cx).scroll.last_render_sticky.is_sticking,
            "last_render_sticky must remain inactive during draw"
        );
        assert!(
            !view.read(cx).compute_sticky_avatar().is_sticking,
            "sticky avatar must remain inactive after draw"
        );
    });
}

#[gpui::test]
fn test_queue_auto_dispatch_preserves_scrolled_up_position(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Start a streaming turn and enqueue 12 follow-up prompts while at the bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);
            for i in 0..12 {
                v.input_state.update(cx, |input, cx| {
                    input.set_value(format!("queued {i}"), cx);
                });
                v.submit_input(cx);
            }
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(view.read(cx).is_at_bottom());
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 12);
    });

    // Scroll up into earlier chat history.
    let (saved_top, saved_scroll_y) = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 4,
                offset_in_item: px(12.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.is_at_bottom(),
            "user scrolled up into history must leave bottom"
        );
        (v.list_state.logical_scroll_top(), v.current_scroll_y())
    });

    // Active turn finishes -> auto-dispatches first queued prompt.
    // Viewport must stay at the user's scrolled-up history position instead of jumping to bottom.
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
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 11);
        assert!(v.model.is_streaming);
        assert!(
            !v.is_at_bottom(),
            "auto-dispatching queued prompt must not yank scrolled-up user to bottom"
        );
        assert_eq!(
            v.list_state.logical_scroll_top(),
            saved_top,
            "logical scroll top must stay on the history item user was reading"
        );
        assert!(
            (v.current_scroll_y() - saved_scroll_y).abs() <= px(1.),
            "scroll_y shifted on auto-dispatch: before={saved_scroll_y:?}, after={:?}",
            v.current_scroll_y()
        );
    });

    // When the user IS pinned at the bottom, auto-dispatch continues following the bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).is_at_bottom());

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
        assert_eq!(v.queue.queued_prompts.len(), 10);
        assert!(
            v.is_at_bottom(),
            "auto-dispatch while already at bottom must stay pinned to bottom"
        );
    });
}

#[gpui::test]
fn test_clicking_file_link_emits_open_file_requested_and_ignores_empty_gap(
    cx: &mut TestAppContext,
) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };
    use gpui::MouseButton;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;
    let emitted: Rc<RefCell<Vec<crate::OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let emitted_cb = emitted.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &crate::OpenFileRequested, _| {
            emitted_cb.borrow_mut().push(ev.clone());
        })
        .detach();
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("show link", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(
                            "[theme_adapters.rs](file:///tmp/demo/theme_adapters.rs#L171-L192)",
                        ),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (link_pos, gap_pos) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let blocks = v.selection_state.rendered_texts.borrow();
        let blk = blocks
            .iter()
            .rev()
            .find(|b| {
                b.links
                    .iter()
                    .any(|l| l.url == "file:///tmp/demo/theme_adapters.rs#L171-L192")
            })
            .expect("rendered link block");
        let link = &blk.links[0];
        let mut mid = link.range.start + (link.range.len() / 2);
        while !blk.plain.is_char_boundary(mid) {
            mid += 1;
        }
        let pos = blk
            .layout
            .position_for_index(mid)
            .expect("link glyph position");
        let link_point = gpui::point(pos.x + px(2.0), pos.y + px(8.0));
        let gap_point = gpui::point(blk.bounds.left() + px(2.0), blk.bounds.top() - px(6.0));
        (link_point, gap_point)
    });

    // Clicking empty space above the block must not falsely trigger the link at offset 0.
    cx.simulate_mouse_down(gap_pos, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(gap_pos, MouseButton::Left, gpui::Modifiers::default());
    assert!(emitted.borrow().is_empty());

    // Hovering directly over the link sets hovered_link, and clicking emits OpenFileRequested.
    cx.simulate_mouse_move(link_pos, None, gpui::Modifiers::default());
    assert_eq!(
        view.read_with(cx, |v, _| v.selection_state.hovered_link.clone()),
        Some("file:///tmp/demo/theme_adapters.rs#L171-L192".to_string())
    );
    cx.simulate_mouse_down(link_pos, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(link_pos, MouseButton::Left, gpui::Modifiers::default());
    assert_eq!(
        *emitted.borrow(),
        vec![crate::OpenFileRequested {
            path: "/tmp/demo/theme_adapters.rs".to_string(),
            line: Some(171),
        }]
    );
}

#[gpui::test]
fn test_wrapped_line_boundary_selection_paints_only_second_visual_line(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    use crate::acp_client::AcpEvent;
    use crate::chat_view::ChatLayoutWidths;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(360.0),
                    tool_max_width: None,
                },
                cx,
            );
            v.input_state.update(cx, |input, cx| {
                input.set_value("check wrap", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(
                            "- Проверяем `codesign --verify --deep --strict` (и можно сверять `TeamIdentifier` — тогда подменить бинарь на другой и всё равно запустить приложение)",
                        ),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    cx.update(|_window, cx| {
        let v = view.read(cx);
        let blocks = v.selection_state.rendered_texts.borrow();
        let blk = blocks
            .iter()
            .rev()
            .find(|b| b.plain.contains("TeamIdentifier"))
            .expect("rendered wrapped block");
        let lines = blk.layout.line_layouts();
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        let first_wb = line
            .wrap_boundaries
            .first()
            .expect("long paragraph must soft-wrap onto at least 2 visual lines");
        let wrap_idx = line.unwrapped_layout.runs[first_wb.run_ix].glyphs[first_wb.glyph_ix].index;
        let word_range = crate::selection::word_range_at(&blk.plain, wrap_idx);
        assert!(
            word_range.start == wrap_idx,
            "expected wrapped line to start at a word boundary: wrap_idx={wrap_idx}, word_range={word_range:?}"
        );

        let line_h = blk.layout.line_height();
        let mut rects = Vec::new();
        crate::selection::for_each_text_range_rect(&blk.layout, blk.bounds, &word_range, |r| {
            rects.push(r);
        });
        assert_eq!(
            rects.len(),
            1,
            "selecting the first word on a wrapped line must emit only 1 rect, got {rects:?}"
        );
        assert!(
            (rects[0].top() - (blk.bounds.top() + line_h)).abs() < px(1.0),
            "rect must land on visual line 1, not visual line 0: rect={:?}, bounds={:?}, line_h={:?}",
            rects[0],
            blk.bounds,
            line_h
        );
    });
}

#[gpui::test]
fn test_expand_streaming_short_chat_tool_group_preserves_scroll_position(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        SessionNotification, SessionUpdate, ToolCall, ToolCallStatus, ToolKind,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state = crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Top, px(100.))
            .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Submit a prompt and stream 40 collapsed tool calls so chat fits in viewport (`is_top_aligned`)
    // while still actively streaming (`working (40 tools)`).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("optimize allocations", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            for i in 0..50 {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::ToolCall(
                            ToolCall::new(format!("stream-tc-{i}"), format!("read file_{i}.rs"))
                                .kind(ToolKind::Read)
                                .status(ToolCallStatus::Completed),
                        ),
                    )),
                    cx,
                );
            }
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (group_ix, header_y_before) = cx.update(|_window, cx| {
        let v = view.read(cx);
        assert!(v.scroll.is_top_aligned, "short chat must start top-aligned");
        assert!(v.model.is_streaming, "agent turn must still be streaming");
        assert_eq!(v.current_scroll_y(), px(0.));
        let group_ix = v
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
            .expect("working ToolGroup present");
        let y = v.row_bounds(group_ix).expect("group bounds").origin.y;
        (group_ix, y)
    });

    // Expanding `working (...)` must transition to bottom alignment WITHOUT jumping to the bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.scroll.is_top_aligned, "expanded list overflows viewport");
        assert_eq!(
            v.current_scroll_y(),
            px(0.),
            "expanding working group must keep scroll at top, not jump to bottom"
        );
        assert_eq!(v.list_state.logical_scroll_top().item_ix, 0);
        let header_y_after = v.row_bounds(group_ix).expect("group bounds after").origin.y;
        assert!(
            (header_y_after - header_y_before).abs() <= px(1.),
            "group header moved: before={header_y_before:?}, after={header_y_after:?}"
        );
    });

    // Subsequent streamed tool calls must also leave the user's scroll position undisturbed.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::ToolCall(
                        ToolCall::new("stream-tc-next", "read tail.rs")
                            .kind(ToolKind::Read)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.current_scroll_y(),
            px(0.),
            "new streaming items after user expanded group must not yank scroll to bottom"
        );
    });
}

#[gpui::test]
fn test_expand_worked_at_bottom_of_long_chat_preserves_header_position(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent, ToolCall,
        ToolCallStatus, ToolKind,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state = crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Top, px(100.))
            .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Build enough history to overflow viewport, ending with a collapsed `worked (30 reads)` group near bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            for turn in 0..8 {
                v.input_state.update(cx, |input, cx| {
                    input.set_value(format!("turn {turn}"), cx);
                });
                v.submit_input(cx);
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(format!(
                                "Answer line 1 for turn {turn}\n\nAnswer line 2 for turn {turn}"
                            )),
                        ))),
                    )),
                    cx,
                );
                if turn == 7 {
                    for i in 0..30 {
                        v.handle_acp_event(
                            AcpEvent::Notification(SessionNotification::new(
                                sid.clone(),
                                SessionUpdate::ToolCall(
                                    ToolCall::new(
                                        format!("long-tc-{i}"),
                                        format!("read mod_{i}.rs"),
                                    )
                                    .kind(ToolKind::Read)
                                    .status(ToolCallStatus::Completed),
                                ),
                            )),
                            cx,
                        );
                    }
                }
                v.handle_acp_event(
                    AcpEvent::TurnFinished {
                        stop_reason: "end_turn".to_string(),
                    },
                    cx,
                );
            }
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (group_ix, header_y_before) = cx.update(|_window, cx| {
        let v = view.read(cx);
        assert!(!v.scroll.is_top_aligned, "long chat must be bottom-aligned");
        assert!(v.is_at_bottom(), "chat should start pinned at bottom");
        let group_ix = v
            .model
            .items
            .iter()
            .rposition(|b| b.kind() == BlockKind::ToolGroup)
            .expect("worked ToolGroup present");
        let y = v
            .row_bounds(group_ix)
            .expect("visible group bounds")
            .origin
            .y;
        (group_ix, y)
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let header_y_after = v.row_bounds(group_ix).expect("group bounds after").origin.y;
        assert!(
            (header_y_after - header_y_before).abs() <= px(1.),
            "expanding worked at bottom must keep header at same Y: before={header_y_before:?}, after={header_y_after:?}"
        );
        assert!(
            !v.is_at_bottom(),
            "expanding worked downward should push tail below viewport instead of scrolling down"
        );
    });
}

#[gpui::test]
fn test_prompt_input_double_click_word_and_triple_click_line_selection(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let input = cx.update(|window, cx| {
        let input = view.read(cx).input_state.clone();
        input.update(cx, |inp, cx| {
            inp.set_value("hello world again\nsecond sentence here", cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        input
    });

    let (world_pt, again_pt, line2_pt) = cx.update(|window, cx| {
        let _ = window;
        let inp = input.read(cx);
        let lh = px(20.);
        let seg = inp.segment_layouts.first().expect("prompt segment layout");
        let pos_for = |byte_off: usize| {
            let mut acc = seg.range.start;
            let mut y = seg.bounds.top();
            for line in seg.lines.iter() {
                let end = acc + line.len();
                if byte_off <= end {
                    let pt = line
                        .position_for_index(byte_off - acc, lh)
                        .unwrap_or_default();
                    return gpui::point(seg.bounds.left() + pt.x + px(2.), y + lh * 0.5);
                }
                y += line.size(lh).height;
                acc = end + 1;
            }
            seg.bounds.center()
        };
        (
            pos_for("hello wo".len()),
            pos_for("hello world ag".len()),
            pos_for("hello world again\nsec".len()),
        )
    });

    // Double-click on "world" selects "world", and dragging to "again" extends by whole words.
    cx.simulate_event(gpui::MouseDownEvent {
        position: world_pt,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.update(|_window, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.core.content[inp.core.selected_range.clone()],
            "world",
            "double click in PromptInput must select word"
        );
    });
    cx.simulate_mouse_move(
        again_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        again_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|_, cx| {
        let clip = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text());
        assert_eq!(clip.as_deref(), Some("world again"));
    });

    // Triple-click on line 2 selects the entire second paragraph/sentence line.
    cx.simulate_event(gpui::MouseDownEvent {
        position: line2_pt,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_mouse_up(
        line2_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|_, cx| {
        let clip = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text());
        assert_eq!(
            clip.as_deref(),
            Some("second sentence here"),
            "triple click in PromptInput must select the full paragraph/line"
        );
    });
}

#[gpui::test]
fn test_markdown_table_horizontal_scroll_locks_chat_vertical_and_shows_scrollbar(
    cx: &mut TestAppContext,
) {
    use crate::chat_view::ChatLayoutWidths;
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        for i in 0..24 {
            v.model.items.push(
                ChatBlockItem::text(
                    7100 + i,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Filler paragraph {i} with enough height to make chat overflow vertically."),
                    None,
                )
                .with_turn_bounds(i == 0, false),
            );
        }
        // Wide 10-col table that overflows horizontally inside `tool_max_width`.
        v.model.items.push(
            ChatBlockItem::text(
                7001,
                1,
                AuthorRole::Agent,
                TextKind::Table,
                "| C1 | C2 | C3 | C4 | C5 | C6 | C7 | C8 | C9 | C10 |\n|---|---|---|---|---|---|---|---|---|---|\n| alpha_one | beta_two | gamma_three | delta_four | epsilon_five | zeta_six | eta_seven | theta_eight | iota_nine | kappa_ten |",
                None,
            )
            .with_turn_bounds(false, false),
        );
        // Narrow 2-col table that fits without horizontal overflow.
        v.model.items.push(
            ChatBlockItem::text(
                7002,
                1,
                AuthorRole::Agent,
                TextKind::Table,
                "| Key | Val |\n|---|---|\n| a | 1 |\n| b | 2 |",
                None,
            )
            .with_turn_bounds(false, false),
        );
        for i in 0..24 {
            v.model.items.push(
                ChatBlockItem::text(
                    7200 + i,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Trailing paragraph {i} so chat can scroll both up and down around tables."),
                    None,
                )
                .with_turn_bounds(false, i == 23),
            );
        }
        v.layout_widths = ChatLayoutWidths {
            text_max_width: Some(380.0),
            tool_max_width: Some(520.0),
        }
        .clamped();
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    // Position the wide & narrow tables cleanly inside the viewport with headroom above & below.
    let wide_ix = view.read_with(cx, |v, _| {
        v.model
            .items
            .iter()
            .position(|b| b.id == 7001)
            .expect("wide table item")
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: wide_ix - 1,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (wide_pos, narrow_pos, wide_handle, narrow_handle, chat_y_before) =
        cx.update(|_window, cx| {
            let v = view.read(cx);
            let max_y = v.list_state.max_offset_for_scrollbar().y;
            let chat_y = v.current_scroll_y();
            assert!(max_y > px(200.), "expected overflowing chat, got {max_y:?}");
            assert!(
                chat_y > px(40.) && (max_y - chat_y) > px(40.),
                "expected scroll headroom above/below: cur={chat_y:?}, max={max_y:?}"
            );

            let wide_handle = v
                .render_cache
                .table_scrolls
                .borrow()
                .get(&7001)
                .expect("wide table scroll handle")
                .handle
                .clone();
            let narrow_handle = v
                .render_cache
                .table_scrolls
                .borrow()
                .get(&7002)
                .expect("narrow table scroll handle")
                .handle
                .clone();
            assert!(
                wide_handle.max_offset().x > px(100.),
                "wide table must overflow horizontally, got {:?}",
                wide_handle.max_offset()
            );
            assert!(
                narrow_handle.max_offset().x <= px(0.5),
                "narrow table must not overflow horizontally, got {:?}",
                narrow_handle.max_offset()
            );

            let blocks = v.selection_state.rendered_texts.borrow();
            let wide_cell = blocks
                .iter()
                .find(|b| b.item_id == 7001)
                .expect("rendered wide table cell")
                .bounds
                .center();
            let narrow_cell = blocks
                .iter()
                .find(|b| b.item_id == 7002)
                .expect("rendered narrow table cell")
                .bounds
                .center();
            (wide_cell, narrow_cell, wide_handle, narrow_handle, chat_y)
        });

    let simulate_scroll = |cx: &mut gpui::VisualTestContext, pos, dx: f32, dy: f32, phase| {
        cx.simulate_event(gpui::ScrollEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(dx), px(dy))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: phase,
            source: gpui::ScrollSource::Pointer,
        });
    };

    // 1. Diagonal horizontal swipe + mid-swipe vertical jitter over wide table:
    // table scrolls horizontally, scrollbar thumb metrics are valid, and chat vertical scroll stays locked.
    simulate_scroll(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    simulate_scroll(cx, wide_pos, -80.0, -6.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, wide_pos, 0.0, -2.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, wide_pos, 0.0, -1.0, gpui::TouchPhase::Ended);

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            wide_handle.offset().x < px(-40.),
            "wide table should scroll horizontally, got {:?}",
            wide_handle.offset()
        );
        assert!(
            (v.current_scroll_y() - chat_y_before).abs() <= px(0.01),
            "horizontal swipe over table must not scroll parent chat: before={chat_y_before:?}, after={:?}",
            v.current_scroll_y()
        );
        let thumb = aera_ui::compute_horizontal_thumb_with(
            520.0 - 12.0,
            f32::from(wide_handle.max_offset().x),
            -f32::from(wide_handle.offset().x),
            28.0,
        );
        assert!(thumb.is_some(), "horizontal overlay scrollbar thumb must be active");
    });

    // 2. Overscrolling past the horizontal edge with diagonal dy still must not leak to parent chat.
    simulate_scroll(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    simulate_scroll(cx, wide_pos, -1500.0, -12.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, wide_pos, -200.0, -4.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Ended);

    let wide_x_at_edge = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let off_x = wide_handle.offset().x;
        let max_x = wide_handle.max_offset().x;
        assert!(
            (off_x + max_x).abs() <= px(1.0),
            "wide table should clamp at horizontal max offset {max_x:?}, got {off_x:?}"
        );
        assert!(
            (v.current_scroll_y() - chat_y_before).abs() <= px(0.01),
            "horizontal overscroll over table must not scroll parent chat: before={chat_y_before:?}, after={:?}",
            v.current_scroll_y()
        );
        off_x
    });

    // 3. Vertical scroll directly over the wide table still scrolls the parent chat cleanly
    // without disturbing the table's horizontal scroll position.
    simulate_scroll(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    simulate_scroll(cx, wide_pos, 1.0, -80.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Ended);
    for _ in 0..120 {
        if !cx.run_frame() {
            break;
        }
    }

    let chat_y_after_vertical = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let after_y = v.current_scroll_y();
        assert!(
            (after_y - chat_y_before).abs() > px(40.),
            "vertical scroll over wide table must scroll chat: before={chat_y_before:?}, after={after_y:?}"
        );
        assert!(
            (wide_handle.offset().x - wide_x_at_edge).abs() <= px(0.01),
            "vertical scroll must preserve table horizontal offset: before={wide_x_at_edge:?}, after={:?}",
            wide_handle.offset().x
        );
        after_y
    });

    // 4. Diagonal horizontal swipe over the non-overflowing narrow table also does not scroll chat vertically.
    simulate_scroll(cx, narrow_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    simulate_scroll(cx, narrow_pos, -80.0, -6.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, narrow_pos, 0.0, -2.0, gpui::TouchPhase::Moved);
    simulate_scroll(cx, narrow_pos, 0.0, 0.0, gpui::TouchPhase::Ended);

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            (v.current_scroll_y() - chat_y_after_vertical).abs() <= px(0.01),
            "horizontal swipe over narrow table must not scroll chat vertically: before={chat_y_after_vertical:?}, after={:?}",
            v.current_scroll_y()
        );
        assert_eq!(narrow_handle.offset().x, px(0.));
    });

    // 5. Theme switch preserves table scroll state while reset_demo clears cached table scroll handles.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let mut next_theme = v.theme.clone();
            next_theme.bg = gpui::rgb(0x111111).into();
            v.set_theme(next_theme, cx);
        });
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx)
                .render_cache
                .table_scrolls
                .borrow()
                .contains_key(&7001),
            "set_theme must preserve table scroll state"
        );
        assert!(
            (wide_handle.offset().x - wide_x_at_edge).abs() <= px(0.01),
            "set_theme must preserve table horizontal scroll offset"
        );

        view.update(cx, ChatView::reset_demo);
        assert!(
            view.read(cx).render_cache.table_scrolls.borrow().is_empty(),
            "reset_demo must clear cached table scroll handles"
        );
    });
}

#[gpui::test]
fn test_collapse_tool_group_below_viewport_has_no_frame1_top_void(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent, ToolCall,
        ToolCallStatus, ToolKind,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state = crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Top, px(100.))
            .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Build a chat matching the height-boundary bug: collapsed height fits just below vp_h
    // (leaving ~80-150px space below composer), while the expanded 45-tool ToolGroup overflows
    // viewport + overdraw so unmeasured tool rows cost 48px in prev_max_y vs 28px in estimated_removed_h.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one prompt", cx);
            });
            v.submit_input(cx);
            for i in 0..60 {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::ToolCall(
                            ToolCall::new(format!("c-tc-{i}"), format!("rg -n pattern_{i} src/"))
                                .kind(ToolKind::Execute)
                                .status(ToolCallStatus::Completed),
                        ),
                    )),
                    cx,
                );
            }
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
            v.input_state.update(cx, |input, cx| {
                input.set_value("follow-up prompt", cx);
            });
            v.submit_input(cx);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("Line 1\n\nLine 2\n\nLine 3\n\nLine 4\n\nLine 5\n\nLine 6\n\nLine 7\n\nLine 8\n\nLine 9\n\nLine 10\n\nLine 11\n\nLine 12\n\nLine 13\n\nLine 14"),
                    ))),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let group_ix = cx.update(|window, cx| {
        let v = view.read(cx);
        assert!(
            v.scroll.is_top_aligned,
            "collapsed chat must fit in viewport"
        );
        let group_ix = v
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
            .expect("worked ToolGroup present");
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        group_ix
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.scroll.is_top_aligned,
            "expanded 45-tool group must overflow viewport"
        );
        // Reset measured cache (equivalent to a resize or scrolling from an unmeasured section)
        // and scroll slightly down in Bottom alignment with unmeasured rows below vp + overdraw.
        view.update(cx, |v, cx| {
            let count = v.model.items.len();
            v.apply_ops(vec![crate::model::ListOp::Reset(count)]);
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(24.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Collapse the ToolGroup and draw ONLY Frame 1 (before parked deferred notify):
    // row 0 must sit flush at vp.origin.y with ZERO 1-frame downward void!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds after Frame 1 draw");
        assert!(
            (row0.origin.y - vp.origin.y).abs() <= px(1.),
            "Frame 1 collapse left top void / shifted chat downward: row0={:?}, vp={:?}",
            row0.origin.y,
            vp.origin.y
        );
        assert_eq!(
            v.current_scroll_y(),
            px(0.),
            "Frame 1 scroll_y must be 0 when collapsed chat fits viewport"
        );
    });

    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds after Frame 2");
        assert!(v.scroll.is_top_aligned);
        assert!(v.is_at_bottom());
        assert!((row0.origin.y - vp.origin.y).abs() <= px(1.));
    });

    // Now expand and scroll so rows stay measured, then collapse again:
    // reconcile_after_collapse must switch to Top synchronously BEFORE Frame 1 (zero `(↓)` flash too).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |v, _cx| v.scroll_to_end());
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(16.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds");
        assert!(
            v.scroll.is_top_aligned,
            "Frame 1 must already be top-aligned when rows are measured"
        );
        assert!(
            v.is_at_bottom(),
            "Frame 1 must not flash scroll-to-bottom button"
        );
        assert!((row0.origin.y - vp.origin.y).abs() <= px(1.));
    });
}

#[gpui::test]
fn test_collapse_streaming_tool_group_barely_overflowing_viewport_does_not_jump_to_top_then_bottom(
    cx: &mut TestAppContext,
) {
    use std::fmt::Write as _;

    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent, ToolCall,
        ToolCallStatus, ToolKind,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state = crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Top, px(100.))
            .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Build a streaming chat whose collapsed height overflows viewport by ~100..250px,
    // mostly in a tall single CodeBlock at the tail (which looks like only 48px when unmeasured!).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("analyze code", cx);
            });
            v.submit_input(cx);
            for i in 0..50 {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::ToolCall(
                            ToolCall::new(format!("ov-tc-{i}"), format!("cat file_{i}.rs"))
                                .kind(ToolKind::Read)
                                .status(ToolCallStatus::Completed),
                        ),
                    )),
                    cx,
                );
            }
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
            v.input_state.update(cx, |input, cx| {
                input.set_value("second turn while streaming", cx);
            });
            v.submit_input(cx);
            let mut big_code = String::from("```rust\n");
            for line in 0..46 {
                let _ = writeln!(big_code, "fn line_{line}() -> usize {{ {line} }}");
            }
            big_code.push_str("```");
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(big_code),
                    ))),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Verify true collapsed chat overflows viewport, then expand ToolGroup.
    let group_ix = cx.update(|window, cx| {
        let v = view.read(cx);
        let collapsed_max_y = v.list_state.max_offset_for_scrollbar().y;
        assert!(
            collapsed_max_y > px(80.),
            "collapsed chat must overflow viewport, got max_y={collapsed_max_y:?}"
        );
        assert!(!v.scroll.is_top_aligned);
        let group_ix = v
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
            .expect("ToolGroup present");
        view.update(cx, |v, cx| {
            v.toggle_expanded(group_ix, cx);
        });
        window.draw(cx).clear(cx);
        group_ix
    });
    cx.run_until_parked();

    // Reset cached offscreen heights and scroll onto ToolGroup so trailing CodeBlock is unmeasured
    // (`prev_max_y <= estimated_removed_h` under the old heuristic).
    let expected_top = ListOffset {
        item_ix: group_ix,
        offset_in_item: px(12.),
    };
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let count = v.model.items.len();
            v.apply_ops(vec![crate::model::ListOp::Reset(count)]);
            v.list_state.scroll_to(expected_top);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.current_scroll_y() > px(20.),
            "must start scrolled below row 0"
        );
        assert!(!v.is_at_bottom(), "must start scrolled up above bottom");
    });

    // Collapse the ToolGroup: Frame 1 MUST NOT wipe scroll back to (0, 0),
    // and Frame 2 MUST NOT yank streaming chat to bottom!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        assert!(
            !v.scroll.is_top_aligned,
            "Frame 1 collapse of still-overflowing chat must not switch to top alignment"
        );
        assert!(
            !v.is_at_bottom(),
            "Frame 1 collapse must stay at scroll anchor and not jump to bottom"
        );
        assert!(
            v.current_scroll_y() > px(20.),
            "Frame 1 collapse must not falsely jump scroll to 0: cur_y={:?}",
            v.current_scroll_y()
        );
        assert!(
            v.row_bounds(0)
                .is_none_or(|b| b.origin.y < vp.origin.y - px(20.)),
            "Frame 1 collapse must not flash row 0 into viewport top"
        );
    });

    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.scroll.is_top_aligned);
        assert!(
            !v.is_at_bottom(),
            "Frame 2 must not yank scrolled-up streaming chat to bottom"
        );
        assert_eq!(
            v.list_state.logical_scroll_top(),
            expected_top,
            "scroll anchor must remain on the ToolGroup header"
        );
    });
}

#[gpui::test]
fn test_chat_scrollbar_mouse_drag_scrolls_and_preserves_position(cx: &mut TestAppContext) {
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        for i in 0..80 {
            v.model.items.push(
                ChatBlockItem::text(
                    8100 + i,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!(
                        "Message {i} with enough content to overflow the chat viewport cleanly."
                    ),
                    None,
                )
                .with_turn_bounds(i == 0, i == 79),
            );
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (vp, max_y, thumb_pt, thumb_h) = cx.update(|_window, cx| {
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let max_y = v.list_state.max_offset_for_scrollbar().y;
        let cur_y = v.current_scroll_y();
        assert!(max_y > px(200.), "chat must overflow vertically: {max_y:?}");
        assert!(v.is_at_bottom(), "chat must start at bottom");
        let (thumb_off, thumb_h) = aera_ui::compute_vertical_thumb(
            f32::from(vp.size.height),
            f32::from(max_y),
            f32::from(cur_y),
        )
        .expect("vertical scrollbar thumb");
        let thumb_pt = gpui::point(
            vp.right() - px(5.0),
            vp.top() + px(thumb_off + thumb_h * 0.5),
        );
        (vp, max_y, thumb_pt, thumb_h)
    });

    // Hover and grab the scrollbar thumb, then drag to top even with horizontal pointer drift.
    cx.simulate_mouse_move(thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        thumb_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );

    let top_drag_pt = gpui::point(vp.right() - px(45.0), vp.top() + px(thumb_h * 0.5));
    cx.simulate_mouse_move(
        top_drag_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.current_scroll_y() <= px(2.0),
            "dragging thumb to top must scroll near 0, got {:?}",
            v.current_scroll_y()
        );
        assert!(!v.is_at_bottom(), "must no longer be at bottom");
        assert!(
            v.selection_state.selection.is_none() && !v.selection_state.is_selecting,
            "scrollbar drag must not trigger chat text selection"
        );
    });

    // Drag to mid-track and release.
    let mid_drag_pt = gpui::point(vp.right() - px(25.0), vp.top() + vp.size.height * 0.5);
    cx.simulate_mouse_move(
        mid_drag_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        mid_drag_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();

    let mid_y = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cur_y = v.current_scroll_y();
        assert!(
            cur_y > px(20.0) && cur_y < max_y - px(20.0),
            "mid-track drag must stay in middle range: cur={cur_y:?}, max={max_y:?}"
        );
        assert!(!v.is_at_bottom());
        cur_y
    });

    // Drag back down to the bottom edge to re-engage tail alignment.
    let mid_thumb_pt = cx.update(|_window, cx| {
        let v = view.read(cx);
        let cur_y = v.current_scroll_y();
        let cur_max = v.list_state.max_offset_for_scrollbar().y;
        let (thumb_off, h) = aera_ui::compute_vertical_thumb(
            f32::from(vp.size.height),
            f32::from(cur_max),
            f32::from(cur_y),
        )
        .expect("mid thumb");
        assert!(mid_y > px(20.0));
        gpui::point(vp.right() - px(5.0), vp.top() + px(thumb_off + h * 0.5))
    });
    cx.simulate_mouse_move(mid_thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        mid_thumb_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let bottom_pt = gpui::point(vp.right() - px(5.0), vp.bottom() - px(4.0));
    cx.simulate_mouse_move(
        bottom_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        bottom_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.is_at_bottom(),
            "dragging thumb to bottom must reach bottom"
        );
    });

    // Clicking on the track outside the thumb must jump directly to that offset without selecting text.
    let track_top_pt = gpui::point(vp.right() - px(5.0), vp.top() + px(12.0));
    cx.simulate_mouse_move(track_top_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        track_top_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        track_top_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.current_scroll_y() <= px(4.0),
            "track click near top must jump near 0, got {:?}",
            v.current_scroll_y()
        );
        assert!(
            v.selection_state.selection.is_none() && !v.selection_state.is_selecting,
            "track click must not trigger chat text selection"
        );
    });
}

#[gpui::test]
fn test_chat_scrollbar_drag_during_streaming_preserves_scroll_and_reengages_tail(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("stream long reply", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            let mut body = String::new();
            for i in 0..45 {
                use std::fmt::Write as _;
                let _ = writeln!(&mut body, "Streaming paragraph {i}\n");
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(body),
                    ))),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (vp, thumb_pt, thumb_h) = cx.update(|_window, cx| {
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        let vp = v.list_state.viewport_bounds();
        let max_y = v.list_state.max_offset_for_scrollbar().y;
        let cur_y = v.current_scroll_y();
        assert!(max_y > px(200.), "streamed chat must overflow: {max_y:?}");
        assert!(v.is_at_bottom(), "streaming chat must start at bottom");
        let (thumb_off, thumb_h) = aera_ui::compute_vertical_thumb(
            f32::from(vp.size.height),
            f32::from(max_y),
            f32::from(cur_y),
        )
        .expect("thumb");
        (
            vp,
            gpui::point(
                vp.right() - px(5.0),
                vp.top() + px(thumb_off + thumb_h * 0.5),
            ),
            thumb_h,
        )
    });

    // Grab thumb and drag up mid-stream.
    cx.simulate_mouse_move(thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        thumb_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let mid_drag_pt = gpui::point(vp.right() - px(5.0), vp.top() + px(thumb_h * 0.5));
    cx.simulate_mouse_move(
        mid_drag_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        mid_drag_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );

    let scrolled_up_y = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.is_at_bottom(),
            "dragged-up streaming chat must leave bottom"
        );
        v.current_scroll_y()
    });

    // Incoming streaming chunks must NOT yank scrolled-up user back to bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(
                            "\n\nExtra streamed chunk A\n\nExtra streamed chunk B\n\nExtra streamed chunk C",
                        ),
                    ))),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.is_at_bottom(), "streaming delta must not yank scrolled-up user");
        assert!(
            (v.current_scroll_y() - scrolled_up_y).abs() <= px(2.0),
            "scroll_y drifted during streaming: before={scrolled_up_y:?}, after={:?}",
            v.current_scroll_y()
        );
    });

    // Drag thumb back to bottom while still streaming -> must re-engage tail following.
    let top_thumb_pt = cx.update(|_window, cx| {
        let v = view.read(cx);
        let max_y = v.list_state.max_offset_for_scrollbar().y;
        let cur_y = v.current_scroll_y();
        let (thumb_off, h) = aera_ui::compute_vertical_thumb(
            f32::from(vp.size.height),
            f32::from(max_y),
            f32::from(cur_y),
        )
        .expect("top thumb");
        gpui::point(vp.right() - px(5.0), vp.top() + px(thumb_off + h * 0.5))
    });
    cx.simulate_mouse_move(top_thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        top_thumb_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let bottom_pt = gpui::point(vp.right() - px(5.0), vp.bottom() - px(4.0));
    cx.simulate_mouse_move(
        bottom_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        bottom_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).is_at_bottom(), "drag to bottom must reach bottom");
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("\n\nFinal streamed tail paragraph 1\n\nFinal streamed tail paragraph 2"),
                    ))),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).is_at_bottom(),
            "new streaming chunks after dragging to bottom must keep tail-following active"
        );
    });
}

#[gpui::test]
fn test_horizontal_table_scrollbar_mouse_drag_scrolls_builtin_scroll_handle(
    cx: &mut TestAppContext,
) {
    use crate::chat_view::ChatLayoutWidths;
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        for i in 0..8 {
            v.model.items.push(
                ChatBlockItem::text(
                    8200 + i,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Lead paragraph {i} before table."),
                    None,
                )
                .with_turn_bounds(i == 0, false),
            );
        }
        v.model.items.push(
            ChatBlockItem::text(
                8301,
                1,
                AuthorRole::Agent,
                TextKind::Table,
                "| C1 | C2 | C3 | C4 | C5 | C6 | C7 | C8 | C9 | C10 |\n|---|---|---|---|---|---|---|---|---|---|\n| alpha_one | beta_two | gamma_three | delta_four | epsilon_five | zeta_six | eta_seven | theta_eight | iota_nine | kappa_ten |",
                None,
            )
            .with_turn_bounds(false, true),
        );
        v.layout_widths = ChatLayoutWidths {
            text_max_width: Some(380.0),
            tool_max_width: Some(520.0),
        }
        .clamped();
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (table_handle, thumb_pt, table_bounds, chat_y_before) = cx.update(|_window, cx| {
        let v = view.read(cx);
        let handle = v
            .render_cache
            .table_scrolls
            .borrow()
            .get(&8301)
            .expect("wide table scroll handle")
            .handle
            .clone();
        let bounds = handle.bounds();
        let max_x = handle.max_offset().x;
        assert!(
            max_x > px(100.),
            "table must overflow horizontally: {max_x:?}"
        );
        assert_eq!(handle.offset().x, px(0.));

        // Matches `blocks_ui/mod.rs`: thumb_width(4.0), inset_bottom(6.0), inset_horizontal(6.0), min_thumb(28.0).
        let vp_f = f32::from(bounds.size.width) - 12.0;
        let (thumb_off, thumb_w) =
            aera_ui::compute_horizontal_thumb_with(vp_f, f32::from(max_x), 0.0, 28.0)
                .expect("horizontal thumb");
        let thumb_pt = gpui::point(
            bounds.left() + px(6.0 + thumb_off + thumb_w * 0.5),
            bounds.bottom() - px(3.0),
        );
        (handle, thumb_pt, bounds, v.current_scroll_y())
    });

    cx.simulate_mouse_move(thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        thumb_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let drag_mid_pt = gpui::point(
        table_bounds.left() + table_bounds.size.width * 0.55,
        table_bounds.bottom() - px(18.0),
    );
    cx.simulate_mouse_move(
        drag_mid_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            table_handle.offset().x < px(-40.),
            "dragging horizontal thumb must scroll table, got {:?}",
            table_handle.offset()
        );
        assert!(
            (v.current_scroll_y() - chat_y_before).abs() <= px(0.01),
            "horizontal scrollbar drag must not scroll parent chat"
        );
        assert!(
            v.selection_state.selection.is_none() && !v.selection_state.is_selecting,
            "horizontal scrollbar drag must not trigger chat text selection"
        );
    });

    let drag_end_pt = gpui::point(
        table_bounds.right() - px(8.0),
        table_bounds.bottom() - px(3.0),
    );
    cx.simulate_mouse_move(
        drag_end_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        drag_end_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let off_x = table_handle.offset().x;
        let max_x = table_handle.max_offset().x;
        assert!(
            (off_x + max_x).abs() <= px(2.0),
            "dragging horizontal thumb to right edge must reach max_x={max_x:?}, got {off_x:?}"
        );
    });
}

#[gpui::test]
fn test_chat_scrollbar_drag_cancels_when_button_released_off_window_and_ignores_right_click(
    cx: &mut TestAppContext,
) {
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        for i in 0..80 {
            v.model.items.push(
                ChatBlockItem::text(
                    8400 + i,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Message {i} to make chat overflow vertically."),
                    None,
                )
                .with_turn_bounds(i == 0, i == 79),
            );
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (vp, thumb_pt) = cx.update(|_window, cx| {
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let max_y = v.list_state.max_offset_for_scrollbar().y;
        let cur_y = v.current_scroll_y();
        let (thumb_off, thumb_h) = aera_ui::compute_vertical_thumb(
            f32::from(vp.size.height),
            f32::from(max_y),
            f32::from(cur_y),
        )
        .expect("thumb");
        (
            vp,
            gpui::point(
                vp.right() - px(5.0),
                vp.top() + px(thumb_off + thumb_h * 0.5),
            ),
        )
    });

    // Right-click on the thumb must not initiate dragging or move scroll.
    let initial_y = cx.update(|_window, cx| view.read(cx).current_scroll_y());
    cx.simulate_mouse_move(thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        thumb_pt,
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        gpui::point(vp.right() - px(5.0), vp.top() + px(20.0)),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        gpui::point(vp.right() - px(5.0), vp.top() + px(20.0)),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).current_scroll_y(), initial_y);
    });

    // Left-drag halfway up, then simulate off-window release (MouseMove with `pressed_button: None`).
    cx.simulate_mouse_move(thumb_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(
        thumb_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let mid_pt = gpui::point(vp.right() - px(5.0), vp.top() + vp.size.height * 0.5);
    cx.simulate_mouse_move(mid_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    let y_after_mid = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).current_scroll_y()
    });
    assert!(y_after_mid < initial_y - px(40.0));

    // Pointer returns with no button pressed -> drag must end immediately without moving scroll to top.
    cx.simulate_mouse_move(
        gpui::point(vp.right() - px(5.0), vp.top() + px(10.0)),
        None,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            (v.current_scroll_y() - y_after_mid).abs() <= px(1.0),
            "unpressed mouse move after off-window release must not continue dragging: before={y_after_mid:?}, after={:?}",
            v.current_scroll_y()
        );
    });
}

#[gpui::test]
fn test_scrolled_off_composer_and_inactive_window_pause_caret_blink(app_cx: &mut TestAppContext) {
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};
    use gpui::AppContext as _;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    app_cx.update(text_input::bind_keys);
    app_cx.update(bind_chat_keys);

    let (view, mut cx) = app_cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        for i in 0..80 {
            v.model.items.push(
                ChatBlockItem::text(
                    9100 + i,
                    1,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Row {i}: enough text to overflow the chat list viewport cleanly."),
                    None,
                )
                .with_turn_bounds(i == 0, i == 79),
            );
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.activate_window();
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    let input = view.read_with(cx, |v, _| v.input_state.clone());
    assert!(
        input.read_with(cx, |inp, _| inp.has_blink_task()),
        "focused visible composer at bottom must start caret blink"
    );

    let input_notifies = Rc::new(Cell::new(0usize));
    let obs = Rc::clone(&input_notifies);
    let _sub = cx.update(|_, cx| {
        cx.observe(&input, move |_, _| {
            obs.set(obs.get() + 1);
        })
    });

    // Scroll to the top so the composer leaves the viewport completely.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    assert!(
        !input.read_with(cx, |inp, _| inp.has_blink_task()),
        "scrolling composer out of view must pause caret blink immediately"
    );
    input_notifies.set(0);
    for _ in 0..4 {
        cx.background_executor()
            .advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }
    assert_eq!(
        input_notifies.get(),
        0,
        "scrolled-off composer must fire zero caret blink notifications"
    );

    // Scroll back to end -> composer becomes visible again and resumes caret blink.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(
        input.read_with(cx, |inp, _| inp.has_blink_task()),
        "scrolling composer back into view must resume caret blink"
    );

    // Activating another window pauses caret blink even when composer is visible and focused.
    cx.update(|_, cx| {
        let task = cx.open_window(gpui::WindowOptions::default(), |_, cx| {
            cx.new(|_| gpui::EmptyView)
        });
        cx.spawn(async move |cx| {
            let other = task.await.expect("second test window");
            cx.update(|cx| {
                let _ = other.update(cx, |_, window, _| window.activate_window());
            });
        })
        .detach();
    });
    cx.run_until_parked();
    assert!(
        !input.read_with(cx, |inp, _| inp.has_blink_task()),
        "inactive window must pause composer caret blink"
    );
    input_notifies.set(0);
    for _ in 0..3 {
        cx.background_executor()
            .advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }
    assert_eq!(input_notifies.get(), 0);
}

#[gpui::test]
fn test_clipped_offscreen_text_input_stops_caret_blink(app_cx: &mut gpui::TestAppContext) {
    use aera_ui::TextInput;
    use gpui::{
        AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
        Window, div, px,
    };
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    struct ScrolledInputHost {
        input: Entity<TextInput>,
        scroll: ScrollHandle,
    }

    impl Render for ScrolledInputHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .id("host-scroll")
                    .w(px(300.))
                    .h(px(120.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().w_full().h(px(600.)))
                    .child(self.input.clone()),
            )
        }
    }

    app_cx.update(aera_ui::text_input::bind_keys);

    let (host, mut cx) = app_cx.add_window_view(|_, cx| {
        let input = cx.new(|cx| TextInput::new("Filter...", cx));
        ScrolledInputHost {
            input,
            scroll: ScrollHandle::new(),
        }
    });
    let cx = &mut cx;

    let input = host.read_with(cx, |h, _| h.input.clone());
    let scroll = host.read_with(cx, |h, _| h.scroll.clone());

    cx.update(|window, cx| {
        window.activate_window();
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked_with_frame();

    // Initially scrolled to top (y=0): 600px spacer pushes TextInput below the 120px viewport.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(
        !input.read_with(cx, |inp, _| inp.is_blink_active()),
        "clipped offscreen TextInput must not keep caret blink active"
    );

    let notifies = Rc::new(Cell::new(0usize));
    let obs = Rc::clone(&notifies);
    let _sub = cx.update(|_, cx| cx.observe(&input, move |_, _| obs.set(obs.get() + 1)));
    notifies.set(0);
    for _ in 0..4 {
        cx.background_executor()
            .advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }
    assert_eq!(
        notifies.get(),
        0,
        "clipped offscreen TextInput must fire zero blink notifications"
    );

    // Scroll down to bottom so TextInput enters the 120px viewport -> blink resumes!
    cx.update(|window, cx| {
        scroll.set_offset(gpui::point(px(0.), px(-550.)));
        host.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(
        input.read_with(cx, |inp, _| inp.is_blink_active()),
        "scrolled-into-view TextInput must resume caret blink"
    );
    notifies.set(0);
    cx.background_executor()
        .advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert!(notifies.get() >= 1);
}

#[gpui::test]
fn test_acp_cancel_turn_does_not_bounce_scroll_before_cancelled_chunk(cx: &mut TestAppContext) {
    use std::time::Duration;

    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, StopReason,
        TextContent,
    };

    use crate::acp_client::{AcpCommand, AcpEvent};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v
    });
    let cx = &mut cx;

    // Submit prompt on an overflowing bottom-aligned chat so `Loading` sits at tail.
    let (before_cancel_top, before_cancel_scroll_y, before_cancel_top_y) =
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            view.update(cx, |v, cx| {
                v.input_state.update(cx, |input, cx| {
                    input.set_value("hello", cx);
                });
                v.submit_input(cx);
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert!(v.model.is_streaming);
            assert!(v.is_at_bottom());
            let top = v.list_state.logical_scroll_top();
            let top_y = v.row_bounds(top.item_ix).map(|b| b.origin.y);
            (top, v.current_scroll_y(), top_y)
        });
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    // Cancel turn: `is_streaming` drops immediately, but the `Loading` slot stays intact
    // so the viewport doesn't dip down before ACP delivers the cancellation message.
    cx.update(|window, cx| {
        view.update(cx, ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert!(v.model.has_loading_placeholder());
        assert_eq!(v.list_state.logical_scroll_top(), before_cancel_top);
        assert_eq!(v.current_scroll_y(), before_cancel_scroll_y);
        assert_eq!(
            v.row_bounds(before_cancel_top.item_ix).map(|b| b.origin.y),
            before_cancel_top_y
        );
    });
    assert!(matches!(cmd_rx.try_recv().ok(), Some(AcpCommand::Cancel)));

    // Trailing cancellation chunk replaces `Loading` in-place via `Remeasure` with zero scroll bounce.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("test"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("The request was cancelled by the client."),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: format!("{:?}", StopReason::Cancelled),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.has_loading_placeholder());
        assert!(
            !v.model
                .items
                .iter()
                .any(crate::model::ChatBlockItem::is_loading)
        );
        assert_eq!(
            v.model
                .items
                .last()
                .map(crate::model::ChatBlockItem::raw_text),
            Some("The request was cancelled by the client.")
        );
        assert_eq!(v.list_state.logical_scroll_top(), before_cancel_top);
        assert_eq!(
            v.row_bounds(before_cancel_top.item_ix).map(|b| b.origin.y),
            before_cancel_top_y
        );
    });

    // If an ACP server never responds to `Cancel`, the safety fallback timer cleans up `Loading`.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("silent server", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        view.update(cx, ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        assert!(view.read(cx).model.has_loading_placeholder());
    });
    cx.background_executor()
        .advance_clock(Duration::from_millis(650));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.has_loading_placeholder());
        assert!(
            !v.model
                .items
                .iter()
                .any(crate::model::ChatBlockItem::is_loading)
        );
    });
}

#[gpui::test]
fn test_visible_multibuffer_and_terminal_inline_quotes_keep_caret_blink_across_chat_prepaint(
    app_cx: &mut TestAppContext,
) {
    use crate::quote::{
        RenderTerminalInlineQuoteSlotFn, TerminalInlineQuoteRequest, TerminalQuoteCallbacks,
    };
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use gpui::prelude::FluentBuilder as _;
    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        Window, div,
    };
    use std::sync::Arc;

    struct ExternalQuoteSplitHost {
        mb: Entity<MultiBufferView>,
        term_slot: Option<RenderTerminalInlineQuoteSlotFn>,
        chat: Entity<ChatView>,
    }

    impl Render for ExternalQuoteSplitHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let term_el = self.term_slot.as_ref().map(|render| (render)(window, cx));
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(px(320.))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(div().w_full().h(px(220.)).child(self.mb.clone()))
                        .when_some(term_el, |d, el| {
                            d.child(div().w_full().h(px(40.)).child(el))
                        }),
                )
                .child(div().flex_1().h_full().child(self.chat.clone()))
        }
    }

    app_cx.update(text_input::bind_keys);
    app_cx.update(bind_chat_keys);
    app_cx.update(aera_multibuffer::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/editor.rs",
        vec!["let alpha = 1;".into(), "let beta = 2;".into()],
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
    let mb_theme = Arc::new(MultiBufferTheme::default());

    let (host, mut cx) = app_cx.add_window_view(|window, cx| {
        let mb_view =
            cx.new(|cx| MultiBufferView::new(dm, mb_theme, cx).with_inline_quote_enabled(true));
        let chat = cx.new(|cx| ChatView::new(window, cx));
        ExternalQuoteSplitHost {
            mb: mb_view,
            term_slot: None,
            chat,
        }
    });
    let cx = &mut cx;

    let (mb_view, chat_view) = host.read_with(cx, |h, _| (h.mb.clone(), h.chat.clone()));

    // 1. Open and focus a visible terminal inline quote slot; ChatView prepaint must not pause blink.
    let term_input = cx.update(|window, cx| {
        window.activate_window();
        let req = TerminalInlineQuoteRequest {
            tab_id: 1,
            start_block_id: 10,
            start_line_idx: 1,
            start_col: 0,
            end_block_id: 10,
            end_line_idx: 1,
            end_col: 12,
            command: "cargo check".to_string(),
            working_directory: "/repo".to_string(),
            selected_text: "warning text".to_string(),
            context_text: "warning text".to_string(),
            initial_char: "t".to_string(),
            line_height: 17.0,
        };
        let callbacks = TerminalQuoteCallbacks {
            set_height: Arc::new(|_, _, _| {}),
            remove_slot: Arc::new(|_, _| {}),
            focus_source: Arc::new(|_, _| {}),
        };
        let opened = chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(req, callbacks, cx)
        });
        host.update(cx, |h, cx| {
            h.term_slot = Some(opened.render);
            cx.notify();
        });
        window.focus(&opened.focus_handle, cx);
        chat_view.read(cx).queue.inline_quote_drafts[0]
            .input
            .clone()
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(
        term_input.read_with(cx, |inp, _| inp.has_blink_task()),
        "visible terminal inline quote must keep caret blink active across chat prepaint"
    );

    // 2. Open and focus a visible multibuffer inline quote slot; ChatView prepaint must not pause blink.
    let chat_weak = chat_view.downgrade();
    cx.update(|window, cx| {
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
                head: DisplayPoint::new(1, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("m");
    cx.run_until_parked();

    let mb_input = cx.update(|window, cx| {
        let mb_inp = chat_view
            .read(cx)
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.multibuffer.is_some())
            .expect("multibuffer inline quote draft")
            .input
            .clone();
        let focus = mb_inp.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        mb_inp
    });
    cx.run_until_parked();
    assert!(
        mb_input.read_with(cx, |inp, _| inp.has_blink_task()),
        "visible multibuffer inline quote must keep caret blink active across chat prepaint"
    );
}

#[gpui::test]
fn test_sticky_avatar_skips_short_turns_and_respects_custom_avatar_size_push_gap(
    cx: &mut TestAppContext,
) {
    use std::fmt::Write as _;

    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v.set_avatar_size(56.0, cx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();

            // Turn 1 (short 1-line user prompt): must NOT stick when scrolled near the top.
            v.input_state.update(cx, |input, cx| {
                input.set_value("давай", cx);
            });
            v.submit_input(cx);
            let mut long_reply = String::new();
            for i in 1..=60 {
                if !long_reply.is_empty() {
                    long_reply.push_str("\n\n");
                }
                let _ = write!(
                    long_reply,
                    "Paragraph {i}: verifying sticky avatar push gap and tall turn stickiness."
                );
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(long_reply),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );

            // Turn 2 (short 1-line user prompt followed by tall reply to test push gap).
            v.input_state.update(cx, |input, cx| {
                input.set_value("посмотри еще", cx);
            });
            v.submit_input(cx);
            let mut tail_reply = String::new();
            for i in 1..=45 {
                if !tail_reply.is_empty() {
                    tail_reply.push_str("\n\n");
                }
                let _ = write!(tail_reply, "Tail paragraph {i}: enough height to scroll past Turn 2.");
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(tail_reply),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });

        // Scroll to the very top, then step down across Turn 0 (the 1-line user message).
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let short_turn_id = view.read(cx).model.items[0].turn_id;
        let tall_turn_ix = view
            .read(cx)
            .model
            .next_turn_start_index(short_turn_id)
            .expect("tall turn after short prompt");
        let tall_turn_id = view.read(cx).model.items[tall_turn_ix].turn_id;
        let next_user_ix = view
            .read(cx)
            .model
            .next_turn_start_index(tall_turn_id)
            .expect("next user turn after tall turn");

        for _ in 0..35 {
            let sticky = view.read(cx).compute_sticky_avatar();
            if sticky.active_turn_id == Some(short_turn_id) {
                assert!(
                    !sticky.is_sticking,
                    "short 1-line turn must not engage sticky avatar"
                );
            }
            view.update(cx, |v, cx| {
                v.list_state.scroll_by(px(3.));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        }

        // Now scroll into the middle of the tall agent turn -> sticky MUST activate.
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: tall_turn_ix + 2,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let mid_sticky = view.read(cx).compute_sticky_avatar();
        assert!(mid_sticky.is_sticking);
        assert_eq!(mid_sticky.active_turn_id, Some(tall_turn_id));

        // Step down until the next user turn approaches and pushes the 56px sticky avatar upward;
        // verify the gap between sticky bottom (sticky_y + 56px) and next_rel_y is always >= 16px.
        let mut saw_push = false;
        for _ in 0..380 {
            let sticky = view.read(cx).compute_sticky_avatar();
            if sticky.active_turn_id == Some(tall_turn_id) && sticky.is_sticking {
                let vp = view.read(cx).list_state.viewport_bounds();
                if let Some(next_b) = view.read(cx).row_bounds(next_user_ix) {
                    let next_rel_y = next_b.origin.y - vp.origin.y;
                    let sticky_bottom = sticky.sticky_y + px(56.);
                    assert!(
                        next_rel_y - sticky_bottom >= px(15.9),
                        "expected >=16px push gap for 56px avatar, got next_rel_y={next_rel_y:?}, sticky_bottom={sticky_bottom:?}"
                    );
                    if sticky.sticky_y < px(8.) {
                        saw_push = true;
                    }
                }
            }
            view.update(cx, |v, cx| {
                v.list_state.scroll_by(px(5.));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        }
        assert!(saw_push, "expected tall turn sticky avatar to be pushed upward");
    });
}

#[gpui::test]
fn test_short_multi_item_turn_avatar_does_not_blink_or_jump_on_scroll(cx: &mut TestAppContext) {
    use std::fmt::Write as _;

    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v.set_avatar_size(64.0, cx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();

            // Turn 0: short user prompt.
            v.input_state.update(cx, |input, cx| {
                input.set_value("привет", cx);
            });
            v.submit_input(cx);

            // Turn 1: short 2-paragraph agent reply where `first_ix` is shorter than the
            // 64px avatar, so the inline avatar overhangs into paragraph 2, yet total turn
            // height stays below `min_sticky_span` (64 + 16 + 24 = 104px).
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(
                            "Кайф!\n\nЗакоммитить и запушить этот дифф в main?",
                        ),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );

            // Turn 2: short user turn + tall agent tail so we can scroll smoothly past Turn 1.
            v.input_state.update(cx, |input, cx| {
                input.set_value("ну ты проверь все", cx);
            });
            v.submit_input(cx);
            let mut tail_reply = String::new();
            for i in 1..=50 {
                if !tail_reply.is_empty() {
                    tail_reply.push_str("\n\n");
                }
                let _ = write!(
                    tail_reply,
                    "Tail paragraph {i}: enough height to scroll past the short 2-item turn."
                );
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(tail_reply),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });

        // Settle initial overflow transition to bottom-aligned mode, then jump to top.
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let user0_turn_id = view.read(cx).model.items[0].turn_id;
        let short_agent_first_ix = view
            .read(cx)
            .model
            .next_turn_start_index(user0_turn_id)
            .expect("short 2-paragraph agent turn");
        let short_agent_turn_id = view.read(cx).model.items[short_agent_first_ix].turn_id;
        let next_user_ix = view
            .read(cx)
            .model
            .next_turn_start_index(short_agent_turn_id)
            .expect("following user turn");
        assert_eq!(
            next_user_ix,
            short_agent_first_ix + 2,
            "short agent reply should produce exactly 2 paragraph items"
        );

        let first_h = view
            .read(cx)
            .list_state
            .measured_range_height(short_agent_first_ix..short_agent_first_ix + 1)
            .expect("first paragraph measured");
        let turn_h = view
            .read(cx)
            .list_state
            .measured_range_height(short_agent_first_ix..next_user_ix)
            .expect("full 2-paragraph turn measured");
        assert!(
            first_h < px(64.),
            "first paragraph ({first_h:?}) should be shorter than 64px avatar"
        );
        assert!(
            turn_h < px(104.),
            "2-paragraph turn ({turn_h:?}) should be shorter than min_sticky_span (104px)"
        );

        // Scroll 1px at a time past the entire short 2-paragraph agent turn.
        // Track the rendered avatar's top Y across both inline and overhang-overlay frames.
        let mut prev_avatar_y: Option<Pixels> = None;
        let mut saw_inline_near_top = false;
        let mut saw_overhang_overlay = false;
        let mut saw_clean_exit = false;

        for step in 0..240 {
            view.update(cx, |v, cx| {
                v.list_state.scroll_by(px(1.));
                cx.notify();
            });
            window.draw(cx).clear(cx);

            let v = view.read(cx);
            let vp = v.list_state.viewport_bounds();
            let top_off = v.list_state.resolved_scroll_top().expect("resolved scroll top");
            let first_b = v
                .list_state
                .unclipped_bounds_for_item_at(top_off, short_agent_first_ix)
                .expect("unclipped bounds for short turn first_ix");
            let expected_inline_y = first_b.origin.y - vp.origin.y;
            let first_painted = v
                .selection_state
                .rendered_row_bounds
                .borrow()
                .iter()
                .any(|&(ix, _)| ix == short_agent_first_ix);
            let render_sticky = v.scroll.last_render_sticky.clone();
            let post_sticky = v.compute_sticky_avatar();
            assert_eq!(
                render_sticky, post_sticky,
                "step {step}: render sticky must match post-prepaint sticky with zero 1-frame lag"
            );

            let overlay_for_turn = render_sticky.is_sticking
                && render_sticky.active_turn_id == Some(short_agent_turn_id);
            let inline_drawn = first_painted && !overlay_for_turn;

            if expected_inline_y < px(20.) && expected_inline_y + px(64.) > px(0.5) {
                assert!(
                    inline_drawn ^ overlay_for_turn,
                    "step {step}: avatar must be rendered by exactly one source while visible \
                     (inline_y={expected_inline_y:?}, first_painted={first_painted}, sticky={render_sticky:?})"
                );
                let drawn_y = if overlay_for_turn {
                    saw_overhang_overlay = true;
                    render_sticky.sticky_y
                } else {
                    saw_inline_near_top = true;
                    expected_inline_y
                };
                assert!(
                    (drawn_y - expected_inline_y).abs() < px(0.01),
                    "step {step}: short-turn avatar must stay at natural inline_y={expected_inline_y:?}, got {drawn_y:?}"
                );
                if let Some(prev_y) = prev_avatar_y {
                    assert!(
                        drawn_y <= prev_y + px(0.01),
                        "step {step}: avatar jumped downward from {prev_y:?} to {drawn_y:?}"
                    );
                }
                prev_avatar_y = Some(drawn_y);
            } else if expected_inline_y + px(64.) <= px(0.) {
                assert!(
                    !overlay_for_turn,
                    "step {step}: short-turn overlay must stop once avatar scrolls above viewport \
                     (inline_y={expected_inline_y:?}, sticky={render_sticky:?})"
                );
                if saw_overhang_overlay {
                    saw_clean_exit = true;
                    break;
                }
            }
        }

        assert!(saw_inline_near_top, "expected to observe inline avatar near top");
        assert!(
            saw_overhang_overlay,
            "expected overlay to seamlessly continue overhanging avatar after first_ix unmounted"
        );
        assert!(
            saw_clean_exit,
            "expected overhanging avatar overlay to clear cleanly once scrolled off-screen"
        );
    });

    // Now scroll back UP across the unmount boundary using smooth-queued wheel events
    // and verify zero 1-frame lag or disappearance in the reverse direction too.
    let (wheel_pt, short_agent_first_ix, short_agent_turn_id) = cx.update(|_, cx| {
        let v = view.read(cx);
        let user0_turn_id = v.model.items[0].turn_id;
        let first_ix = v
            .model
            .next_turn_start_index(user0_turn_id)
            .expect("short 2-paragraph agent turn");
        let turn_id = v.model.items[first_ix].turn_id;
        (v.list_state.viewport_bounds().center(), first_ix, turn_id)
    });

    let mut saw_return_to_inline = false;
    for _ in 0..80 {
        let prev_top = cx.update(|_, cx| view.read(cx).list_state.logical_scroll_top());
        cx.simulate_event(gpui::ScrollEvent {
            position: wheel_pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(2.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let render_sticky = v.scroll.last_render_sticky.clone();
            let post_sticky = v.compute_sticky_avatar();
            assert_eq!(
                render_sticky, post_sticky,
                "smooth scroll frame must keep render sticky in lockstep with post-prepaint sticky"
            );
            if let Some(top_off) = v.list_state.resolved_scroll_top()
                && let Some(first_b) = v
                    .list_state
                    .unclipped_bounds_for_item_at(top_off, short_agent_first_ix)
            {
                let vp = v.list_state.viewport_bounds();
                let expected_inline_y = first_b.origin.y - vp.origin.y;
                let first_painted = v
                    .selection_state
                    .rendered_row_bounds
                    .borrow()
                    .iter()
                    .any(|&(ix, _)| ix == short_agent_first_ix);
                let overlay_for_turn = render_sticky.is_sticking
                    && render_sticky.active_turn_id == Some(short_agent_turn_id);
                if expected_inline_y < px(20.) && expected_inline_y + px(64.) > px(0.5) {
                    assert!(
                        (first_painted && !overlay_for_turn) ^ overlay_for_turn,
                        "upward smooth scroll must never blink or double-render avatar \
                         (prev_top={prev_top:?}, top_off={top_off:?}, inline_y={expected_inline_y:?}, first_painted={first_painted}, sticky={render_sticky:?})"
                    );
                    if first_painted && !overlay_for_turn {
                        saw_return_to_inline = true;
                    }
                }
            }
        });
        if saw_return_to_inline {
            break;
        }
    }
    assert!(
        saw_return_to_inline,
        "expected upward smooth scroll to return smoothly to inline avatar"
    );
}

#[test]
fn test_config_popover_list_max_height_bounds() {
    use crate::chat_view::popovers::{config_option_matches_query, config_popover_list_max_height};

    // Normal tall window caps at 360px.
    assert_eq!(
        config_popover_list_max_height(900.0, 44.0, true, false),
        360.0
    );
    assert_eq!(
        config_popover_list_max_height(900.0, 44.0, true, true),
        360.0
    );
    assert_eq!(
        config_popover_list_max_height(900.0, 44.0, false, false),
        360.0
    );

    // Compact window shrinks to fit below the anchor (and shrinks further with search bar open).
    assert_eq!(
        config_popover_list_max_height(400.0, 44.0, true, false),
        304.0
    );
    assert_eq!(
        config_popover_list_max_height(400.0, 44.0, true, true),
        270.0
    );
    assert_eq!(
        config_popover_list_max_height(400.0, 44.0, false, false),
        338.0
    );

    // Anchor near bottom falls back to full viewport height so snap_to_window can shift upward.
    assert_eq!(
        config_popover_list_max_height(600.0, 560.0, true, false),
        360.0
    );

    // Tiny window and non-finite inputs clamp safely.
    assert_eq!(
        config_popover_list_max_height(120.0, 44.0, true, true),
        80.0
    );
    assert_eq!(
        config_popover_list_max_height(f32::NAN, 44.0, true, false),
        360.0
    );
    assert_eq!(
        config_popover_list_max_height(900.0, f32::INFINITY, true, false),
        360.0
    );

    // Multi-token, case-insensitive matching across display name and underlying value.
    assert!(config_option_matches_query(
        "Anthropic / Claude Opus 5 Fast",
        "claude-opus-5-fast",
        ""
    ));
    assert!(config_option_matches_query(
        "Anthropic / Claude Opus 5 Fast",
        "claude-opus-5-fast",
        "   "
    ));
    assert!(config_option_matches_query(
        "Anthropic / Claude Opus 5 Fast",
        "claude-opus-5-fast",
        "claude fast"
    ));
    assert!(config_option_matches_query(
        "APInex / Gemini 4 Hydrogen",
        "gemini-4-hydrogen",
        "HYDROGEN 4"
    ));
    assert!(!config_option_matches_query(
        "APInex / Gemini 4 Hydrogen",
        "gemini-4-hydrogen",
        "opus 4"
    ));
}

#[gpui::test]
fn test_config_menu_submenu_scrolls_and_clamps_to_viewport(cx: &mut TestAppContext) {
    use crate::model::{ConfigOptionValue, SessionConfigOption};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        let models = (0..35)
            .map(|i| ConfigOptionValue {
                value: format!("model-{i}"),
                name: format!("Provider / Model {i}"),
            })
            .collect();
        v.model.config_options = vec![SessionConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: "model".to_string(),
            current_value: "model-25".to_string(),
            options: models,
        }];
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.toggle_config_menu(gpui::point(px(40.), px(44.)), cx);
            v.open_config_submenu("model".to_string(), cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let popover_bounds = cx
        .debug_bounds("config-menu-popover")
        .expect("config-menu-popover bounds");
    let scroll_bounds = cx
        .debug_bounds("config-menu-submenu-scroll")
        .expect("config-menu-submenu-scroll bounds");
    let (viewport_h, initial_offset, max_offset, chat_scroll_before) = cx.update(|window, cx| {
        let v = view.read(cx);
        let menu = v
            .overlays
            .config_menu
            .as_ref()
            .expect("config menu should be open");
        (
            window.viewport_size().height,
            menu.scroll_handle.offset(),
            menu.scroll_handle.max_offset(),
            v.current_scroll_y(),
        )
    });

    assert!(
        popover_bounds.bottom() <= viewport_h - px(7.),
        "popover bottom {:?} must fit inside viewport height {:?}",
        popover_bounds.bottom(),
        viewport_h
    );
    assert!(
        max_offset.y > px(100.),
        "35-item model submenu must overflow vertically and be scrollable, got max_offset={max_offset:?}"
    );
    assert!(
        initial_offset.y < px(0.),
        "opening submenu with selected item #25 must scroll it into view, got initial_offset={initial_offset:?}"
    );

    // Scrolling up with the mouse wheel over the submenu list must change its scroll offset
    // without leaking scroll events to the chat behind the popover.
    cx.simulate_event(gpui::ScrollEvent {
        position: scroll_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });

    let (after_wheel_offset, chat_scroll_after) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .config_menu
            .as_ref()
            .expect("config menu should remain open after scrolling");
        (menu.scroll_handle.offset(), v.current_scroll_y())
    });

    assert!(
        after_wheel_offset.y > initial_offset.y,
        "mouse wheel scroll up must move submenu scroll offset toward top: before={initial_offset:?}, after={after_wheel_offset:?}"
    );
    assert_eq!(
        chat_scroll_before, chat_scroll_after,
        "scrolling inside config popover must not scroll the chat underneath"
    );

    // Going back to root must reset the scroll offset to top.
    cx.update(|window, cx| {
        view.update(cx, ChatView::back_to_config_root);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .config_menu
            .as_ref()
            .expect("config menu should stay open at root");
        assert_eq!(menu.scroll_handle.offset().y, px(0.));
    });
}

#[gpui::test]
fn test_config_menu_optional_search_filters_and_selects(cx: &mut TestAppContext) {
    use crate::model::{ConfigOptionValue, SessionConfigOption};

    cx.update(aera_ui::text_input::bind_keys);
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.config_options = vec![SessionConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: "model".to_string(),
            current_value: "claude-opus-4-8".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "claude-opus-4-8".to_string(),
                    name: "Anthropic / Claude Opus 4.8".to_string(),
                },
                ConfigOptionValue {
                    value: "claude-sonnet-5-5".to_string(),
                    name: "Anthropic / Claude Sonnet 5.5".to_string(),
                },
                ConfigOptionValue {
                    value: "gemini-4-hydrogen".to_string(),
                    name: "APInex / Gemini 4 Hydrogen".to_string(),
                },
            ],
        }];
        v
    });
    let cx = &mut cx;

    // Open submenu: search is optional and closed by default, toggle button is visible.
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| {
            v.toggle_config_menu(gpui::point(px(40.), px(44.)), cx);
            v.open_config_submenu("model".to_string(), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("cfg-search-toggle").is_some(),
        "search toggle button should render when submenu has >1 options"
    );
    assert!(
        cx.debug_bounds("cfg-search-input-box").is_none(),
        "search input box must be hidden by default"
    );

    // Toggle search open -> input box renders and receives focus.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_config_search(window, cx));
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("cfg-search-input-box").is_some(),
        "search input box should render once toggled open"
    );

    // Filter down to only Gemini 4 Hydrogen (index 2).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.overlays
                .config_menu_filter
                .update(cx, |inp, cx| inp.set_value("gemini hydro", cx));
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("cfg-val-0").is_none());
    assert!(cx.debug_bounds("cfg-val-1").is_none());
    assert!(cx.debug_bounds("cfg-val-2").is_some());

    // Non-matching query shows empty state.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.overlays
                .config_menu_filter
                .update(cx, |inp, cx| inp.set_value("nonexistent", cx));
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("config-menu-empty").is_some());

    // Escape closes search and clears the query while keeping the popover open.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .config_menu
            .as_ref()
            .expect("first Escape must keep config menu open after closing search");
        assert!(!menu.search_open);
        assert_eq!(v.overlays.config_menu_filter.read(cx).value(), "");
    });
    assert!(cx.debug_bounds("cfg-search-input-box").is_none());
    assert!(cx.debug_bounds("cfg-val-0").is_some());

    // Re-open search, filter to Hydrogen, and press Enter to select it.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_config_search(window, cx));
        view.update(cx, |v, cx| {
            v.overlays
                .config_menu_filter
                .update(cx, |inp, cx| inp.set_value("hydrogen", cx));
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.overlays.config_menu.is_none(),
            "Enter on filtered match should select it and close popover"
        );
        assert_eq!(v.model.config_options[0].current_value, "gemini-4-hydrogen");
        assert_eq!(v.overlays.config_menu_filter.read(cx).value(), "");
    });
}

#[gpui::test]
fn test_first_scroll_after_ui_zoom_remeasures_without_jumps_and_preserves_parse_caches(
    cx: &mut TestAppContext,
) {
    use std::fmt::Write as _;

    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };
    use gpui::Bounds;

    use crate::AcpEvent;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v.set_smooth_scroll(false, cx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("show long conversation", cx);
            });
            v.submit_input(cx);

            let mut body = String::new();
            for i in 1..=35 {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                if i % 10 == 0 {
                    let _ = write!(
                        body,
                        "```rust\nfn block_{i}(x: usize) -> usize {{\n    x.saturating_add({i})\n}}\n```"
                    );
                } else if i == 15 {
                    body.push_str("| Col A | Col B |\n| --- | --- |\n| one | two |\n| three | four |");
                } else {
                    let _ = write!(
                        body,
                        "Paragraph {i}: long enough text to wrap across multiple lines at zoomed UI scale and verify smooth upward scrolling without height jumps."
                    );
                }
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(body),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        // Scroll from top to bottom at 100% zoom so every row is measured and parse caches are warm.
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        for _ in 0..40 {
            view.update(cx, |v, cx| {
                v.list_state.scroll_by(px(120.));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        }
        view.update(cx, |v, cx| {
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let (text_before, code_before, table_before, last_item_ix, height_100) = {
            let v = view.read(cx);
            assert_eq!(
                v.list_state.unmeasured_count_for_test(),
                0,
                "all rows should be measured at 100% zoom before zooming"
            );
            let last_ix = v.model.items.len() - 1;
            let h = v
                .row_bounds(last_ix)
                .expect("last item bounds at 100% zoom")
                .size
                .height;
            (
                v.render_cache.text.borrow().len(),
                v.render_cache.code.borrow().len(),
                v.render_cache.table.borrow().len(),
                last_ix,
                h,
            )
        };
        assert!(text_before > 10, "expected warm text cache before zoom");
        assert!(code_before >= 3, "expected warm code cache before zoom");
        assert!(table_before >= 1, "expected warm table cache before zoom");

        // Zoom from 100% -> 200% (theme metrics + window rem size, same palette colors).
        view.update(cx, |v, cx| {
            let mut zoomed = v.theme.clone();
            zoomed.ui_zoom = 2.0;
            let mut syn = (*zoomed.syntax).clone();
            syn.font_size *= 2.0;
            syn.gutter_font_size *= 2.0;
            syn.line_height *= 2.0;
            syn.ui_zoom = 2.0;
            zoomed.syntax = std::sync::Arc::new(syn);
            v.set_theme(zoomed, cx);
        });
        window.set_rem_size(px(aera_ui::DEFAULT_REM_SIZE * 2.0));
        window.draw(cx).clear(cx);

        let (text_after, code_after, table_after, unmeasured_after_zoom, height_200) = {
            let v = view.read(cx);
            let h = v
                .row_bounds(last_item_ix)
                .expect("last item bounds at 200% zoom")
                .size
                .height;
            (
                v.render_cache.text.borrow().len(),
                v.render_cache.code.borrow().len(),
                v.render_cache.table.borrow().len(),
                v.list_state.unmeasured_count_for_test(),
                h,
            )
        };
        assert_eq!(
            text_after, text_before,
            "zoom-only set_theme must preserve parsed markdown text cache"
        );
        assert_eq!(
            code_after, code_before,
            "zoom-only set_theme must preserve syntax-highlighted code cache"
        );
        assert_eq!(
            table_after, table_before,
            "zoom-only set_theme must preserve parsed markdown table cache"
        );
        assert!(
            unmeasured_after_zoom > 0,
            "off-screen rows must be marked unmeasured after zoom so upward anchor protection runs"
        );
        assert!(
            height_200 > height_100 * 1.4,
            "row height at 200% zoom ({height_200:?}) must grow significantly over 100% zoom ({height_100:?})"
        );

        // First upward scroll after zoom: every step must shift visible rows down by the exact
        // scroll delta (no reverse jumps when off-screen rows enter from above).
        let step = px(32.);
        let mut checked_steps = 0usize;
        for step_ix in 0..30 {
            let before_rows: Vec<(usize, Bounds<Pixels>)> = view
                .read(cx)
                .selection_state
                .rendered_row_bounds
                .borrow()
                .clone();

            view.update(cx, |v, cx| {
                v.list_state.scroll_by(-step);
                cx.notify();
            });
            window.draw(cx).clear(cx);

            let after_rows: Vec<(usize, Bounds<Pixels>)> = view
                .read(cx)
                .selection_state
                .rendered_row_bounds
                .borrow()
                .clone();

            if let Some(&(ref_ix, before_b)) = before_rows
                .iter()
                .find(|&&(ix, _)| after_rows.iter().any(|&(aix, _)| aix == ix))
            {
                let after_b = after_rows
                    .iter()
                    .find(|&&(aix, _)| aix == ref_ix)
                    .map(|&(_, b)| b)
                    .expect("reference row in after_rows");
                let actual_shift = after_b.top() - before_b.top();
                // Stop asserting exact step once we hit the very top of the list.
                let at_top = view.read(cx).list_state.logical_scroll_top()
                    == ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.),
                    };
                if !at_top {
                    assert!(
                        (actual_shift - step).abs() <= px(1.5),
                        "step {step_ix} (row {ref_ix}): expected smooth +{step:?} shift on first upward scroll after zoom, got {actual_shift:?} (before={before_b:?}, after={after_b:?})"
                    );
                    checked_steps += 1;
                }
            }
        }
        assert!(
            checked_steps >= 10,
            "expected at least 10 verified upward scroll steps, got {checked_steps}"
        );
    });
}

#[gpui::test]
fn test_list_items_render_with_hanging_indent_and_preserve_selection_and_search(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    use crate::AcpEvent;
    use crate::selection::{ChatSelection, TextAnchor, hit_test_blocks, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("show list", cx);
            });
            v.submit_input(cx);

            let reply = concat!(
                "Готово! Всё переименовано в Conversations:\n\n",
                "- В тулбаре, дереве `Files`, панели `Projects`, поповере `Recent` и выборе проекта в `Agent` ",
                "— спокойная строка **Conversations** (`~/aera/conversations`), без закрепления и лишних кнопок, ",
                "чтобы текст гарантированно переносился на несколько строк при стандартной ширине окна.\n",
                "1. Первый нумерованный пункт с достаточно длинным описанием для гарантированного переноса на следующую строку ",
                "и проверки висячего отступа, сохранения номера маркера, выделения текста мышью и поиска по чату внутри списка, ",
                "чтобы текст гарантированно переносился на несколько строк при стандартной ширине тестового окна.\n",
                "2. Второй нумерованный пункт."
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(reply),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
            v.scroll_to_end();
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let para_ix = v
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::Text && b.raw_text().contains("Готово!"))
            .expect("intro paragraph");
        let unordered_ix = v
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ListItem && b.raw_text().contains("В тулбаре"))
            .expect("unordered list item");
        let ordered_ix = v
            .model
            .items
            .iter()
            .position(|b| {
                b.kind() == BlockKind::ListItem && b.raw_text().contains("Первый нумерованный")
            })
            .expect("ordered list item");

        // Ordered list must keep its numeric marker in plain text (not be rewritten to "- ").
        let unordered_plain = plain_text_for_item(&v.model.items[unordered_ix]).expect("plain");
        let ordered_plain = plain_text_for_item(&v.model.items[ordered_ix]).expect("plain");
        assert!(
            unordered_plain.starts_with("- В тулбаре"),
            "unordered list plain text should preserve `- ` prefix, got: {unordered_plain:?}"
        );
        assert!(
            ordered_plain.starts_with("1. Первый нумерованный"),
            "ordered list plain text must preserve `1. ` prefix, got: {ordered_plain:?}"
        );

        let rendered = v.selection_state.rendered_texts.borrow();
        let para_blk = rendered
            .iter()
            .find(|b| b.idx == para_ix)
            .expect("rendered paragraph");
        let unordered_blk = rendered
            .iter()
            .find(|b| b.idx == unordered_ix)
            .expect("rendered unordered list item");
        let ordered_blk = rendered
            .iter()
            .find(|b| b.idx == ordered_ix)
            .expect("rendered ordered list item");

        // Both list items must wrap onto >1 line so hanging indent is actually exercised.
        assert!(
            unordered_blk.bounds.size.height > px(30.),
            "expected wrapped unordered list item, got height {:?}",
            unordered_blk.bounds.size.height
        );
        assert!(
            ordered_blk.bounds.size.height > px(30.),
            "expected wrapped ordered list item, got height {:?}",
            ordered_blk.bounds.size.height
        );

        // Hanging indent: list item body text block must be shifted right past the marker column
        // and must NOT contain the marker inline (wrapped lines align with first body char).
        assert_eq!(
            unordered_blk.base_offset, 2,
            "unordered list body should start after `- ` (base_offset=2), got {}",
            unordered_blk.base_offset
        );
        assert!(
            !unordered_blk.plain.starts_with("- "),
            "unordered list body must not render `- ` inline: {:?}",
            unordered_blk.plain
        );
        assert!(
            unordered_blk.bounds.left() >= para_blk.bounds.left() + px(10.),
            "unordered list body must have hanging indent relative to paragraph (para_x={:?}, list_x={:?})",
            para_blk.bounds.left(),
            unordered_blk.bounds.left()
        );

        assert_eq!(
            ordered_blk.base_offset, 3,
            "ordered list body should start after `1. ` (base_offset=3), got {}",
            ordered_blk.base_offset
        );
        assert!(
            !ordered_blk.plain.starts_with("1. "),
            "ordered list body must not render `1. ` inline: {:?}",
            ordered_blk.plain
        );
        assert!(
            ordered_blk.bounds.left() >= para_blk.bounds.left() + px(16.),
            "ordered list body must have hanging indent relative to paragraph (para_x={:?}, list_x={:?})",
            para_blk.bounds.left(),
            ordered_blk.bounds.left()
        );

        // Unordered items render with a dot marker (`•`), ordered items keep their number (`1.`).
        {
            let cache = v.render_cache.text.borrow();
            let unordered_marker = cache
                .peek(unordered_blk.item_id)
                .and_then(|e| e.list_body.as_ref())
                .map(|lb| lb.marker.as_ref());
            let ordered_marker = cache
                .peek(ordered_blk.item_id)
                .and_then(|e| e.list_body.as_ref())
                .map(|lb| lb.marker.as_ref());
            assert_eq!(unordered_marker, Some("•"));
            assert_eq!(ordered_marker, Some("1."));
        }

        // Hit-testing on the marker gutter (left of body) lands at body start (`base_offset`).
        let gutter_pt = gpui::point(
            para_blk.bounds.left() + px(2.),
            unordered_blk.bounds.top() + px(6.),
        );
        let hit = hit_test_blocks(&rendered, gutter_pt).expect("gutter hit");
        assert_eq!(hit.item_id, unordered_blk.item_id);
        assert_eq!(hit.offset, unordered_blk.base_offset);

        // Cross-block selection copies full list text including markers.
        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: unordered_blk.item_id,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: ordered_blk.item_id,
                offset: ordered_plain.len(),
            },
        };
        let copied = sel.extract_text(&v.model.items);
        assert!(copied.contains("- В тулбаре"));
        assert!(copied.contains("1. Первый нумерованный"));
    });

    // Verify Cmd+F search still highlights and computes Y range cleanly inside the indented ListItem.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.find(&crate::chat_view::Find, window, cx);
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("спокойная строка", cx));
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let res = v
            .search
            .results
            .as_ref()
            .expect("search match in list item");
        assert_eq!(res.matches.len(), 1);
        let m = res.matches[0];
        let (y_top, y_bot) = v
            .search_match_y_range(m)
            .expect("search match y range inside indented list item");
        let rendered = v.selection_state.rendered_texts.borrow();
        let blk = rendered
            .iter()
            .find(|b| b.idx == m.item_idx)
            .expect("matched list item block");
        assert!(y_top >= blk.bounds.top() - px(1.) && y_bot <= blk.bounds.bottom() + px(1.));
    });
}

#[gpui::test]
fn test_chat_scroll_momentum_is_not_hijacked_by_expanded_tool_multibuffer(cx: &mut TestAppContext) {
    use std::fmt::Write as _;

    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, Diff, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallContent, ToolCallStatus, ToolKind,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v.set_smooth_scroll(false, cx);
        v
    });
    let cx = &mut cx;

    let tool_ix = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state
                .update(cx, |inp, cx| inp.set_value("inspect diff", cx));
            v.submit_input(cx);

            let mut top_text = String::new();
            for i in 0..18 {
                if !top_text.is_empty() {
                    top_text.push_str("\n\n");
                }
                let _ = write!(
                    top_text,
                    "Top spacer paragraph {i}: enough lines to scroll down from."
                );
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(top_text),
                    ))),
                )),
                cx,
            );

            let mut old_text = String::new();
            let mut new_text = String::new();
            for line in 1..=60 {
                let _ = writeln!(old_text, "let before_{line} = {line};");
                let _ = writeln!(new_text, "let after_{line} = {};", line * 2);
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-scroll-trap", "Edit demo.rs")
                            .kind(ToolKind::Edit)
                            .status(ToolCallStatus::Completed)
                            .content(vec![ToolCallContent::Diff(
                                Diff::new("src/demo.rs", new_text).old_text(old_text),
                            )]),
                    ),
                )),
                cx,
            );

            let mut bottom_text = String::new();
            for i in 0..18 {
                if !bottom_text.is_empty() {
                    bottom_text.push_str("\n\n");
                }
                let _ = write!(
                    bottom_text,
                    "Bottom spacer paragraph {i}: enough lines to keep scrolling below."
                );
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(bottom_text),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        // Expand the ToolGroup (if collapsed) and the ToolCall so its tall diff MultiBuffer
        // (capped at 320px) is mounted and scrollable.
        if let Some(group_ix) = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
        {
            view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
            window.draw(cx).clear(cx);
        }
        let ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolCall)
            .expect("tool call");
        view.update(cx, |v, cx| {
            v.toggle_expanded(ix, cx);
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        ix
    });

    // Pick a fixed pointer position in the middle of the chat viewport (initially over text).
    let scroll_pt = cx.update(|_, cx| view.read(cx).list_state.viewport_bounds().center());

    // Start a scroll gesture over chat text, then continue sending momentum Moved events
    // at the same pointer position until the expanded tool-call MultiBuffer slides under it.
    cx.simulate_event(gpui::ScrollEvent {
        position: scroll_pt,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Started,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let mut saw_tool_under_cursor = false;
    let mut chat_scrolled_while_over_tool = false;
    for _ in 0..40 {
        let (chat_y_before, tool_under_pt) = cx.update(|_, cx| {
            let v = view.read(cx);
            let y = -v.list_state.scroll_px_offset_for_scrollbar().y;
            let over_tool = v
                .row_bounds(tool_ix)
                .is_some_and(|b| b.contains(&scroll_pt));
            (y, over_tool)
        });
        if tool_under_pt {
            saw_tool_under_cursor = true;
        }

        cx.simulate_event(gpui::ScrollEvent {
            position: scroll_pt,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-45.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (chat_y_after, mb_scroll_y) = cx.update(|_, cx| {
            let v = view.read(cx);
            let y = -v.list_state.scroll_px_offset_for_scrollbar().y;
            let tool_id = v.model.items[tool_ix].id;
            let mb_y = v
                .render_cache
                .tool_multibuffers
                .borrow()
                .get(&tool_id)
                .map_or(0.0, |(_, ent)| ent.read(cx).target_scroll_y);
            (y, mb_y)
        });

        assert_eq!(
            mb_scroll_y, 0.0,
            "chat momentum scroll must NEVER be hijacked by passing tool-call MultiBuffer"
        );
        if tool_under_pt && chat_y_after > chat_y_before + px(1.) {
            chat_scrolled_while_over_tool = true;
            break;
        }
    }

    assert!(
        saw_tool_under_cursor,
        "expected expanded tool-call MultiBuffer to slide under scroll_pt during chat scroll"
    );
    assert!(
        chat_scrolled_while_over_tool,
        "expected chat to keep scrolling smoothly while tool-call MultiBuffer is under cursor"
    );
    assert!(
        cx.update(|_, cx| view
            .read(cx)
            .list_state
            .is_cursor_suppressed_on_scroll_for_test()),
        "cursor must stay locked to Arrow (suppressing IBeam) while scrolling chat past tool MultiBuffer"
    );

    // Moving the pointer deliberately clears scroll-cursor suppression.
    cx.simulate_mouse_move(
        gpui::point(scroll_pt.x + px(12.), scroll_pt.y + px(4.)),
        None,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !cx.update(|_, cx| view
            .read(cx)
            .list_state
            .is_cursor_suppressed_on_scroll_for_test()),
        "deliberate pointer movement must restore normal hover cursor"
    );

    // Now start a FRESH scroll gesture (TouchPhase::Started) directly over the tool-call
    // MultiBuffer -> it MUST scroll inside the MultiBuffer.
    let tool_center = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(tool_ix)
            .expect("tool call visible")
            .center()
    });
    cx.simulate_event(gpui::ScrollEvent {
        position: tool_center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Started,
        source: gpui::ScrollSource::Pointer,
    });
    cx.simulate_event(gpui::ScrollEvent {
        position: tool_center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-80.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let tool_id = v.model.items[tool_ix].id;
        let mb_y = v
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&tool_id)
            .expect("tool multibuffer cached")
            .1
            .read(cx)
            .target_scroll_y;
        assert!(
            mb_y > 10.0,
            "fresh gesture over tool-call MultiBuffer must scroll inside it, got {mb_y}"
        );
    });

    // Continue scrolling UP inside the SAME gesture past the MultiBuffer's top edge ->
    // momentum must stay absorbed by the MultiBuffer and NOT spill out into the outer chat!
    let chat_y_at_mb_scroll =
        cx.update(|_, cx| -view.read(cx).list_state.scroll_px_offset_for_scrollbar().y);
    for _ in 0..6 {
        cx.simulate_event(gpui::ScrollEvent {
            position: tool_center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(90.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.update(|_, cx| {
        let chat_y_after = -view.read(cx).list_state.scroll_px_offset_for_scrollbar().y;
        assert!(
            (chat_y_after - chat_y_at_mb_scroll).abs() < px(0.5),
            "hitting the MultiBuffer edge mid-gesture must NOT spill momentum into the chat \
             (before={chat_y_at_mb_scroll:?}, after={chat_y_after:?})"
        );
    });

    // After the gesture has settled (>350ms), starting a fresh UPWARD gesture while already
    // resting at the MultiBuffer's top edge must bubble cleanly to the chat.
    std::thread::sleep(std::time::Duration::from_millis(370));
    cx.simulate_event(gpui::ScrollEvent {
        position: tool_center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(60.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Started,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let chat_y_after = -view.read(cx).list_state.scroll_px_offset_for_scrollbar().y;
        assert!(
            chat_y_after < chat_y_at_mb_scroll - px(10.),
            "upward scroll when embedded MultiBuffer is resting at top edge must bubble to chat \
             (before={chat_y_at_mb_scroll:?}, after={chat_y_after:?})"
        );
    });
}
