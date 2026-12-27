use super::*;

#[test]
fn test_selection_range_ordering() {
    let a = DisplayPoint::new(2, 5);
    let b = DisplayPoint::new(1, 10);
    let sel = Selection { anchor: a, head: b };
    assert!(!sel.is_empty());
    assert_eq!(sel.range(), (b, a));

    let caret = Selection::caret(a);
    assert!(caret.is_empty());
    assert_eq!(caret.range(), (a, a));
}

#[test]
fn test_word_range_and_utf8_boundaries() {
    let s = "let foo_bar = \"привет\";";
    assert_eq!(&s[word_range_at(s, 5)], "foo_bar");
    assert_eq!(&s[word_range_at(s, 0)], "let");

    let cyr_start = s.find("привет").expect("cyrillic word present");
    assert_eq!(&s[word_range_at(s, cyr_start + 2)], "привет");
    assert_eq!(clamp_char_boundary(s, cyr_start + 1), cyr_start);
    assert_eq!(prev_word_boundary(s, 11), 4);
    assert_eq!(next_word_boundary(s, 4), 11);
}

#[gpui::test]
fn test_search_matches_stepping_and_undo_redo(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "test.rs",
        vec![
            "let alpha = 1;".into(),
            "let beta = 2;".into(),
            "let alpha_two = 3;".into(),
        ],
        1,
        0,
        0,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "test.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let view = cx.new(|cx| MultiBufferView::new(dm, theme, cx));

    view.update(cx, |v, cx| {
        v.search.open = true;
        v.search.replace_selection_or_insert("alpha");
        v.recompute_search_matches(true);
        assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 2);
        assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(0));

        v.step_match(true, cx);
        assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        v.step_match(true, cx);
        assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(0));
        v.step_match(false, cx);
        assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));

        // Select all, replace with "beta", then undo
        v.search.anchor = Some(0);
        v.search.cursor = v.search.query.len();
        v.search.replace_selection_or_insert("beta");
        v.recompute_search_matches(true);
        assert_eq!(v.search.query, "beta");
        assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 1);

        assert!(v.search.apply_history(false));
        v.recompute_search_matches(true);
        assert_eq!(v.search.query, "alpha");
        assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 2);
    });
}

#[gpui::test]
fn test_inline_quote_mode_flag_and_slot_insertion(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/demo.rs",
        vec![
            "fn first() {".into(),
            "    let alpha = 1;".into(),
            "    let beta = 2;".into(),
            "}".into(),
        ],
        1,
        0,
        0,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/demo.rs",
        FileDiffStatus::Modified,
        0..4,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;

    let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            events_sub.borrow_mut().push(ev.clone());
        })
        .detach();
        view.update(cx, |v, cx| {
            assert!(!v.inline_quote_enabled, "inline quote mode must be opt-in");
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 4),
                head: DisplayPoint::new(2, 12),
            });
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // With flag disabled, typing or pressing Enter over selection must NOT trigger InlineQuoteRequested.
    cx.simulate_keystrokes("x enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(events.borrow().is_empty());
        view.update(cx, |v, cx| {
            v.set_inline_quote_enabled(true, cx);
        });
        window.draw(cx).clear(cx);
    });

    // With flag enabled, pressing Enter starts inline quote with empty initial_char.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let evs = events.borrow();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            MultiBufferEvent::InlineQuoteRequested {
                start_code_offset,
                start_col,
                end_code_offset,
                end_col,
                initial_char,
                ..
            } => {
                assert_eq!(*start_code_offset, 1);
                assert_eq!(*start_col, 4);
                assert_eq!(*end_code_offset, 2);
                assert_eq!(*end_col, 12);
                assert_eq!(initial_char, "");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });
    events.borrow_mut().clear();

    // While is_selecting is true (mid-drag), Enter must NOT trigger InlineQuoteRequested.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.is_selecting = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(events.borrow().is_empty());
        view.update(cx, |v, cx| {
            v.is_selecting = false;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // With flag enabled, typing starts inline quote anchored after last selected line (row 2).
    cx.simulate_keystrokes("q");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let evs = events.borrow();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            MultiBufferEvent::InlineQuoteRequested {
                start_code_offset,
                start_col,
                end_code_offset,
                end_col,
                file_path,
                start_lineno,
                end_lineno,
                initial_char,
                ..
            } => {
                assert_eq!(*start_code_offset, 1);
                assert_eq!(*start_col, 4);
                assert_eq!(*end_code_offset, 2);
                assert_eq!(*end_col, 12);
                assert_eq!(file_path, "src/demo.rs");
                assert_eq!(*start_lineno, Some(2));
                assert_eq!(*end_lineno, Some(3));
                assert_eq!(initial_char, "q");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });

    view.update(cx, |v, cx| {
        assert_eq!(v.display_map.total_display_lines(), 4);
        v.insert_inline_quote_slot(
            InlineQuoteSlot {
                block: InlineQuoteBlock {
                    id: 42,
                    excerpt_index: 0,
                    after_code_offset: 2,
                    height_in_lines: 1,
                },
                highlight: QuoteHighlightRange {
                    block_id: 42,
                    start_excerpt_index: 0,
                    start_code_offset: 1,
                    start_col: 4,
                    end_excerpt_index: 0,
                    end_code_offset: 2,
                    end_col: 12,
                },
                render: Arc::new(|_, _| div().into_any_element()),
            },
            cx,
        );
        assert!(v.selection.is_none());
        assert_eq!(v.display_map.total_display_lines(), 5);
        assert!(matches!(
            v.display_map.resolve_display_line(3),
            Some(ResolvedDisplayLine::InlineQuote { block_id: 42, .. })
        ));
        v.set_inline_quote_height(42, 2, cx);
        assert_eq!(v.display_map.total_display_lines(), 6);
        v.remove_inline_quote_slot(42, cx);
        assert_eq!(v.display_map.total_display_lines(), 4);
    });
}

#[gpui::test]
fn test_inline_quote_from_collapsed_cursor_quotes_whole_line(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let line1 = "    let alpha = 1;";
    let buf = Buffer::new(
        "src/demo.rs",
        vec!["fn first() {".into(), line1.into(), "}".into()],
        1,
        0,
        0,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/demo.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx = &mut cx;

    let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            events_sub.borrow_mut().push(ev.clone());
        })
        .detach();
        view.update(cx, |v, cx| {
            // Collapsed cursor (empty selection) in the middle of row 1.
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 8)));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("c");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let evs = events.borrow();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            MultiBufferEvent::InlineQuoteRequested {
                start_code_offset,
                start_col,
                end_code_offset,
                end_col,
                selected_text,
                context_text,
                start_lineno,
                end_lineno,
                initial_char,
                ..
            } => {
                assert_eq!(*start_code_offset, 1);
                assert_eq!(*end_code_offset, 1);
                assert_eq!(*start_col, 0);
                assert_eq!(*end_col, line1.len());
                assert_eq!(selected_text, line1);
                assert_eq!(context_text, line1);
                assert_eq!(*start_lineno, Some(2));
                assert_eq!(*end_lineno, Some(2));
                assert_eq!(initial_char, "c");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });
}

#[gpui::test]
fn test_inline_quote_on_empty_and_whitespace_lines_emits_request(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/demo.rs",
        vec![
            "fn first() {".into(),
            String::new(),
            "    ".into(),
            "}".into(),
        ],
        1,
        0,
        0,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/demo.rs",
        FileDiffStatus::Modified,
        0..4,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx = &mut cx;

    let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            events_sub.borrow_mut().push(ev.clone());
        })
        .detach();
        view.update(cx, |v, cx| {
            // Collapsed cursor on empty row 1.
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("a");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let evs = events.borrow();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            MultiBufferEvent::InlineQuoteRequested {
                start_code_offset,
                start_col,
                end_code_offset,
                end_col,
                selected_text,
                context_text,
                start_lineno,
                end_lineno,
                initial_char,
                ..
            } => {
                assert_eq!(*start_code_offset, 1);
                assert_eq!(*end_code_offset, 1);
                assert_eq!(*start_col, 0);
                assert_eq!(*end_col, 0);
                assert_eq!(selected_text, "");
                assert_eq!(context_text, "");
                assert_eq!(*start_lineno, Some(2));
                assert_eq!(*end_lineno, Some(2));
                assert_eq!(initial_char, "a");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });

    // Also verify whitespace-only row 2 with collapsed cursor.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(2, 2)));
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("b");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let evs = events.borrow();
        assert_eq!(evs.len(), 2);
        match &evs[1] {
            MultiBufferEvent::InlineQuoteRequested {
                start_code_offset,
                start_col,
                end_code_offset,
                end_col,
                selected_text,
                context_text,
                start_lineno,
                end_lineno,
                initial_char,
                ..
            } => {
                assert_eq!(*start_code_offset, 2);
                assert_eq!(*end_code_offset, 2);
                assert_eq!(*start_col, 0);
                assert_eq!(*end_col, 4);
                assert_eq!(selected_text, "    ");
                assert_eq!(context_text, "    ");
                assert_eq!(*start_lineno, Some(3));
                assert_eq!(*end_lineno, Some(3));
                assert_eq!(initial_char, "b");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });
}

