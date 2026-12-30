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

    // Right-clicking outside an open checkpoint menu dismisses it without leaking through.
    right_click(cx, user_target_pt);
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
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

#[gpui::test]
fn test_chat_caret_visibility_blink_and_keyboard_navigation_selection_quoting(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };
    use gpui::Modifiers;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.items.clear();
        let _ = v
            .model
            .begin_user_and_agent_turn("User line one.\nUser line two.");
        let sid = v.model.session_id.clone();
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "Alpha beta gamma delta.\n\n- Bullet item one\n- Bullet item two\n\n| ColA | ColB |\n|---|---|\n| Row1A | Row1B |\n| Row2A | Row2B |\n\n```rust\nlet first = 1;\nlet second = 2;\n```",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| {
        window.activate_window();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Clicking text places a visible caret and starts caret blinking while focused.
    let (para_id, para_click_pt) = cx.update(|_, cx| {
        let v = view.read(cx);
        let blocks = v.selection_state.rendered_texts.borrow();
        let blk = blocks
            .iter()
            .find(|b| b.plain.contains("Alpha beta gamma delta."))
            .expect("rendered paragraph");
        let pos = blk.layout.position_for_index(0).expect("offset 0 position");
        (blk.item_id, gpui::point(pos.x + px(2.), pos.y + px(8.)))
    });

    cx.simulate_mouse_down(para_click_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(para_click_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.focus_handle.is_focused(window));
        let sel = v
            .selection_state
            .selection
            .expect("click must leave collapsed caret");
        assert!(sel.is_empty(), "single click must leave a collapsed caret");
        assert_eq!(sel.focus.item_id, para_id);
        let caret_rect = v
            .caret_screen_rect_for_test()
            .expect("visible caret screen rect");
        assert_eq!(caret_rect.size.width, px(2.));
        assert!(caret_rect.size.height > px(10.));
        assert!(
            v.has_caret_blink_task(),
            "focused visible caret must start blink task"
        );
    });

    // Blurring chat view pauses caret blink cleanly.
    cx.update(|window, cx| {
        let inp_focus = view.read(cx).input_focus_handle(cx);
        window.focus(&inp_focus, cx);
        window.draw(cx).clear(cx);
        assert!(
            !view.read(cx).has_caret_blink_task(),
            "blurred chat view must pause caret blink task"
        );
    });

    // Re-focusing chat view resumes caret blink cleanly.
    cx.update(|window, cx| {
        let chat_focus = view.read(cx).focus_handle.clone();
        window.focus(&chat_focus, cx);
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).has_caret_blink_task(),
            "refocused chat view with visible caret must resume blink task"
        );
    });

    // 2. Keyboard navigation: Home/MoveToLineStart, Right, word movement, Shift-selection, Copy.
    cx.simulate_keystrokes("home");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sel = view
            .read(cx)
            .selection_state
            .selection
            .expect("caret at line start");
        assert!(sel.is_empty());
        assert_eq!(
            sel.focus,
            TextAnchor {
                item_id: para_id,
                offset: 0
            }
        );
    });

    // Select "Alpha" using Shift+Right 5 times.
    cx.simulate_keystrokes("shift-right shift-right shift-right shift-right shift-right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("keyboard selection");
        assert_eq!(sel.extract_text(&v.model.items), "Alpha");
    });

    // Extend selection across next word (" beta") with platform word-select shortcut, then copy.
    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("alt-shift-right");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-shift-right");
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v
            .selection_state
            .selection
            .expect("word-extended selection");
        assert_eq!(sel.extract_text(&v.model.items), "Alpha beta");
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("Alpha beta")
        );
    });

    // Pressing Right without Shift collapses selection to its end.
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sel = view.read(cx).selection_state.selection.expect("caret");
        assert!(sel.is_empty());
        assert_eq!(sel.focus.offset, "Alpha beta".len());
    });

    // Vertical Down from single-line paragraph steps straight into the first list item body
    // (skipping the stripped "- " marker prefix).
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret on bullet 1");
        let item = v
            .model
            .items
            .iter()
            .find(|b| b.id == sel.focus.item_id)
            .expect("bullet item");
        let plain = plain_text_for_item(item).expect("bullet plain");
        assert!(
            plain.contains("Bullet item one"),
            "Down from paragraph must enter Bullet item one, got {plain:?}"
        );
        // Pressing Home in a ListItem lands at the visible text body start (after "- ").
        assert!(sel.focus.offset >= 2);
    });

    cx.simulate_keystrokes("home shift-end");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("bullet line selected");
        assert_eq!(sel.extract_text(&v.model.items), "Bullet item one");
    });

    // 3. Pressing Enter with a keyboard selection opens an inline quote draft focused and ready.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection_state.selection.is_none());
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        assert_eq!(
            v.queue.inline_quote_drafts[0].selected_text,
            "Bullet item one"
        );
        assert!(
            v.queue.inline_quote_drafts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
    });

    // Type comment and submit inline quote created from keyboard selection.
    cx.simulate_keystrokes("k b space q u o t e enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.inline_quote_drafts.is_empty());
    });
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => match blocks.first() {
            Some(ContentBlock::Text(t)) => {
                assert!(t.text.contains("Bullet item one"), "got: {}", t.text);
                assert!(t.text.ends_with("kb quote"), "got: {}", t.text);
            }
            other => panic!("unexpected block: {other:?}"),
        },
        other => panic!("unexpected ACP command: {other:?}"),
    }

    // 4. Typing directly with a collapsed caret on a multiline block quotes only the current line!
    let user_id = cx.update(|_, cx| {
        view.read(cx)
            .model
            .items
            .iter()
            .find(|b| b.raw_text().contains("User line two."))
            .expect("multiline user item")
            .id
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(ops);
            let line2_mid = "User line one.\nUser".len();
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: user_id,
                offset: line2_mid,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("shift-w h y enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.inline_quote_drafts.is_empty());
    });
    match cmd_rx
        .try_recv()
        .expect("ACP SendPrompt for caret line quote")
    {
        AcpCommand::SendPrompt(blocks) => match blocks.first() {
            Some(ContentBlock::Text(t)) => {
                assert_eq!(
                    t.text, "> User line two.\n\nWhy",
                    "whole-line caret quote should omit redundant Focused-on marker"
                );
            }
            other => panic!("unexpected block: {other:?}"),
        },
        other => panic!("unexpected ACP command: {other:?}"),
    }

    // 5. Cmd+A selects across all selectable chat blocks, and Escape clears it cleanly.
    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("SelectAll selection");
        let extracted = sel.extract_text(&v.model.items);
        assert!(extracted.contains("User line one."));
        assert!(extracted.contains("let second = 2;"));
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection_state.selection.is_none());
        assert!(!v.has_caret_blink_task());
    });
}

#[gpui::test]
fn test_chat_caret_pauses_blink_offscreen_and_table_column_vertical_movement(
    cx: &mut TestAppContext,
) {
    use crate::selection::{ChatSelection, TextAnchor};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let sid = v.model.session_id.clone();
        for i in 0..30 {
            let _ = v
                .model
                .begin_user_and_agent_turn(&format!("Turn {i} user message"));
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(format!(
                    "Turn {i} agent reply line one.\nLine two."
                )))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        let _ = v.model.begin_user_and_agent_turn("Show table");
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "| Left | Right |\n|---|---|\n| L1 | R1 |\n| L2 | R2 |",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| {
        window.activate_window();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Place caret in the table's second column ("Right") and verify Down steps straight to "R1" -> "R2".
    let (table_id, right_off) = cx.update(|_, cx| {
        let v = view.read(cx);
        let blocks = v.selection_state.rendered_texts.borrow();
        let right_cell = blocks
            .iter()
            .find(|b| b.plain.as_ref() == "Right")
            .expect("table header Right cell");
        (right_cell.item_id, right_cell.base_offset + 1)
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: table_id,
                offset: right_off,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.has_caret_blink_task(),
            "table caret blink failed: active={} focused={} rect={:?} vp={:?}",
            window.is_window_active(),
            v.focus_handle.is_focused(window),
            v.caret_screen_rect_for_test(),
            v.list_state.viewport_bounds()
        );
    });

    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret in table row 1");
        let blocks = v.selection_state.rendered_texts.borrow();
        let r1 = blocks
            .iter()
            .find(|b| b.plain.as_ref() == "R1")
            .expect("R1 cell");
        assert!(
            sel.focus.offset >= r1.base_offset
                && sel.focus.offset <= r1.base_offset + r1.plain.len(),
            "Down from 'Right' column should land in 'R1' cell ({}..={}), got {}",
            r1.base_offset,
            r1.base_offset + r1.plain.len(),
            sel.focus.offset
        );
    });

    // Scroll far away to the very top so the table caret goes offscreen -> blink must pause!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(
            !view.read(cx).has_caret_blink_task(),
            "scrolled-off chat caret must pause blink task"
        );
    });

    // Pressing Down while caret is offscreen must scroll back to reveal the caret and resume blink!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.caret_screen_rect_for_test().is_some(),
            "moving an offscreen caret must reveal it back in viewport"
        );
        assert!(
            v.has_caret_blink_task(),
            "revealing caret back in viewport must resume blink task"
        );
    });
}

