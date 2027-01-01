use std::borrow::Cow;

use super::tools::{
    single_line_header, tool_group_display_title, tool_group_display_title_with_elapsed,
};

#[test]
fn single_line_header_collapses_newlines_and_whitespace() {
    assert_eq!(
        single_line_header("python3 - <<'PY'\nfrom pathlib import Path\n\nroot = Path(\"/a\")\nPY"),
        "python3 - <<'PY' from pathlib import Path root = Path(\"/a\") PY"
    );
    assert_eq!(single_line_header("  \n\t  ls -la \r\n "), "ls -la");
    assert!(matches!(
        single_line_header("Read src/main.rs"),
        Cow::Borrowed("Read src/main.rs")
    ));
}

#[test]
fn tool_group_title_switches_between_working_and_worked() {
    assert_eq!(
        tool_group_display_title("Worked (1 shell, 2 reads)", true),
        "Working (1 shell, 2 reads)"
    );
    assert!(matches!(
        tool_group_display_title("Working (1 shell, 2 reads)", true),
        Cow::Borrowed("Working (1 shell, 2 reads)")
    ));
    assert!(matches!(
        tool_group_display_title("Worked (1 shell, 2 reads)", false),
        Cow::Borrowed("Worked (1 shell, 2 reads)")
    ));
    assert_eq!(
        tool_group_display_title("worked (1 shell, 2 reads)", true),
        "Working (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title("working (1 shell, 2 reads)", true),
        "Working (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title("worked (1 shell, 2 reads)", false),
        "Worked (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title("Working (9 shells)", false),
        "Worked (9 shells)"
    );
    assert_eq!(
        tool_group_display_title("working (9 shells)", false),
        "Worked (9 shells)"
    );
}

#[test]
fn tool_group_title_formats_elapsed_duration_for_active_and_finished_states() {
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (1 shell, 2 reads)", true, Some(0)),
        "Working (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (1 shell, 2 reads)", true, Some(12)),
        "Working 12s (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (1 shell, 2 reads)", false, Some(42)),
        "Worked 42s (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (3 shells)", false, Some(60)),
        "Worked 1m (3 shells)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (3 shells)", false, Some(65)),
        "Worked 1m 5s (3 shells)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (3 shells)", false, Some(3600)),
        "Worked 1h (3 shells)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked (3 shells)", false, Some(3905)),
        "Worked 1h 5m (3 shells)"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked", false, Some(9)),
        "Worked 9s"
    );
    assert_eq!(
        tool_group_display_title_with_elapsed("Worked", true, Some(9)),
        "Working 9s"
    );
}

#[gpui::test]
fn compact_tool_row_click_toggles_expand_and_review_chip_emits_diffs(
    cx: &mut gpui::TestAppContext,
) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use agent_client_protocol::v1::schema::{
        SessionNotification, SessionUpdate, ToolCall, ToolCallContent, ToolCallStatus,
        ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };
    use gpui::{MouseButton, px};

    use crate::acp_client::AcpEvent;
    use crate::chat_view::{ChatView, ReviewDiffsRequested, bind_chat_keys};
    use crate::model::BlockKind;
    use crate::text_input;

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

    let reviews: Rc<RefCell<Vec<ReviewDiffsRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let reviews_cb = reviews.clone();

    let (tool_ix, tool_id, row_bounds) = cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            reviews_cb.borrow_mut().push(ev.clone());
        })
        .detach();

        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("edit main", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-compact-1", "Edit src/main.rs")
                            .kind(ToolKind::Edit)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        "tc-compact-1",
                        ToolCallUpdateFields::new()
                            .status(ToolCallStatus::Completed)
                            .content(vec![ToolCallContent::Diff(
                                agent_client_protocol::v1::schema::Diff::new(
                                    "src/main.rs",
                                    "fn main() {\n    println!(\"hi\");\n}\n",
                                )
                                .old_text("fn main() {}\n"),
                            )]),
                    )),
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

        let v = view.read(cx);
        let group_ix = v
            .model
            .items
            .iter()
            .rposition(|b| b.kind() == BlockKind::ToolGroup)
            .expect("tool group present");
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .rposition(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "tc-compact-1")
            .expect("tool call present");
        let item_id = v.model.items[ix].id;
        assert!(
            v.render_cache.tool_headers.borrow().contains_key(item_id),
            "tool header must be cached after draw"
        );
        let bounds = v.row_bounds(ix).expect("tool row bounds");
        (ix, item_id, bounds)
    });

    // Clicking the middle of the row expands, then collapses back.
    let mid_pt = gpui::point(row_bounds.center().x, row_bounds.center().y);
    cx.simulate_mouse_down(mid_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(mid_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).model.items[tool_ix].expanded,
            "clicking CompactToolRow must expand it"
        );
    });

    cx.simulate_mouse_down(mid_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(mid_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            !view.read(cx).model.items[tool_ix].expanded,
            "clicking CompactToolRow again must collapse it"
        );
    });

    // Clicking the `+N -M` review chip (row_div has 18px px + 12px inner pr + 2px hdr px
    // = 32px to the right of the chip) must emit ReviewDiffsRequested without expanding the row.
    let review_x = row_bounds.right() - px(18. + 12. + 2. + 12.);
    let review_pt = gpui::point(review_x, row_bounds.center().y);
    cx.simulate_mouse_move(review_pt, None, gpui::Modifiers::default());
    cx.simulate_mouse_down(review_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(review_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.model.items[tool_ix].id, tool_id);
        assert!(
            !v.model.items[tool_ix].expanded,
            "clicking review chip must not toggle row expansion"
        );
        assert_eq!(reviews.borrow().len(), 1);
        assert_eq!(reviews.borrow()[0].diffs.len(), 1);
        assert_eq!(reviews.borrow()[0].diffs[0].path, "src/main.rs");
    });
}