#[gpui::test]
fn test_set_display_map_preserves_and_remaps_inline_quote_slots(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb1 = MultiBuffer::new();
    let buf_b1 = Buffer::new(
        "src/b.rs",
        vec!["let b1 = 1;".into(), "let b2 = 2;".into()],
        1,
        0,
        0,
    );
    let id_b1 = mb1.add_buffer(buf_b1);
    mb1.add_excerpt(Excerpt::new(
        id_b1,
        "src/b.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm1 = Arc::new(DisplayMap::new(mb1));
    let theme = Arc::new(MultiBufferTheme::default());
    let slot_h = theme.line_height * 2.0;
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm1, theme, cx).with_inline_quote_enabled(true)
    });
    let cx = &mut cx;

    let removed_events: Rc<RefCell<Vec<Vec<u64>>>> = Rc::new(RefCell::new(Vec::new()));
    let removed_sub = removed_events.clone();
    let remapped_events: Rc<RefCell<Vec<Vec<RemappedInlineQuoteSlot>>>> =
        Rc::new(RefCell::new(Vec::new()));
    let remapped_sub = remapped_events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| match ev {
            MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                removed_sub.borrow_mut().push(ids.clone());
            }
            MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                remapped_sub.borrow_mut().push(remapped.clone());
            }
            _ => {}
        })
        .detach();

        view.update(cx, |v, cx| {
            v.insert_inline_quote_slot(
                InlineQuoteSlot {
                    block: InlineQuoteBlock {
                        id: 77,
                        excerpt_index: 0,
                        after_code_offset: 1,
                        height_in_lines: 2,
                    },
                    highlight: QuoteHighlightRange {
                        block_id: 77,
                        start_excerpt_index: 0,
                        start_code_offset: 0,
                        start_col: 0,
                        end_excerpt_index: 0,
                        end_code_offset: 1,
                        end_col: 11,
                    },
                    render: Arc::new(move |_, _| div().h(px(slot_h)).into_any_element()),
                },
                cx,
            );
        });
    });

    // Refresh DisplayMap with a new file prepended AND a line inserted at top of src/b.rs.
    let mut mb2 = MultiBuffer::new();
    let buf_a2 = Buffer::new("src/a.rs", vec!["// new file".into()], 1, 0, 0);
    let id_a2 = mb2.add_buffer(buf_a2);
    mb2.add_excerpt(Excerpt::new(
        id_a2,
        "src/a.rs",
        FileDiffStatus::Added,
        0..1,
        None,
        true,
    ));
    let buf_b2 = Buffer::new(
        "src/b.rs",
        vec![
            "// inserted".into(),
            "let b1 = 1;".into(),
            "let b2 = 2;".into(),
        ],
        1,
        0,
        0,
    );
    let id_b2 = mb2.add_buffer(buf_b2);
    mb2.add_excerpt(Excerpt::new(
        id_b2,
        "src/b.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm2 = Arc::new(DisplayMap::new(mb2));

    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_display_map(dm2, cx));
        let v = view.read(cx);
        assert_eq!(v.inline_quote_slots.len(), 1);
        assert_eq!(v.inline_quote_slots[0].block.excerpt_index, 1);
        assert_eq!(v.inline_quote_slots[0].block.after_code_offset, 2);
        assert_eq!(v.inline_quote_slots[0].block.height_in_lines, 2);
        assert_eq!(v.inline_quote_slots[0].highlight.start_excerpt_index, 1);
        assert_eq!(v.inline_quote_slots[0].highlight.start_code_offset, 1);
        assert_eq!(v.inline_quote_slots[0].highlight.end_code_offset, 2);
        assert!(removed_events.borrow().is_empty());
    });
    cx.run_until_parked();
    assert_eq!(remapped_events.borrow().len(), 1);
    assert_eq!(remapped_events.borrow()[0][0].start_excerpt_index, 1);
    assert_eq!(remapped_events.borrow()[0][0].start_code_offset, 1);
    assert_eq!(remapped_events.borrow()[0][0].start_lineno, Some(2));
    assert_eq!(remapped_events.borrow()[0][0].end_lineno, Some(3));

    // Refresh DisplayMap where src/b.rs is completely gone -> slot removed & event emitted.
    let mut mb3 = MultiBuffer::new();
    let buf_a3 = Buffer::new("src/a.rs", vec!["// only a".into()], 1, 0, 0);
    let id_a3 = mb3.add_buffer(buf_a3);
    mb3.add_excerpt(Excerpt::new(
        id_a3,
        "src/a.rs",
        FileDiffStatus::Added,
        0..1,
        None,
        true,
    ));
    let dm3 = Arc::new(DisplayMap::new(mb3));

    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.set_display_map(dm3, cx));
        let v = view.read(cx);
        assert!(v.inline_quote_slots.is_empty());
    });
    cx.run_until_parked();
    assert_eq!(*removed_events.borrow(), vec![vec![77]]);
}

#[gpui::test]
fn test_custom_file_icon_painter_invoked_for_headers(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    let mut mb = MultiBuffer::new();
    let buf = Buffer::new("src/main.rs", vec!["fn main() {}".into()], 1, 0, 0);
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/main.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let painted_paths: Arc<std::sync::Mutex<Vec<String>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let paths_for_painter = Arc::clone(&painted_paths);
    let painter: PaintFileIconFn = Arc::new(move |file_path, bounds, _, _, _, _, _| {
        assert!(f32::from(bounds.size.width) > 0.0);
        assert!(f32::from(bounds.size.height) > 0.0);
        if let Ok(mut guard) = paths_for_painter.lock() {
            guard.push(file_path.to_string());
        }
    });

    let (_view, _window) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_file_icon_painter(Some(painter))
    });
    cx.run_until_parked();

    let recorded = painted_paths.lock().expect("lock").clone();
    assert!(
        recorded.iter().any(|p| p == "src/main.rs"),
        "expected header icon painter to receive src/main.rs, got {recorded:?}"
    );
}

#[gpui::test]
fn test_markdown_header_preview_button_emits_event(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new("docs/README.md", vec!["# Hello".into()], 1, 0, 0);
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "docs/README.md",
        FileDiffStatus::Unmodified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;

    let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();
    let preview_pt = cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            events_sub.borrow_mut().push(ev.clone());
        })
        .detach();
        window.draw(cx).clear(cx);
        let vp = window.viewport_size();
        point(vp.width - px(44.0), px(17.0))
    });

    cx.simulate_mouse_move(preview_pt, None, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx).hovered_preview_file.as_deref(),
            Some("docs/README.md")
        );
    });

    cx.simulate_mouse_down(preview_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(preview_pt, MouseButton::Left, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            *events.borrow(),
            vec![MultiBufferEvent::PreviewMarkdownRequested(
                "docs/README.md".to_string()
            )]
        );
    });
}

#[gpui::test]
fn test_editable_typing_undo_redo_and_deleted_line_guard(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{
        Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
    };
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let hunk = DiffHunk::new(
        1..3,
        1..3,
        vec![
            DiffLine {
                kind: DiffLineKind::Unchanged,
                text: "fn main() {".into(),
                old_lineno: Some(1),
                new_lineno: Some(1),
                word_diff_ranges: None,
            },
            DiffLine {
                kind: DiffLineKind::Deleted,
                text: "    old();".into(),
                old_lineno: Some(2),
                new_lineno: None,
                word_diff_ranges: None,
            },
            DiffLine {
                kind: DiffLineKind::Added,
                text: "    new();".into(),
                old_lineno: None,
                new_lineno: Some(2),
                word_diff_ranges: None,
            },
        ],
    );
    let buf = Buffer::new(
        "src/main.rs",
        vec!["fn main() {".into(), "    new();".into()],
        1,
        1,
        1,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/main.rs",
        FileDiffStatus::Modified,
        0..2,
        Some(Arc::new(hunk)),
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    let edited_events: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
    let edited_sub = edited_events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            if let MultiBufferEvent::Edited { dirty_files, .. } = ev {
                edited_sub.borrow_mut().push(dirty_files.clone());
            }
        })
        .detach();
        view.update(cx, |v, cx| {
            // Row 2 is the Deleted line ("    old();") - typing on it must be rejected.
            v.selection = Some(Selection::caret(DisplayPoint::new(2, 4)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("x");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            edited_events.borrow().is_empty(),
            "must not edit Deleted diff line"
        );
        view.update(cx, |v, cx| {
            // Row 3 is the Added line ("    new();"), place caret at end.
            v.selection = Some(Selection::caret(DisplayPoint::new(3, 10)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Typing burst " abc" (includes space!) coalesces into 1 undo step.
    cx.simulate_keystrokes("space a");
    cx.simulate_keystrokes("b");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.code_line_text(3), Some("    new(); ab"));
        assert!(v.display_map.multi_buffer.has_dirty_buffers());
    });

    // Undo coalesced burst
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.apply_undo_redo(false, cx));
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.code_line_text(3), Some("    new();"));
    });

    // Redo restores coalesced burst
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.apply_undo_redo(true, cx));
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.code_line_text(3), Some("    new(); ab"));
    });

    // Insert newline & backspace back
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.insert_text_at_selection("\n    tail();", false, cx));
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.code_line_text(3), Some("    new(); ab"));
        assert_eq!(v.code_line_text(4), Some("    tail();"));
    });
}

#[gpui::test]
fn test_editing_clean_file_shows_live_diff_lines_and_undo_restores_clean(
    cx: &mut gpui::TestAppContext,
) {
    use crate::display::ResolvedDisplayLine;
    use crate::multibuffer::{Buffer, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::from_disk_lines(
        "src/clean.rs",
        vec![
            "fn greet() {".into(),
            "    println!(\"hi\");".into(),
            "}".into(),
        ],
        true,
        None,
        None,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/clean.rs",
        FileDiffStatus::Unmodified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            // Row 0 = Header, Row 1 = "fn greet() {", Row 2 = "    println!("hi");"
            v.selection = Some(Selection::caret(DisplayPoint::new(2, 16)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    // Typing '!' turns clean line 2 into Deleted (row 2) + Added (row 3) and places cursor on row 3.
    cx.simulate_keystrokes("!");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(matches!(
            v.display_map.resolve_display_line(2),
            Some(ResolvedDisplayLine::Code {
                diff_kind: DiffLineKind::Deleted,
                text: "    println!(\"hi\");",
                ..
            })
        ));
        assert!(matches!(
            v.display_map.resolve_display_line(3),
            Some(ResolvedDisplayLine::Code {
                diff_kind: DiffLineKind::Added,
                text: "    println!(\"hi!\");",
                word_diff_ranges,
                ..
            }) if !word_diff_ranges.is_empty()
        ));
        assert_eq!(v.selection.map(|s| s.head.row), Some(3));
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.total_additions, 1);
        assert_eq!(b.total_deletions, 1);
    });

    // Subsequent keystroke keeps editing the Added line (row 3), not the Deleted line.
    cx.simulate_keystrokes("?");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.code_line_text(3), Some("    println!(\"hi!?\");"));
    });

    // Undo reverts the coalesced typing burst back to clean state without +/- lines.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.apply_undo_redo(false, cx));
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_none());
        assert!(matches!(
            v.display_map.resolve_display_line(2),
            Some(ResolvedDisplayLine::Code {
                diff_kind: DiffLineKind::Unchanged,
                text: "    println!(\"hi\");",
                ..
            })
        ));
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.total_additions, 0);
        assert_eq!(b.total_deletions, 0);
    });
}

