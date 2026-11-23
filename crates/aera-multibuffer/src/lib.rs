//! Reusable GPUI multi-buffer component for viewing multiple file excerpts
//! and diffs in a single virtualized canvas.
//!
//! Call [`init`] once during application startup, then construct a
//! [`MultiBuffer`], wrap it in a [`DisplayMap`], and render it with
//! [`MultiBufferView`].

pub mod display;
pub mod element;
pub mod multibuffer;
pub mod syntax;
pub mod theme;
pub mod view;

use gpui::App;

pub use display::{
    CodeLineInfo, DisplayLine, DisplayLineItem, DisplayMap, ExcerptHeaderInfo,
    ExcerptSliceRange, FoldGapInfo, ResolvedDisplayLine,
};
pub use multibuffer::{
    Buffer, BufferId, BufferPoint, BufferStorage, DiffHunk, DiffLine, DiffLineKind, Excerpt,
    ExcerptId, ExcerptLocation, FileDiffStatus, MultiBuffer, MultiBufferPoint, MultiBufferRow,
};
pub use syntax::{HighlightSpan, SyntaxHighlighter, TokenType};
pub use theme::MultiBufferTheme;
pub use view::{DisplayPoint, MultiBufferEvent, MultiBufferView, Selection};

/// Registers key bindings and global resources required by [`MultiBufferView`].
pub fn init(cx: &mut App) {
    view::bind_keys(cx);
}
