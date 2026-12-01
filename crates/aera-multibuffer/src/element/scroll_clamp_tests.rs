use super::{
    CachedCode, CachedLine, FileDiffStatus, HeaderAction, ShapeCache, can_preview_excerpt,
    clamp_finite_f32, clamp_finite_f64, header_button_reserved,
    helpers::initial_lexer_state_for_row, hit_test_header_action_x,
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

    assert_eq!(header_button_reserved(true, true), 56.0);
    assert_eq!(header_button_reserved(true, false), 30.0);
    assert_eq!(header_button_reserved(false, true), 30.0);
    assert_eq!(header_button_reserved(false, false), 0.0);

    // Unmodified markdown has Close on right [8..30], Preview to its left [33..55]
    assert_eq!(
        hit_test_header_action_x(18.0, true, true),
        Some(HeaderAction::Close)
    );
    assert_eq!(
        hit_test_header_action_x(44.0, true, true),
        Some(HeaderAction::Preview)
    );
    assert_eq!(hit_test_header_action_x(64.0, true, true), None);

    // Modified markdown (no Close button) places Preview at right [8..30]
    assert_eq!(
        hit_test_header_action_x(18.0, false, true),
        Some(HeaderAction::Preview)
    );
    assert_eq!(hit_test_header_action_x(44.0, false, true), None);

    // Non-markdown file only exposes Close if unmodified
    assert_eq!(hit_test_header_action_x(44.0, true, false), None);
    assert_eq!(
        hit_test_header_action_x(18.0, true, false),
        Some(HeaderAction::Close)
    );
}
