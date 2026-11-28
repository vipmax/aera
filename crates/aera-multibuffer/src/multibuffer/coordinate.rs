use super::buffer::BufferId;
use std::sync::Arc;

/// Continuous logical row across all excerpts in a [`super::MultiBuffer`].
pub type MultiBufferRow = usize;

/// A 2D point in the unified coordinate space of a [`super::MultiBuffer`] (0-indexed row and column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MultiBufferPoint {
    pub row: MultiBufferRow,
    pub col: usize,
}

impl MultiBufferPoint {
    pub const ZERO: Self = MultiBufferPoint { row: 0, col: 0 };

    pub fn new(row: MultiBufferRow, col: usize) -> Self {
        Self { row, col }
    }
}

/// Resolved location of a coordinate inside an excerpt and underlying buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcerptLocation {
    pub excerpt_index: usize,
    pub buffer_id: BufferId,
    pub file_path: Arc<str>,
    /// 0-based row in the underlying buffer.
    pub buffer_row: usize,
    pub buffer_column: usize,
}

impl ExcerptLocation {
    pub fn new(
        excerpt_index: usize,
        buffer_id: BufferId,
        file_path: impl Into<Arc<str>>,
        buffer_row: usize,
        buffer_column: usize,
    ) -> Self {
        Self {
            excerpt_index,
            buffer_id,
            file_path: file_path.into(),
            buffer_row,
            buffer_column,
        }
    }

    /// 1-based line number in the file.
    pub fn file_line_number(&self) -> usize {
        self.buffer_row + 1
    }
}