#[gpui::test]
fn test_editable_clipboard_cut_copy_paste_and_multiline_selection_replace(
    cx: &mut gpui::TestAppContext,
) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::from_disk_lines(
        "src/clip.rs",
        vec!["alpha beta".into(), "gamma delta".into()],
        true,
        None,
        None,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/clip.rs",
        FileDiffStatus::Unmodified,
        0..2,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    // Select "alpha" on row 1 via shift-right, copy, paste at end of row 2.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("shift-right shift-right shift-right shift-right shift-right");
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).selected_text(), "alpha");
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(2, 11)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("space cmd-v"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        // Row 1 = "alpha beta" (unchanged), Row 2 = Deleted("gamma delta"), Row 3 = Added("gamma delta alpha").
        assert_eq!(v.code_line_text(1), Some("alpha beta"));
        assert_eq!(v.code_line_text(3), Some("gamma delta alpha"));
    });

    // Selection spanning a Deleted row (row 2) is guarded by range_has_deleted_lines.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 6),
                head: DisplayPoint::new(3, 6),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-x"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.display_map
                .multi_buffer
                .buffer(id)
                .expect("buf")
                .lines_vec(),
            vec!["alpha beta".to_string(), "gamma delta alpha".to_string()]
        );
        // Split line 1 with Enter so two consecutive Added rows exist without a Deleted row between them.
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 6)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            let row0 = (0..v.display_map.total_display_lines())
                .find(|&r| v.code_line_text(r) == Some("alpha "))
                .expect("row0");
            let row1 = (0..v.display_map.total_display_lines())
                .find(|&r| v.code_line_text(r) == Some("beta"))
                .expect("row1");
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(row0, 6),
                head: DisplayPoint::new(row1, 4),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-x"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.display_map
                .multi_buffer
                .buffer(id)
                .expect("buf")
                .lines_vec(),
            vec!["alpha ".to_string(), "gamma delta alpha".to_string()]
        );
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text()),
            Some("\nbeta".to_string())
        );
    });
    // Undo Cut -> Undo Enter -> Undo Paste -> restores clean 2 lines without Deleted rows.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(
            b.lines_vec(),
            vec!["alpha beta".to_string(), "gamma delta alpha".to_string()]
        );
    });

    // Undo Paste ("alpha"), then Undo typing (" ") -> restores clean 2 lines without Deleted rows.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_none());
    });

    // Select All + type replacement overwrites entire buffer in one edit, then Redo/Undo works.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a o k"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.lines_vec(), vec!["ok".to_string()]);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z cmd-z"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(
            b.lines_vec(),
            vec!["alpha beta".to_string(), "gamma delta".to_string()]
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-z cmd-shift-z"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.lines_vec(), vec!["ok".to_string()]);
    });

    #[cfg(not(target_os = "macos"))]
    {
        // Verify Windows/Linux `Ctrl+Y` redo alias works identically to `Ctrl+Shift+Z`.
        cx.simulate_keystrokes("ctrl-z ctrl-y");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.lines_vec(), vec!["ok".to_string()]);
        });
    }
}

#[gpui::test]
fn test_editable_backspace_delete_word_tab_enter_and_line_joining(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::from_disk_lines(
        "src/keys.rs",
        vec!["foo bar baz".into(), "second".into()],
        true,
        None,
        None,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/keys.rs",
        FileDiffStatus::Unmodified,
        0..2,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    // Tab at start of row 1 inserts 4 spaces; alt-delete deletes "foo"; alt-backspace deletes word backward.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("tab alt-delete"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line(0), Some("     bar baz"));
        // Move caret to end of buffer line 0 and alt-backspace ("baz").
        let added_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r) == Some("     bar baz"))
            .expect("added row");
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(added_row, 12)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-backspace"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line(0), Some("     bar "));
    });

    // Enter splits line at caret, then backspace at col 0 joins them back.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line_count(), 3);
        assert_eq!(b.line(0), Some("     bar "));
        assert_eq!(b.line(1), Some(""));
        assert_eq!(b.line(2), Some("second"));
        assert_eq!(v.selection.map(|s| s.head.col), Some(0));
    });
    cx.simulate_keystrokes("backspace");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line_count(), 2);
        assert_eq!(b.line(0), Some("     bar "));
        assert_eq!(b.line(1), Some("second"));
    });

    // Delete at end of line 0 joins line 1 onto line 0, then cmd-backspace deletes to line start.
    cx.simulate_keystrokes("delete");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line_count(), 1);
        assert_eq!(b.line(0), Some("     bar second"));
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("end cmd-backspace"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line(0), Some(""));
    });
}

#[gpui::test]
fn test_doc_edge_page_nav_delete_to_line_end_and_emacs_bindings(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let lines: Vec<String> = (0..40).map(|i| format!("line {i:02} alpha beta")).collect();
    let mut mb = MultiBuffer::new();
    let id = mb.add_buffer(Buffer::from_disk_lines(
        "src/nav.rs",
        lines,
        true,
        None,
        None,
    ));
    mb.add_excerpt(Excerpt::new(
        id,
        "src/nav.rs",
        FileDiffStatus::Unmodified,
        0..40,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        view.update(cx, |v, _| {
            let first = v.first_code_line().expect("first");
            v.selection = Some(Selection::caret(DisplayPoint::new(first, 7)));
        });
        window.draw(cx).clear(cx);
    });

    // PageDown / PageUp and Shift+PageDown / Shift+PageUp.
    let start_row = view.read_with(cx, |v, _| v.selection.expect("sel").head.row);
    cx.simulate_keystrokes("pagedown");
    let after_pd = view.read_with(cx, |v, _| v.selection.expect("sel").head.row);
    assert!(after_pd > start_row);
    cx.simulate_keystrokes("pageup");
    assert_eq!(
        view.read_with(cx, |v, _| v.selection.expect("sel").head.row),
        start_row
    );
    cx.simulate_keystrokes("shift-pagedown");
    assert!(view.read_with(cx, |v, _| !v.selection.expect("sel").is_empty()));
    cx.simulate_keystrokes("shift-pageup");
    assert!(view.read_with(cx, |v, _| v.selection.expect("sel").is_empty()));

    // Doc edges (Cmd+Up/Down & Shift on macOS, Ctrl+Home/End on non-macOS).
    let (first_row, last_row, last_len) = view.read_with(cx, |v, _| {
        let f = v.first_code_line().expect("first");
        let l = v.last_code_line().expect("last");
        let len = v.code_line_text(l).expect("text").len();
        (f, l, len)
    });
    #[cfg(target_os = "macos")]
    {
        cx.simulate_keystrokes("cmd-down");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head),
            DisplayPoint::new(last_row, last_len)
        );
        cx.simulate_keystrokes("cmd-up");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head),
            DisplayPoint::new(first_row, 0)
        );
        cx.simulate_keystrokes("cmd-shift-down");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").range()),
            (
                DisplayPoint::new(first_row, 0),
                DisplayPoint::new(last_row, last_len)
            )
        );
        cx.simulate_keystrokes("cmd-down cmd-shift-up");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").range()),
            (
                DisplayPoint::new(first_row, 0),
                DisplayPoint::new(last_row, last_len)
            )
        );

        // Emacs bindings + Cmd+Delete on line 0.
        cx.simulate_keystrokes("cmd-up ctrl-e ctrl-b ctrl-f");
        let line0_len = "line 00 alpha beta".len();
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head),
            DisplayPoint::new(first_row, line0_len)
        );
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head),
            DisplayPoint::new(first_row, 0)
        );
        cx.simulate_keystrokes("ctrl-n");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head.row),
            first_row + 1
        );
        cx.simulate_keystrokes("ctrl-p");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head.row),
            first_row
        );
        cx.simulate_keystrokes("ctrl-d ctrl-f ctrl-h");
        assert_eq!(
            view.read_with(cx, |v, _| {
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .line(0)
                    .map(str::to_owned)
            }),
            Some("ne 00 alpha beta".to_owned())
        );
        cx.update(|_, cx| {
            view.update(cx, |v, _| {
                let row = v.selection.expect("sel").head.row;
                v.selection = Some(Selection::caret(DisplayPoint::new(row, 5)));
            });
        });
        cx.simulate_keystrokes("ctrl-k");
        assert_eq!(
            view.read_with(cx, |v, _| {
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .line(0)
                    .map(str::to_owned)
            }),
            Some("ne 00".to_owned())
        );
        cx.simulate_keystrokes("cmd-delete");
        assert_eq!(
            view.read_with(cx, |v, _| {
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .line(0)
                    .map(str::to_owned)
            }),
            Some("ne 00line 01 alpha beta".to_owned())
        );
        cx.simulate_keystrokes("ctrl-w");
        assert_eq!(
            view.read_with(cx, |v, _| {
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .line(0)
                    .map(str::to_owned)
            }),
            Some("ne line 01 alpha beta".to_owned())
        );
        cx.simulate_keystrokes("ctrl-e ctrl-u");
        assert_eq!(
            view.read_with(cx, |v, _| {
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .line(0)
                    .map(str::to_owned)
            }),
            Some(String::new())
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        cx.simulate_keystrokes("ctrl-end");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head),
            DisplayPoint::new(last_row, last_len)
        );
        cx.simulate_keystrokes("ctrl-home");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").head),
            DisplayPoint::new(first_row, 0)
        );
        cx.simulate_keystrokes("ctrl-shift-end");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").range()),
            (
                DisplayPoint::new(first_row, 0),
                DisplayPoint::new(last_row, last_len)
            )
        );
        cx.simulate_keystrokes("ctrl-end ctrl-shift-home");
        assert_eq!(
            view.read_with(cx, |v, _| v.selection.expect("sel").range()),
            (
                DisplayPoint::new(first_row, 0),
                DisplayPoint::new(last_row, last_len)
            )
        );
    }
}

#[gpui::test]
fn test_editable_unicode_and_read_only_guard(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::from_disk_lines(
        "src/i18n.rs",
        vec!["Привет 🌍 мир".into()],
        true,
        None,
        None,
    );
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/i18n.rs",
        FileDiffStatus::Unmodified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    // Put caret at end of UTF-8 line and backspace multi-byte Cyrillic chars cleanly.
    let end_col = "Привет 🌍 мир".len();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, end_col)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("backspace backspace backspace backspace !");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line(0), Some("Привет 🌍!"));
    });

    // Select "Привет" and copy while editable, then disable editing via set_editable(false).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let added_row = (0..v.display_map.total_display_lines())
                .find(|&r| v.code_line_text(r) == Some("Привет 🌍!"))
                .expect("added row");
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(added_row, 0),
                head: DisplayPoint::new(added_row, "Привет".len()),
            });
            v.set_editable(false, cx);
        });
        window.draw(cx).clear(cx);
    });

    // Copy still works in read-only mode, while typing/cut/paste/backspace/enter/undo are blocked.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    assert_eq!(
        cx.read(|app| app.read_clipboard(gpui::ClipboardKind::Standard))
            .and_then(|c| c.text()),
        Some("Привет".to_string())
    );
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "x backspace enter tab cmd-x cmd-v cmd-z",
    ));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let b = v.display_map.multi_buffer.buffer(id).expect("buf");
        assert_eq!(b.line(0), Some("Привет 🌍!"));
    });
}

