use super::{
    FileDiffStatus, HeaderAction, can_preview_excerpt, clamp_finite_f32, clamp_finite_f64,
    header_button_reserved, hit_test_header_action_x,
};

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
