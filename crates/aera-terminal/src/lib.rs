//! Integrated terminal component for Aera: `MultiBuffer` block mode and Interactive PTY mode.

mod ansi;
mod block_element;
mod block_session;
mod block_view;
mod color;
mod completion;
mod interactive_view;
mod panel;
mod pty;
mod screen;
mod shell;
#[cfg(test)]
mod tests;
mod vt_input;

pub use block_element::{
    LINE_HEIGHT, RenderTerminalInlineQuoteFn, TerminalInlineQuoteBlock, TerminalInlineQuoteSlot,
    TerminalQuoteHighlightRange, TerminalQuoteSelection,
};
pub use color::TerminalTheme;
pub use panel::{
    RemotePtyAdoptSpec, TerminalDisplayMode, TerminalOptions, TerminalPanel, TerminalPanelEvent,
};
pub use pty::{InteractivePtyBackend, PtyEvent, RemotePtyConnector, TerminalCommandSpec};

pub(crate) use aera_text::{clamp_finite_f32, clamp_finite_f64};

/// Registers key bindings required by `aera_terminal` components.
pub fn init(cx: &mut gpui::App) {
    aera_ui::init(cx);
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
