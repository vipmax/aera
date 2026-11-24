use super::buffer::BufferId;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_EXCERPT_ID: AtomicU64 = AtomicU64::new(1);

/// Unique identifier for an excerpt in a [`super::MultiBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExcerptId(pub u64);

impl ExcerptId {
    pub fn new() -> Self {
        ExcerptId(NEXT_EXCERPT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for ExcerptId {
    fn default() -> Self {
        Self::new()
    }
}

/// Diff status of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileDiffStatus {
    #[default]
    Modified,
    Added,
    Deleted,
    Renamed,
    Unmodified,
}

/// Kind of line inside a diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffLineKind {
    #[default]
    Unchanged,
    Added,
    Deleted,
    Header,
}

/// A line within a diff hunk with line numbers and diff status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
    pub old_lineno: Option<usize>,
    pub new_lineno: Option<usize>,
    pub word_diff_ranges: Option<Arc<[Range<usize>]>>,
}

/// Diff hunk associated with an excerpt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_range: Range<usize>,
    pub new_range: Range<usize>,
    pub lines: Vec<DiffLine>,
}

/// A slice/window of a file [`super::Buffer`] displayed within a [`super::MultiBuffer`].
#[derive(Debug, Clone)]
pub struct Excerpt {
    pub id: ExcerptId,
    pub buffer_id: BufferId,
    pub file_path: String,
    pub file_status: FileDiffStatus,
    /// The zero-based row range in the underlying [`super::Buffer`] that this excerpt exposes.
    pub buffer_range: Range<usize>,
    /// Optional diff hunk associated with this excerpt.
    pub hunk: Option<DiffHunk>,
    /// Whether this excerpt is currently collapsed.
    pub is_collapsed: bool,
    /// Whether this excerpt starts a new file (so a file header should be shown).
    pub is_file_start: bool,
}

impl Excerpt {
    pub fn new(
        buffer_id: BufferId,
        file_path: impl Into<String>,
        file_status: FileDiffStatus,
        buffer_range: Range<usize>,
        hunk: Option<DiffHunk>,
        is_file_start: bool,
    ) -> Self {
        Self {
            id: ExcerptId::new(),
            buffer_id,
            file_path: file_path.into(),
            file_status,
            buffer_range,
            hunk,
            is_collapsed: false,
            is_file_start,
        }
    }

    pub fn line_count(&self) -> usize {
        if self.is_collapsed {
            0
        } else {
            self.buffer_range.len()
        }
    }

    /// Expands the excerpt upwards into the buffer.
    pub fn expand_up(&mut self, lines: usize, min_row: usize) -> usize {
        let old_start = self.buffer_range.start;
        let new_start = old_start.saturating_sub(lines).max(min_row);
        let added = old_start - new_start;
        self.buffer_range = new_start..self.buffer_range.end;
        added
    }

    /// Expands the excerpt downwards into the buffer.
    pub fn expand_down(&mut self, lines: usize, buffer_total_rows: usize) -> usize {
        let old_end = self.buffer_range.end;
        let new_end = (old_end + lines).min(buffer_total_rows);
        let added = new_end.saturating_sub(old_end);
        self.buffer_range = self.buffer_range.start..new_end;
        added
    }

    /// Fully expands excerpt to cover the entire buffer.
    pub fn expand_all(&mut self, buffer_total_rows: usize) {
        self.buffer_range = 0..buffer_total_rows;
    }
}