#[gpui::test]
fn test_editable_cross_excerpt_guard_and_live_search_matches(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::RefCell;

    cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let b1 = Buffer::from_disk_lines("a.rs", vec!["let needle = 1;".into()], true, None, None);
    let b2 = Buffer::from_disk_lines("b.rs", vec!["let needle = 2;".into()], true, None, None);
    let id1 = mb.add_buffer(b1);
    let id2 = mb.add_buffer(b2);
    mb.add_excerpt(Excerpt::new(
        id1,
        "a.rs",
        FileDiffStatus::Unmodified,
        0..1,
        None,
        true,
    ));
    mb.add_excerpt(Excerpt::new(
        id2,
        "b.rs",
        FileDiffStatus::Unmodified,
        0..1,
        None,
        false,
    ));

    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    let edited_events: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
    let edited_count = edited_events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            if matches!(ev, MultiBufferEvent::Edited { .. }) {
                *edited_count.borrow_mut() += 1;
            }
        })
        .detach();
        // Select across excerpt 1 and excerpt 2 (spanning file header) -> edit must be ignored.
        view.update(cx, |v, cx| {
            let first = v.first_code_line().expect("first");
            let last = v.last_code_line().expect("last");
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(first, 0),
                head: DisplayPoint::new(last, 3),
            });
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("x backspace cmd-x"));
    assert_eq!(*edited_events.borrow(), 0);

    // Open search for "needle" (2 matches), keep search bar visible while editing buffer,
    // and verify search match count updates live on edit and reverts on undo.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f n e e d l e"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            view.read(cx)
                .search
                .results
                .as_ref()
                .map_or(0, |r| r.matches.len()),
            2
        );
        view.update(cx, |v, cx| {
            let row1 = v.first_code_line().expect("row 1");
            v.selection = Some(Selection::caret(DisplayPoint::new(row1, 10)));
            assert!(v.insert_text_at_selection("_needle", false, cx));
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        // 1 match in Deleted("let needle = 1;") + 2 matches in Added("let needle_needle = 1;") + 1 in b.rs = 4
        assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 4);
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.apply_undo_redo(false, cx));
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 2);
    });
}

#[gpui::test]
fn test_1m_line_multibuffer_editing_latency_and_correctness(cx: &mut gpui::TestAppContext) {
    use crate::{Buffer, Excerpt, FileDiffStatus, init};
    use std::time::{Duration, Instant};

    cx.update(init);

    let mut mb = MultiBuffer::new();
    let file_count = 1_000usize;
    let lines_per_file = 1_000usize;
    let shared_lines: Vec<String> = (0..lines_per_file)
        .map(|row| format!("let line_{row} = {row};"))
        .collect();

    for i in 0..file_count {
        let path = format!("src/mod_{i:04}.rs");
        let buf = Buffer::new(path.as_str(), shared_lines.clone(), 1, 0, 0);
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            path.as_str(),
            FileDiffStatus::Modified,
            0..lines_per_file,
            None,
            true,
        ));
    }

    let dm = Arc::new(DisplayMap::new(mb));
    assert!(dm.total_display_lines() >= 1_000_000);
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) =
        cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    let mut max_key = Duration::ZERO;
    for ch in ["x", "y", "z", "backspace", "enter", "w", "cmd-z"] {
        let adapted = aera_ui::adapt_test_keystrokes(ch);
        let t = Instant::now();
        cx.simulate_keystrokes(&adapted);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        max_key = max_key.max(t.elapsed());
    }

    // After "xyz" -> backspace -> enter -> "w" -> cmd-z (undoes "w"),
    // buffer starts with Added("xy") followed by Unchanged("let line_0 = 0;").
    view.read_with(cx, |v, _| {
        assert_eq!(v.code_line_text(1), Some("xy"));
        assert_eq!(v.code_line_text(2), Some("let line_0 = 0;"));
        assert!(v.display_map.multi_buffer.has_dirty_buffers());
    });

    let budget = if cfg!(debug_assertions) {
        Duration::from_millis(100)
    } else {
        Duration::from_millis(10)
    };
    assert!(
        max_key < budget,
        "1M-line MultiBuffer keystroke latency {max_key:?} exceeded budget {budget:?}"
    );
}