#[gpui::test]
fn compact_tool_row_review_chip_hover_triggers_immediate_refresh_on_enter_and_leave(
    cx: &mut gpui::TestAppContext,
) {
    use std::cell::Cell;
    use std::rc::Rc;

    use agent_client_protocol::v1::schema::{
        SessionNotification, SessionUpdate, ToolCall, ToolCallContent, ToolCallStatus,
        ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };
    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
        px,
    };

    use crate::acp_client::AcpEvent;
    use crate::chat_view::{ChatView, bind_chat_keys};
    use crate::model::BlockKind;
    use crate::text_input;

    struct CountingChatHost {
        chat: Entity<ChatView>,
        renders: Rc<Cell<usize>>,
    }

    impl Render for CountingChatHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div().size_full().child(self.chat.clone())
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let renders = Rc::new(Cell::new(0usize));
    let renders_host = Rc::clone(&renders);
    let (host, mut cx) = cx.add_window_view(|window, cx| {
        let chat = cx.new(|cx| {
            let mut v = ChatView::new(window, cx);
            v.acp.cmd_tx = Some(cmd_tx);
            v.acp.is_acp = true;
            v
        });
        CountingChatHost {
            chat,
            renders: renders_host,
        }
    });
    let cx = &mut cx;

    let row_bounds = cx.update(|window, cx| {
        let view = host.read(cx).chat.clone();
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("edit main", cx);
            });
            v.submit_input(cx);
            let sid = v.model.session_id.clone();
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-hover-1", "Edit src/main.rs")
                            .kind(ToolKind::Edit)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        "tc-hover-1",
                        ToolCallUpdateFields::new()
                            .status(ToolCallStatus::Completed)
                            .content(vec![ToolCallContent::Diff(
                                agent_client_protocol::v1::schema::Diff::new(
                                    "src/main.rs",
                                    "fn main() {\n    println!(\"hi\");\n}\n",
                                )
                                .old_text("fn main() {}\n"),
                            )]),
                    )),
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

        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .rposition(|b| b.kind() == BlockKind::ToolGroup)
            .expect("tool group present");
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .rposition(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "tc-hover-1")
            .expect("tool call present");
        let user_id = v.model.items[..ix]
            .iter()
            .rfind(|b| b.kind() == BlockKind::Text)
            .expect("visible user message sibling")
            .id;
        let tool_id = v.model.items[ix].id;
        (v.row_bounds(ix).expect("tool row bounds"), tool_id, user_id)
    });
    let (row_bounds, tool_id, user_id) = row_bounds;
    // Let the post-turn aura fadeout finish before asserting zero idle redraws on mouse move.
    {
        use gpui::TestBackgroundExecutorExt as _;
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
    }
    cx.run_until_parked_with_frame();

    let mid_pt = gpui::point(row_bounds.center().x, row_bounds.center().y);
    let mid_pt_2 = gpui::point(row_bounds.center().x + px(4.), row_bounds.center().y);
    let review_pt = gpui::point(
        row_bounds.right() - px(18. + 12. + 2. + 12.),
        row_bounds.center().y,
    );
    let review_pt_inside = gpui::point(review_pt.x + px(2.), review_pt.y);

    // Move pointer into the window once so GPUI's initial window-hover refresh completes
    // before measuring per-move redraws.
    cx.simulate_mouse_move(mid_pt, None, gpui::Modifiers::default());
    cx.run_until_parked_with_frame();

    // Moving outside the review chip should not trigger a refresh.
    let before_outside = renders.get();
    let (chat_renders_outside, user_renders_before) = cx.update(|_, cx| {
        let chat = host.read(cx).chat.read(cx);
        let ur = chat.render_cache.row_cache.slot_render_count(user_id);
        assert!(
            ur.is_some(),
            "expected visible sibling user row in row_cache"
        );
        (chat.render_count.get(), ur)
    });
    cx.simulate_mouse_move(mid_pt_2, None, gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    assert_eq!(
        renders.get(),
        before_outside,
        "moving mouse outside review chip must not trigger unnecessary redraws"
    );
    cx.update(|_, cx| {
        let chat = host.read(cx).chat.read(cx);
        assert_eq!(chat.render_count.get(), chat_renders_outside);
        assert_eq!(chat.render_cache.hovered_review_item.get(), None);
        assert_eq!(
            chat.render_cache.row_cache.slot_render_count(user_id),
            user_renders_before
        );
    });

    // Entering the `+N -M` review chip must trigger an immediate refresh on ChatView only.
    let chat_renders_enter = cx.update(|_, cx| host.read(cx).chat.read(cx).render_count.get());
    cx.simulate_mouse_move(review_pt, None, gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        let chat = host.read(cx).chat.read(cx);
        assert!(
            chat.render_count.get() > chat_renders_enter,
            "entering review chip must immediately redraw ChatView to paint hover state"
        );
        assert_eq!(chat.render_cache.hovered_review_item.get(), Some(tool_id));
        assert_eq!(
            chat.render_cache.row_cache.slot_render_count(user_id),
            user_renders_before,
            "hovering a tool review chip must not re-render unrelated sibling rows"
        );
    });

    // Moving within the already-hovered review chip must not keep refreshing.
    let before_inside = renders.get();
    let chat_renders_inside = cx.update(|_, cx| host.read(cx).chat.read(cx).render_count.get());
    cx.simulate_mouse_move(review_pt_inside, None, gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    assert_eq!(
        renders.get(),
        before_inside,
        "moving within already-hovered review chip must not spam redraws"
    );
    cx.update(|_, cx| {
        let chat = host.read(cx).chat.read(cx);
        assert_eq!(chat.render_count.get(), chat_renders_inside);
        assert_eq!(chat.render_cache.hovered_review_item.get(), Some(tool_id));
    });

    // Leaving the review chip must trigger an immediate refresh to clear hover state.
    let chat_renders_leave = cx.update(|_, cx| host.read(cx).chat.read(cx).render_count.get());
    cx.simulate_mouse_move(mid_pt, None, gpui::Modifiers::default());
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        let chat = host.read(cx).chat.read(cx);
        assert!(
            chat.render_count.get() > chat_renders_leave,
            "leaving review chip must immediately redraw ChatView to clear hover state"
        );
        assert_eq!(chat.render_cache.hovered_review_item.get(), None);
        assert_eq!(
            chat.render_cache.row_cache.slot_render_count(user_id),
            user_renders_before,
            "leaving tool review chip must not re-render unrelated sibling rows"
        );
    });
}

