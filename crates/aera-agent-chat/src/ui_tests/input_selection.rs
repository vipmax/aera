use gpui::{
    AppContext as _, Context, Focusable as _, IntoElement, MouseButton, ParentElement as _, Pixels,
    Point, Render, Styled as _, TestAppContext, Window, div, px,
};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::text_input::{self, PromptInput};

fn rendered_point_for_offset(inp: &PromptInput, byte_off: usize, lh: Pixels) -> Point<Pixels> {
    let seg = inp
        .segment_layouts
        .first()
        .expect("prompt segment layout should be populated after draw");
    let mut acc = seg.range.start;
    let mut y = seg.bounds.top();
    for line in seg.lines.iter() {
        let end = acc + line.len();
        if byte_off <= end {
            let local = byte_off.saturating_sub(acc);
            let pt = line.position_for_index(local, lh).unwrap_or_default();
            return gpui::point(seg.bounds.left() + pt.x + px(2.), y + pt.y + lh * 0.5);
        }
        y += line.size(lh).height.max(lh);
        acc = end + 1;
    }
    seg.bounds.center()
}

fn line_range_for_index(text: &str, target_line: usize) -> std::ops::Range<usize> {
    let mut start = 0usize;
    for (ix, line) in text.split('\n').enumerate() {
        let end = start + line.len();
        if ix == target_line {
            return start..end;
        }
        start = end + 1;
    }
    panic!("line {target_line} out of bounds for {text:?}");
}