#[gpui::test]
fn test_chat_caret_jumps_seamlessly_between_last_message_and_composer_input(
    cx: &mut TestAppContext,
) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.layout_widths.text_max_width = Some(260.);
        v.model.items.clear();
        let _ = v.model.begin_user_and_agent_turn("работает");
        let sid = v.model.session_id.clone();
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "Отлично! Если найдёшь ещё какие-то неудобные сценарии — пиши, докрутим.",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| {
        window.activate_window();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (last_id, last_len, last_line_start) = cx.update(|_, cx| {
        let v = view.read(cx);
        let item = v.model.items.last().expect("last agent message");
        let plain = plain_text_for_item(item).expect("plain");
        let blocks = v.selection_state.rendered_texts.borrow();
        let blk = blocks
            .iter()
            .find(|b| b.item_id == item.id)
            .expect("rendered last agent paragraph");
        let line_start = blk
            .layout
            .visual_line_for_index(&blk.plain, blk.plain.len())
            .expect("last visual line")
            .byte_range
            .start;
        assert!(
            line_start > 0 && line_start < plain.len(),
            "last message should wrap onto multiple visual lines, got line_start={line_start} len={}",
            plain.len()
        );
        (item.id, plain.len(), blk.base_offset + line_start)
    });

    // 1. Caret at end of last message + Down -> jumps straight into empty composer input.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: last_id,
                offset: last_len,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Down from last message must focus composer input"
        );
        assert!(
            v.selection_state.selection.is_none(),
            "jumping to composer must clear chat caret"
        );
        assert!(!v.has_caret_blink_task());
    });

    // 2. Pressing Up from empty composer jumps vertically to the start of the last line ("|докрутим.")!
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.focus_handle.is_focused(window),
            "Up from empty composer must focus chat view"
        );
        let sel = v
            .selection_state
            .selection
            .expect("Up from composer must place caret in last message");
        assert!(sel.is_empty());
        assert_eq!(
            sel.focus,
            TextAnchor {
                item_id: last_id,
                offset: last_line_start
            }
        );
        assert!(v.has_caret_blink_task());
    });

    // 3. Pressing Right at the very end of the last message jumps into composer input,
    //    and pressing Left at offset 0 of composer jumps back to the end of the last message ("докрутим.|")!
    cx.simulate_keystrokes("end right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        assert!(v.selection_state.selection.is_none());
    });

    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.focus_handle.is_focused(window));
        let sel = v.selection_state.selection.expect("caret at end of chat");
        assert_eq!(
            sel.focus,
            TextAnchor {
                item_id: last_id,
                offset: last_len
            }
        );
    });

    // 4. Shift+Down / Shift+Right at the last message stays in chat selection (never jumps to composer).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: last_id,
                offset: last_line_start,
            }));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("shift-down shift-right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.focus_handle.is_focused(window),
            "Shift+Down/Right at last message must stay in chat view"
        );
        let sel = v.selection_state.selection.expect("selection kept");
        assert_eq!(sel.focus.offset, last_len);
    });

    // 5. Multiline composer: Up on line 2 moves to line 1 (stays in composer),
    //    and a second Up from line 1 jumps into the last message!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.set_value("first draft line\nsecond draft line", cx);
            });
            let focus = v.input_state.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Up from line 2 of multiline composer must stay in composer"
        );
        let cursor = v.input_state.read(cx).core.cursor_offset();
        assert!(
            cursor <= "first draft line".len(),
            "Up from line 2 must land on line 1, got {cursor}"
        );
    });
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.focus_handle.is_focused(window),
            "Up from line 1 of composer must jump to chat"
        );
        let sel = v.selection_state.selection.expect("caret in last message");
        assert_eq!(sel.focus.item_id, last_id);
    });

    // 6. Cmd+Down (macOS) / Ctrl+End (other OS) from chat focuses the bottom composer at its end!
    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("cmd-down");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-end");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Cmd+Down from chat must focus composer input"
        );
        assert!(v.selection_state.selection.is_none());
        let inp = v.input_state.read(cx);
        assert_eq!(inp.core.cursor_offset(), inp.value().len());
    });
}

#[gpui::test]
fn test_chat_keyboard_navigates_and_toggles_tool_groups_and_tool_calls(cx: &mut TestAppContext) {
    use crate::model::{BlockKind, ChatBlockItem, ToolBadge, ToolCallBlock, ToolStatus};
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let _ = v.model.begin_user_and_agent_turn("Inspect project");
        // Insert a collapsed ToolGroup with two child ToolCalls, followed by a final agent paragraph.
        let group_id = 77i32;
        let mut group_item = ChatBlockItem::tool_group(9001, 2, group_id, "Worked (2 reads)")
            .with_turn_bounds(true, false);
        group_item.expanded = true;
        let mut child1 = ChatBlockItem::tool_call(
            9002,
            2,
            ToolCallBlock {
                tool_id: "tc-1".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Completed,
                title: "Read Cargo.toml".into(),
                file_path: None,
                detail: "[workspace]\nmembers = [\"crates/*\"]".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 1,
            },
        );
        child1.group_id = group_id;
        let mut child2 = ChatBlockItem::tool_call(
            9003,
            2,
            ToolCallBlock {
                tool_id: "tc-2".into(),
                badge: ToolBadge::Search,
                status: ToolStatus::Completed,
                title: "Search Cargo.toml".into(),
                file_path: None,
                detail: "found 2 matches".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 1,
            },
        );
        child2.group_id = group_id;
        let tail_text = ChatBlockItem::text(
            9004,
            2,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "All done inspecting.",
            None,
        )
        .with_turn_bounds(false, true);

        // Remove the auto-created loading block from begin_user_and_agent_turn.
        v.model.items.retain(|b| b.kind() != BlockKind::Loading);
        let group_idx = v.model.items.len();
        v.model.items.push(group_item);
        v.model.items.push(child1);
        v.model.items.push(child2);
        v.model.items.push(tail_text);
        let _ = v.model.toggle_expanded(group_idx);
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| {
        window.activate_window();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let user_id = cx.update(|_, cx| view.read(cx).model.items[0].id);

    // Start caret on the user prompt above Worked, then press Down -> lands on ToolGroup (9001).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: user_id,
                offset: 3,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret on ToolGroup");
        assert_eq!(
            sel.focus,
            TextAnchor {
                item_id: 9001,
                offset: 0
            }
        );
        assert!(v.caret_screen_rect_for_test().is_some());
        assert!(
            !v.model
                .items
                .iter()
                .find(|b| b.id == 9001)
                .expect("Worked group")
                .expanded
        );
        assert!(
            !v.has_caret_blink_task(),
            "collapsible tool rows should use steady highlight without blink task"
        );
    });

    // Pressing Enter expands Worked (ToolGroup) and reveals its child ToolCalls.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.model
                .items
                .iter()
                .find(|b| b.id == 9001)
                .expect("Worked group")
                .expanded
        );
        assert!(v.model.items.iter().any(|b| b.id == 9002));
        assert!(v.model.items.iter().any(|b| b.id == 9003));
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9001)
        );
    });

    // Pressing Right on already-expanded Worked moves into its first child ToolCall (9002).
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9002)
        );
        assert!(
            !v.model
                .items
                .iter()
                .find(|b| b.id == 9002)
                .expect("child tool call")
                .expanded
        );
    });

    // Pressing Space expands ToolCall 9002 (2-line MultiBuffer).
    cx.simulate_keystrokes("space");
    let mb_9002 = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.model
                .items
                .iter()
                .find(|b| b.id == 9002)
                .expect("child tool call")
                .expanded
        );
        v.render_cache
            .tool_multibuffers
            .borrow()
            .get(&9002)
            .map(|(_, ent)| ent.clone())
            .expect("expanded ToolCall must mount MultiBufferView")
    });

    // Pressing Down from expanded ToolCall 9002 header enters its MultiBufferView on line 1!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            mb_9002.focus_handle(cx).is_focused(window),
            "Down from expanded ToolCall header must focus its MultiBufferView"
        );
        assert!(v.selection_state.selection.is_none());
        let mb = mb_9002.read(cx);
        let first_row = mb.first_code_line().expect("first code line");
        assert_eq!(
            mb.selection.map(|s| s.head),
            Some(aera_multibuffer::DisplayPoint::new(first_row, 0))
        );
    });

    // Down inside MultiBuffer moves to line 2; another Down from the last line exits to ToolCall 9003!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(mb_9002.focus_handle(cx).is_focused(window));
        let mb = mb_9002.read(cx);
        let last_row = mb.last_code_line().expect("last code line");
        assert_eq!(mb.selection.map(|s| s.head.row), Some(last_row));
    });

    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.focus_handle.is_focused(window),
            "Down past last line of MultiBuffer must return focus to ChatView"
        );
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9003),
            "Down past ToolCall 9002 MultiBuffer must land on ToolCall 9003"
        );
    });

    // Pressing Up from ToolCall 9003 re-enters ToolCall 9002's MultiBufferView at its last line!
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            mb_9002.focus_handle(cx).is_focused(window),
            "Up from item below expanded ToolCall must re-enter its MultiBufferView"
        );
        let mb = mb_9002.read(cx);
        let last_row = mb.last_code_line().expect("last code line");
        assert_eq!(mb.selection.map(|s| s.head.row), Some(last_row));
    });

    // Up to line 1, then Up past line 1 returns focus to ToolCall 9002 header in ChatView!
    cx.simulate_keystrokes("up up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.focus_handle.is_focused(window),
            "Up past first line of MultiBuffer must return focus to ToolCall header"
        );
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9002)
        );
    });

    // Pressing Left collapses ToolCall 9002; Left again jumps to Worked (9001); Left collapses Worked!
    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.model
                .items
                .iter()
                .find(|b| b.id == 9002)
                .expect("child tool call")
                .expanded
        );
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9002)
        );
    });

    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9001),
            "Left on collapsed child ToolCall must jump to parent Worked group"
        );
        assert!(
            v.model
                .items
                .iter()
                .find(|b| b.id == 9001)
                .expect("Worked group")
                .expanded
        );
    });

    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.model
                .items
                .iter()
                .find(|b| b.id == 9001)
                .expect("Worked group")
                .expanded,
            "Left on expanded Worked group must collapse it"
        );
        assert!(!v.model.items.iter().any(|b| b.id == 9002));
    });

    // Pressing Down from collapsed Worked moves onto tail text (9004) and resumes text caret blink.
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9004)
        );
        assert!(v.has_caret_blink_task());
    });
}

