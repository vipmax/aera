//! Reusable GPUI multi-buffer component for viewing multiple file excerpts
//! and diffs in a single virtualized canvas.
//!
//! Call [`init`] once during application startup, then construct a
//! [`MultiBuffer`], wrap it in a [`DisplayMap`], and render it with
//! [`MultiBufferView`].

pub mod display;
pub mod element;
pub mod multibuffer;
pub mod project_search;
pub mod search;
pub mod syntax;
pub mod text_diff;
pub mod theme;
pub mod view;
pub mod word_diff;

use gpui::App;

pub use display::{
    BufferLocation, CodeLineAnchor, CodeLineInfo, DisplayLine, DisplayLineItem, DisplayMap,
    ExcerptHeaderInfo, ExcerptSliceRange, ExpandDirection, ExpandInfo, FoldGapInfo,
    InlineQuoteBlock, InlineQuoteInfo, ResolvedDisplayLine,
};
pub use multibuffer::{
    BaselineLines, Buffer, BufferId, BufferLineIter, BufferMap, BufferPoint, BufferStorage,
    ChunkedLineIter, ChunkedLines, DiffHunk, DiffHunkLines, DiffLine, DiffLineKind, DiffLineMeta,
    DiffLineView, EditTransaction, Excerpt, ExcerptId, ExcerptIter, ExcerptList, ExcerptLocation,
    FileDiffStatus, FileDiskState, FlatLineIter, FlatLines, LineChunk, MultiBuffer,
    MultiBufferPoint, MultiBufferRow, MultiBufferUndoManager, TextEdit,
    split_lines_preserving_trailing_newline,
};
pub use project_search::{
    ProjectSearchOutput, ProjectSearchQuery, search_project, update_project_search_files,
};
pub use syntax::{HighlightSpan, SyntaxHighlighter, TokenType};
pub use text_diff::{
    compute_diff_hunk, compute_hunk_from_line_iters, compute_hunk_lines_from_slices,
    diff_line_counts,
};
pub use theme::MultiBufferTheme;
pub use view::{
    DisplayPoint, InlineQuoteSlot, MultiBufferEvent, MultiBufferView, PaintFileIconFn,
    QuoteHighlightRange, RemappedInlineQuoteSlot, RenderInlineQuoteFn, Selection,
};
pub use word_diff::{diff_words, process_word_diffs, process_word_diffs_flat};

/// Registers key bindings and global resources required by [`MultiBufferView`].
pub fn init(cx: &mut App) {
    view::bind_keys(cx);
}