#[gpui::test]
fn compact_tool_row_falls_back_to_detail_when_persisted_search_title_is_empty(
    cx: &mut gpui::TestAppContext,
) {
    use crate::chat_view::{ChatView, bind_chat_keys};
    use crate::model::{BlockKind, ChatBlockItem, ToolBadge, ToolCallBlock, ToolStatus};
    use crate::text_input;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let item_id = cx.update(|window, cx| {
        let id = view.update(cx, |v, _cx| {
            let mut item = ChatBlockItem::tool_call(
                9001,
                1,
                ToolCallBlock {
                    tool_id: "legacy-search-1".into(),
                    badge: ToolBadge::Search,
                    status: ToolStatus::Completed,
                    title: "".into(),
                    file_path: None,
                    detail: "### Overview: Automated GUI App Demo Recording\nMore text".to_string(),
                    diffs: Vec::new(),
                    body_blob: None,
                    content_revision: 0,
                },
            );
            item.is_first_in_turn = true;
            item.is_last_in_turn = true;
            v.model.items.push(item);
            v.list_state.splice(0..0, v.model.items.len());
            9001u64
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.model
                .items
                .iter()
                .any(|b| b.kind() == BlockKind::ToolCall)
        );
        let headers = v.render_cache.tool_headers.borrow();
        let cached = headers.get(id).expect("header must be cached");
        assert_eq!(
            cached.title_text.as_ref(),
            "Overview: Automated GUI App Demo Recording"
        );
        id
    });
    assert_eq!(item_id, 9001);
}

#[test]
fn build_review_display_map_splits_distant_edits_and_collapses_gap() {
    use super::build_review_display_map;
    use crate::model::ToolDiff;
    use std::fmt::Write as _;

    let mut old = String::new();
    let mut new = String::new();
    for i in 1..=60 {
        let _ = writeln!(old, "line {i}");
        if i == 10 {
            new.push_str("line 10 changed\n");
        } else if i == 50 {
            new.push_str("line 50 changed\n");
        } else {
            let _ = writeln!(new, "line {i}");
        }
    }

    let diffs = vec![ToolDiff {
        path: "src/app/projects_panel.rs".to_string(),
        old_text: Some(old),
        new_text: new,
        hunks: Vec::new(),
        added_lines: 2,
        deleted_lines: 2,
    }];
    let (dm, added, deleted) = build_review_display_map(&diffs);
    assert_eq!((added, deleted), (2, 2));
    assert_eq!(dm.multi_buffer.excerpts.len(), 2);
    assert_eq!(
        dm.multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.is_file_start)
            .count(),
        1
    );
    assert_eq!(dm.excerpt_locations.len(), 2);
    assert!(dm.excerpt_locations[0].has_bottom_gap);
    assert!(dm.excerpt_locations[0].bottom_hidden > 30);
}