#[gpui::test]
fn test_scrolled_off_focused_composer_handles_typing_and_arrows_and_reveals_itself(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let sid = v.model.session_id.clone();
        for i in 0..40 {
            let _ = v
                .model
                .begin_user_and_agent_turn(&format!("User message {i}"));
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(format!(
                    "Agent reply {i} line one.\nAgent reply {i} line two."
                )))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| {
        window.activate_window();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Type initial draft in composer while at bottom.
    cx.simulate_input("hello");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        assert_eq!(v.input_state.read(cx).value(), "hello");
        assert!(v.is_composer_visible_in_viewport());
        assert!(v.input_state.read(cx).has_blink_task());
    });

    // 2. Scroll to the very top so the composer row is completely unmounted by chat_list.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "scrolling up must keep composer focused"
        );
        assert!(
            !v.scroll.composer_mounted.get(),
            "composer row should be unmounted when scrolled to top"
        );
        assert!(!v.is_composer_visible_in_viewport());
        assert!(
            !v.input_state.read(cx).has_blink_task(),
            "offscreen composer must keep caret blink paused"
        );
    });

    // 3. Typing letters while scrolled all the way up must STILL go to the composer
    //    AND immediately scroll back down to reveal the composer!
    cx.simulate_input(" world");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "composer must stay focused after offscreen typing"
        );
        assert_eq!(
            v.input_state.read(cx).value(),
            "hello world",
            "typed text while scrolled away must append to focused composer"
        );
        assert!(
            v.is_composer_visible_in_viewport(),
            "typing while scrolled away must scroll back to reveal composer"
        );
        assert!(v.is_at_bottom());
        assert!(v.input_state.read(cx).has_blink_task());
    });

    // 4. Scroll all the way up again, then press Left arrow -> moves cursor inside composer
    //    and scrolls back down to reveal composer!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).scroll.composer_mounted.get());
    });

    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Left arrow while composer scrolled offscreen must stay in composer"
        );
        assert_eq!(
            v.input_state.read(cx).core.cursor_offset(),
            "hello world".len() - 1
        );
        assert!(
            v.is_composer_visible_in_viewport(),
            "Left arrow while composer scrolled offscreen must scroll back to reveal composer"
        );
        assert!(v.is_at_bottom());
    });

    // 5. Scroll all the way up again, then press Up arrow -> must NOT jump into chat while
    //    composer is offscreen; instead stays in composer and scrolls down to reveal it!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).scroll.composer_mounted.get());
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Up arrow while composer scrolled offscreen must stay focused in composer"
        );
        assert!(
            v.is_composer_visible_in_viewport(),
            "Up arrow while composer scrolled offscreen must reveal composer"
        );
        assert!(v.is_at_bottom());
    });

    // 6. Scroll slightly up (just past the composer height) and press Up ->
    //    still stays in composer and reveals it (does not jump to chat).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_by(px(-80.));
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.is_composer_visible_in_viewport());
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Up arrow while composer is clipped below viewport must keep composer focused"
        );
        assert!(
            v.is_composer_visible_in_viewport(),
            "Up arrow while composer is clipped below viewport must scroll down to reveal it"
        );
    });
}

#[gpui::test]
fn test_search_escape_places_selection_on_current_match_for_quoting_and_context(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(aera_ui::text_input::bind_keys);
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let sid = v.model.session_id.clone();
        let _ = v
            .model
            .begin_user_and_agent_turn("First turn without target");
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "Alpha needle beta context.",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        let _ = v.model.begin_user_and_agent_turn("Second turn prompt");
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "Gamma needle delta context.",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Open search with Cmd+F, type "needle", step to second match with Enter, then Esc!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
    cx.simulate_input("needle");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.search.open);
        let res = v.search.results.as_ref().expect("search results");
        assert_eq!(res.matches.len(), 2);
        assert_eq!(res.current, Some(0));
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .search
                .results
                .as_ref()
                .and_then(|r| r.current),
            Some(1)
        );
    });

    let second_match_item_id = cx.update(|_, cx| {
        let v = view.read(cx);
        let idx = v.search.results.as_ref().expect("results").matches[1].item_idx;
        v.model.items[idx].id
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.search.open, "Escape must close search bar");
        assert!(
            v.focus_handle.is_focused(window),
            "Escape from search must focus chat view"
        );
        let sel = v
            .selection_state
            .selection
            .expect("Escape from search must select current match");
        assert_eq!(sel.focus.item_id, second_match_item_id);
        assert_eq!(sel.extract_text(&v.model.items), "needle");
        assert!(v.caret_screen_rect_for_test().is_some());
    });

    // Immediately pressing Enter quotes the matched occurrence without extra clicks!
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        assert_eq!(v.queue.inline_quote_drafts[0].selected_text, "needle");
    });

    // Dismiss quote, search for non-existent query, Esc -> leaves selection None cleanly.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
    cx.simulate_input("no_such_match_xyz");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).search.open);
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.search.open);
        assert!(v.selection_state.selection.is_none());
    });
}

