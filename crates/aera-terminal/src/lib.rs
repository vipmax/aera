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
pub use panel::{TerminalDisplayMode, TerminalPanel, TerminalPanelEvent};