#[gpui::test]
fn test_gutter_expand_preserves_cursor_quotes_scroll_and_fold_gap_is_non_interactive(
    cx: &mut gpui::TestAppContext,
) {
    use crate::multibuffer::{
        Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
    };
    use std::cell::RefCell;

    cx.update(crate::init);

    let dir = std::env::temp_dir().join(format!(
        "aera-view-expand-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("expand.rs");
    let content = (1..=110)
        .map(|i| format!("let line_{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file, content).expect("write file");

    let mut mb = MultiBuffer::new();
    mb.base_directory = Some(dir.clone());
    let h1 = Arc::new(DiffHunk::new(
        10..11,
        10..11,
        vec![DiffLine {
            kind: DiffLineKind::Added,
            text: "let line_10 = 10;".to_string(),
            old_lineno: None,
            new_lineno: Some(10),
            word_diff_ranges: None,
        }],
    ));
    let mut h2_lines = Vec::new();
    for i in 20..=90usize {
        h2_lines.push(DiffLine {
            kind: if i == 20 {
                DiffLineKind::Added
            } else {
                DiffLineKind::Unchanged
            },
            text: format!("let line_{i} = {i};"),
            old_lineno: (i != 20).then_some(i),
            new_lineno: Some(i),
            word_diff_ranges: None,
        });
    }
    let h2 = Arc::new(DiffHunk::new(20..91, 20..91, h2_lines));
    let mut buf = Buffer::new_lazy_diff("expand.rs", 2, 72, 2, 0);
    buf.is_full_file = false;
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "expand.rs",
        FileDiffStatus::Modified,
        0..1,
        Some(h1),
        true,
    ));
    mb.add_excerpt(Excerpt::new(
        id,
        "expand.rs",
        FileDiffStatus::Modified,
        1..72,
        Some(h2),
        false,
    ));

    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;

    let expanded_events: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
    let remapped_events: Rc<RefCell<Vec<RemappedInlineQuoteSlot>>> =
        Rc::new(RefCell::new(Vec::new()));
    let exp_counter = expanded_events.clone();
    let remap_log = remapped_events.clone();

    let fold_gap_pt = cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| match ev {
            MultiBufferEvent::ExcerptExpanded => *exp_counter.borrow_mut() += 1,
            MultiBufferEvent::InlineQuoteSlotsRemapped(items) => {
                remap_log.borrow_mut().extend(items.iter().cloned());
            }
            _ => {}
        })
        .detach();
        window.draw(cx).clear(cx);
        gpui::point(gpui::px(24.0), gpui::px(HEADER_HEIGHT + 8.0))
    });

    // Verify FoldGap row is strictly non-interactive: hovering or clicking it does nothing.
    cx.simulate_mouse_move(fold_gap_pt, None, gpui::Modifiers::default());
    view.read_with(cx, |v, _| assert_eq!(v.hovered_expand_line, None));
    cx.simulate_mouse_down(
        fold_gap_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        fold_gap_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert_eq!(*expanded_events.borrow(), 0);

    // Insert inline quote, selection and scroll offset, then expand UP via gutter on row 2 (line_10).
    let line_2_screen_y = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            // Row layout before expand:
            // 0: Header, 1: FoldGap(top 9), 2: line_10 (UpAndDown), 3: FoldGap(mid 9), 4: line_20, 5: InlineQuote, 6: line_21, ...
            v.insert_inline_quote_slot(
                InlineQuoteSlot {
                    block: InlineQuoteBlock {
                        id: 77,
                        excerpt_index: 1,
                        after_code_offset: 0,
                        height_in_lines: 1,
                    },
                    highlight: QuoteHighlightRange {
                        block_id: 77,
                        start_excerpt_index: 1,
                        start_code_offset: 0,
                        start_col: 4,
                        end_excerpt_index: 1,
                        end_code_offset: 0,
                        end_col: 11,
                    },
                    render: Arc::new(|_, _| gpui::Empty.into_any_element()),
                },
                cx,
            );
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(4, 4),
                head: DisplayPoint::new(6, 8),
            });
            v.current_scroll_y = 60.0;
            v.target_scroll_y = 60.0;
        });
        window.draw(cx).clear(cx);
        view.read_with(cx, |v, _| {
            v.display_map
                .y_for_line(2, v.theme.line_height, HEADER_HEIGHT)
                - v.current_scroll_y
        })
    });

    cx.update(|window, cx| {
        let expand_info = match view.read(cx).display_map.resolve_display_line(2) {
            Some(ResolvedDisplayLine::Code {
                expand_info: Some(info),
                ..
            }) => info,
            other => panic!("expected expandable code line, got {other:?}"),
        };
        let ok = view.update(cx, |v, cx| {
            v.expand_from_gutter(2, expand_info, true, false, cx)
        });
        assert!(ok);
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        assert_eq!(*expanded_events.borrow(), 1);
        // Expanding excerpt 0 up did not change excerpt 1's (excerpt_index, code_offset).
        assert!(remapped_events.borrow().is_empty());
        let sel = v.selection.expect("selection preserved");
        assert_eq!(v.code_line_text(sel.anchor.row), Some("let line_20 = 20;"));
        assert_eq!(v.code_line_text(sel.head.row), Some("let line_21 = 21;"));
        assert_eq!(sel.anchor.col, 4);
        assert_eq!(sel.head.col, 8);

        // Row 2 (line_10) moved down to row 7; pixel scroll anchor kept it at line_2_screen_y!
        assert_eq!(v.code_line_text(7), Some("let line_10 = 10;"));
        let new_line_10_screen_y = v
            .display_map
            .y_for_line(7, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((new_line_10_screen_y - line_2_screen_y).abs() < 0.01);
        assert!((v.target_scroll_y - v.current_scroll_y).abs() < 0.01);
        // Bottom fold gap now knows exact remaining count (20 lines: 91..=110)
        assert!(v.display_map.excerpt_locations[1].bottom_is_count_known);
        assert_eq!(v.display_map.excerpt_locations[1].bottom_hidden, 20);
    });

    // Now expand DOWN from excerpt 0's bottom code line twice (5 + 5 lines across the 9-line gap),
    // merging excerpt 0 + excerpt 1 and remapping the inline quote slot from excerpt 1 to excerpt 0!
    let (line_10_row, line_10_screen_y) = view.read_with(cx, |v, _| {
        let r = v.display_map.excerpt_locations[0].display_range.end - 2;
        let sy = v
            .display_map
            .y_for_line(r, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        (r, sy)
    });
    cx.update(|window, cx| {
        let info1 = match view.read(cx).display_map.resolve_display_line(line_10_row) {
            Some(ResolvedDisplayLine::Code {
                expand_info: Some(info),
                ..
            }) => info,
            other => panic!("expected expandable bottom code line, got {other:?}"),
        };
        assert!(view.update(cx, |v, cx| v.expand_from_gutter(
            line_10_row,
            info1,
            false,
            false,
            cx
        )));
        window.draw(cx).clear(cx);

        let bottom_row_2 = view.read(cx).display_map.excerpt_locations[0]
            .display_range
            .end
            - 2;
        let info2 = match view.read(cx).display_map.resolve_display_line(bottom_row_2) {
            Some(ResolvedDisplayLine::Code {
                expand_info: Some(info),
                ..
            }) => info,
            other => {
                panic!("expected expandable bottom code line after first step, got {other:?}")
            }
        };
        assert!(view.update(cx, |v, cx| v.expand_from_gutter(
            bottom_row_2,
            info2,
            false,
            false,
            cx
        )));
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        assert_eq!(*expanded_events.borrow(), 3);
        assert_eq!(v.display_map.excerpt_locations.len(), 1);
        assert!(!remapped_events.borrow().is_empty());

        let slot = &v.inline_quote_slots[0];
        assert_eq!(slot.highlight.start_excerpt_index, 0);
        assert_eq!(
            v.display_map.code_text_for_anchor(
                slot.highlight.start_excerpt_index,
                slot.highlight.start_code_offset,
            ),
            Some("let line_20 = 20;")
        );

        let sel = v.selection.expect("selection preserved across merge");
        assert_eq!(v.code_line_text(sel.anchor.row), Some("let line_20 = 20;"));
        assert_eq!(v.code_line_text(sel.head.row), Some("let line_21 = 21;"));
        assert_eq!(v.code_line_text(line_10_row), Some("let line_10 = 10;"));
        let merged_line_10_screen_y =
            v.display_map
                .y_for_line(line_10_row, v.theme.line_height, HEADER_HEIGHT)
                - v.current_scroll_y;
        assert!((merged_line_10_screen_y - line_10_screen_y).abs() < 0.01);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn test_shift_click_expand_all_and_one_line_hunk_split_hit_test(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{
        Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
    };

    cx.update(crate::init);

    let dir = std::env::temp_dir().join(format!(
        "aera-view-click-expand-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("split.rs");
    let content = (1..=30)
        .map(|i| format!("row_{i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file, content).expect("write file");

    let mut mb = MultiBuffer::new();
    mb.base_directory = Some(dir.clone());
    let h1 = Arc::new(DiffHunk::new(
        15..16,
        15..16,
        vec![DiffLine {
            kind: DiffLineKind::Added,
            text: "row_15".to_string(),
            old_lineno: None,
            new_lineno: Some(15),
            word_diff_ranges: None,
        }],
    ));
    let mut buf = Buffer::new_lazy_diff("split.rs", 1, 1, 1, 0);
    buf.is_full_file = false;
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "split.rs",
        FileDiffStatus::Modified,
        0..1,
        Some(h1),
        true,
    ));

    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;

    // 1-line hunk at display row 2 (Header=0, TopGap=1, row_15=2, BottomGap=3).
    // Simulate mouse move + top-half gutter click -> expands UP by 5 lines (rows 10..=15).
    let click_top = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let y2 = view.read_with(cx, |v, _| {
            (v.display_map
                .y_for_line(2, v.theme.line_height, HEADER_HEIGHT)
                - v.current_scroll_y) as f32
        });
        gpui::point(gpui::px(12.0), gpui::px(y2 + 4.0))
    });
    cx.simulate_mouse_move(click_top, None, gpui::Modifiers::default());
    view.read_with(cx, |v, _| assert_eq!(v.hovered_expand_line, Some(2)));
    cx.simulate_mouse_down(
        click_top,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        click_top,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    view.read_with(cx, |v, _| {
        assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 9..15);
        assert_eq!(v.code_line_text(2), Some("row_10"));
        assert_eq!(v.code_line_text(7), Some("row_15"));
    });

    // Now bottom line (row 7, "row_15") has ExpandDirection::Down; Shift+Click expands full file!
    let shift_pt = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let y7 = view.read_with(cx, |v, _| {
            (v.display_map
                .y_for_line(7, v.theme.line_height, HEADER_HEIGHT)
                - v.current_scroll_y) as f32
        });
        gpui::point(gpui::px(12.0), gpui::px(y7 + 12.0))
    });
    let shift_mods = gpui::Modifiers {
        shift: true,
        ..Default::default()
    };
    cx.simulate_mouse_down(shift_pt, gpui::MouseButton::Left, shift_mods);
    cx.simulate_mouse_up(shift_pt, gpui::MouseButton::Left, shift_mods);
    view.read_with(cx, |v, _| {
        assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 0..30);
        assert!(!v.display_map.excerpt_locations[0].has_top_gap);
        assert!(!v.display_map.excerpt_locations[0].has_bottom_gap);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn test_update_display_map_preserves_scroll_anchor_delta_scroll_x_and_selection(
    cx: &mut gpui::TestAppContext,
) {
    use crate::multibuffer::{
        Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
    };

    cx.update(crate::init);

    let wide_suffix = "x".repeat(420);
    let make_b_hunk = || {
        let mut lines = vec![
            DiffLine {
                kind: DiffLineKind::Deleted,
                text: "let old_target = 1;".into(),
                old_lineno: Some(1),
                new_lineno: None,
                word_diff_ranges: None,
            },
            DiffLine {
                kind: DiffLineKind::Added,
                text: format!("let new_target = 2; // {wide_suffix}"),
                old_lineno: None,
                new_lineno: Some(1),
                word_diff_ranges: None,
            },
        ];
        for i in 2..=150 {
            lines.push(DiffLine {
                kind: DiffLineKind::Unchanged,
                text: format!("let b_line_{i} = {i}; // {wide_suffix}"),
                old_lineno: Some(i),
                new_lineno: Some(i),
                word_diff_ranges: None,
            });
        }
        Arc::new(DiffHunk::new(1..151, 1..151, lines))
    };

    let mut mb1 = MultiBuffer::new();
    let b1 = Buffer::new_lazy_diff("b.rs", 1, 151, 1, 1);
    let id_b1 = mb1.add_buffer(b1);
    mb1.add_excerpt(Excerpt::new(
        id_b1,
        "b.rs",
        FileDiffStatus::Modified,
        0..151,
        Some(make_b_hunk()),
        true,
    ));

    let dm1 = Arc::new(DisplayMap::new(mb1));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm1, theme, cx));
    let cx = &mut cx;

    // Draw once to populate last_viewport_height and max_code_width.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (old_scroll_y, old_b6_screen_y) = view.update(cx, |v, _| {
        assert!(v.max_code_width > 400.0);
        // Row 0 = header, Row 1 = old_target (Deleted), Row 2 = new_target (Added), ..., Row 6 = b_line_5
        let y_row4 = v
            .display_map
            .y_for_line(4, v.theme.line_height, HEADER_HEIGHT);
        v.current_scroll_y = y_row4 + 5.5;
        v.target_scroll_y = v.current_scroll_y + 24.0;
        v.current_scroll_x = 120.0;
        v.target_scroll_x = 140.0;
        v.selection = Some(Selection {
            anchor: DisplayPoint::new(1, 4),
            head: DisplayPoint::new(2, 8),
        });
        let b6_screen_y = v
            .display_map
            .y_for_line(6, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        (v.current_scroll_y, b6_screen_y)
    });

    // Build a completely fresh MultiBuffer (new BufferIds) with a new file "a.rs" prepended above "b.rs".
    let mut mb2 = MultiBuffer::new();
    let a2 = Buffer::new(
        "a.rs",
        (1..=20).map(|i| format!("let a_{i} = {i};")).collect(),
        1,
        0,
        0,
    );
    let id_a2 = mb2.add_buffer(a2);
    mb2.add_excerpt(Excerpt::new(
        id_a2,
        "a.rs",
        FileDiffStatus::Added,
        0..20,
        None,
        true,
    ));
    let b2 = Buffer::new_lazy_diff("b.rs", 1, 151, 1, 1);
    let id_b2 = mb2.add_buffer(b2);
    mb2.add_excerpt(Excerpt::new(
        id_b2,
        "b.rs",
        FileDiffStatus::Modified,
        0..151,
        Some(make_b_hunk()),
        true,
    ));
    let dm2 = Arc::new(DisplayMap::new(mb2));

    view.update(cx, |v, cx| {
        v.update_display_map_preserving_state(dm2, cx);
        assert!(v.current_scroll_y > old_scroll_y + 100.0);
        assert!(((v.target_scroll_y - v.current_scroll_y) - 24.0).abs() < 0.01);
        assert!((v.current_scroll_x - 120.0).abs() < 0.01);
        assert!((v.target_scroll_x - 140.0).abs() < 0.01);
        assert!(v.max_code_width > 400.0);

        let b5_row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("let b_line_5 = 5;"))
            })
            .expect("b_line_5 row");
        let new_b6_screen_y = v
            .display_map
            .y_for_line(b5_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((new_b6_screen_y - old_b6_screen_y).abs() < 0.01);

        let sel = v.selection.expect("selection preserved across BufferIds");
        assert_eq!(
            v.code_line_text(sel.anchor.row),
            Some("let old_target = 1;")
        );
        assert!(
            v.code_line_text(sel.head.row)
                .is_some_and(|t| t.starts_with("let new_target = 2;"))
        );
        assert_eq!(sel.anchor.col, 4);
        assert_eq!(sel.head.col, 8);
    });

    // Drawing a frame must not clamp preserved scroll_x back to 0.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.current_scroll_x > 100.0);
    });
}