#[gpui::test]
fn test_composer_stack_vertical_navigation_across_queue_inline_quotes_and_tab_cycling(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{PermissionKind, PermissionOptionChoice};
    use crate::chat_view::PendingPermission;
    use crate::selection::{ChatSelection, TextAnchor};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let sid = v.model.session_id.clone();
        let _ = v.model.begin_user_and_agent_turn("First user question");
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "First agent reply alpha.",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        let _ = v.model.begin_user_and_agent_turn("Second user question");
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "Second agent reply beta.",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Set up 1 pending permission + 2 queued prompts + 2 inline quote drafts!
    let (perm_tx, _perm_rx) = async_channel::bounded(1);
    let (item1_id, item2_id) = cx.update(|_, cx| {
        let v = view.read(cx);
        let a1 = v
            .model
            .items
            .iter()
            .find(|b| b.raw_text().contains("First agent reply"))
            .expect("agent 1")
            .id;
        let a2 = v
            .model
            .items
            .iter()
            .find(|b| b.raw_text().contains("Second agent reply"))
            .expect("agent 2")
            .id;
        (a1, a2)
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            // Create inline quote 1 on agent reply 1.
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: item1_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: item1_id,
                    offset: 5,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            // Create inline quote 2 on agent reply 2.
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: item2_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: item2_id,
                    offset: 6,
                },
            });
            v.open_inline_quote_from_selection(window, cx);

            // Add 2 queued prompts and a pending permission above them.
            v.enqueue_parts(
                vec![crate::text_input::PromptPart::Text(
                    "queued one".to_string(),
                )],
                cx,
            );
            v.enqueue_parts(
                vec![crate::text_input::PromptPart::Text(
                    "queued two".to_string(),
                )],
                cx,
            );
            v.queue.permission_selected_idx = None;
            v.queue.pending_permission = Some(PendingPermission {
                title: "Approve action?".to_string(),
                tool_kind: Some("Run".to_string()),
                detail: None,
                options: vec![
                    PermissionOptionChoice {
                        option_id: "allow".to_string(),
                        name: "Allow once".to_string(),
                        kind: PermissionKind::AllowOnce,
                    },
                    PermissionOptionChoice {
                        option_id: "reject".to_string(),
                        name: "Reject".to_string(),
                        kind: PermissionKind::RejectOnce,
                    },
                ],
                reply: perm_tx,
            });
            v.remeasure_composer_row();
            let focus = v.input_state.focus_handle(cx);
            window.focus(&focus, cx);
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (q0, q1, d0_inline, d0_comp, d1_inline, d1_comp) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ordered = v.ordered_inline_quote_drafts();
        assert_eq!(ordered.len(), 2);
        assert_eq!(v.queue.queued_prompts.len(), 2);
        (
            v.queue.queued_prompts[0].input.clone(),
            v.queue.queued_prompts[1].input.clone(),
            ordered[0].input.clone(),
            ordered[0].composer_input.clone(),
            ordered[1].input.clone(),
            ordered[1].composer_input.clone(),
        )
    });

    // 1. Walk ALL the way UP from MainInput -> d1_comp -> d0_comp -> q1 -> q0 -> permission -> chat tail!
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            d1_comp.focus_handle(cx).is_focused(window),
            "Up from MainInput must land on bottom composer inline quote"
        );
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            d0_comp.focus_handle(cx).is_focused(window),
            "Up from second composer inline quote must land on first composer inline quote"
        );
    });

    // Test Tab / Shift+Tab cycling between composer inline quotes!
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            d1_comp.focus_handle(cx).is_focused(window),
            "Tab in composer inline quote 0 must jump to composer inline quote 1"
        );
    });
    cx.simulate_keystrokes("shift-tab");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            d0_comp.focus_handle(cx).is_focused(window),
            "Shift+Tab in composer inline quote 1 must jump back to composer inline quote 0"
        );
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            q1.focus_handle(cx).is_focused(window),
            "Up from top composer inline quote must land on last queued prompt"
        );
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            q0.focus_handle(cx).is_focused(window),
            "Up from queued prompt 1 must land on queued prompt 0"
        );
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx)
                .queue
                .permission_focus_handle
                .is_focused(window),
            "Up from top queued prompt must land on pending permission card"
        );
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.focus_handle.is_focused(window),
            "Up from permission card must land on last chat message"
        );
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(item2_id)
        );
    });

    // 2. Walk ALL the way DOWN from last chat message -> permission -> q0 -> q1 -> d0_comp -> d1_comp -> MainInput!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx)
                .queue
                .permission_focus_handle
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(q0.focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(q1.focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(d0_comp.focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(d1_comp.focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx)
                .input_state
                .focus_handle(cx)
                .is_focused(window),
            "Down from bottom composer inline quote must land back on MainInput"
        );
    });

    // 3. Test Tab / Shift+Tab cycling between inline quote cards in the chat body!
    cx.update(|window, cx| {
        let focus = d0_inline.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            d1_inline.focus_handle(cx).is_focused(window),
            "Tab in inline quote card 0 must focus inline quote card 1"
        );
    });
    cx.simulate_keystrokes("shift-tab");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            d0_inline.focus_handle(cx).is_focused(window),
            "Shift+Tab in inline quote card 1 must focus inline quote card 0"
        );
    });
}

#[gpui::test]
fn test_turn_to_turn_keyboard_navigation_across_long_chat_and_composer(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let sid = v.model.session_id.clone();
        for i in 1..=3 {
            let _ = v.model.begin_user_and_agent_turn(&format!("User turn {i}"));
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(format!(
                    "Agent turn {i} paragraph one.\n\nAgent turn {i} paragraph two."
                )))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Collect expected first item IDs of all 6 turns (User 1, Agent 1, User 2, Agent 2, User 3, Agent 3).
    let turn_first_ids: Vec<u64> = cx.update(|_, cx| {
        let v = view.read(cx);
        let mut ids = Vec::new();
        let mut last_tid = None;
        for item in &v.model.items {
            if last_tid != Some(item.turn_id) {
                last_tid = Some(item.turn_id);
                ids.push(item.id);
            }
        }
        ids
    });
    assert_eq!(turn_first_ids.len(), 6);

    // 1. Alt+Up from MainInput jumps directly to the start of the last turn (Agent 3)!
    cx.simulate_keystrokes("alt-up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.focus_handle.is_focused(window));
        let sel = v.selection_state.selection.expect("caret on Agent 3");
        assert!(sel.is_empty());
        assert_eq!(sel.focus.item_id, turn_first_ids[5]);
        assert_eq!(sel.focus.offset, 0);
    });

    // 2. Stepping Alt+Up walks backward turn by turn: User 3 -> Agent 2 -> User 2 -> Agent 1 -> User 1.
    for expected_turn in (0..5).rev() {
        cx.simulate_keystrokes("alt-up");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let sel = v.selection_state.selection.expect("caret on turn");
            assert_eq!(
                sel.focus.item_id, turn_first_ids[expected_turn],
                "Alt+Up should jump to turn {expected_turn}"
            );
            assert_eq!(sel.focus.offset, 0);
        });
    }

    // 3. Stepping Alt+Down walks forward turn by turn back to Agent 3, then enters composer!
    for (expected_turn, &expected_id) in turn_first_ids.iter().enumerate().skip(1) {
        cx.simulate_keystrokes("alt-down");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let sel = v.selection_state.selection.expect("caret on turn");
            assert_eq!(
                sel.focus.item_id, expected_id,
                "Alt+Down should jump to turn {expected_turn}"
            );
            assert_eq!(sel.focus.offset, 0);
        });
    }

    cx.simulate_keystrokes("alt-down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Alt+Down past last turn must focus composer"
        );
        assert!(v.selection_state.selection.is_none());
    });

    // 4. Platform secondary+Alt+Up/Down (Cmd+Alt+Up/Down on macOS, Ctrl+Alt+Up/Down elsewhere) also works!
    #[cfg(target_os = "macos")]
    let (prev_chord, next_chord) = ("cmd-alt-up", "cmd-alt-down");
    #[cfg(not(target_os = "macos"))]
    let (prev_chord, next_chord) = ("ctrl-alt-up", "ctrl-alt-down");

    cx.simulate_keystrokes(prev_chord);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.focus_handle.is_focused(window));
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(turn_first_ids[5])
        );
    });
    cx.simulate_keystrokes(next_chord);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx)
                .input_state
                .focus_handle(cx)
                .is_focused(window)
        );
    });
}

#[gpui::test]
fn test_keyboard_opens_file_and_url_links_under_caret_and_selection(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::chat_view::OpenFileRequested;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let sid = v.model.session_id.clone();
        let _ = v.model.begin_user_and_agent_turn("Check links");
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(
                "Plain prefix [src/main.rs](src/main.rs#L42) middle [docs](https://example.com/guide) tail.",
            ))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    let opened_files: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let opened_sub = opened_files.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
            opened_sub.borrow_mut().push(ev.clone());
        })
        .detach();
    });

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (para_id, file_link_off, plain_off) = cx.update(|_, cx| {
        let v = view.read(cx);
        let item = v.model.items.last().expect("agent paragraph");
        let plain = plain_text_for_item(item).expect("plain");
        let file_off = plain.find("src/main.rs").expect("file link text") + 2;
        (item.id, file_off, 2usize)
    });

    // 1. Caret on plain text + Cmd+Enter does NOT emit OpenFileRequested.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: para_id,
                offset: plain_off,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert!(opened_files.borrow().is_empty());

    // 2. Caret inside file link + Cmd+Enter emits OpenFileRequested with path and line 42!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: para_id,
                offset: file_link_off,
            }));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert_eq!(
        *opened_files.borrow(),
        vec![OpenFileRequested {
            path: "src/main.rs".to_string(),
            line: Some(42),
        }]
    );

    // 3. Partial keyboard selection overlapping the file link + Cmd+Enter also opens it!
    cx.simulate_keystrokes("shift-right shift-right");
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert_eq!(opened_files.borrow().len(), 2);
}