#[gpui::test]
fn test_prompt_input_multiline_click_drag_and_arrow_hit_testing(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let text = concat!(
        "> line zero header\n",
        "> const _: () = assert!(SHAPE_CACHE_SLOTS.is_power_of_two());\n",
        "\n",
        "third line middle target\n",
        "\n",
        "> fifth line quoted path\n",
        "> sixth line assertion check\n",
        "\n",
        "eighth final line words"
    );

    let input = cx.update(|window, cx| {
        let input = view.read(cx).input_state.clone();
        input.update(cx, |inp, cx| {
            inp.set_value(text, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        input
    });

    // Click the center of every single line (0..=8), including blank lines.
    for line_ix in 0..=8 {
        let range = line_range_for_index(text, line_ix);
        let probe_off = if range.is_empty() {
            range.start
        } else {
            let mid = range.start + (range.len() / 3).min(range.len().saturating_sub(1));
            aera_text::clamp_char_boundary(text, mid)
        };
        let click_pt =
            cx.update(|_, cx| rendered_point_for_offset(input.read(cx), probe_off, px(20.)));
        cx.simulate_mouse_down(click_pt, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(click_pt, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|_, cx| {
            let inp = input.read(cx);
            let cursor = inp.core.cursor_offset();
            assert!(
                cursor >= range.start && cursor <= range.end,
                "click on line {line_ix} (expected range {range:?}, line={:?}) landed at cursor={cursor} (on {:?})",
                &text[range.clone()],
                &text[..cursor]
            );
        });
    }

    // Drag selection from line 5 ("quoted") to line 8 ("final").
    let start_off = text.find("quoted").expect("quoted");
    let end_off = text.find("final").expect("final") + "final".len();
    let (start_pt, end_pt) = cx.update(|_, cx| {
        let inp = input.read(cx);
        (
            rendered_point_for_offset(inp, start_off, px(20.)),
            rendered_point_for_offset(inp, end_off, px(20.)),
        )
    });
    cx.simulate_mouse_down(start_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(end_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(end_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let selected = &inp.core.content[inp.core.selected_range.clone()];
        assert!(
            selected.contains("quoted path")
                && selected.contains("sixth line assertion check")
                && selected.contains("eighth final"),
            "drag across lines 5..8 selected wrong text: {selected:?}"
        );
    });

    // Triple-click on line 6 selects exact line 6.
    let line6_range = line_range_for_index(text, 6);
    let line6_pt = cx
        .update(|_, cx| rendered_point_for_offset(input.read(cx), line6_range.start + 4, px(20.)));
    cx.simulate_event(gpui::MouseDownEvent {
        position: line6_pt,
        modifiers: gpui::Modifiers::default(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_mouse_up(line6_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.core.content[inp.core.selected_range.clone()],
            &text[line6_range],
            "triple-click on line 6 must select line 6"
        );
    });

    // Down/Up arrows from line 0 must step line-by-line without overshooting into later lines/end.
    let line0_pt = cx.update(|_, cx| rendered_point_for_offset(input.read(cx), 2, px(20.)));
    cx.simulate_mouse_down(line0_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(line0_pt, MouseButton::Left, gpui::Modifiers::default());
    for expected_line in 1..=6 {
        cx.simulate_keystrokes("down");
        cx.update(|_, cx| {
            let inp = input.read(cx);
            let cursor = inp.core.cursor_offset();
            let expected = line_range_for_index(text, expected_line);
            assert!(
                cursor >= expected.start && cursor <= expected.end,
                "pressing Down to line {expected_line} (range {expected:?}) landed at {cursor}"
            );
        });
    }
    for expected_line in (0..6).rev() {
        cx.simulate_keystrokes("up");
        cx.update(|_, cx| {
            let inp = input.read(cx);
            let cursor = inp.core.cursor_offset();
            let expected = line_range_for_index(text, expected_line);
            assert!(
                cursor >= expected.start && cursor <= expected.end,
                "pressing Up to line {expected_line} (range {expected:?}) landed at {cursor}"
            );
        });
    }
}

#[gpui::test]
fn test_queued_prompt_multiline_mouse_selection_hits_exact_lines(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let queued_text = concat!(
        "> `crates/aera-terminal/src/block_element/mod.rs:170`\n",
        "> const _: () = assert!(SHAPE_CACHE_SLOTS.is_power_of_two());\n",
        "\n",
        "third line question here\n",
        "\n",
        "> `crates/aera-terminal/src/block_element/mod.rs:180`\n",
        "> const _: () = assert!(std::mem::size_of::<ShapeCacheKey>() == 24);\n",
        "\n",
        "ninth line tail words"
    );

    // Put ChatView into streaming state and enqueue a multi-line message.
    let queued_input = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("active streaming turn", cx);
            });
            v.submit_input(cx);
            v.input_state.update(cx, |input, cx| {
                input.set_value(queued_text, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 1);
        assert!(v.queue.queued_prompts[0].has_quotes(cx));
        let q_inp = v.queue.queued_prompts[0].input.clone();
        assert!(
            q_inp.read(cx).segment_layouts.is_empty(),
            "unfocused queued prompt with quotes must render quote preview, not raw PromptInput"
        );
        let focus = q_inp.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        q_inp
    });

    // Click line 0, 3, 4 (blank), 5, 6, 8 in the queued PromptInput.
    for line_ix in [0, 3, 4, 5, 6, 8] {
        let range = line_range_for_index(queued_text, line_ix);
        let probe_off = if range.is_empty() {
            range.start
        } else {
            let mid = range.start + (range.len() / 2).min(range.len().saturating_sub(1));
            aera_text::clamp_char_boundary(queued_text, mid)
        };
        let click_pt =
            cx.update(|_, cx| rendered_point_for_offset(queued_input.read(cx), probe_off, px(20.)));
        cx.simulate_mouse_down(click_pt, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(click_pt, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, cx| {
            let inp = queued_input.read(cx);
            assert!(
                inp.focus_handle(cx).is_focused(window),
                "clicking queued input line {line_ix} must focus it"
            );
            let cursor = inp.core.cursor_offset();
            assert!(
                cursor >= range.start && cursor <= range.end,
                "queued click on line {line_ix} (expected {range:?} = {:?}) landed at {cursor}",
                &queued_text[range.clone()]
            );
        });
    }

    // Double-click "question" on line 3 and drag to "words" on line 8.
    let q_off = queued_text.find("question").expect("question") + 2;
    let w_off = queued_text.find("words").expect("words") + 2;
    let (q_pt, w_pt) = cx.update(|_, cx| {
        let inp = queued_input.read(cx);
        (
            rendered_point_for_offset(inp, q_off, px(20.)),
            rendered_point_for_offset(inp, w_off, px(20.)),
        )
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: q_pt,
        modifiers: gpui::Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.update(|_, cx| {
        let inp = queued_input.read(cx);
        assert_eq!(
            &inp.core.content[inp.core.selected_range.clone()],
            "question",
            "double-click on line 3 in queued input must select 'question'"
        );
    });
    cx.simulate_mouse_move(w_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(w_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = queued_input.read(cx);
        let sel = &inp.core.content[inp.core.selected_range.clone()];
        assert!(
            sel.starts_with("question here\n") && sel.ends_with("ninth line tail words"),
            "word-drag from line 3 to line 8 in queued input selected wrong text: {sel:?}"
        );
    });

    // Triple-click on line 8 must select exact line 8.
    let line8_range = line_range_for_index(queued_text, 8);
    let line8_pt = cx.update(|_, cx| {
        rendered_point_for_offset(queued_input.read(cx), line8_range.start + 3, px(20.))
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: line8_pt,
        modifiers: gpui::Modifiers::default(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_mouse_up(line8_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = queued_input.read(cx);
        assert_eq!(
            &inp.core.content[inp.core.selected_range.clone()],
            "ninth line tail words"
        );
    });
}

#[gpui::test]
fn test_prompt_input_soft_wrapped_lines_mouse_selection(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let unit = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quebec romeo sierra tango uniform victor whiskey xray yankee ";
    let long_paragraph = format!("{unit}{unit}{unit}{unit}{unit}{unit}zulu_tail");

    let input = cx.update(|window, cx| {
        let input = view.read(cx).input_state.clone();
        input.update(cx, |inp, cx| {
            inp.set_value(long_paragraph.clone(), cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        input
    });

    let visual_count = cx.update(|_, cx| {
        let inp = input.read(cx);
        let seg = inp.segment_layouts.first().expect("segment layout");
        seg.lines[0].wrap_boundaries().len() + 1
    });
    assert!(
        visual_count >= 4,
        "expected long paragraph to soft-wrap into >= 4 visual lines, got {visual_count}"
    );

    // Click in the middle of the last wrapped visual line and verify cursor lands in the final wrap segment.
    let last_word_off = long_paragraph.find("zulu_tail").expect("zulu_tail") + 2;
    let last_pt =
        cx.update(|_, cx| rendered_point_for_offset(input.read(cx), last_word_off, px(20.)));
    cx.simulate_mouse_down(last_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(last_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let cursor = inp.core.cursor_offset();
        let zulu_start = long_paragraph.find("zulu_tail").expect("zulu_tail");
        assert!(
            cursor >= zulu_start,
            "clicking 'zulu_tail' on wrapped line {visual_count} landed too early at offset {cursor} ({:?})",
            &long_paragraph[cursor..]
        );
    });

    // Clicking the exact bottom boundary of a wrapped segment must land on the last visual line, not wrap to offset 0.
    let bottom_edge_pt = cx.update(|_, cx| {
        let inp = input.read(cx);
        let seg = inp.segment_layouts.first().expect("segment layout");
        gpui::point(seg.bounds.left() + px(40.), seg.bounds.bottom())
    });
    cx.simulate_mouse_down(
        bottom_edge_pt,
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        bottom_edge_pt,
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let cursor = inp.core.cursor_offset();
        assert!(
            cursor > long_paragraph.len() / 2,
            "bottom-edge hit on wrapped segment must not fall back to offset 0 (got {cursor})"
        );
    });

    // Restore cursor on last line and press Up: should step up one visual line at a time, not jump to start.
    cx.simulate_mouse_down(last_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(last_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_keystrokes("up");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let cursor = inp.core.cursor_offset();
        let zulu_start = long_paragraph.find("zulu_tail").expect("zulu_tail");
        assert!(
            cursor > 0 && cursor < zulu_start,
            "Up arrow from last wrapped line landed at unexpected offset {cursor}"
        );
    });
}

struct CompactTextInputHost {
    input: gpui::Entity<aera_ui::TextInput>,
}

impl Render for CompactTextInputHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(360.)).child(self.input.clone())
    }
}

#[gpui::test]
fn test_aera_ui_compact_text_input_multiline_mouse_selection(cx: &mut TestAppContext) {
    cx.update(aera_ui::text_input::bind_keys);
    let (host, mut cx) = cx.add_window_view(|_, cx| CompactTextInputHost {
        input: cx.new(|cx| aera_ui::TextInput::new("Search…", cx).with_compact(true)),
    });
    let cx = &mut cx;
    let text = "zero\none\ntwo\nthree\nfour\nfive target";
    let input = cx.update(|window, cx| {
        let input = host.read(cx).input.clone();
        input.update(cx, |inp, cx| inp.set_value(text, cx));
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        input
    });

    // Compact TextInput renders with line_height = 18px (vs window default 26px).
    let target_off = text.find("target").expect("target") + 2;
    let target_pt = cx.update(|_, cx| {
        let inp = input.read(cx);
        let seg = inp.segment_layout().expect("segment layout");
        let lh = px(18.);
        let mut acc = seg.range.start;
        let mut y = seg.bounds.top();
        for line in seg.lines.iter() {
            let end = acc + line.len();
            if target_off <= end {
                let pt = line
                    .position_for_index(target_off - acc, lh)
                    .unwrap_or_default();
                return gpui::point(seg.bounds.left() + pt.x + px(2.), y + pt.y + lh * 0.5);
            }
            y += line.size(lh).height.max(lh);
            acc = end + 1;
        }
        seg.bounds.center()
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: target_pt,
        modifiers: gpui::Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(target_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.selected_range()],
            "target",
            "double-click on line 5 in compact TextInput must select 'target'"
        );
    });
}

struct InlinePromptInputHost {
    input: gpui::Entity<PromptInput>,
}

impl Render for InlinePromptInputHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(360.)).child(self.input.clone())
    }
}

#[gpui::test]
fn test_prompt_input_inline_line_height_multiline_selection(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    let (host, mut cx) = cx.add_window_view(|_, cx| InlinePromptInputHost {
        input: cx.new(|cx| PromptInput::new("Comment…", cx).with_inline_line_height(17.0)),
    });
    let cx = &mut cx;
    let text = "line0\nline1\nline2\nline3\nline4\nline5 inline_hit";
    let input = cx.update(|window, cx| {
        let input = host.read(cx).input.clone();
        input.update(cx, |inp, cx| inp.set_value(text, cx));
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        input
    });

    let hit_off = text.find("inline_hit").expect("inline_hit") + 3;
    let hit_pt = cx.update(|_, cx| rendered_point_for_offset(input.read(cx), hit_off, px(17.)));
    cx.simulate_event(gpui::MouseDownEvent {
        position: hit_pt,
        modifiers: gpui::Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(hit_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.core.content[inp.core.selected_range.clone()],
            "inline_hit",
            "double-click on line 5 with inline_line_height=17 must select 'inline_hit'"
        );
    });
}

#[gpui::test]
fn test_chat_selection_right_click_context_menu_and_checkpoint_precedence(cx: &mut TestAppContext) {
    use crate::model::ListOp;
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };
    use gpui::Modifiers;
    use std::path::PathBuf;
    use std::sync::Arc;

    struct DummyCheckpointBackend;
    impl TurnDiffBackend for DummyCheckpointBackend {
        fn capture_snapshot(&self, _dir: &std::path::Path) -> Option<TurnDiffSnapshot> {
            None
        }
        fn compute_summary(
            &self,
            _working_dir: &std::path::Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            None
        }
        fn revert_turn(
            &self,
            _working_dir: Option<&std::path::Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
        fn restore_turn(
            &self,
            _working_dir: Option<&std::path::Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
        fn snapshot_to_checkpoint(
            &self,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<serde_json::Value> {
            Some(serde_json::json!({ "ok": true }))
        }
        fn restore_checkpoint(
            &self,
            _dir: &std::path::Path,
            _checkpoint: &serde_json::Value,
        ) -> bool {
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_working_dir(Some(PathBuf::from("/tmp")))
            .with_turn_diff_backend(Some(Arc::new(DummyCheckpointBackend)));
        v.model.items.clear();
        v.apply_ops(vec![ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let mut ops = v
                .model
                .begin_user_and_agent_turn("hello target_word trailing")
                .1;
            let user_turn = v.model.last_user_turn_id().expect("user turn");
            ops.extend(v.model.set_checkpoint_for_turn(
                user_turn,
                crate::turn_diff::TurnCheckpoint {
                    snapshot: serde_json::json!({ "ok": true }),
                    undo_restore_snapshot: None,
                },
            ));
            let sid = v.model.session_id.clone();
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                    "agent   alpha_token   omega_token",
                ))),
            )));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.list_state.scroll_to_reveal_item(v.model.items.len());
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let right_click = |cx: &mut gpui::VisualTestContext, pt: Point<Pixels>| {
        cx.simulate_mouse_move(pt, None, Modifiers::default());
        cx.simulate_mouse_down(pt, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(pt, MouseButton::Right, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
    };
    let click_menu_row = |cx: &mut gpui::VisualTestContext, row_id: &'static str| {
        let b = cx
            .debug_bounds(row_id)
            .unwrap_or_else(|| panic!("missing menu row bounds for {row_id}"));
        cx.simulate_mouse_move(b.center(), None, Modifiers::default());
        cx.simulate_click(b.center(), Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
    };

    let (
        user_hello_pt,
        user_target_pt,
        user_trailing_pt,
        agent_alpha_pt,
        agent_ws_range,
        agent_id,
        user_id,
        user_target_range,
    ) = cx.update(|_, cx| {
        let v = view.read(cx);
        let blocks = v.selection_state.rendered_texts.borrow();
        let user_blk = blocks
            .iter()
            .find(|b| b.plain.contains("target_word"))
            .expect("user block");
        let agent_blk = blocks
            .iter()
            .find(|b| b.plain.contains("alpha_token"))
            .expect("agent block");
        let pt_for = |blk: &crate::selection::RenderedTextBlock, needle: &str| {
            let off = blk.plain.find(needle).expect("needle") + needle.len() / 2;
            let pos = blk.layout.position_for_index(off).expect("pos for needle");
            gpui::point(pos.x, pos.y + px(8.))
        };
        let ut_s = user_blk.plain.find("target_word").expect("target_word");
        let ut_e = ut_s + "target_word".len();
        let ws_s = agent_blk.plain.find("   ").expect("spaces");
        let ws_e = ws_s + 3;
        (
            pt_for(user_blk, "hello"),
            pt_for(user_blk, "target_word"),
            pt_for(user_blk, "trailing"),
            pt_for(agent_blk, "alpha_token"),
            ws_s..ws_e,
            agent_blk.item_id,
            user_blk.item_id,
            ut_s..ut_e,
        )
    });

    // 1. Right-click on agent block with NO selection does NOT open selection menu.
    right_click(cx, agent_alpha_pt);
    assert!(cx.debug_bounds("chat-selection-menu").is_none());
    cx.update(|_, cx| {
        assert!(view.read(cx).overlays.selection_menu.is_none());
    });

    // 2. Select word in agent block via double-click, right-click opens menu; Escape closes only menu first.
    cx.simulate_event(gpui::MouseDownEvent {
        position: agent_alpha_pt,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(agent_alpha_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("double-click selected");
        assert_eq!(sel.extract_text(&v.model.items), "alpha_token");
    });

    right_click(cx, agent_alpha_pt);
    assert!(cx.debug_bounds("chat-selection-menu").is_some());
    let first_anchor = cx.update(|_, cx| view.read(cx).overlays.selection_menu.expect("menu open"));

    // Second right-click outside the open menu card repositions anchor.
    let reposition_pt = gpui::point((first_anchor.x - px(32.)).max(px(10.)), first_anchor.y);
    right_click(cx, reposition_pt);
    cx.update(|_, cx| {
        let next_anchor = view.read(cx).overlays.selection_menu.expect("menu open");
        assert_ne!(next_anchor, first_anchor);
    });

    // Typing letters while selection menu is open must NOT spawn an inline quote.
    cx.simulate_input("z");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert!(v.overlays.selection_menu.is_some());
    });

    // First Escape closes selection menu while keeping selection intact; second Escape clears selection.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_none());
        assert!(v.selection_state.selection.is_some());
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection_state.selection.is_none());
    });

    // 3. Re-select, right-click -> Copy copies exact text & keeps selection; Find opens search pre-filled.
    cx.simulate_event(gpui::MouseDownEvent {
        position: agent_alpha_pt,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(agent_alpha_pt, MouseButton::Left, Modifiers::default());
    right_click(cx, agent_alpha_pt);
    click_menu_row(cx, "chat-ctx-copy");
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_none());
        assert!(v.selection_state.selection.is_some());
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("alpha_token")
        );
    });

    right_click(cx, agent_alpha_pt);
    click_menu_row(cx, "chat-ctx-find");
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_none());
        assert!(v.search.open);
        assert_eq!(v.search.input.read(cx).value(), "alpha_token");
    });
    cx.simulate_keystrokes("escape");

    // 4. Right-click -> Reply to Selection opens inline quote draft.
    right_click(cx, agent_alpha_pt);
    click_menu_row(cx, "chat-ctx-reply");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_none());
        assert!(v.selection_state.selection.is_none());
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        assert_eq!(v.queue.inline_quote_drafts[0].selected_text, "alpha_token");
        let draft_id = v.queue.inline_quote_drafts[0].id;
        let _ = draft_id;
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let id = v.queue.inline_quote_drafts[0].id;
            v.dismiss_inline_quote(id, Some(window), cx);
        });
        window.draw(cx).clear(cx);
    });

    // 5. Whitespace-only selection: Reply is disabled (stays open), Copy copies whitespace, Clear clears selection.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: agent_id,
                    offset: agent_ws_range.start,
                },
                focus: crate::selection::TextAnchor {
                    item_id: agent_id,
                    offset: agent_ws_range.end,
                },
            });
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    right_click(cx, agent_alpha_pt);
    click_menu_row(cx, "chat-ctx-reply");
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_some());
        assert!(v.queue.inline_quote_drafts.is_empty());
    });
    click_menu_row(cx, "chat-ctx-copy");
    cx.update(|_, cx| {
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("   ")
        );
    });
    right_click(cx, agent_alpha_pt);
    click_menu_row(cx, "chat-ctx-clear");
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_none());
        assert!(v.selection_state.selection.is_none());
    });

    // 6. User turn with checkpoint:
    //    - Right-click INSIDE selection -> opens selection menu (not checkpoint menu).
    //    - Right-click OUTSIDE selection -> opens checkpoint menu (not selection menu).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: user_id,
                    offset: user_target_range.start,
                },
                focus: crate::selection::TextAnchor {
                    item_id: user_id,
                    offset: user_target_range.end,
                },
            });
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    right_click(cx, user_target_pt);
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.selection_menu.is_some());
        assert!(v.overlays.checkpoint_menu.is_none());
    });

    // Right-clicking "hello" (to the left of the open selection menu & outside selection) switches to checkpoint menu.
    right_click(cx, user_hello_pt);
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_some());
        assert!(v.overlays.selection_menu.is_none());
    });

    // Dismiss checkpoint menu, then right-click "trailing" (to the right of selection) -> opens checkpoint menu.
    cx.simulate_keystrokes("escape");
    right_click(cx, user_trailing_pt);
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_some());
        assert!(v.overlays.selection_menu.is_none());
    });

    // 7. Blur dismisses selection menu cleanly.
    right_click(cx, user_target_pt);
    cx.update(|window, cx| {
        assert!(view.read(cx).overlays.selection_menu.is_some());
        let inp_focus = view.read(cx).input_focus_handle(cx);
        window.focus(&inp_focus, cx);
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.selection_menu.is_none());
    });
}
