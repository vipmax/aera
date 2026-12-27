//! Reusable GPUI multi-buffer component for viewing multiple file excerpts
//! and diffs in a single virtualized canvas.
//!
//! Call [`init`] once during application startup, then construct a
//! [`MultiBuffer`], wrap it in a [`DisplayMap`], and render it with
//! [`MultiBufferView`].

mod display;
mod element;
mod multibuffer;
mod project_search;
mod search;
mod syntax;
mod text_diff;
mod theme;
mod view;
mod word_diff;

use gpui::App;

pub use display::{
    BufferLocation, CodeLineAnchor, CodeLineInfo, DisplayLine, DisplayLineItem, DisplayMap,
    ExcerptHeaderInfo, ExcerptSliceRange, ExpandDirection, ExpandInfo, FoldGapInfo,
    InlineQuoteBlock, InlineQuoteInfo, ResolvedDisplayLine, ScrollAnchor,
};
pub use multibuffer::{
    BaselineLines, Buffer, BufferId, BufferLineIter, BufferMap, BufferPoint, BufferStorage,
    ChunkedLineIter, ChunkedLines, DiffHunk, DiffHunkLines, DiffLine, DiffLineKind, DiffLineMeta,
    DiffLineView, EditTransaction, Excerpt, ExcerptId, ExcerptIter, ExcerptList, ExcerptLocation,
    FileDiffStatus, FileDiskState, FlatLineIter, FlatLines, LineChunk, MultiBuffer,
    MultiBufferPoint, MultiBufferRow, MultiBufferUndoManager, PreparedDirtySave, TextEdit,
    split_lines_preserving_trailing_newline,
};
pub use project_search::{
    ProjectSearchOutput, ProjectSearchQuery, StreamedSearchHit, append_streamed_search_batch,
    search_project, update_project_search_files, update_streamed_search_files,
};
pub use syntax::{HighlightSpan, LexerState, SyntaxHighlighter, TokenType};
pub use text_diff::{
    compute_diff_hunk, compute_diff_hunks, compute_diff_hunks_plain, compute_hunk_from_line_iters,
    compute_hunk_lines_from_slices, diff_line_counts,
};
pub use theme::MultiBufferTheme;
pub use view::{
    ClearSelection, DeferVerticalScrollFn, DisplayPoint, InlineQuoteSlot, MoveDown, MoveLeft,
    MoveRight, MoveToDocEnd, MoveUp, MultiBufferEvent, MultiBufferView, PaintFileIconFn,
    QuoteHighlightRange, RemappedInlineQuoteSlot, RenderInlineQuoteFn, Selection,
};
pub use word_diff::{diff_words, process_word_diffs, process_word_diffs_flat};

/// Registers key bindings and global resources required by [`MultiBufferView`].
pub fn init(cx: &mut App) {
    view::bind_keys(cx);
}