#[gpui::test]
fn test_keyboard_diff_review_and_revert_on_tool_call_and_edited_files(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::chat_view::{ReviewDiffsRequested, WorkingTreeChanged};
    use crate::model::{ChatBlockItem, ToolBadge, ToolCallBlock, ToolDiff, ToolStatus};
    use crate::selection::{ChatSelection, TextAnchor};
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};

    struct MockRevertBackend {
        reverts: Arc<AtomicUsize>,
        restores: Arc<AtomicUsize>,
    }

    impl TurnDiffBackend for MockRevertBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            None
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
            summary: &mut EditedFilesSummary,
        ) -> bool {
            self.reverts.fetch_add(1, Ordering::SeqCst);
            summary.is_reverted = true;
            true
        }
        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            summary: &mut EditedFilesSummary,
        ) -> bool {
            self.restores.fetch_add(1, Ordering::SeqCst);
            summary.is_reverted = false;
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let reverts = Arc::new(AtomicUsize::new(0));
    let restores = Arc::new(AtomicUsize::new(0));
    let backend: Arc<dyn TurnDiffBackend> = Arc::new(MockRevertBackend {
        reverts: reverts.clone(),
        restores: restores.clone(),
    });

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.turn_diff.backend = Some(backend);
        v.model.items.clear();
        let _ = v.model.begin_user_and_agent_turn("Edit main.rs");
        v.model
            .items
            .retain(|b| b.kind() != crate::model::BlockKind::Loading);

        let tc = ChatBlockItem::tool_call(
            9101,
            2,
            ToolCallBlock {
                tool_id: "edit-1".into(),
                badge: ToolBadge::Edit,
                status: ToolStatus::Completed,
                title: "Edit src/main.rs".into(),
                file_path: None,
                detail: String::new(),
                diffs: vec![ToolDiff::new(
                    "src/main.rs",
                    Some("fn main() {}\n".to_string()),
                    "fn main() {\n    println!(\"hi\");\n}\n",
                )],
                body_blob: None,
                content_revision: 1,
            },
        )
        .with_turn_bounds(true, false);

        let edited = ChatBlockItem::edited_files(
            9102,
            2,
            EditedFilesSummary {
                files: vec![
                    EditedFileItem {
                        path: "src/main.rs".to_string(),
                        additions: 2,
                        deletions: 0,
                    },
                    EditedFileItem {
                        path: "src/lib.rs".to_string(),
                        additions: 1,
                        deletions: 0,
                    },
                ],
                raw_diff: Some("--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1,3 @@\n-fn main() {}\n+fn main() {\n+    println!(\"hi\");\n+}\n".to_string()),
                fallback_diffs: vec![ToolDiff::new(
                    "src/main.rs",
                    Some("fn main() {}\n".to_string()),
                    "fn main() {\n    println!(\"hi\");\n}\n",
                )],
                can_revert: true,
                ..Default::default()
            },
        )
        .with_turn_bounds(false, true);

        v.model.items.push(tc);
        v.model.items.push(edited);
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    let reviews: Rc<RefCell<Vec<ReviewDiffsRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let reviews_sub = reviews.clone();
    let wt_changes = Arc::new(AtomicUsize::new(0));
    let wt_sub = wt_changes.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            reviews_sub.borrow_mut().push(ev.clone());
        })
        .detach();
        cx.subscribe(&view, move |_, _: &WorkingTreeChanged, _| {
            wt_sub.fetch_add(1, Ordering::SeqCst);
        })
        .detach();
    });

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Focus ToolCall (9101), press Cmd+Enter -> emits ReviewDiffsRequested!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 9101,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert_eq!(
        reviews.borrow().len(),
        1,
        "Cmd+Enter on ToolCall with diffs must request diff review"
    );

    // 2. Expand ToolCall (Enter), step into its MultiBuffer (Down), press Cmd+Enter -> ALSO opens review!
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mb = view
            .read(cx)
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&9101)
            .map(|(_, e)| e.clone())
            .expect("expanded tool multibuffer");
        assert!(mb.focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert_eq!(
        reviews.borrow().len(),
        2,
        "Cmd+Enter inside expanded ToolCall MultiBuffer must also request diff review"
    );

    // 3. Escape back to ToolCall header, collapse it (Left), press Down -> lands on EditedFiles (9102)!
    cx.simulate_keystrokes("escape left down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.focus_handle.is_focused(window));
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9102),
            "Down from ToolCall must land on EditedFiles card"
        );
        assert!(v.caret_screen_rect_for_test().is_some());
        assert!(!v.has_caret_blink_task());
    });

    // Enter and Cmd+Enter on EditedFiles both open Diff Review!
    cx.simulate_keystrokes("enter");
    assert_eq!(reviews.borrow().len(), 3);
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert_eq!(reviews.borrow().len(), 4);

    // 4. Cmd+Z on EditedFiles reverts turn; pressing 'u' restores turn!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.run_until_parked();
    assert_eq!(reverts.load(Ordering::SeqCst), 1);
    assert_eq!(wt_changes.load(Ordering::SeqCst), 1);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let edited = view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.id == 9102)
            .and_then(|b| b.as_edited_files())
            .expect("edited files");
        assert!(edited.is_reverted);
    });

    cx.simulate_keystrokes("u");
    cx.run_until_parked();
    assert_eq!(restores.load(Ordering::SeqCst), 1);
    assert_eq!(wt_changes.load(Ordering::SeqCst), 2);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let edited = view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.id == 9102)
            .and_then(|b| b.as_edited_files())
            .expect("edited files");
        assert!(!edited.is_reverted);
    });

    // 5. Right from card level (offset 0) walks through [Undo] -> [Review] -> File 0 -> File 1,
    //    and pressing Enter triggers each button/file cleanly!
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret on Undo button");
        assert_eq!(
            sel.focus,
            TextAnchor {
                item_id: 9102,
                offset: 1
            }
        );
        let item = v.model.items.iter().find(|b| b.id == 9102).expect("edited");
        assert_eq!(
            v.edited_files_focus_target(item, sel.focus.offset),
            Some(crate::chat_selection::EditedFilesFocusTarget::Revert)
        );
    });
    // Enter on Undo reverts, Enter again on Redo restores!
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(reverts.load(Ordering::SeqCst), 2);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(restores.load(Ordering::SeqCst), 2);

    // Right -> Review button (offset 2), Enter emits ReviewDiffsRequested with focus_path = None.
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret on Review button");
        let item = v.model.items.iter().find(|b| b.id == 9102).expect("edited");
        assert_eq!(
            v.edited_files_focus_target(item, sel.focus.offset),
            Some(crate::chat_selection::EditedFilesFocusTarget::Review)
        );
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(reviews.borrow().len(), 5);
    assert_eq!(
        reviews
            .borrow()
            .last()
            .and_then(|r| r.focus_path.as_deref()),
        None
    );

    // Right -> File 0 ("src/main.rs"), Enter emits ReviewDiffsRequested with focus_path = Some("src/main.rs").
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret on file 0");
        let item = v.model.items.iter().find(|b| b.id == 9102).expect("edited");
        assert_eq!(
            v.edited_files_focus_target(item, sel.focus.offset),
            Some(crate::chat_selection::EditedFilesFocusTarget::File(0))
        );
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(reviews.borrow().len(), 6);
    assert_eq!(
        reviews
            .borrow()
            .last()
            .and_then(|r| r.focus_path.as_deref()),
        Some("src/main.rs")
    );

    // Right -> File 1 ("src/lib.rs"), Enter emits ReviewDiffsRequested with focus_path = Some("src/lib.rs").
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret on file 1");
        let item = v.model.items.iter().find(|b| b.id == 9102).expect("edited");
        assert_eq!(
            v.edited_files_focus_target(item, sel.focus.offset),
            Some(crate::chat_selection::EditedFilesFocusTarget::File(1))
        );
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(reviews.borrow().len(), 7);
    assert_eq!(
        reviews
            .borrow()
            .last()
            .and_then(|r| r.focus_path.as_deref()),
        Some("src/lib.rs")
    );

    // Up from File 1 -> File 0, Up from File 0 -> Review, Down from Review -> File 0.
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .selection_state
                .selection
                .map(|s| s.focus.offset),
            Some(3)
        );
    });
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .selection_state
                .selection
                .map(|s| s.focus.offset),
            Some(2)
        );
    });
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .selection_state
                .selection
                .map(|s| s.focus.offset),
            Some(3)
        );
    });

    // Left walks back through Review (2) -> Undo (1) -> Card level (0),
    // and Right past File 1 exits cleanly to the composer!
    cx.simulate_keystrokes("left left left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx).selection_state.selection.map(|s| s.focus),
            Some(TextAnchor {
                item_id: 9102,
                offset: 0
            })
        );
    });
    cx.simulate_keystrokes("right right right right right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "Right past last file in EditedFiles card must focus composer"
        );
    });
}

