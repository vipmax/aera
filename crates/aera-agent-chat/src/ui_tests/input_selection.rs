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

    let (view, cx) = cx.add_window_view(ChatView::new);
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

    let (view, cx) = cx.add_window_view(ChatView::new);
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
        v.queue.queued_prompts[0].input.clone()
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

    let (view, cx) = cx.add_window_view(ChatView::new);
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
    let (host, cx) = cx.add_window_view(|_, cx| CompactTextInputHost {
        input: cx.new(|cx| aera_ui::TextInput::new("Search…", cx).with_compact(true)),
    });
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
    let (host, cx) = cx.add_window_view(|_, cx| InlinePromptInputHost {
        input: cx.new(|cx| PromptInput::new("Comment…", cx).with_inline_line_height(17.0)),
    });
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