#[test]
fn incremental_code_highlighting_matches_full_pass_across_multiline_comments_and_streaming() {
    use super::{highlight_code_block, highlight_code_lines};
    use crate::theme::ChatTheme;

    let theme = ChatTheme::default();
    let sample = concat!(
        "fn demo(x: usize) -> usize {\n",
        "    /* multi-line\n",
        "       comment with fn keyword\n",
        "       still inside */\n",
        "    let s = \"hello world\";\r\n",
        "\n",
        "    x + s.len()\n",
        "}\n",
    );
    let lang = aera_syntax::normalize_code_language("rust");

    let mut stable_bytes = 0usize;
    let mut stable_runs_len = 0usize;
    let mut stable_state = aera_syntax::LexerState::Normal;
    let mut runs = Vec::new();

    for end in 1..=sample.len() {
        if !sample.is_char_boundary(end) {
            continue;
        }
        let prefix = &sample[..end];
        runs.truncate(stable_runs_len);
        let (next_bytes, next_runs_len, next_state) = highlight_code_lines(
            &prefix[stable_bytes..],
            stable_bytes,
            lang,
            stable_state,
            &theme,
            &mut runs,
        );
        stable_bytes = next_bytes;
        stable_runs_len = next_runs_len;
        stable_state = next_state;

        let expected = highlight_code_block(prefix, "rust", &theme);
        assert_eq!(
            runs, expected,
            "incremental highlight diverged from full pass at prefix len {end}"
        );
    }
}