#[gpui::test]
fn test_keyboard_navigation_on_subagent_card_and_session_message(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::chat_view::SubagentNavigateRequested;
    use crate::model::{
        AuthorRole, ChatBlockItem, SessionMessageBlock, SubagentCardBlock, SubagentWorkState,
        TextKind,
    };
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let lead =
            ChatBlockItem::text(9201, 1, AuthorRole::User, TextKind::Paragraph, "Lead", None)
                .with_turn_bounds(true, true);
        let sub_card = ChatBlockItem::subagent_card(
            9202,
            2,
            SubagentCardBlock {
                session_id: "child-1".to_string(),
                title: "Researcher".to_string(),
                description: Some("Inspect codebase".to_string()),
                cwd: None,
                model_label: None,
                state: SubagentWorkState::Idle {
                    stop_reason: None,
                    error_code: None,
                    error_message: None,
                },
                tool_count: 3,
                latest_activity: None,
                can_cancel: false,
                has_pending_approval: false,
            },
        )
        .with_turn_bounds(true, false);
        let sess_msg = ChatBlockItem::session_message(
            9203,
            2,
            SessionMessageBlock {
                message_id: "msg-1".to_string(),
                sender_label: Some("Researcher".to_string()),
                sender_session_id: Some("child-1".to_string()),
                sender_message_id: None,
                recipient_label: None,
                recipient_session_id: None,
                recipient_message_id: None,
                is_outgoing: false,
                markdown: "Findings from subagent line one.".to_string(),
            },
        );
        let tail = ChatBlockItem::text(
            9204,
            2,
            AuthorRole::Agent,
            TextKind::Paragraph,
            "Summary done.",
            None,
        )
        .with_turn_bounds(false, true);
        v.model.items = vec![lead, sub_card, sess_msg, tail];
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    let nav_events: Rc<RefCell<Vec<SubagentNavigateRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let nav_sub = nav_events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &SubagentNavigateRequested, _| {
            nav_sub.borrow_mut().push(ev.clone());
        })
        .detach();
    });

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 9201,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Down from lead paragraph lands on SubagentCard (9202).
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9202)
        );
        assert!(v.caret_screen_rect_for_test().is_some());
        assert!(!v.has_caret_blink_task());
    });

    // Enter opens subagent in current panel; Shift+Enter opens in split panel!
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(nav_events.borrow().len(), 2);
    assert_eq!(
        nav_events.borrow()[0].target_subagent_id.as_deref(),
        Some("child-1")
    );
    assert!(!nav_events.borrow()[0].open_in_new_panel);
    assert!(nav_events.borrow()[1].open_in_new_panel);

    // 2. Down from SubagentCard lands on collapsed SessionMessage (9203) instead of skipping it!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9203),
            "collapsed SessionMessage must be reachable with keyboard navigation"
        );
        assert!(
            !v.is_session_message_expanded(
                v.model
                    .items
                    .iter()
                    .find(|b| b.id == 9203)
                    .expect("session msg")
            )
        );
    });

    // Right expands SessionMessage; caret enters its text body and resumes blinking!
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.is_session_message_expanded(
                v.model
                    .items
                    .iter()
                    .find(|b| b.id == 9203)
                    .expect("session msg")
            )
        );
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9203)
        );
        assert!(v.has_caret_blink_task());
    });

    // Cmd+Enter on SessionMessage navigates to sender subagent!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    assert_eq!(nav_events.borrow().len(), 3);
    assert_eq!(
        nav_events.borrow()[2].target_subagent_id.as_deref(),
        Some("child-1")
    );

    // Space collapses SessionMessage back, and Enter expands it again!
    cx.simulate_keystrokes("space");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.is_session_message_expanded(
                v.model
                    .items
                    .iter()
                    .find(|b| b.id == 9203)
                    .expect("session msg")
            )
        );
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.is_session_message_expanded(
                v.model
                    .items
                    .iter()
                    .find(|b| b.id == 9203)
                    .expect("session msg")
            )
        );
    });

    // Down from expanded SessionMessage steps into trailing paragraph (9204).
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .selection_state
                .selection
                .map(|s| s.focus.item_id),
            Some(9204)
        );
    });
}

#[gpui::test]
fn test_keyboard_navigation_on_image_and_mermaid_blocks(cx: &mut TestAppContext) {
    use std::io::Cursor;
    use std::sync::Arc;

    use crate::model::{AuthorRole, ChatBlockItem, ImageBlock, TextKind};
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let png_bytes = {
        let img = image::RgbaImage::from_pixel(32, 24, image::Rgba([40, 120, 200, 255]));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    };
    let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png_bytes));

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let lead = ChatBlockItem::text(
            9301,
            1,
            AuthorRole::User,
            TextKind::Paragraph,
            "See visuals below",
            None,
        )
        .with_turn_bounds(true, true);
        let img_item = ChatBlockItem::image(
            9302,
            2,
            AuthorRole::Agent,
            ImageBlock {
                image: Some(gpui_img),
                size: Some((32, 24)),
                data: None,
                zoom: None,
                source_uri: None,
                alt: Some("sample".into()),
            },
        )
        .with_turn_bounds(true, false);
        let mermaid_item = ChatBlockItem::code(
            9303,
            2,
            AuthorRole::Agent,
            "mermaid",
            "graph TD\n    A[Start] --> B[End]",
        );
        let tail = ChatBlockItem::text(
            9304,
            2,
            AuthorRole::Agent,
            TextKind::Paragraph,
            "After visuals",
            None,
        )
        .with_turn_bounds(false, true);
        v.model.items = vec![lead, img_item, mermaid_item, tail];
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 9301,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Down from lead paragraph lands on Image block (9302).
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9302)
        );
        assert!(v.caret_screen_rect_for_test().is_some());
        assert!(!v.has_caret_blink_task());
    });

    // Enter opens image viewer; Escape closes it; Space opens it again; Escape closes it.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).overlays.image_viewer.is_some(),
            "Enter on focused Image block must open image viewer"
        );
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.image_viewer.is_none());
        assert!(v.focus_handle.is_focused(window));
    });
    cx.simulate_keystrokes("space");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).overlays.image_viewer.is_some(),
            "Space on focused Image block must open image viewer"
        );
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.image_viewer.is_none());
    });

    // 2. Down from Image lands on Mermaid block (9303) in Diagram mode!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state.selection.map(|s| s.focus.item_id),
            Some(9303)
        );
        assert_eq!(
            v.mermaid_state_snapshot_for_test(9303)
                .map(|(code, _)| code),
            Some(false),
            "Mermaid should start in Diagram mode"
        );
    });

    // Enter toggles Mermaid to Code mode; Space toggles back to Diagram mode; Cmd+Enter toggles both ways!
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.mermaid_state_snapshot_for_test(9303)
                .map(|(code, _)| code),
            Some(true),
            "Enter on focused Mermaid diagram must switch to Code mode"
        );
        assert!(v.has_caret_blink_task());
    });

    cx.simulate_keystrokes("space");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.mermaid_state_snapshot_for_test(9303)
                .map(|(code, _)| code),
            Some(false),
            "Space in Mermaid Code mode must switch back to Diagram mode"
        );
        assert!(!v.has_caret_blink_task());
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .mermaid_state_snapshot_for_test(9303)
                .map(|(code, _)| code),
            Some(true)
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-enter"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .mermaid_state_snapshot_for_test(9303)
                .map(|(code, _)| code),
            Some(false)
        );
    });

    // 3. Down from Mermaid Diagram lands on trailing paragraph (9304)!
    cx.simulate_keystrokes("down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .selection_state
                .selection
                .map(|s| s.focus.item_id),
            Some(9304)
        );
    });
}

#[gpui::test]
fn test_tool_multibuffer_enter_opens_inline_quote_for_line_and_selection(cx: &mut TestAppContext) {
    use crate::model::{ChatBlockItem, ToolBadge, ToolCallBlock, ToolDiff, ToolStatus};
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let _ = v.model.begin_user_and_agent_turn("Edit main.rs");
        v.model
            .items
            .retain(|b| b.kind() != crate::model::BlockKind::Loading);
        let tc = ChatBlockItem::tool_call(
            9401,
            2,
            ToolCallBlock {
                tool_id: "diff-enter-1".into(),
                badge: ToolBadge::Edit,
                status: ToolStatus::Completed,
                title: "Edit src/main.rs".into(),
                file_path: None,
                detail: String::new(),
                diffs: vec![ToolDiff::new(
                    "src/main.rs",
                    Some("let old_value = 1;\n".to_string()),
                    "let new_value = 42;\nlet second_line = 99;\n",
                )],
                body_blob: None,
                content_revision: 1,
            },
        )
        .with_turn_bounds(true, true);
        v.model.items.push(tc);
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 9401,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Expand ToolCall (Enter) and enter its diff MultiBufferView (Down).
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("down");
    let mb = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mb = view
            .read(cx)
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&9401)
            .map(|(_, e)| e.clone())
            .expect("expanded diff multibuffer");
        assert!(mb.focus_handle(cx).is_focused(window));
        mb
    });

    // 2. Pressing Enter on a collapsed caret line opens an inline quote draft with empty comment!
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.queue.inline_quote_drafts.len(),
            1,
            "Enter inside expanded diff MultiBuffer must open inline quote draft"
        );
        let draft = &v.queue.inline_quote_drafts[0];
        assert!(
            draft.selected_text.contains("old_value") || draft.selected_text.contains("new_value"),
            "quoted line should match diff line, got {:?}",
            draft.selected_text
        );
        assert_eq!(draft.input.read(cx).value(), "");
        assert!(draft.input.focus_handle(cx).is_focused(window));
    });

    // Dismiss inline quote (Esc), re-focus MultiBuffer on line 2, select "let", press Enter!
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.inline_quote_drafts.is_empty());
        let focus = mb.focus_handle(cx);
        mb.update(cx, |v, cx| {
            let row = v.last_code_line().expect("last code line");
            v.selection = Some(aera_multibuffer::Selection::caret(
                aera_multibuffer::DisplayPoint::new(row, 0),
            ));
            cx.notify();
        });
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("shift-right shift-right shift-right enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        assert_eq!(v.queue.inline_quote_drafts[0].selected_text, "let");
        assert!(
            v.queue.inline_quote_drafts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
    });
}