#[gpui::test]
fn test_set_display_map_preserves_scroll_and_reset_clears_state(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let wide = "w".repeat(420);
    let make_dm = |extra_top: bool| {
        let mut mb = MultiBuffer::new();
        if extra_top {
            let a = Buffer::new(
                "top.rs",
                (1..=10).map(|i| format!("top_{i}")).collect(),
                1,
                0,
                0,
            );
            let id_a = mb.add_buffer(a);
            mb.add_excerpt(Excerpt::new(
                id_a,
                "top.rs",
                FileDiffStatus::Added,
                0..10,
                None,
                true,
            ));
        }
        let b = Buffer::new(
            "main.rs",
            (1..=150).map(|i| format!("main_{i} // {wide}")).collect(),
            1,
            0,
            0,
        );
        let id_b = mb.add_buffer(b);
        mb.add_excerpt(Excerpt::new(
            id_b,
            "main.rs",
            FileDiffStatus::Modified,
            0..150,
            None,
            true,
        ));
        Arc::new(DisplayMap::new(mb))
    };

    let dm1 = make_dm(false);
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm1, theme, cx));
    let cx = &mut cx;

    let removed_events = Rc::new(RefCell::new(Vec::<Vec<u64>>::new()));
    let removed_clone = Rc::clone(&removed_events);
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, evt, _| {
            if let MultiBufferEvent::InlineQuoteSlotsRemoved(ids) = evt {
                removed_clone.borrow_mut().push(ids.clone());
            }
        })
        .detach();
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let old_main5_screen_y = view.update(cx, |v, cx| {
        v.insert_inline_quote_slot(
            InlineQuoteSlot {
                block: InlineQuoteBlock {
                    id: 55,
                    excerpt_index: 0,
                    after_code_offset: 1,
                    height_in_lines: 2,
                },
                highlight: QuoteHighlightRange {
                    block_id: 55,
                    start_excerpt_index: 0,
                    start_code_offset: 1,
                    start_col: 0,
                    end_excerpt_index: 0,
                    end_code_offset: 1,
                    end_col: 4,
                },
                render: Arc::new(|_, _| gpui::Empty.into_any_element()),
            },
            cx,
        );
        let main5_row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("main_5 "))
            })
            .expect("initial main_5 row");
        let y5 = v
            .display_map
            .y_for_line(main5_row, v.theme.line_height, HEADER_HEIGHT);
        v.current_scroll_y = y5 + 4.0;
        v.target_scroll_y = y5 + 4.0;
        v.current_scroll_x = 90.0;
        v.target_scroll_x = 90.0;
        v.selection = Some(Selection::caret(DisplayPoint::new(main5_row, 2)));
        v.display_map
            .y_for_line(main5_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y
    });

    // set_display_map preserves scroll anchor & scroll_x while clearing selection
    let dm2 = make_dm(true);
    view.update(cx, |v, cx| {
        v.set_display_map(dm2, cx);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        assert!(v.selection.is_none());
        assert!((v.current_scroll_x - 90.0).abs() < 0.01);
        let main5_row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("main_5 "))
            })
            .expect("main_5 row");
        let sy = v
            .display_map
            .y_for_line(main5_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - old_main5_screen_y).abs() < 0.01);
        assert_eq!(v.inline_quote_slots.len(), 1);
    });

    // reset_display_map clears everything (project switch / clear search)
    let dm3 = {
        let mut mb = MultiBuffer::new();
        let s = Buffer::new("short.rs", vec!["let x = 1;".into()], 1, 0, 0);
        let id = mb.add_buffer(s);
        mb.add_excerpt(Excerpt::new(
            id,
            "short.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));
        Arc::new(DisplayMap::new(mb))
    };
    view.update(cx, |v, cx| {
        v.reset_display_map(dm3, cx);
        assert_eq!(v.max_code_width, 0.0);
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.current_scroll_y, 0.0);
        assert_eq!(v.target_scroll_y, 0.0);
        assert_eq!(v.current_scroll_x, 0.0);
        assert_eq!(v.target_scroll_x, 0.0);
        assert!(v.max_code_width < 200.0);
        assert!(v.selection.is_none());
        assert!(v.inline_quote_slots.is_empty());
    });
    assert_eq!(removed_events.borrow().as_slice(), &[vec![55]]);
}

#[gpui::test]
fn test_collapse_and_inline_quote_removal_preserve_scroll_anchor(cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    cx.update(crate::init);

    let wide = "z".repeat(420);
    let mut mb = MultiBuffer::new();
    let a = Buffer::new(
        "a.rs",
        (1..=12).map(|i| format!("a_{i}")).collect(),
        1,
        0,
        0,
    );
    let id_a = mb.add_buffer(a);
    mb.add_excerpt(Excerpt::new(
        id_a,
        "a.rs",
        FileDiffStatus::Modified,
        0..12,
        None,
        true,
    ));
    let b = Buffer::new(
        "b.rs",
        (1..=150).map(|i| format!("b_{i} // {wide}")).collect(),
        1,
        0,
        0,
    );
    let id_b = mb.add_buffer(b);
    mb.add_excerpt(Excerpt::new(
        id_b,
        "b.rs",
        FileDiffStatus::Modified,
        0..150,
        None,
        true,
    ));
    let c = Buffer::new(
        "c.rs",
        (1..=100).map(|i| format!("c_{i}")).collect(),
        1,
        0,
        0,
    );
    let id_c = mb.add_buffer(c);
    mb.add_excerpt(Excerpt::new(
        id_c,
        "c.rs",
        FileDiffStatus::Modified,
        0..100,
        None,
        true,
    ));

    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Insert inline quote in a.rs above viewport, then scroll into b.rs line 4 with horizontal offset
    let b4_screen_y = view.update(cx, |v, cx| {
        v.insert_inline_quote_slot(
            InlineQuoteSlot {
                block: InlineQuoteBlock {
                    id: 11,
                    excerpt_index: 0,
                    after_code_offset: 2,
                    height_in_lines: 3,
                },
                highlight: QuoteHighlightRange {
                    block_id: 11,
                    start_excerpt_index: 0,
                    start_code_offset: 2,
                    start_col: 0,
                    end_excerpt_index: 0,
                    end_code_offset: 2,
                    end_col: 2,
                },
                render: Arc::new(|_, _| gpui::Empty.into_any_element()),
            },
            cx,
        );
        let b4_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_4 ")))
            .expect("b_4 row");
        let y_b4 = v
            .display_map
            .y_for_line(b4_row, v.theme.line_height, HEADER_HEIGHT);
        v.current_scroll_y = y_b4 + 3.5;
        v.target_scroll_y = y_b4 + 3.5;
        v.current_scroll_x = 75.0;
        v.target_scroll_x = 75.0;
        v.selection = Some(Selection::caret(DisplayPoint::new(b4_row, 2)));
        v.display_map
            .y_for_line(b4_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y
    });

    // Removing the inline quote in a.rs above viewport keeps b_4 pinned and scroll_x intact.
    view.update(cx, |v, cx| {
        v.remove_inline_quote_slot(11, cx);
    });
    view.read_with(cx, |v, _| {
        let b4_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_4 ")))
            .expect("b_4 row after quote removal");
        let sy = v
            .display_map
            .y_for_line(b4_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - b4_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 75.0).abs() < 0.01);
        let sel = v
            .selection
            .expect("selection preserved after quote removal");
        assert_eq!(sel.head.row, b4_row);
    });

    // Collapsing a.rs above viewport keeps b_4 pinned and preserves scroll_x + selection!
    view.update(cx, |v, cx| {
        v.toggle_collapse(0, cx);
    });
    view.read_with(cx, |v, _| {
        let b4_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_4 ")))
            .expect("b_4 row after collapsing a.rs");
        let sy = v
            .display_map
            .y_for_line(b4_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - b4_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 75.0).abs() < 0.01);
        let sel = v.selection.expect("selection preserved after collapse");
        assert_eq!(sel.head.row, b4_row);
    });

    // Collapsing b.rs while scrolled inside b.rs falls back cleanly to b.rs header.
    view.update(cx, |v, cx| {
        v.toggle_collapse(1, cx);
    });
    view.read_with(cx, |v, _| {
        let b_header_y = v
            .display_map
            .y_for_line(1, v.theme.line_height, HEADER_HEIGHT);
        assert!((v.current_scroll_y - b_header_y).abs() < 0.01);
    });
}