#[gpui::test]
fn edited_files_card_suppresses_hover_on_scroll_until_pointer_moves(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};

    use crate::chat_view::{ChatView, bind_chat_keys};
    use crate::model::{AuthorRole, ChatBlockItem, ListOp, TextKind};
    use crate::text_input;
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        let mut items = Vec::new();
        let mut id = 1u64;
        for turn in 1..=25i32 {
            items.push(
                ChatBlockItem::text(
                    id,
                    turn,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Filler paragraph {turn} for scrollable chat viewport."),
                    None,
                )
                .with_turn_bounds(true, true),
            );
            id += 1;
        }
        let summary = EditedFilesSummary {
            files: vec![
                EditedFileItem {
                    path: "crates/aera-agent-chat/src/blocks_ui/mod.rs".to_string(),
                    additions: 90,
                    deletions: 23,
                },
                EditedFileItem {
                    path: "crates/aera-agent-chat/src/blocks_ui/tests.rs".to_string(),
                    additions: 49,
                    deletions: 0,
                },
            ],
            ..Default::default()
        };
        items.push(ChatBlockItem::edited_files(id, 26, summary).with_turn_bounds(true, true));
        v.model.items = items;
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| window.draw(cx).clear(cx));
    let ef_ix = cx.update(|_, cx| view.read(cx).model.items.len() - 1);
    let ef_bounds = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(ef_ix)
            .expect("edited files card bounds")
    });
    let scroll_pt = point(ef_bounds.center().x, ef_bounds.center().y);

    assert!(
        !cx.update(|_, cx| view.read(cx).list_state.is_hover_suppressed_on_scroll()),
        "hover must not be suppressed before scrolling"
    );

    // Scrolling the chat suppresses hover backgrounds and keeps them suppressed
    // even after momentum settles, until the user deliberately moves the pointer.
    cx.simulate_event(ScrollEvent {
        position: scroll_pt,
        delta: ScrollDelta::Pixels(point(px(0.), px(60.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        view.update(cx, |v, _| {
            v.list_state.expire_interactive_scroll_cooldown_for_test();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.update(|_, cx| view.read(cx).list_state.is_hover_suppressed_on_scroll()),
        "hover must remain suppressed after scroll until pointer moves"
    );

    // Deliberate pointer movement restores hover and invalidates cached EditedFiles row.
    cx.simulate_mouse_move(
        point(scroll_pt.x + px(14.), scroll_pt.y + px(4.)),
        None,
        Modifiers::default(),
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !cx.update(|_, cx| view.read(cx).list_state.is_hover_suppressed_on_scroll()),
        "pointer movement must restore hover"
    );
}

#[gpui::test]
fn tool_group_and_tool_call_hover_highlights_and_suppresses_on_scroll(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};

    use crate::chat_view::{ChatView, bind_chat_keys};
    use crate::model::{
        AuthorRole, ChatBlockItem, ListOp, TextKind, ToolBadge, ToolCallBlock, ToolStatus,
    };
    use crate::text_input;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        let mut items = Vec::new();
        let mut id = 1u64;
        for turn in 1..=20i32 {
            items.push(
                ChatBlockItem::text(
                    id,
                    turn,
                    AuthorRole::Agent,
                    TextKind::Paragraph,
                    format!("Filler paragraph {turn} for scrollable chat viewport."),
                    None,
                )
                .with_turn_bounds(true, true),
            );
            id += 1;
        }
        let mut group =
            ChatBlockItem::tool_group(id, 21, 1, "Worked (1 read)").with_turn_bounds(true, false);
        group.expanded = true;
        items.push(group);
        id += 1;
        let mut tc = ChatBlockItem::tool_call(
            id,
            21,
            ToolCallBlock {
                tool_id: "t-read".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Completed,
                title: "Read src/main.rs".into(),
                file_path: None,
                detail: "fn main() {}".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        )
        .with_turn_bounds(false, true);
        tc.group_id = 1;
        items.push(tc);
        v.model.items = items;
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (group_id, group_bounds, tool_id, tool_bounds) = cx.update(|_, cx| {
        let v = view.read(cx);
        let g_ix = v.model.items.len() - 2;
        let t_ix = v.model.items.len() - 1;
        (
            v.model.items[g_ix].id,
            v.row_bounds(g_ix).expect("tool group bounds"),
            v.model.items[t_ix].id,
            v.row_bounds(t_ix).expect("tool call bounds"),
        )
    });

    // Hovering "Worked" group highlights it.
    let group_pt = point(group_bounds.center().x, group_bounds.center().y);
    cx.simulate_mouse_move(group_pt, None, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        cx.update(|_, cx| view.read(cx).render_cache.hovered_tool_row.get()),
        Some(group_id)
    );

    // Moving onto the tool call highlights the tool call.
    let tool_pt = point(tool_bounds.center().x, tool_bounds.center().y);
    cx.simulate_mouse_move(tool_pt, None, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        cx.update(|_, cx| view.read(cx).render_cache.hovered_tool_row.get()),
        Some(tool_id)
    );

    // Scrolling suppresses hover even while pointer stays over the viewport.
    cx.simulate_event(ScrollEvent {
        position: tool_pt,
        delta: ScrollDelta::Pixels(point(px(0.), px(60.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.update(|_, cx| view.read(cx).list_state.is_hover_suppressed_on_scroll()),
        "scroll must suppress tool row hover"
    );

    // Deliberate pointer movement restores hover detection.
    cx.simulate_mouse_move(
        point(tool_pt.x + px(14.), tool_pt.y),
        None,
        Modifiers::default(),
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !cx.update(|_, cx| view.read(cx).list_state.is_hover_suppressed_on_scroll()),
        "deliberate pointer move must restore tool row hover"
    );
}

#[gpui::test]
fn read_image_tool_row_click_context_menu_and_keyboard_actions(cx: &mut gpui::TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Modifiers, MouseButton, point, px};

    use crate::chat_view::{ChatView, OpenFileRequested, bind_chat_keys};
    use crate::model::{ChatBlockItem, ListOp, ToolBadge, ToolCallBlock, ToolStatus};
    use crate::selection::{ChatSelection, TextAnchor};
    use crate::text_input;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        let img_tool = ChatBlockItem::tool_call(
            101,
            1,
            ToolCallBlock {
                tool_id: "img-read".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Completed,
                title: "bust_side135.png".into(),
                file_path: Some("/abs/dir/bust_side135.png".into()),
                detail: "Showing binary file of type image/png (MediaResolution=high)".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        )
        .with_turn_bounds(true, false);
        let rs_tool = ChatBlockItem::tool_call(
            102,
            1,
            ToolCallBlock {
                tool_id: "rs-read".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Completed,
                title: "main.rs".into(),
                file_path: Some("/abs/dir/main.rs".into()),
                detail: "fn main() {}".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        )
        .with_turn_bounds(false, false);
        let failed_img_tool = ChatBlockItem::tool_call(
            103,
            1,
            ToolCallBlock {
                tool_id: "fail-img-read".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Failed,
                title: "missing.png".into(),
                file_path: Some("/abs/dir/missing.png".into()),
                detail: "file not found".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        )
        .with_turn_bounds(false, true);
        v.model.items = vec![img_tool, rs_tool, failed_img_tool];
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    let opened: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let opened_sub = Rc::clone(&opened);
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
            opened_sub.borrow_mut().push(ev.clone());
        })
    });

    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let row_center = |cx: &mut gpui::VisualTestContext, idx: usize| {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let b = view.read(cx).row_bounds(idx).expect("row bounds");
            point(b.origin.x + px(140.), b.center().y)
        })
    };

    // 1. Left-clicking completed `[Read] bust_side135.png` emits OpenFileRequested without expanding.
    let img_pt = row_center(cx, 0);
    cx.simulate_mouse_move(img_pt, None, Modifiers::default());
    cx.simulate_mouse_down(img_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(img_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        *opened.borrow(),
        vec![OpenFileRequested {
            path: "/abs/dir/bust_side135.png".to_string(),
            line: None,
        }]
    );
    assert!(!cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    // 2. Left-clicking non-image `[Read] main.rs` toggles expansion without emitting OpenFileRequested.
    let rs_pt = row_center(cx, 1);
    cx.simulate_mouse_down(rs_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(rs_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 1);
    assert!(cx.update(|_, cx| view.read(cx).model.items[1].expanded));

    // 3. Left-clicking failed `[Read] missing.png` toggles expansion without emitting OpenFileRequested.
    let fail_pt = row_center(cx, 2);
    cx.simulate_mouse_down(fail_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(fail_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 1);
    assert!(cx.update(|_, cx| view.read(cx).model.items[2].expanded));

    // 4. Right-clicking `[Read] bust_side135.png` opens context menu with Open in Viewer + Show Output.
    cx.simulate_mouse_down(img_pt, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(img_pt, MouseButton::Right, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-link-menu").is_some());
    let open_bounds = cx
        .debug_bounds("link-ctx-open")
        .expect("Open in Viewer menu row");
    assert!(cx.debug_bounds("link-ctx-toggle-tool-output").is_some());
    cx.simulate_mouse_down(
        open_bounds.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        open_bounds.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 2);
    assert!(!cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    // Right-click again and click Show Output -> expands tool output.
    cx.simulate_mouse_down(img_pt, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(img_pt, MouseButton::Right, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let toggle_bounds = cx
        .debug_bounds("link-ctx-toggle-tool-output")
        .expect("Show Output menu row");
    cx.simulate_mouse_down(
        toggle_bounds.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        toggle_bounds.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.update(|_, cx| view.read(cx).model.items[0].expanded));
    assert_eq!(opened.borrow().len(), 2);

    // 5. Keyboard on `[Read] bust_side135.png`: Enter and Cmd+Enter open image; Space toggles output.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.model.items[0].expanded = false;
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 101,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 3);
    assert!(!cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 4);
    assert!(!cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    cx.simulate_keystrokes("space");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 4);
    assert!(cx.update(|_, cx| view.read(cx).model.items[0].expanded));
}

#[gpui::test]
fn read_video_tool_row_click_context_menu_and_keyboard_actions(cx: &mut gpui::TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Modifiers, MouseButton, point, px};

    use crate::chat_view::{ChatView, OpenFileRequested, bind_chat_keys};
    use crate::model::{ChatBlockItem, ListOp, ToolBadge, ToolCallBlock, ToolStatus};
    use crate::selection::{ChatSelection, TextAnchor};
    use crate::text_input;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        let video_tool = ChatBlockItem::tool_call(
            201,
            1,
            ToolCallBlock {
                tool_id: "vid-read".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Completed,
                title: "live_debug_option_right_slowmo.mp4".into(),
                file_path: Some("/abs/dir/live_debug_option_right_slowmo.mp4".into()),
                detail: "Showing binary file of type video/mp4".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        )
        .with_turn_bounds(true, false);
        let failed_video_tool = ChatBlockItem::tool_call(
            202,
            1,
            ToolCallBlock {
                tool_id: "vid-fail".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Failed,
                title: "missing.mp4".into(),
                file_path: Some("/abs/dir/missing.mp4".into()),
                detail: "file not found".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        )
        .with_turn_bounds(false, true);
        v.model.items = vec![video_tool, failed_video_tool];
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    let opened: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let opened_sub = Rc::clone(&opened);
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
            opened_sub.borrow_mut().push(ev.clone());
        })
    });

    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let row_center = |cx: &mut gpui::VisualTestContext, idx: usize| {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let b = view.read(cx).row_bounds(idx).expect("row bounds");
            point(b.origin.x + px(140.), b.center().y)
        })
    };

    // 1. Left-clicking completed `[Read] live_debug_option_right_slowmo.mp4` emits OpenFileRequested.
    let vid_pt = row_center(cx, 0);
    cx.simulate_mouse_move(vid_pt, None, Modifiers::default());
    cx.simulate_mouse_down(vid_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(vid_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        *opened.borrow(),
        vec![OpenFileRequested {
            path: "/abs/dir/live_debug_option_right_slowmo.mp4".to_string(),
            line: None,
        }]
    );
    assert!(!cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    // 2. Left-clicking failed `[Read] missing.mp4` expands error output instead of opening.
    let fail_pt = row_center(cx, 1);
    cx.simulate_mouse_down(fail_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(fail_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 1);
    assert!(cx.update(|_, cx| view.read(cx).model.items[1].expanded));

    // 3. Right-clicking `[Read] *.mp4` opens context menu with Open + Show Output.
    cx.simulate_mouse_down(vid_pt, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(vid_pt, MouseButton::Right, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("chat-link-menu").is_some());
    assert!(cx.debug_bounds("link-ctx-open").is_some());
    let toggle_bounds = cx
        .debug_bounds("link-ctx-toggle-tool-output")
        .expect("Show Output menu row");
    cx.simulate_mouse_down(
        toggle_bounds.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        toggle_bounds.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    // 4. Keyboard Enter opens video; Space toggles output.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.model.items[0].expanded = false;
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 201,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 2);
    assert!(!cx.update(|_, cx| view.read(cx).model.items[0].expanded));

    cx.simulate_keystrokes("space");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(opened.borrow().len(), 2);
    assert!(cx.update(|_, cx| view.read(cx).model.items[0].expanded));
}

#[gpui::test]
fn config_menu_overlay_clears_and_blocks_underlying_tool_row_hover(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, point, px};

    use crate::chat_view::{ChatView, bind_chat_keys};
    use crate::model::{
        ChatBlockItem, ConfigOptionValue, ListOp, SessionConfigOption, ToolBadge, ToolCallBlock,
        ToolStatus,
    };
    use crate::text_input;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.config_options = vec![SessionConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: "model".to_string(),
            current_value: "a".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "a".to_string(),
                    name: "Alpha".to_string(),
                },
                ConfigOptionValue {
                    value: "b".to_string(),
                    name: "Beta".to_string(),
                },
            ],
        }];
        v.model.items = vec![
            ChatBlockItem::tool_call(
                201,
                1,
                ToolCallBlock {
                    tool_id: "cfg-hover-read".into(),
                    badge: ToolBadge::Read,
                    status: ToolStatus::Completed,
                    title: "main.rs".into(),
                    file_path: Some("/abs/main.rs".into()),
                    detail: "fn main() {}".to_string(),
                    diffs: Vec::new(),
                    body_blob: None,
                    content_revision: 0,
                },
            )
            .with_turn_bounds(true, true),
        ];
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (tool_pt, backdrop_pt) = cx.update(|_, cx| {
        let b = view.read(cx).row_bounds(0).expect("tool row bounds");
        (
            point(b.origin.x + px(120.), b.center().y),
            point(b.right() - px(24.), b.center().y),
        )
    });

    cx.simulate_mouse_move(tool_pt, None, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        cx.update(|_, cx| view.read(cx).render_cache.hovered_tool_row.get()),
        Some(201)
    );

    // Opening config menu clears existing hover state immediately.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.toggle_config_menu(point(px(20.), px(20.)), cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).render_cache.hovered_tool_row.get(), None);
    });

    // Moving over both the popover card and the full-screen backdrop keeps the underlying
    // list viewport unhovered and tool row hover cleared.
    for pt in [tool_pt, backdrop_pt] {
        cx.simulate_mouse_move(pt, None, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert!(!v.list_state.is_viewport_hovered(window));
            assert_eq!(v.render_cache.hovered_tool_row.get(), None);
        });
    }
}

#[test]
fn resolve_tool_file_icon_path_handles_code_images_diffs_and_non_files() {
    use super::compact_tool_row::resolve_tool_file_icon_path;
    use crate::model::{ToolBadge, ToolCallBlock, ToolDiff, ToolStatus};

    let make = |badge, title: &str, file_path: Option<&str>, diffs: Vec<ToolDiff>| ToolCallBlock {
        tool_id: "t".into(),
        badge,
        status: ToolStatus::Completed,
        title: title.into(),
        file_path: file_path.map(Into::into),
        detail: String::new(),
        diffs,
        body_blob: None,
        content_revision: 0,
    };

    // Image read with file_path.
    let img = make(
        ToolBadge::Read,
        "cross_side_v1.png",
        Some("/abs/dir/cross_side_v1.png"),
        Vec::new(),
    );
    assert_eq!(
        resolve_tool_file_icon_path(&img, false),
        Some("/abs/dir/cross_side_v1.png")
    );

    // Code edit with diff takes precedence over title.
    let edit_diff = make(
        ToolBadge::Edit,
        "Edited 1 file",
        None,
        vec![ToolDiff {
            path: "/abs/src/g9IdlePoses.js".to_string(),
            old_text: None,
            new_text: "export {}".to_string(),
            hunks: Vec::new(),
            added_lines: 1,
            deleted_lines: 0,
        }],
    );
    assert_eq!(
        resolve_tool_file_icon_path(&edit_diff, true),
        Some("/abs/src/g9IdlePoses.js")
    );

    // Extensionless file with diff still gets an icon.
    let bin_diff = make(
        ToolBadge::Tool,
        "Edited script",
        None,
        vec![ToolDiff {
            path: "bin/deploy".to_string(),
            old_text: None,
            new_text: "#!/bin/sh".to_string(),
            hunks: Vec::new(),
            added_lines: 1,
            deleted_lines: 0,
        }],
    );
    assert_eq!(
        resolve_tool_file_icon_path(&bin_diff, true),
        Some("bin/deploy")
    );

    // Legacy title-only fallbacks strip verb prefix and :line-range suffix.
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Read, "Read src/main.rs:10-20", None, vec![]),
            false
        ),
        Some("src/main.rs")
    );
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Edit, "g9WalkAvatar.js", None, vec![]),
            false
        ),
        Some("g9WalkAvatar.js")
    );
    assert_eq!(
        resolve_tool_file_icon_path(&make(ToolBadge::Read, "Makefile", None, vec![]), false),
        Some("Makefile")
    );

    // Directories and prose titles do not get file icons.
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Read, "src/app/", Some("src/app/"), vec![]),
            false
        ),
        None
    );
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Read, "src/app", Some("src/app"), vec![]),
            false
        ),
        None
    );
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Read, "Read files in workspace", None, vec![]),
            false
        ),
        None
    );

    // Non-file tools never get file icons unless they carry diffs.
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Run, "node g9IdlePoses.js", None, vec![]),
            false
        ),
        None
    );
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Search, "cross_side_v1.png", None, vec![]),
            false
        ),
        None
    );
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Think, "Initial rendering", None, vec![]),
            false
        ),
        None
    );
    assert_eq!(
        resolve_tool_file_icon_path(
            &make(ToolBadge::Fetch, "https://example.com/a.png", None, vec![]),
            false
        ),
        None
    );
}

