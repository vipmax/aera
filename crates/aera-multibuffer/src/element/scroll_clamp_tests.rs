use super::{
    CachedCode, CachedLine, FileDiffStatus, HEADER_HEIGHT, HeaderAction, ShapeCache,
    can_preview_excerpt, clamp_finite_f32, clamp_finite_f64, header_right_layout,
    helpers::{initial_lexer_state_for_row, sticky_header_state},
    hit_test_header_action_x,
};
use crate::display::{DisplayMap, InlineQuoteBlock};
use crate::multibuffer::{Buffer, Excerpt, MultiBuffer};
use aera_syntax::LexerState;
use std::sync::Arc;

fn dummy_cached_code(start: LexerState, end: LexerState) -> CachedLine {
    CachedLine::Code(Box::new(CachedCode {
        bg: None,
        word_diff_bg: None,
        word_diff_rects: None,
        indicator: None,
        gutter: None,
        text: gpui::ShapedLine::default(),
        expand_info: None,
        start_lex_state: start,
        end_lex_state: end,
    }))
}

#[test]
fn initial_lexer_state_reuses_shape_cache_and_handles_quotes() {
    let mut mb = MultiBuffer::new();
    let buf = Buffer::from_disk_lines(
        "comment.rs",
        vec![
            "/* block".to_string(),
            "still inside".to_string(),
            "still inside 2 */".to_string(),
            "fn after() {}".to_string(),
        ],
        true,
        None,
        None,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "comment.rs",
        FileDiffStatus::Modified,
        0..4,
        None,
        true,
    ));
    let dm = DisplayMap::from_shared_with_options(
        Arc::new(mb),
        vec![InlineQuoteBlock {
            id: 1,
            excerpt_index: 0,
            after_code_offset: 0,
            height_in_lines: 1,
        }],
        true,
    );
    // Display rows: 0 = Header, 1 = "/* block", 2 = InlineQuote, 3 = "still inside", 4 = "still inside 2 */", 5 = "fn after() {}"
    let version = 7;
    let mut cache = ShapeCache::new();

    // Without cache: scans backward across InlineQuote to row 1 and preserves BlockComment(1).
    assert_eq!(
        initial_lexer_state_for_row(&dm, &cache, version, 3),
        LexerState::BlockComment(1)
    );
    assert_eq!(
        initial_lexer_state_for_row(&dm, &cache, version, 5),
        LexerState::Normal
    );

    // Direct cache hit at first_row returns start_lex_state in O(1), even if display_map wasn't rescanned.
    cache.insert(
        4,
        version,
        dummy_cached_code(LexerState::BlockComment(2), LexerState::Normal),
    );
    assert_eq!(
        initial_lexer_state_for_row(&dm, &cache, version, 4),
        LexerState::BlockComment(2)
    );

    // Prev-row cache hit (scrolling down past cached row 1 across InlineQuote row 2) reuses end_lex_state.
    cache.insert(
        1,
        version,
        dummy_cached_code(LexerState::Normal, LexerState::BlockComment(3)),
    );
    cache.insert(2, version, CachedLine::InlineQuote { gutter_icon: None });
    assert_eq!(
        initial_lexer_state_for_row(&dm, &cache, version, 3),
        LexerState::BlockComment(3)
    );

    // Stale version in cache is ignored and falls back to DisplayMap scan.
    assert_eq!(
        initial_lexer_state_for_row(&dm, &cache, version + 1, 3),
        LexerState::BlockComment(1)
    );
}

#[test]
fn clamp_handles_nan_and_inverted_bounds() {
    assert_eq!(clamp_finite_f64(f64::NAN, 0.0, 100.0), 0.0);
    assert_eq!(clamp_finite_f64(f64::INFINITY, 0.0, 100.0), 0.0);
    assert_eq!(clamp_finite_f64(10.0, 0.0, f64::NAN), 0.0);
    assert_eq!(clamp_finite_f64(50.0, 0.0, -5.0), 0.0);
    assert_eq!(clamp_finite_f32(f32::NAN, 0.0, 1.0), 0.0);
    assert_eq!(clamp_finite_f32(0.5, 2.0, 1.0), 2.0);
}

