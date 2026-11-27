//! Integrated terminal component for Aera: MultiBuffer block mode and Interactive PTY mode.

pub mod ansi;
pub mod block_element;
pub mod block_session;
pub mod block_view;
pub mod color;
pub mod completion;
pub mod interactive_view;
pub mod panel;
pub mod pty;
pub mod screen;

pub use block_element::{
    LINE_HEIGHT, RenderTerminalInlineQuoteFn, TerminalInlineQuoteBlock, TerminalInlineQuoteSlot,
    TerminalQuoteHighlightRange, TerminalQuoteSelection,
};
pub use color::TerminalTheme;
pub use panel::{TerminalDisplayMode, TerminalOptions, TerminalPanel, TerminalPanelEvent};

pub(crate) fn clamp_finite_f64(value: f64, min: f64, max: f64) -> f64 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    }
}

pub(crate) fn clamp_finite_f32(value: f32, min: f32, max: f32) -> f32 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    }
}

#[cfg(test)]
mod scroll_clamp_tests {
    use super::{clamp_finite_f32, clamp_finite_f64};

    #[test]
    fn clamp_handles_nan_and_inverted_bounds() {
        assert_eq!(clamp_finite_f64(f64::NAN, 0.0, 100.0), 0.0);
        assert_eq!(clamp_finite_f64(50.0, 0.0, f64::NAN), 0.0);
        assert_eq!(clamp_finite_f64(50.0, f64::NAN, 10.0), 10.0);
        assert_eq!(clamp_finite_f64(50.0, 0.0, -2.0), 0.0);
        assert_eq!(clamp_finite_f32(f32::NAN, 0.0, 1.0), 0.0);
        assert_eq!(clamp_finite_f32(0.5, 2.0, 1.0), 2.0);
    }
}
