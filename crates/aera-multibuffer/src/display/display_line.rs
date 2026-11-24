use crate::multibuffer::{DiffLineKind, FileDiffStatus, MultiBufferRow};
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcerptHeaderInfo {
    pub excerpt_index: usize,
    pub file_path: String,
    pub file_status: FileDiffStatus,
    pub additions: usize,
    pub deletions: usize,
    pub is_collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldGapInfo {
    pub excerpt_index: usize,
    pub hidden_count: usize,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayLine {
    ExcerptHeader(ExcerptHeaderInfo),
    FoldGap(FoldGapInfo),
    Code(CodeLineInfo),
}

impl DisplayLine {
    pub fn is_code(&self) -> bool {
        matches!(self, DisplayLine::Code(_))
    }

    pub fn is_header(&self) -> bool {
        matches!(self, DisplayLine::ExcerptHeader(_))
    }

    pub fn multi_buffer_row(&self) -> Option<MultiBufferRow> {
        match self {
            DisplayLine::Code(info) => Some(info.multi_buffer_row),
            _ => None,
        }
    }
}