#[gpui::test]
fn test_multi_file_expand_from_gutter_and_collapse_preserve_anchor_scroll_x_and_selection(
    cx: &mut gpui::TestAppContext,
) {
    use crate::multibuffer::{
        Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
    };
    use std::cell::RefCell;

    cx.update(crate::init);

    let dir = std::env::temp_dir().join(format!(
        "aera-view-multi-expand-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let wide = "x".repeat(420);
    let write_file = |name: &str, prefix: &str, suffix: &str| {
        let content = (1..=140)
            .map(|i| format!("{prefix}_{i}{suffix}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(dir.join(name), content).expect("write test file");
    };
    write_file("a.rs", "a", "");
    write_file("b.rs", "b", &format!(" // {wide}"));
    write_file("c.rs", "c", "");

    let mut mb = MultiBuffer::new();
    mb.base_directory = Some(dir.clone());

    let add_two_hunks = |mb: &mut MultiBuffer, name: &str, prefix: &str, suffix: &str| {
        let h1 = Arc::new(DiffHunk::new(
            5..6,
            5..6,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: format!("{prefix}_5{suffix}"),
                old_lineno: None,
                new_lineno: Some(5),
                word_diff_ranges: None,
            }],
        ));
        let mut h2_lines = Vec::new();
        for i in 20..=120usize {
            h2_lines.push(DiffLine {
                kind: if i == 20 {
                    DiffLineKind::Added
                } else {
                    DiffLineKind::Unchanged
                },
                text: format!("{prefix}_{i}{suffix}"),
                old_lineno: (i != 20).then_some(i),
                new_lineno: Some(i),
                word_diff_ranges: None,
            });
        }
        let h2 = Arc::new(DiffHunk::new(20..121, 20..121, h2_lines));
        let mut buf = Buffer::new_lazy_diff(name, 2, 102, 2, 0);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            name,
            FileDiffStatus::Modified,
            0..1,
            Some(h1),
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            name,
            FileDiffStatus::Modified,
            1..102,
            Some(h2),
            false,
        ));
    };

    add_two_hunks(&mut mb, "a.rs", "a", "");
    add_two_hunks(&mut mb, "b.rs", "b", &format!(" // {wide}"));
    add_two_hunks(&mut mb, "c.rs", "c", "");

    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;

    let expanded_events: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
    let remapped_events: Rc<RefCell<Vec<RemappedInlineQuoteSlot>>> =
        Rc::new(RefCell::new(Vec::new()));
    let exp_counter = expanded_events.clone();
    let remap_log = remapped_events.clone();
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| match ev {
            MultiBufferEvent::ExcerptExpanded => *exp_counter.borrow_mut() += 1,
            MultiBufferEvent::InlineQuoteSlotsRemapped(items) => {
                remap_log.borrow_mut().extend(items.iter().cloned());
            }
            _ => {}
        })
        .detach();
        window.draw(cx).clear(cx);
    });

    // Attach an inline quote in c.rs (excerpt 5), then scroll into b.rs line 30 + 4.5px with scroll_x.
    let (b30_screen_y, b30_row_init) = view.update(cx, |v, cx| {
        v.insert_inline_quote_slot(
            InlineQuoteSlot {
                block: InlineQuoteBlock {
                    id: 303,
                    excerpt_index: 5,
                    after_code_offset: 1,
                    height_in_lines: 2,
                },
                highlight: QuoteHighlightRange {
                    block_id: 303,
                    start_excerpt_index: 5,
                    start_code_offset: 1,
                    start_col: 0,
                    end_excerpt_index: 5,
                    end_code_offset: 1,
                    end_col: 4,
                },
                render: Arc::new(|_, _| gpui::Empty.into_any_element()),
            },
            cx,
        );
        let b30_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_30 ")))
            .expect("b_30 row");
        let b31_row = b30_row + 1;
        let y_b30 = v
            .display_map
            .y_for_line(b30_row, v.theme.line_height, HEADER_HEIGHT);
        v.current_scroll_y = y_b30 + 4.5;
        v.target_scroll_y = y_b30 + 4.5;
        v.selection = Some(Selection {
            anchor: DisplayPoint::new(b30_row, 2),
            head: DisplayPoint::new(b31_row, 5),
        });
        (y_b30 - v.current_scroll_y, b30_row)
    });
    assert!(b30_row_init > 0);
    // Measure visible wide lines in b.rs, then scroll horizontally.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.update(cx, |v, _| {
        assert!(v.max_code_width > 400.0);
        v.current_scroll_x = 85.0;
        v.target_scroll_x = 85.0;
    });

    // 1) Expand full file on a.rs (merges excerpts 0 & 1 above viewport!)
    cx.update(|window, cx| {
        let (a_hunk1_row, a_info) = view.read_with(cx, |v, _| {
            let row = (0..v.display_map.total_display_lines())
                .find(|&r| v.code_line_text(r) == Some("a_5"))
                .expect("a_5 row");
            match v.display_map.resolve_display_line(row) {
                Some(ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => (row, info),
                other => panic!("expected expandable a_5 row, got {other:?}"),
            }
        });
        assert!(view.update(cx, |v, cx| {
            v.expand_from_gutter(a_hunk1_row, a_info, true, true, cx)
        }));
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        assert_eq!(*expanded_events.borrow(), 1);
        assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 0..140);
        // c.rs inline quote remapped from excerpt 5 -> excerpt 4 after a.rs merged
        assert_eq!(v.inline_quote_slots[0].block.excerpt_index, 4);
        assert!(!remapped_events.borrow().is_empty());

        let b30_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_30 ")))
            .expect("b_30 row after a.rs expand");
        let sy = v
            .display_map
            .y_for_line(b30_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - b30_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 85.0).abs() < 0.01);

        let sel = v.selection.expect("selection preserved after a.rs expand");
        assert!(
            v.code_line_text(sel.anchor.row)
                .is_some_and(|t| t.starts_with("b_30 "))
        );
        assert!(
            v.code_line_text(sel.head.row)
                .is_some_and(|t| t.starts_with("b_31 "))
        );
    });

    // 2) Expand UP inside b.rs (the file currently in viewport!)
    cx.update(|window, cx| {
        let (b20_row, b_info) = view.read_with(cx, |v, _| {
            let row = (0..v.display_map.total_display_lines())
                .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_20 ")))
                .expect("b_20 row");
            match v.display_map.resolve_display_line(row) {
                Some(ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => (row, info),
                other => panic!("expected expandable b_20 row, got {other:?}"),
            }
        });
        assert!(view.update(cx, |v, cx| {
            v.expand_from_gutter(b20_row, b_info, true, false, cx)
        }));
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        assert_eq!(*expanded_events.borrow(), 2);
        let b30_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_30 ")))
            .expect("b_30 row after b.rs expand");
        let sy = v
            .display_map
            .y_for_line(b30_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - b30_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 85.0).abs() < 0.01);
        assert!(
            v.code_line_text(v.selection.expect("sel").anchor.row)
                .is_some_and(|t| t.starts_with("b_30 "))
        );
    });

    // 3) Collapse a.rs, then expand a.rs back -> b_30 viewport anchor & scroll_x never move!
    view.update(cx, |v, cx| v.toggle_collapse(0, cx));
    view.update(cx, |v, cx| v.toggle_collapse(0, cx));
    view.read_with(cx, |v, _| {
        assert_eq!(*expanded_events.borrow(), 4);
        assert!(!v.display_map.multi_buffer.is_file_collapsed("a.rs"));
        let b30_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_30 ")))
            .expect("b_30 row after a.rs collapse round-trip");
        let sy = v
            .display_map
            .y_for_line(b30_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - b30_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 85.0).abs() < 0.01);
    });

    // 4) Collapsing b.rs while scrolled inside b.rs lands on b.rs header (c.rs keeps total height > viewport).
    view.update(cx, |v, cx| {
        let b_ex = v
            .display_map
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == "b.rs")
            .expect("b.rs excerpt");
        v.toggle_collapse(b_ex, cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.display_map.multi_buffer.is_file_collapsed("b.rs"));
        let b_header_row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                matches!(
                    v.display_map.resolve_display_line(r),
                    Some(ResolvedDisplayLine::Header {
                        file_path: "b.rs",
                        ..
                    })
                )
            })
            .expect("b.rs header row");
        let b_header_y = v
            .display_map
            .y_for_line(b_header_row, v.theme.line_height, HEADER_HEIGHT);
        assert!((v.current_scroll_y - b_header_y).abs() < 0.01);
    });

    // 5) toggle_collapse_all collapses remaining files (clamped cleanly to max_scroll) and restores all on second toggle.
    view.update(cx, MultiBufferView::toggle_collapse_all);
    view.read_with(cx, |v, _| {
        assert!(v.are_all_collapsed());
        assert_eq!(v.current_scroll_y, 0.0);
    });
    view.update(cx, MultiBufferView::toggle_collapse_all);
    view.read_with(cx, |v, _| {
        assert!(!v.are_all_collapsed());
        assert_eq!(*expanded_events.borrow(), 7);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn test_blink_task_runs_only_while_focused_with_caret_or_search(app_cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::Cell;
    use std::rc::Rc;

    app_cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/demo.rs",
        vec!["let x = 1;".into(), "let y = 2;".into()],
        1,
        0,
        0,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/demo.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (view, mut cx) = app_cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;
    cx.update(|window, _| window.activate_window());
    cx.executor().run_until_parked();

    // No focus and no selection -> zero background blink tasks.
    view.read_with(cx, |v, _| {
        assert!(v.blink_task.is_none());
        assert!(v.cursor_visible);
    });

    // Focus without selection or open search -> still zero blink tasks.
    let other_focus = cx.update(|_, cx| cx.focus_handle());
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.blink_task.is_none());
    });

    let notify_count = Rc::new(Cell::new(0usize));
    let notify_count_obs = notify_count.clone();
    let _sub = cx.update(|_, cx| {
        cx.observe(&view, move |_, _| {
            notify_count_obs.set(notify_count_obs.get() + 1);
        })
    });

    // Place a caret while focused -> blink task starts and toggles cursor visibility after 530ms.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            v.last_cursor_activity = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("1s ago");
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.blink_task.is_some());
        assert!(v.cursor_visible);
    });

    notify_count.set(0);
    cx.executor().advance_clock(Duration::from_millis(540));
    cx.executor().run_until_parked();
    assert_eq!(notify_count.get(), 1);
    view.read_with(cx, |v, _| {
        assert!(!v.cursor_visible);
        assert!(v.blink_task.is_some());
    });

    // Losing focus stops the blink task immediately and resets cursor visibility to visible.
    cx.update(|window, cx| {
        window.focus(&other_focus, cx);
    });
    cx.run_until_parked_with_frame();
    view.read_with(cx, |v, _| {
        assert!(v.blink_task.is_none());
        assert!(v.cursor_visible);
    });

    notify_count.set(0);
    cx.executor().advance_clock(Duration::from_millis(2000));
    cx.executor().run_until_parked();
    assert_eq!(notify_count.get(), 0);

    // Re-focus with caret -> blinks again; deactivating window stops blink immediately.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| assert!(v.blink_task.is_some()));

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
    cx.executor().run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.blink_task.is_none());
        assert!(v.cursor_visible);
    });
}

#[gpui::test]
fn test_offscreen_caret_stops_blink_timer_without_extra_renders(app_cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::cell::Cell;
    use std::rc::Rc;

    app_cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let lines: Vec<String> = (0..120).map(|i| format!("let line_{i} = {i};")).collect();
    let buf = Buffer::new("src/long.rs", lines, 1, 0, 0);
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/long.rs",
        FileDiffStatus::Modified,
        0..120,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (view, mut cx) = app_cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;
    cx.update(|window, _| window.activate_window());
    cx.executor().run_until_parked();

    // Start focused with caret at row 1 (visible) -> blink task runs.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            v.last_cursor_activity = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("1s ago");
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| assert!(v.blink_task.is_some()));

    let notify_count = Rc::new(Cell::new(0usize));
    let notify_obs = notify_count.clone();
    let _sub =
        cx.update(|_, cx| cx.observe(&view, move |_, _| notify_obs.set(notify_obs.get() + 1)));

    // Scroll down so row 1 is well above the viewport -> blink stops with 0 wakeups/renders.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.current_scroll_y = 1400.0;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.blink_task.is_none(),
            "offscreen caret must pause multibuffer blink task"
        );
        assert!(v.cursor_visible);
    });

    notify_count.set(0);
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.executor().run_until_parked();
    }
    assert_eq!(
        notify_count.get(),
        0,
        "offscreen multibuffer caret must fire zero notifications"
    );

    // Scroll back to top -> caret re-enters viewport and blinks again.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.current_scroll_y = 0.0;
            v.last_cursor_activity = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("1s ago");
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| assert!(v.blink_task.is_some()));
    notify_count.set(0);
    cx.executor().advance_clock(Duration::from_millis(540));
    cx.executor().run_until_parked();
    assert_eq!(notify_count.get(), 1);
}

#[gpui::test]
fn test_offscreen_redraws_do_not_thrash_blink_task(app_cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    app_cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let lines: Vec<String> = (0..120).map(|i| format!("let line_{i} = {i};")).collect();
    let buf = Buffer::new("src/long.rs", lines, 1, 0, 0);
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/long.rs",
        FileDiffStatus::Modified,
        0..120,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (view, mut cx) = app_cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;
    cx.update(|window, _| window.activate_window());
    cx.executor().run_until_parked();

    // Focus with visible caret -> blink task starts.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.has_blink_task());
        assert!(v.is_caret_painted_visible());
    });

    // Scroll caret offscreen -> paint pauses blink and clears caret_painted_visible.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.current_scroll_y = 1400.0;
            v.target_scroll_y = 1400.0;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(!v.has_blink_task());
        assert!(!v.is_caret_painted_visible());
    });

    // Repeated sync_blink_task + redraws while still offscreen must NOT spawn a blink task.
    for _ in 0..3 {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.sync_blink_task(window, cx);
                assert!(
                    !v.has_blink_task(),
                    "sync_blink_task must not spawn a blink task while caret is offscreen"
                );
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |v, _| {
            assert!(!v.has_blink_task());
            assert!(!v.is_caret_painted_visible());
        });
    }

    // Scrolling back into view without touching cursor activity resumes blink from paint.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.current_scroll_y = 0.0;
            v.target_scroll_y = 0.0;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.has_blink_task());
        assert!(v.is_caret_painted_visible());
    });

    // Empty multibuffer (total_lines == 0) with a stale selection must never spawn a blink task.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_display_map(Arc::new(DisplayMap::new_headless(MultiBuffer::new())), cx);
            v.selection = Some(Selection::caret(DisplayPoint::new(0, 0)));
            v.sync_blink_task(window, cx);
            assert!(!v.has_blink_task());
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| assert!(!v.has_blink_task()));
}