#[gpui::test]
fn test_config_menu_keyboard_shortcut_navigation_search_and_selection(cx: &mut TestAppContext) {
    use crate::model::{ConfigOptionValue, SessionConfigOption};

    cx.update(aera_ui::text_input::bind_keys);
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.config_options = vec![
            SessionConfigOption {
                id: "model".to_string(),
                name: "Model".to_string(),
                category: "model".to_string(),
                current_value: "claude-opus".to_string(),
                options: vec![
                    ConfigOptionValue {
                        value: "claude-opus".to_string(),
                        name: "Anthropic / Claude Opus".to_string(),
                    },
                    ConfigOptionValue {
                        value: "claude-sonnet".to_string(),
                        name: "Anthropic / Claude Sonnet".to_string(),
                    },
                    ConfigOptionValue {
                        value: "gemini-pro".to_string(),
                        name: "Google / Gemini Pro".to_string(),
                    },
                ],
            },
            SessionConfigOption {
                id: "mode".to_string(),
                name: "Mode".to_string(),
                category: "mode".to_string(),
                current_value: "ask".to_string(),
                options: vec![
                    ConfigOptionValue {
                        value: "ask".to_string(),
                        name: "Ask".to_string(),
                    },
                    ConfigOptionValue {
                        value: "auto".to_string(),
                        name: "Auto".to_string(),
                    },
                ],
            },
        ];
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    // 1. Cmd+Shift+M from composer opens config menu root and focuses it.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-m"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .config_menu
            .as_ref()
            .expect("Cmd+Shift+M must open config menu");
        assert!(menu.active_option_id.is_none());
        assert_eq!(menu.selected_idx, 0);
        assert!(v.overlays.config_menu_focus.is_focused(window));
    });

    // 2. Down highlights Mode (idx 1), Enter opens Mode submenu at "ask" (idx 0),
    //    Down highlights "auto" (idx 1), Enter selects "auto" and restores focus to composer!
    cx.simulate_keystrokes("down enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v.overlays.config_menu.as_ref().expect("mode submenu");
        assert_eq!(menu.active_option_id.as_deref(), Some("mode"));
        assert_eq!(menu.selected_idx, 0);
    });
    cx.simulate_keystrokes("down enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.config_menu.is_none());
        assert_eq!(v.model.config_options[1].current_value, "auto");
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "selecting config option via keyboard must restore focus to composer"
        );
    });

    // 3. Re-open with Cmd+Shift+M, Right enters Model submenu, `/` opens filter search,
    //    type "claude", Down selects 2nd match ("claude-sonnet"), Enter confirms!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-m"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.config_menu.is_some());
    });
    cx.simulate_keystrokes("right /");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v.overlays.config_menu.as_ref().expect("model submenu");
        assert_eq!(menu.active_option_id.as_deref(), Some("model"));
        assert!(menu.search_open);
        assert!(
            v.overlays
                .config_menu_filter
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    cx.simulate_input("claude");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .overlays
                .config_menu
                .as_ref()
                .map(|m| m.selected_idx),
            Some(0)
        );
    });
    cx.simulate_keystrokes("down enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.config_menu.is_none());
        assert_eq!(v.model.config_options[0].current_value, "claude-sonnet");
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });

    // 4. Open again, Right into Model, Left back to root, Escape closes and restores focus!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-m"));
    cx.simulate_keystrokes("right left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let menu = view
            .read(cx)
            .overlays
            .config_menu
            .as_ref()
            .expect("still open at root");
        assert!(menu.active_option_id.is_none());
        assert_eq!(menu.selected_idx, 0);
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.config_menu.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });
}

#[gpui::test]
fn test_checkpoint_menu_keyboard_shortcut_navigation_and_actions(cx: &mut TestAppContext) {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use crate::selection::{ChatSelection, TextAnchor};
    use crate::turn_diff::{EditedFilesSummary, TurnCheckpoint, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate,
    };

    struct MockCheckpointBackend {
        restored_snapshots: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    impl TurnDiffBackend for MockCheckpointBackend {
        fn requires_local_working_dir(&self) -> bool {
            false
        }
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new("snap"))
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
        fn snapshot_to_checkpoint(
            &self,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<serde_json::Value> {
            Some(serde_json::json!({ "rev": "before_restore" }))
        }
        fn restore_checkpoint(&self, _working_dir: &Path, checkpoint: &serde_json::Value) -> bool {
            self.restored_snapshots
                .lock()
                .expect("lock")
                .push(checkpoint.clone());
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let restored_snapshots = Arc::new(Mutex::new(Vec::new()));
    let backend: Arc<dyn TurnDiffBackend> = Arc::new(MockCheckpointBackend {
        restored_snapshots: restored_snapshots.clone(),
    });

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.turn_diff.backend = Some(backend);
        v.turn_diff.working_dir = Some(std::path::PathBuf::from("/virtual/repo"));
        v.model.items.clear();
        let _ = v
            .model
            .begin_user_and_agent_turn("User turn with checkpoint");
        let user_turn = v.model.last_user_turn_id().expect("user turn");
        let _ = v.model.set_checkpoint_for_turn(
            user_turn,
            TurnCheckpoint {
                snapshot: serde_json::json!({ "rev": "cp1" }),
                undo_restore_snapshot: None,
            },
        );
        let sid = v.model.session_id.clone();
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from("Agent reply"))),
        ));
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let id = view.read(cx).model.items[0].id;
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: id,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 1. Alt+Enter on user message opens checkpoint menu focused on Restore Checkpoint (idx 0);
    //    Down -> Copy Message (idx 1), Enter copies message and restores focus to ChatView!
    cx.simulate_keystrokes("alt-enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .checkpoint_menu
            .as_ref()
            .expect("Alt+Enter must open checkpoint menu");
        assert_eq!(menu.selected_idx, 0);
        assert!(v.overlays.checkpoint_menu_focus.is_focused(window));
    });
    cx.simulate_keystrokes("down enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
        assert!(v.focus_handle.is_focused(window));
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("User turn with checkpoint")
        );
    });

    // 2. From composer, Cmd+Shift+K opens checkpoint menu for last user turn with checkpoint;
    //    Enter triggers Restore Checkpoint and returns focus to composer!
    cx.update(|window, cx| {
        let focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-k"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_some());
        assert!(v.overlays.checkpoint_menu_focus.is_focused(window));
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        *restored_snapshots.lock().expect("lock"),
        vec![serde_json::json!({ "rev": "cp1" })]
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });

    // 3. Cmd+Shift+K again now has Undo Restore as item 0 -> Enter undoes restore!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-k"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.checkpoint_menu.is_some());
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        *restored_snapshots.lock().expect("lock"),
        vec![
            serde_json::json!({ "rev": "cp1" }),
            serde_json::json!({ "rev": "before_restore" }),
        ]
    );

    // 4. Choosing Avatar Settings from checkpoint menu transfers focus to avatar popover
    //    and keeps it there across redraws (does not steal focus back to composer).
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-k"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.checkpoint_menu.is_some());
    });
    // Up wraps from 0 to last item (Avatar Settings), Enter opens avatar popover.
    cx.simulate_keystrokes("up enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
        let pop = v
            .avatars
            .popover
            .as_ref()
            .expect("Avatar Settings must open avatar popover");
        assert!(
            pop.focus_handle.is_focused(window),
            "Avatar popover must keep focus after redraw"
        );
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.avatars.popover.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });

    // 5. Open and dismiss with Escape -> closes menu and restores focus to composer!
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-k"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.checkpoint_menu.is_some());
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });
}

