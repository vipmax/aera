use crate::multibuffer::{DiffLineKind, FileDiffStatus, MultiBufferRow};
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpandDirection {
    Up,
    Down,
    UpAndDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpandInfo {
    pub direction: ExpandDirection,
    pub excerpt_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineQuoteBlock {
    pub id: u64,
    pub excerpt_index: usize,
    /// 0-based code line index within `excerpt_index` after which the quote row(s) are inserted.
    pub after_code_offset: usize,
    /// Visual height of this inline quote block in `line_height` rows (at least 1).
    pub height_in_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineQuoteInfo {
    pub block_id: u64,
    pub excerpt_index: usize,
    pub line_in_block: usize,
    pub total_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcerptHeaderInfo {
    pub excerpt_index: usize,
    pub file_path: Arc<str>,
    pub file_status: FileDiffStatus,
    pub additions: usize,
    pub deletions: usize,
    pub is_collapsed: bool,
    pub is_dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldGapInfo {
    pub excerpt_index: usize,
    pub hidden_count: usize,
    pub is_count_known: bool,
    pub is_top: bool,
    pub is_bottom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeLineInfo {
    pub excerpt_index: usize,
    pub multi_buffer_row: MultiBufferRow,
    pub buffer_row: usize,
    pub display_line_index: usize,
    pub old_lineno: Option<usize>,
    pub new_lineno: Option<usize>,
    pub diff_kind: DiffLineKind,
    pub text: String,
    pub word_diff_ranges: Option<Arc<[Range<usize>]>>,
    pub language: &'static str,
    pub can_expand_up: bool,
    pub can_expand_down: bool,
    pub expand_info: Option<ExpandInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayLine {
    ExcerptHeader(ExcerptHeaderInfo),
    FoldGap(FoldGapInfo),
    Code(CodeLineInfo),
    InlineQuote(InlineQuoteInfo),
}

impl DisplayLine {
    pub fn is_code(&self) -> bool {
        matches!(self, DisplayLine::Code(_))
    }

    pub fn is_header(&self) -> bool {
        matches!(self, DisplayLine::ExcerptHeader(_))
    }

    pub fn is_inline_quote(&self) -> bool {
        matches!(self, DisplayLine::InlineQuote(_))
    }

    pub fn multi_buffer_row(&self) -> Option<MultiBufferRow> {
        match self {
            DisplayLine::Code(info) => Some(info.multi_buffer_row),
            _ => None,
        }
    }
}
