use super::{MAX_UNDO_HISTORY, TextEditCore, normalize_line_endings, offset_from_utf16_str};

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
    assert_eq!(
        core.range_from_utf16(&std::ops::Range { start: 3, end: 1 }),
        1..5
    );
    assert_eq!(core.range_to_utf16(&(1..5)), 1..3);
    assert_eq!(offset_from_utf16_str("にほんご", 4), "にほんご".len());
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
fn word_boundaries_clamp_non_char_boundary_offsets_without_panicking() {
    let mut core = TextEditCore::<()>::new("");
    core.reset_value("привет 😀 мир");
    let mid_emoji = "привет ".len() + 2;
    let prev = core.prev_word_boundary(mid_emoji, None);
    assert!(core.content.is_char_boundary(prev));
    assert_eq!(prev, 0);

    let next = core.next_word_boundary(mid_emoji, None);
    assert!(core.content.is_char_boundary(next));
    assert_eq!(next, "привет 😀".len());
}

#[test]
fn apply_replace_and_mark_computes_selection_relative_to_new_text() {
    let mut core = TextEditCore::<()>::new("");

    // Empty buffer: IME passes marked UTF-16 selection (4..4) for 4-char CJK text.
    core.apply_replace_and_mark(0..0, "にほんご", Some(4..4));
    assert_eq!(core.content.as_ref(), "にほんご");
    assert_eq!(core.marked_range, Some(0.."にほんご".len()));
    assert_eq!(
        core.selected_range,
        "にほんご".len().."にほんご".len(),
        "cursor must land at end of marked CJK text, not clamped to old empty buffer"
    );

    // Replacing a longer non-empty selection with a shorter IME string must stay in bounds.
    core.reset_value("hello world_selection");
    let world_start = "hello ".len();
    let full_end = core.content.len();
    core.selected_range = world_start..full_end;
    core.selection_reversed = true;
    core.apply_replace_and_mark(world_start..full_end, "あ", Some(1..1));
    assert_eq!(core.content.as_ref(), "hello あ");
    assert_eq!(core.marked_range, Some(world_start.."hello あ".len()));
    assert_eq!(
        core.selected_range,
        "hello あ".len().."hello あ".len(),
        "IME selection must add range.start to both endpoints, never range.end"
    );
    assert!(!core.selection_reversed);

    // Canceling composition with empty string clears marked_range cleanly.
    core.apply_replace_and_mark(world_start.."hello あ".len(), "", None);
    assert_eq!(core.content.as_ref(), "hello ");
    assert_eq!(core.marked_range, None);

    // Replacing ASCII with 4-byte emoji (2 UTF-16 code units) must not split UTF-8 bytes.
    core.reset_value("ab");
    core.apply_replace_and_mark(0..0, "😀", Some(2..2));
    assert_eq!(core.content.as_ref(), "😀ab");
    assert_eq!(core.selected_range, "😀".len().."😀".len());
    assert!(core.content.is_char_boundary(core.selected_range.start));
}

#[test]
fn move_to_select_to_dblclick_and_select_all_clear_stale_marked_range() {
    let mut core = TextEditCore::<()>::new("");
    core.apply_replace_and_mark(0..0, "preedit", Some(7..7));
    assert!(core.marked_range.is_some());

    core.move_to(2);
    assert!(core.marked_range.is_none());

    core.apply_replace_and_mark(2..2, "x", Some(1..1));
    assert!(core.marked_range.is_some());
    core.select_to(0);
    assert!(core.marked_range.is_none());

    core.apply_replace_and_mark(0..0, "y", Some(1..1));
    core.begin_mouse_selection(2, 2, false);
    assert!(core.marked_range.is_none());

    core.apply_replace_and_mark(2..2, "z", Some(1..1));
    core.begin_mouse_selection(1, 3, false);
    assert!(core.marked_range.is_none());

    core.apply_replace_and_mark(2..2, "w", Some(1..1));
    assert!(core.marked_range.is_some());
    core.select_all();
    assert!(core.marked_range.is_none());
}