#[gpui::test]
fn test_shift_arrows_and_page_keys_on_focused_interactive_block(cx: &mut TestAppContext) {
    use crate::model::{BlockKind, ChatBlockItem};
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let top_para = ChatBlockItem::text(
            1,
            1,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "Top paragraph before tool group.",
            None,
        );
        let group = ChatBlockItem::tool_group(2, 1, 10, "Worked (1 read)");
        let bottom_para = ChatBlockItem::text(
            4,
            1,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "Bottom paragraph after tool group.",
            None,
        );
        v.model.items = vec![top_para, group, bottom_para];
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let group_id = cx.update(|window, cx| {
        let gid = view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.kind() == BlockKind::ToolGroup)
            .expect("tool group")
            .id;
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: gid,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        gid
    });

    // Shift+Left/Right/Up/Down on a focused interactive block must NOT invert selection
    // onto viewport edges or leave a non-empty selection anchored on the interactive block.
    cx.simulate_keystrokes("shift-left shift-right shift-up shift-down");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let sel = view
            .read(cx)
            .selection_state
            .selection
            .expect("caret remains on group");
        assert!(sel.is_empty());
        assert_eq!(sel.focus.item_id, group_id);
    });

    // PageDown from the focused interactive block moves forward to the bottom paragraph.
    cx.simulate_keystrokes("pagedown");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret after pagedown");
        assert!(sel.is_empty());
        assert_eq!(sel.focus.item_id, 4);
    });

    // Restore focus to group, PageUp moves backward to the top paragraph.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: group_id,
                offset: 0,
            }));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("pageup");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let sel = v.selection_state.selection.expect("caret after pageup");
        assert!(sel.is_empty());
        assert_eq!(sel.focus.item_id, 1);
    });
}

#[gpui::test]
fn test_text_caret_blink_and_movement_do_not_invalidate_row_cache(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let top = crate::model::ChatBlockItem::text(
            1,
            1,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "Header paragraph keeping the target row comfortably inside the viewport.",
            None,
        );
        let para = crate::model::ChatBlockItem::text(
            2,
            1,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "Cached paragraph text for zero-rebuild caret blink and movement.",
            None,
        );
        v.model.items = vec![top, para];
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                item_id: 2,
                offset: 0,
            }));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
    });
    cx.run_until_parked();
    // Send one initial keystroke so GPUI switches the window's `InputModality`
    // from Mouse -> Keyboard (which triggers a one-time full window refresh).
    cx.simulate_keystrokes("right");
    let (entity_before, renders_before) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        (
            v.render_cache
                .row_cache
                .slot_entity_id(2)
                .expect("row 2 must be cached"),
            v.render_cache
                .row_cache
                .slot_render_count(2)
                .expect("row 2 render count"),
        )
    });

    // Simulate multiple blink toggles and caret movements across the text row.
    for _ in 0..3 {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection_state.caret_visible = !v.selection_state.caret_visible;
                cx.notify();
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(
                v.render_cache.row_cache.slot_entity_id(2),
                Some(entity_before),
                "caret blink must reuse the cached row entity"
            );
            assert_eq!(
                v.render_cache.row_cache.slot_render_count(2),
                Some(renders_before),
                "caret blink must not re-render the cached text row"
            );
        });
    }
    for key in ["right", "right", "right", "left", "left"] {
        cx.simulate_keystrokes(key);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(
                v.render_cache.row_cache.slot_entity_id(2),
                Some(entity_before),
                "text caret movement must reuse the cached row entity"
            );
            assert_eq!(
                v.render_cache.row_cache.slot_render_count(2),
                Some(renders_before),
                "text caret movement must not re-render the cached text row"
            );
            assert!(v.caret_screen_rect_for_test().is_some());
        });
    }
}

#[gpui::test]
fn test_selection_survives_acp_replay_with_shifted_item_ids(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };

    use crate::acp_client::AcpEvent;
    use crate::chat_selection::SelectionMode;
    use crate::model::ListOp;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let bullet1_md = "- just clean-stale — безопасно освободит **~11.7 GiB**";
    let bullet2_md = "- just clean-stale 1 — освободит **~20.4 GiB**, оставив только кэш";
    let sid = SessionId::new("sess-replay-sel");

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.session_id = sid.clone();
        v.model.set_replaying(true);
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("как почистить?"),
            ))),
        ));
        let _ = v.model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(format!(
                    "Вводный абзац, который исчезнет при реплее\n\n{bullet1_md}\n{bullet2_md}"
                )),
            ))),
        ));
        v.model.set_replaying(false);
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });

    let old_b1_id = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let old_id = view.update(cx, |v, cx| {
            let b1 = v
                .model
                .items
                .iter()
                .find(|b| b.markdown() == bullet1_md)
                .expect("cached bullet 1");
            let old_id = b1.id;
            let plain = plain_text_for_item(b1).expect("plain text for bullet 1");
            let word = "безопасно";
            let start = plain.find(word).expect("word offset");
            let end = start + word.len();
            let anchor = TextAnchor {
                item_id: old_id,
                offset: start,
            };
            let focus = TextAnchor {
                item_id: old_id,
                offset: end,
            };
            v.selection_state.selection = Some(ChatSelection { anchor, focus });
            v.selection_state.mode = SelectionMode::Word {
                base_start: anchor,
                base_end: focus,
            };
            v.scroll.pending_reveal_caret = Some((focus, 2));
            window.focus(&v.focus_handle, cx);
            cx.notify();
            old_id
        });
        // Draw once so `resolved_index_hint` is populated with the pre-replay indices.
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection_state
                .selection
                .expect("selection")
                .extract_text(&v.model.items),
            "безопасно"
        );
        old_id
    });

    // Replay the same session WITHOUT the intro paragraph so bullet 2 takes bullet 1's old item_id!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("sess-replay-sel");
            v.acp.replay_buffer.push(SessionNotification::new(
                sid.clone(),
                SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("как почистить?"),
                ))),
            ));
            v.acp.replay_buffer.push(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(format!("{bullet1_md}\n{bullet2_md}")),
                ))),
            ));
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: sid,
                    agent_name: Some("Agent".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    cx.update(|_, cx| {
        let v = view.read(cx);
        let new_b1_id = v
            .model
            .items
            .iter()
            .find(|b| b.markdown() == bullet1_md)
            .expect("replayed bullet 1")
            .id;
        assert_ne!(
            new_b1_id, old_b1_id,
            "test precondition: replay must shift bullet 1 away from its old item_id"
        );
        let sel = v
            .selection_state
            .selection
            .expect("selection must survive replay");
        assert_eq!(sel.anchor.item_id, new_b1_id);
        assert_eq!(sel.focus.item_id, new_b1_id);
        assert_eq!(sel.extract_text(&v.model.items), "безопасно");
        match v.selection_state.mode {
            SelectionMode::Word {
                base_start,
                base_end,
            } => {
                assert_eq!(base_start.item_id, new_b1_id);
                assert_eq!(base_end.item_id, new_b1_id);
            }
            _ => panic!("expected Word selection mode to be preserved and remapped"),
        }
    });
}

#[gpui::test]
fn test_selection_clears_on_acp_replay_when_selected_item_disappears(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };

    use crate::acp_client::AcpEvent;
    use crate::chat_selection::SelectionMode;
    use crate::model::{AuthorRole, ChatBlockItem, ListOp, TextKind};
    use crate::selection::{ChatSelection, TextAnchor};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.session_id = SessionId::new("sess-replay-drop");
        v.model.items = vec![
            ChatBlockItem::text(1, 1, AuthorRole::User, TextKind::Paragraph, "Привет", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::text(
                2,
                2,
                AuthorRole::Agent,
                TextKind::Paragraph,
                "Устаревший абзац",
                None,
            )
            .with_turn_bounds(true, true),
        ];
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            let anchor = TextAnchor {
                item_id: 2,
                offset: 0,
            };
            let focus = TextAnchor {
                item_id: 2,
                offset: "Устаревший".len(),
            };
            v.selection_state.selection = Some(ChatSelection { anchor, focus });
            v.selection_state.mode = SelectionMode::Block { base_item_id: 2 };
            v.selection_state.is_selecting = true;
            v.overlays.selection_menu = Some(gpui::point(gpui::px(40.), gpui::px(40.)));
            v.scroll.pending_reveal_caret = Some((focus, 2));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Replay replaces item 2 with completely different content.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("sess-replay-drop");
            v.acp.replay_buffer.push(SessionNotification::new(
                sid.clone(),
                SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Привет"),
                ))),
            ));
            v.acp.replay_buffer.push(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Совершенно другой ответ после реплея"),
                ))),
            ));
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: sid,
                    agent_name: Some("Agent".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(
            v.selection_state.selection.is_none(),
            "selection must clear instead of latching onto unrelated item with same id"
        );
        assert!(v.overlays.selection_menu.is_none());
        assert!(v.scroll.pending_reveal_caret.is_none());
        assert!(!v.selection_state.is_selecting);
    });
}
