use super::{MAX_UNDO_HISTORY, TextEditCore};

#[test]
fn apply_replace_and_select_all_track_utf8_boundaries() {
    let mut core = TextEditCore::<()>::new("Search…");
    core.apply_replace(0..0, "héllo 😀");
    assert_eq!(core.content.as_ref(), "héllo 😀");
    assert_eq!(core.cursor_offset(), core.content.len());

    let prev = core.prev_boundary(core.cursor_offset());
    assert_eq!(prev, "héllo ".len());
    core.move_to(prev);
    assert_eq!(core.cursor_offset(), "héllo ".len());
    assert_eq!(core.next_boundary(prev), core.content.len());

    core.select_all();
    assert_eq!(core.selected_range, 0..core.content.len());
    assert!(!core.selection_reversed);
}

#[test]
fn select_to_reverses_and_restores_selection_direction() {
    let mut core = TextEditCore::<()>::new("");
    core.reset_value("abcdef");
    core.move_to(3);
    core.select_to(1);
    assert_eq!(core.selected_range, 1..3);
    assert!(core.selection_reversed);
    assert_eq!(core.cursor_offset(), 1);

    core.select_to(5);
    assert_eq!(core.selected_range, 3..5);
    assert!(!core.selection_reversed);
    assert_eq!(core.cursor_offset(), 5);
}

#[test]
fn utf16_conversions_handle_multibyte_and_surrogate_pairs() {
    let mut core = TextEditCore::<()>::new("");
    core.reset_value("a😀b");
    assert_eq!(core.offset_to_utf16(0), 0);
    assert_eq!(core.offset_to_utf16(1), 1);
    assert_eq!(core.offset_to_utf16(5), 3);
    assert_eq!(core.offset_to_utf16(6), 4);

    assert_eq!(core.offset_from_utf16(3), 5);
    assert_eq!(core.range_from_utf16(&(1..3)), 1..5);
    assert_eq!(core.range_to_utf16(&(1..5)), 1..3);
}

#[test]
fn word_boundaries_skip_whitespace_and_respect_stop_char() {
    let mut core = TextEditCore::<()>::new("");
    let marker = '\u{FFFC}';
    core.reset_value(format!("foo_bar {marker}baz::qux"));

    assert_eq!(
        core.prev_word_boundary(core.content.len(), Some(marker)),
        "foo_bar \u{FFFC}baz::".len()
    );
    let marker_end = "foo_bar \u{FFFC}".len();
    assert_eq!(
        core.prev_word_boundary(marker_end, Some(marker)),
        "foo_bar ".len()
    );
    assert_eq!(core.next_word_boundary(0, Some(marker)), "foo_bar".len());
    assert_eq!(
        core.next_word_boundary("foo_bar".len(), Some(marker)),
        marker_end
    );
}

#[test]
fn undo_redo_coalesces_typing_bursts_and_caps_history() {
    let mut core = TextEditCore::<usize>::new("");
    for i in 0..(MAX_UNDO_HISTORY + 25) {
        core.push_undo(false, i);
        let end = core.content.len();
        core.apply_replace(end..end, " ");
    }
    assert_eq!(core.undo_stack.len(), MAX_UNDO_HISTORY);

    let extra = core.undo(999).expect("undo should succeed");
    assert_eq!(extra, MAX_UNDO_HISTORY + 24);
    let redone = core.redo(extra).expect("redo should succeed");
    assert_eq!(redone, 999);

    core.clear_history();
    core.reset_value("");
    core.push_undo(true, 1);
    core.apply_replace(0..0, "a");
    core.push_undo(true, 2);
    core.apply_replace(1..1, "b");
    assert_eq!(core.undo_stack.len(), 1);
}

#[test]
fn mouse_double_and_triple_click_select_words_and_lines_with_drag() {
    let mut core = TextEditCore::<()>::new("");
    core.reset_value("привет мир test_word\nвторая строка тут");

    // Double-click inside "мир".
    let mir_offset = "привет м".len();
    core.begin_mouse_selection(mir_offset, 2, false);
    assert_eq!(&core.content[core.selected_range.clone()], "мир");

    // Drag right onto "test_word" extends by whole words.
    core.drag_mouse_selection("привет мир test".len());
    assert_eq!(&core.content[core.selected_range.clone()], "мир test_word");
    assert!(!core.selection_reversed);

    // Drag left onto "привет" reverses and extends by whole words.
    core.drag_mouse_selection("при".len());
    assert_eq!(&core.content[core.selected_range.clone()], "привет мир");
    assert!(core.selection_reversed);
    core.end_mouse_selection();

    // Double-click at the end of line 1 (right before '\n') selects "test_word".
    let line1_end = "привет мир test_word".len();
    core.begin_mouse_selection(line1_end, 2, false);
    assert_eq!(&core.content[core.selected_range.clone()], "test_word");
    core.end_mouse_selection();

    // Triple-click on line 1 selects the entire first paragraph/line.
    core.begin_mouse_selection("при".len(), 3, false);
    assert_eq!(
        &core.content[core.selected_range.clone()],
        "привет мир test_word"
    );

    // Dragging down onto line 2 extends selection across the full second paragraph/line.
    core.drag_mouse_selection("привет мир test_word\nвто".len());
    assert_eq!(
        &core.content[core.selected_range.clone()],
        "привет мир test_word\nвторая строка тут"
    );
    core.end_mouse_selection();
}

#[test]
fn push_undo_with_skips_extra_builder_during_typing_burst() {
    let mut core = TextEditCore::<usize>::new("");
    let mut calls = 0usize;

    for ch in ["h", "e", "l", "l", "o"] {
        let range = core.selected_range.clone();
        let burst = TextEditCore::<usize>::is_typing_burst(&range, ch);
        assert!(burst);
        core.push_undo_with(burst, || {
            calls += 1;
            calls
        });
        core.apply_replace(range, ch);
    }
    assert_eq!(
        calls, 1,
        "coalesced typing burst must not invoke make_extra again"
    );
    assert_eq!(core.undo_stack.len(), 1);

    // Whitespace breaks the typing burst and triggers a fresh snapshot.
    let range = core.selected_range.clone();
    let burst = TextEditCore::<usize>::is_typing_burst(&range, " ");
    assert!(!burst);
    core.push_undo_with(burst, || {
        calls += 1;
        calls
    });
    core.apply_replace(range, " ");
    assert_eq!(calls, 2);
    assert_eq!(core.undo_stack.len(), 2);
}

#[test]
fn content_revision_advances_only_on_content_mutations() {
    let mut core = TextEditCore::<()>::new("Placeholder");
    let r0 = core.content_revision();

    core.move_to(0);
    core.select_all();
    core.reset_cursor_blink();
    core.cursor_visible = !core.cursor_visible;
    assert_eq!(core.content_revision(), r0);

    core.push_undo(false, ());
    core.apply_replace(0..0, "abc");
    let r1 = core.content_revision();
    assert!(r1 > r0);

    core.move_to(1);
    core.select_to(3);
    assert_eq!(core.content_revision(), r1);

    core.apply_replace_and_mark(1..3, "xy", None);
    let r2 = core.content_revision();
    assert!(r2 > r1);

    assert!(core.undo(()).is_some());
    let r3 = core.content_revision();
    assert!(r3 > r2);

    assert!(core.redo(()).is_some());
    let r4 = core.content_revision();
    assert!(r4 > r3);

    core.reset_value("done");
    assert!(core.content_revision() > r4);
}