#[test]
fn header_action_hit_testing_handles_markdown_and_regular_files() {
    assert!(can_preview_excerpt("README.md", FileDiffStatus::Unmodified));
    assert!(can_preview_excerpt(
        "docs/Guide.MDX",
        FileDiffStatus::Modified
    ));
    assert!(!can_preview_excerpt(
        "docs/Removed.md",
        FileDiffStatus::Deleted
    ));
    assert!(!can_preview_excerpt(
        "src/main.rs",
        FileDiffStatus::Unmodified
    ));

    assert_eq!(header_right_layout(true, true, 0.0).total_reserved, 66.0);
    assert_eq!(header_right_layout(true, false, 0.0).total_reserved, 40.0);
    assert_eq!(header_right_layout(false, true, 0.0).total_reserved, 40.0);
    assert_eq!(header_right_layout(false, false, 0.0).total_reserved, 10.0);

    // Unmodified markdown without stats has Close on right [8..30], Preview to its left [33..55]
    assert_eq!(
        hit_test_header_action_x(18.0, true, true, 0.0),
        Some(HeaderAction::Close)
    );
    assert_eq!(
        hit_test_header_action_x(44.0, true, true, 0.0),
        Some(HeaderAction::Preview)
    );
    assert_eq!(hit_test_header_action_x(64.0, true, true, 0.0), None);

    // Modified markdown without stats (no Close button) places Preview at right [8..30]
    assert_eq!(
        hit_test_header_action_x(18.0, false, true, 0.0),
        Some(HeaderAction::Preview)
    );
    assert_eq!(hit_test_header_action_x(44.0, false, true, 0.0), None);

    // Markdown with diff stats (e.g. "+253" width = 34px) places Preview to the LEFT of stats.
    // No Close button: stats occupy [12..46], Preview center at 62 [51..73].
    let stats_layout = header_right_layout(false, true, 34.0);
    assert_eq!(stats_layout.stats_right_offset, 12.0);
    assert_eq!(stats_layout.preview_center_right, Some(62.0));
    assert_eq!(stats_layout.total_reserved, 84.0);
    assert_eq!(hit_test_header_action_x(18.0, false, true, 34.0), None);
    assert_eq!(hit_test_header_action_x(46.0, false, true, 34.0), None);
    assert_eq!(
        hit_test_header_action_x(62.0, false, true, 34.0),
        Some(HeaderAction::Preview)
    );
    assert_eq!(hit_test_header_action_x(80.0, false, true, 34.0), None);

    // With Close button + stats (width = 34px): Close [8..30], stats [36..70], Preview center 86 [75..97].
    assert_eq!(
        hit_test_header_action_x(18.0, true, true, 34.0),
        Some(HeaderAction::Close)
    );
    assert_eq!(hit_test_header_action_x(44.0, true, true, 34.0), None);
    assert_eq!(
        hit_test_header_action_x(86.0, true, true, 34.0),
        Some(HeaderAction::Preview)
    );
    assert_eq!(hit_test_header_action_x(102.0, true, true, 34.0), None);

    // Non-markdown file only exposes Close if unmodified
    assert_eq!(hit_test_header_action_x(44.0, true, false, 0.0), None);
    assert_eq!(
        hit_test_header_action_x(18.0, true, false, 0.0),
        Some(HeaderAction::Close)
    );
}

#[test]
fn sticky_header_state_pushes_up_across_multi_hunk_file() {
    let mut mb = MultiBuffer::new();
    let buf_a = Buffer::from_disk_lines(
        "a.rs",
        (1..=10).map(|i| format!("a_{i}")).collect(),
        true,
        None,
        None,
    );
    let buf_b = Buffer::from_disk_lines(
        "b.rs",
        (1..=4).map(|i| format!("b_{i}")).collect(),
        true,
        None,
        None,
    );
    let id_a = mb.add_buffer(buf_a);
    let id_b = mb.add_buffer(buf_b);
    // File A has two hunks: excerpt 0 (has_header=true) and excerpt 1 (has_header=false)
    mb.add_excerpt(Excerpt::new(
        id_a,
        "a.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    mb.add_excerpt(Excerpt::new(
        id_a,
        "a.rs",
        FileDiffStatus::Modified,
        6..9,
        None,
        false,
    ));
    // File B starts at excerpt 2 (has_header=true)
    mb.add_excerpt(Excerpt::new(
        id_b,
        "b.rs",
        FileDiffStatus::Modified,
        0..4,
        None,
        true,
    ));

    let dm = DisplayMap::new(mb);
    assert!(dm.excerpt_locations[0].has_header);
    assert!(!dm.excerpt_locations[1].has_header);
    assert!(dm.excerpt_locations[2].has_header);

    let line_h = 22.0_f32;
    let file_b_header_y = dm.y_for_line(
        dm.excerpt_locations[2].display_range.start,
        line_h,
        HEADER_HEIGHT,
    );

    // Scrolled into the second hunk of a.rs well before b.rs header: sticky header stays at y=0
    let scroll_mid = file_b_header_y - f64::from(HEADER_HEIGHT) - 10.0;
    assert_eq!(
        sticky_header_state(&dm, scroll_mid, line_h, HEADER_HEIGHT),
        Some((0, 0.0))
    );

    // Scrolled close enough that b.rs header enters the sticky header zone: a.rs header pushes up
    let scroll_push = file_b_header_y - f64::from(HEADER_HEIGHT) + 12.0;
    let (excerpt_idx, offset_y) =
        sticky_header_state(&dm, scroll_push, line_h, HEADER_HEIGHT).expect("sticky header active");
    assert_eq!(excerpt_idx, 0);
    assert!((offset_y - (-12.0)).abs() < 0.01);
}