#[gpui::test]
fn test_search_bar_blink_lifecycle_and_clip_pause(app_cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    app_cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/search.rs",
        vec!["let alpha = 1;".into(), "let beta = 2;".into()],
        1,
        0,
        0,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/search.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new_headless(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (view, mut cx) = app_cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;
    cx.update(|window, _| window.activate_window());
    cx.executor().run_until_parked();

    // Opening search focuses search bar and starts blinking.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.find(&Find, window, cx);
            v.last_cursor_activity = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("1s ago");
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.has_blink_task());
        assert!(v.is_caret_painted_visible());
        assert!(v.cursor_visible);
    });

    cx.executor().advance_clock(Duration::from_millis(540));
    cx.executor().run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!v.cursor_visible);
        assert!(v.has_blink_task());
    });

    // Moving search caret past the 170px input box clips it -> pauses blink immediately without thrashing.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.search.query = "x".repeat(200);
            v.search.cursor = v.search.query.len();
            v.search.anchor = None;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(
            !v.has_blink_task(),
            "clipped search-bar caret must pause blink immediately"
        );
        assert!(v.cursor_visible);
        assert!(!v.is_caret_painted_visible());
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sync_blink_task(window, cx);
            assert!(
                !v.has_blink_task(),
                "redrawing while search caret is clipped must not respawn blink task"
            );
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| assert!(!v.has_blink_task()));

    // Returning search caret inside the input box resumes blink from paint.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.search.cursor = 0;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.has_blink_task());
        assert!(v.is_caret_painted_visible());
    });

    // Closing search with no editor selection stops blinking immediately.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.close_find(window, cx));
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(!v.has_blink_task());
        assert!(v.cursor_visible);
    });
}

#[gpui::test]
fn test_sticky_header_occlusion_pauses_caret_blink(app_cx: &mut gpui::TestAppContext) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    app_cx.update(crate::init);

    let mut mb = MultiBuffer::new();
    let lines: Vec<String> = (0..80).map(|i| format!("let row_{i} = {i};")).collect();
    let buf = Buffer::new("src/sticky.rs", lines, 1, 0, 0);
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/sticky.rs",
        FileDiffStatus::Modified,
        0..80,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (view, mut cx) = app_cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));
    let cx = &mut cx;
    cx.update(|window, _| window.activate_window());
    cx.executor().run_until_parked();

    // Row 0 is the file header (height = HEADER_HEIGHT), row 1 is the first code line.
    // At scroll 0, row 1 sits below the header with no sticky header active -> caret visible.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.has_blink_task());
        assert!(v.is_caret_painted_visible());
    });

    // Scroll by HEADER_HEIGHT so row 1 is at y = 0..line_h inside the viewport,
    // completely occluded behind the sticky file header (y = 0..HEADER_HEIGHT).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let scroll = f64::from(HEADER_HEIGHT);
            v.current_scroll_y = scroll;
            v.target_scroll_y = scroll;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(
            !v.has_blink_task(),
            "caret occluded behind sticky file header must pause blink"
        );
        assert!(!v.is_caret_painted_visible());
        assert!(v.cursor_visible);
    });

    // Unrelated redraw while still occluded behind sticky header must not thrash.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sync_blink_task(window, cx);
            assert!(!v.has_blink_task());
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| assert!(!v.has_blink_task()));

    // Scroll back to 0 so row 1 emerges below the header -> blink resumes from paint.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.current_scroll_y = 0.0;
            v.target_scroll_y = 0.0;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.has_blink_task());
        assert!(v.is_caret_painted_visible());
    });
}

#[gpui::test]
fn test_inline_quote_slot_does_not_overlap_previous_line_when_viewport_grows(
    app_cx: &mut gpui::TestAppContext,
) {
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

    struct SizedWrapper {
        view: gpui::Entity<MultiBufferView>,
        height: std::rc::Rc<std::cell::Cell<f32>>,
    }
    impl Render for SizedWrapper {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(500.0))
                .h(px(self.height.get()))
                .child(self.view.clone())
        }
    }

    app_cx.update(crate::init);

    let theme = Arc::new(MultiBufferTheme::default());
    let line_h = theme.line_height;
    let mut mb = MultiBuffer::new();
    let lines = vec!["line 1".to_string(), String::new(), "line 3".to_string()];
    let buf_id = mb.add_buffer(Buffer::new("thought.txt", lines, 1, 0, 0));
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "thought.txt",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let viewport_h = std::rc::Rc::new(std::cell::Cell::new(HEADER_HEIGHT + line_h * 3.0));
    let vp_for_root = std::rc::Rc::clone(&viewport_h);

    let (root, mut cx) = app_cx.add_window_view(|_, cx| {
        let view = cx.new(|cx| MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true));
        SizedWrapper {
            view,
            height: vp_for_root,
        }
    });
    let cx = &mut cx;
    let view = root.read_with(cx, |r, _| r.view.clone());

    // Frame 1: embedded multibuffer fits header + 3 lines.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.read_with(cx, |v, _| {
        assert!((v.last_viewport_height - f64::from(HEADER_HEIGHT + line_h * 3.0)).abs() < 0.5);
        assert!((v.current_scroll_y - 0.0).abs() < 0.01);
    });

    // Insert inline quote slot after line 3 (code offset 2). With stale last_viewport_height,
    // ensure_display_line_visible(4) scrolls current_scroll_y/target_scroll_y to 1 line_h.
    let render_fn: Arc<dyn Fn(&mut Window, &mut App) -> AnyElement + Send + Sync> =
        Arc::new(move |_, _| {
            div()
                .debug_selector(|| "mb-inline-quote-slot".to_string())
                .w_full()
                .h(px(line_h))
                .child("v")
                .into_any_element()
        });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.insert_inline_quote_slot(
                InlineQuoteSlot {
                    block: InlineQuoteBlock {
                        id: 99,
                        excerpt_index: 0,
                        after_code_offset: 2,
                        height_in_lines: 1,
                    },
                    highlight: QuoteHighlightRange {
                        block_id: 99,
                        start_excerpt_index: 0,
                        start_code_offset: 2,
                        start_col: 0,
                        end_excerpt_index: 0,
                        end_code_offset: 2,
                        end_col: 4,
                    },
                    render: render_fn,
                },
                cx,
            );
            assert!(
                v.current_scroll_y > f64::from(line_h) * 0.5,
                "precondition: stale viewport height scrolled down"
            );
        });
        // ChatView grows the embedded container to fit header + 4 lines on the very next frame.
        viewport_h.set(HEADER_HEIGHT + line_h * 4.0);
        root.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
    });

    let slot_bounds = cx
        .debug_bounds("mb-inline-quote-slot")
        .expect("inline quote slot painted on first frame after insert");
    let expected_y = HEADER_HEIGHT + line_h * 3.0;
    let (scroll_after, last_vp, total_h, slot_range) = view.read_with(cx, |v, _| {
        (
            v.current_scroll_y,
            v.last_viewport_height,
            v.display_map.total_height(line_h, HEADER_HEIGHT),
            v.display_map.inline_block_display_range(99),
        )
    });
    assert!(
        (f32::from(slot_bounds.origin.y) - expected_y).abs() < 0.5,
        "slot must sit on row 4 (y={expected_y}), not overlap row 3! got {slot_bounds:?} \
         (scroll={scroll_after}, last_vp={last_vp}, total_h={total_h}, range={slot_range:?}, \
          HEADER_HEIGHT={HEADER_HEIGHT}, line_h={line_h})"
    );
    view.read_with(cx, |v, _| {
        assert!((v.current_scroll_y - 0.0).abs() < 0.01);
    });
}

#[gpui::test]
fn inline_quote_works_with_external_search_results_and_remaps_match_rows(
    cx: &mut gpui::TestAppContext,
) {
    use crate::{Buffer, Excerpt, FileDiffStatus};

    let mut mb = MultiBuffer::new();
    let b = mb.add_buffer(Buffer::new(
        "src/search.rs",
        vec![
            "fn first_hit() {}".into(),
            "let middle = 1;".into(),
            "fn second_hit() {}".into(),
        ],
        1,
        0,
        0,
    ));
    mb.add_excerpt(Excerpt::new(
        b,
        "src/search.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx = &mut cx;

    let requested = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let req_sub = Arc::clone(&requested);
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
            if let MultiBufferEvent::InlineQuoteRequested {
                selected_text,
                initial_char,
                ..
            } = ev
            {
                req_sub
                    .lock()
                    .expect("lock")
                    .push(format!("{selected_text}:{initial_char}"));
            }
        })
    });

    let row0 = view
        .read_with(cx, |v, _| v.display_map.display_line_for_code_anchor(0, 0))
        .expect("row 0");
    let row2 = view
        .read_with(cx, |v, _| v.display_map.display_line_for_code_anchor(0, 2))
        .expect("row 2");

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_external_search_results(
                vec![
                    SearchMatch {
                        row: row0,
                        start_col: 3,
                        end_col: 12,
                    },
                    SearchMatch {
                        row: row2,
                        start_col: 3,
                        end_col: 13,
                    },
                ],
                false,
                cx,
            );
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(row0, 3),
                head: DisplayPoint::new(row0, 12),
            });
            cx.notify();
        });
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("q");
    cx.run_until_parked();
    assert_eq!(
        *requested.lock().expect("lock"),
        vec!["first_hit:q".to_string()]
    );

    let line_h = view.read_with(cx, |v, _| v.theme.line_height);
    // Inserting a 2-line inline quote after code_offset 0 shifts row2 down by 2 lines.
    view.update(cx, |v, cx| {
        v.insert_inline_quote_slot(
            InlineQuoteSlot {
                block: InlineQuoteBlock {
                    id: 7,
                    excerpt_index: 0,
                    after_code_offset: 0,
                    height_in_lines: 2,
                },
                highlight: QuoteHighlightRange {
                    block_id: 7,
                    start_excerpt_index: 0,
                    start_code_offset: 0,
                    start_col: 3,
                    end_excerpt_index: 0,
                    end_code_offset: 0,
                    end_col: 12,
                },
                render: Arc::new(move |_, _| div().h(px(line_h * 2.0)).into_any_element()),
            },
            cx,
        );
    });

    let rows_after_insert: Vec<usize> = view.read_with(cx, |v, _| {
        v.search
            .results
            .as_ref()
            .expect("search results")
            .matches
            .iter()
            .map(|m| m.row)
            .collect()
    });
    assert_eq!(rows_after_insert, vec![row0, row2 + 2]);

    // Removing the inline quote restores original external search match rows.
    view.update(cx, |v, cx| v.remove_inline_quote_slot(7, cx));
    let rows_after_remove: Vec<usize> = view.read_with(cx, |v, _| {
        v.search
            .results
            .as_ref()
            .expect("search results")
            .matches
            .iter()
            .map(|m| m.row)
            .collect()
    });
    assert_eq!(rows_after_remove, vec![row0, row2]);
}