#[test]
fn normalize_line_endings_preserves_lf_without_alloc_and_normalizes_crlf() {
    let lf = normalize_line_endings("alpha\nbeta\ngamma");
    assert!(matches!(lf, std::borrow::Cow::Borrowed(_)));
    assert_eq!(lf.as_ref(), "alpha\nbeta\ngamma");

    let mixed = normalize_line_endings("alpha\r\nbeta\rgamma\r\n");
    assert_eq!(mixed.as_ref(), "alpha\nbeta\ngamma\n");
}

#[test]
fn undo_redo_coalesces_typing_bursts_and_caps_history() {
    let mut core = TextEditCore::<usize>::new("");
    assert!(core.undo(0).is_none());
    assert!(core.redo(0).is_none());

    for i in 0..(MAX_UNDO_HISTORY + 25) {
        core.push_undo(false, i);
        let end = core.content.len();
        core.apply_replace(end..end, " ");
    }
    assert_eq!(core.undo_len(), MAX_UNDO_HISTORY);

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
    assert_eq!(core.undo_len(), 1);

    // Reversed selection packed bit roundtrip across undo snapshot.
    core.move_to(2);
    core.select_to(0);
    assert!(core.selection_reversed);
    core.push_undo(false, 3);
    core.apply_replace(0..2, "Z");
    assert!(!core.selection_reversed);
    assert_eq!(core.undo(4), Some(3));
    assert_eq!(core.content.as_ref(), "ab");
    assert_eq!(core.selected_range, 0..2);
    assert!(core.selection_reversed);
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

    // Drag back inside the anchor word restores base word selection.
    core.drag_mouse_selection(mir_offset);
    assert_eq!(&core.content[core.selected_range.clone()], "мир");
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
    assert!(!core.selection_reversed);

    // Dragging back onto line 1 restores just line 1.
    core.drag_mouse_selection("привет".len());
    assert_eq!(
        &core.content[core.selected_range.clone()],
        "привет мир test_word"
    );
    core.end_mouse_selection();

    // Triple-click on line 2 and drag UP onto line 1 reverses across both lines.
    core.begin_mouse_selection("привет мир test_word\nвто".len(), 3, false);
    assert_eq!(
        &core.content[core.selected_range.clone()],
        "вторая строка тут"
    );
    core.drag_mouse_selection("мир".len());
    assert_eq!(
        &core.content[core.selected_range.clone()],
        "привет мир test_word\nвторая строка тут"
    );
    assert!(core.selection_reversed);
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
    assert_eq!(core.undo_len(), 1);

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
    assert_eq!(core.undo_len(), 2);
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

#[test]
fn word_boundary_and_layout_quad_primitives_handle_edges() {
    use super::element::{SelectionQuads, TextSegmentLayoutCache};
    use gpui::{Bounds, fill, px, rgb, size};

    let mut core = TextEditCore::<()>::new("");
    core.reset_value("   a ::: b   ");
    assert_eq!(core.prev_word_boundary(0, None), 0);
    assert_eq!(core.prev_word_boundary(2, None), 0);
    assert_eq!(
        core.prev_word_boundary("   a :::".len(), None),
        "   a ".len()
    );
    assert_eq!(
        core.next_word_boundary(core.content.len(), None),
        core.content.len()
    );
    assert_eq!(
        core.next_word_boundary("   a ::: b".len(), None),
        core.content.len()
    );
    assert_eq!(
        core.next_word_boundary("   a ".len(), None),
        "   a :::".len()
    );

    let mut quads = SelectionQuads::Empty;
    assert!(quads.is_empty());
    assert_eq!(quads.len(), 0);
    let q = fill(
        Bounds::new(gpui::point(px(0.), px(0.)), size(px(4.), px(4.))),
        rgb(0xffffff),
    );
    quads.push(q.clone());
    assert!(!quads.is_empty());
    assert_eq!(quads.len(), 1);
    quads.push(q.clone());
    assert_eq!(quads.len(), 2);
    quads.push(q);
    assert_eq!(quads.len(), 3);
    assert!(format!("{quads:?}").contains("SelectionQuads"));

    let cache = TextSegmentLayoutCache::default();
    assert!(format!("{cache:?}").contains("TextSegmentLayoutCache"));
}

#[test]
fn cache_line_struct_size_budgets_remain_compact() {
    use super::element::{TextSegmentLayout, TextShapeKey};
    use super::{TextEditCore, TextInputTheme, TextSelectionMode, TextUndoSnapshot};
    use std::mem::size_of;

    // Single cache line (64B) budgets:
    assert!(size_of::<TextInputTheme>() <= 64);
    assert!(size_of::<TextSelectionMode>() <= 12);
    assert!(size_of::<TextUndoSnapshot<()>>() <= 32);
    assert!(size_of::<TextSegmentLayout>() <= 64);
    assert!(size_of::<TextShapeKey>() <= 128);
    assert!(size_of::<TextEditCore<()>>() <= 128);
}

#[test]
fn utf16_and_typing_burst_ascii_fast_paths_and_empty_splice_noop() {
    let mut core = TextEditCore::<()>::new("Search");
    core.reset_value("hello world!");
    let rev0 = core.content_revision();
    core.apply_replace(5..5, "");
    assert_eq!(
        core.content_revision(),
        rev0,
        "empty splice must not bump revision"
    );

    assert_eq!(core.offset_to_utf16(5), 5);
    assert_eq!(core.offset_from_utf16(5), 5);
    assert_eq!(offset_from_utf16_str("abcdef", 99), 6);

    assert!(!TextEditCore::<()>::is_typing_burst(&(0..0), ""));
    assert!(TextEditCore::<()>::is_typing_burst(&(0..0), "x"));
    assert!(TextEditCore::<()>::is_typing_burst(&(0..0), "ф"));
    assert!(!TextEditCore::<()>::is_typing_burst(&(0..0), " "));
    assert!(!TextEditCore::<()>::is_typing_burst(&(0..0), "\n"));
    assert!(!TextEditCore::<()>::is_typing_burst(&(0..0), "xy"));
    assert!(!TextEditCore::<()>::is_typing_burst(&(0..1), "x"));

    let ph_rev0 = core.placeholder_revision();
    assert!(!core.set_placeholder("Search"));
    assert_eq!(core.placeholder_revision(), ph_rev0);
    assert!(core.set_placeholder("Filter"));
    assert!(core.placeholder_revision() > ph_rev0);

    // Selecting all and deleting clears via SharedString static empty.
    core.select_all();
    core.apply_replace(0..core.content.len(), "");
    assert_eq!(core.content.as_ref(), "");
}

#[test]
fn line_and_word_mouse_selection_respect_inline_stop_char() {
    let marker = '\u{FFFC}';
    let mut core = TextEditCore::<()>::new("");
    core.reset_value(format!("да так лучше{marker}после"));

    let before_end = "да так лучше".len();
    let after_start = before_end + marker.len_utf8();

    assert_eq!(
        core.line_bounds_at_with_stop("да ".len(), Some(marker)),
        0..before_end
    );
    assert_eq!(
        core.line_bounds_at_with_stop(before_end, Some(marker)),
        0..before_end
    );
    assert_eq!(
        core.line_bounds_at_with_stop(after_start, Some(marker)),
        after_start..core.content.len()
    );

    // Double-click at end of "лучше" (right before marker) selects "лучше", never the marker.
    core.begin_mouse_selection_with_stop(before_end, 2, false, Some(marker));
    assert_eq!(&core.content[core.selected_range.clone()], "лучше");
    assert_eq!(core.selection_anchor(), "да так ".len());
    core.end_mouse_selection();

    // Triple-click on text before marker selects only that text segment, never the marker.
    core.begin_mouse_selection_with_stop("да ".len(), 3, false, Some(marker));
    assert_eq!(&core.content[core.selected_range.clone()], "да так лучше");
    core.end_mouse_selection();

    // Triple-click on text after marker selects only "после", never the marker.
    core.begin_mouse_selection_with_stop(after_start + 2, 3, false, Some(marker));
    assert_eq!(&core.content[core.selected_range.clone()], "после");
    core.end_mouse_selection();
}