#[gpui::test]
fn compact_tool_row_caches_file_icons_for_code_and_images(cx: &mut gpui::TestAppContext) {
    use crate::chat_view::ChatView;
    use crate::model::{
        AuthorRole, BlockPayload, ChatBlockItem, ListOp, ThoughtBlock, ToolBadge, ToolCallBlock,
        ToolStatus,
    };

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items = vec![
            ChatBlockItem::tool_call(
                301,
                1,
                ToolCallBlock {
                    tool_id: "img".into(),
                    badge: ToolBadge::Read,
                    status: ToolStatus::Completed,
                    title: "cross_side_v1.png".into(),
                    file_path: Some("/abs/cross_side_v1.png".into()),
                    detail: "image".to_string(),
                    diffs: Vec::new(),
                    body_blob: None,
                    content_revision: 0,
                },
            )
            .with_turn_bounds(true, false),
            ChatBlockItem::new(
                302,
                1,
                AuthorRole::Agent,
                BlockPayload::Thought(Box::new(ThoughtBlock {
                    title: "Thought Process".into(),
                    detail: "Initial rendering cross_side_v1.png".into(),
                })),
            )
            .with_turn_bounds(false, false),
            ChatBlockItem::tool_call(
                303,
                1,
                ToolCallBlock {
                    tool_id: "js".into(),
                    badge: ToolBadge::Edit,
                    status: ToolStatus::Completed,
                    title: "g9IdlePoses.js".into(),
                    file_path: Some("/abs/g9IdlePoses.js".into()),
                    detail: String::new(),
                    diffs: Vec::new(),
                    body_blob: None,
                    content_revision: 0,
                },
            )
            .with_turn_bounds(false, true),
        ];
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let headers = view.read(cx).render_cache.tool_headers.borrow();
        assert_eq!(
            headers.peek(301).and_then(|h| h.file_icon_path.as_deref()),
            Some("/abs/cross_side_v1.png")
        );
        assert_eq!(
            headers.peek(302).and_then(|h| h.file_icon_path.as_deref()),
            None
        );
        assert_eq!(
            headers.peek(303).and_then(|h| h.file_icon_path.as_deref()),
            Some("/abs/g9IdlePoses.js")
        );
    });
}
