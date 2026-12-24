use super::disk_state::FileDiskState;
use crate::syntax::SyntaxHighlighter;
use std::borrow::Cow;
use std::iter::FusedIterator;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_BUFFER_ID: AtomicU64 = AtomicU64::new(1);

const CHUNK_TARGET_LINES: usize = 128;
const CHUNK_SPLIT_LIMIT: usize = 256;

/// Unique identifier for a file buffer in [`super::MultiBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BufferId(pub u64);

impl BufferId {
    pub fn new() -> Self {
        BufferId(NEXT_BUFFER_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for BufferId {
    fn default() -> Self {
        Self::new()
    }
}

/// A 2D point coordinate in a file buffer (0-indexed row and UTF-8 byte column).\n
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BufferPoint {
    pub row: usize,
    pub col: usize,
}

impl BufferPoint {
    pub const ZERO: Self = BufferPoint { row: 0, col: 0 };

    pub const fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

/// Compact byte offset span within a shared `Arc<str>` buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineSpan {
    start: u32,
    end: u32,
}

impl LineSpan {
    #[inline]
    fn new(start: usize, end: usize) -> Self {
        Self {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        }
    }

    #[inline]
    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

fn compute_line_spans(text: &str) -> (Arc<[LineSpan]>, bool) {
    if text.is_empty() {
        return (Arc::from([]), false);
    }
    let has_trailing_newline = text.ends_with('\n');
    let bytes = text.as_bytes();
    let approx_lines = (bytes.len() / 40).max(8);
    let mut spans = Vec::with_capacity(approx_lines);
    let mut start = 0usize;
    for (nl_idx, _) in text.match_indices('\n') {
        let end = if nl_idx > start && bytes[nl_idx - 1] == b'\r' {
            nl_idx - 1
        } else {
            nl_idx
        };
        spans.push(LineSpan::new(start, end));
        start = nl_idx + 1;
    }
    if start < bytes.len() {
        spans.push(LineSpan::new(start, bytes.len()));
    }
    (Arc::from(spans), has_trailing_newline)
}

/// Immutable flat text storage backed by a single whole-file `Arc<str>` and compact line spans.
#[derive(Debug, Clone)]
pub struct FlatLines {
    text: Arc<str>,
    spans: Arc<[LineSpan]>,
}

impl FlatLines {
    pub fn from_text(text: &str) -> (Self, bool) {
        let arc_text: Arc<str> = Arc::from(text);
        let (spans, has_trailing_newline) = compute_line_spans(&arc_text);
        (
            Self {
                text: arc_text,
                spans,
            },
            has_trailing_newline,
        )
    }

    pub fn from_owned_string(text: String) -> (Self, bool) {
        let arc_text: Arc<str> = Arc::from(text);
        let (spans, has_trailing_newline) = compute_line_spans(&arc_text);
        (
            Self {
                text: arc_text,
                spans,
            },
            has_trailing_newline,
        )
    }

    /// Returns a shared 1-line empty [`FlatLines`] (`[""]`) with zero per-call heap allocations.
    pub fn single_empty_line() -> Self {
        static EMPTY: std::sync::LazyLock<FlatLines> = std::sync::LazyLock::new(|| FlatLines {
            text: Arc::from(""),
            spans: Arc::from([LineSpan::new(0, 0)]),
        });
        EMPTY.clone()
    }

    /// Ensures an empty full-file buffer still has one editable blank line (`line 1`).
    #[inline]
    pub fn ensure_non_empty(self) -> Self {
        if self.is_empty() {
            Self::single_empty_line()
        } else {
            self
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    #[inline]
    pub fn line(&self, row: usize) -> Option<&str> {
        let span = self.spans.get(row)?;
        self.text.get(span.range())
    }

    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn shares_text_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
    }

    #[inline]
    pub(crate) fn shares_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text) && Arc::ptr_eq(&self.spans, &other.spans)
    }

    #[allow(clippy::iter_without_into_iter)]
    pub fn iter(&self) -> FlatLineIter<'_> {
        FlatLineIter {
            text: &self.text,
            spans: &self.spans,
            pos: 0,
            end: self.spans.len(),
        }
    }
}

/// Borrowed iterator over lines inside [`FlatLines`].
#[derive(Debug, Clone)]
pub struct FlatLineIter<'a> {
    text: &'a str,
    spans: &'a [LineSpan],
    pos: usize,
    end: usize,
}

impl<'a> Iterator for FlatLineIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.end {
            return None;
        }
        let span = self.spans[self.pos];
        self.pos += 1;
        Some(self.text.get(span.range()).unwrap_or(""))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.end.saturating_sub(self.pos);
        (rem, Some(rem))
    }
}

impl ExactSizeIterator for FlatLineIter<'_> {}
impl FusedIterator for FlatLineIter<'_> {}

/// Copy-on-write 128-line chunk inside [`ChunkedLines`].
///
/// Unedited chunks stay [`LineChunk::Flat`] referencing the shared whole-file `Arc<str>`.
/// Only chunks touched by an edit materialize into [`LineChunk::Owned`].
#[derive(Debug, Clone)]
pub enum LineChunk {
    Flat {
        flat: FlatLines,
        line_range: Range<usize>,
    },
    Owned(Arc<Vec<String>>),
}

impl LineChunk {
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::Flat { line_range, .. } => line_range.len(),
            Self::Owned(lines) => lines.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn line(&self, offset: usize) -> Option<&str> {
        match self {
            Self::Flat { flat, line_range } => {
                (offset < line_range.len()).then(|| flat.line(line_range.start + offset))?
            }
            Self::Owned(lines) => lines.get(offset).map(String::as_str),
        }
    }

    fn make_mut_vec(&mut self) -> &mut Vec<String> {
        match self {
            Self::Flat { flat, line_range } => {
                let mut owned = Vec::with_capacity(line_range.len());
                for r in line_range.clone() {
                    owned.push(flat.line(r).unwrap_or("").to_string());
                }
                *self = Self::Owned(Arc::new(owned));
                match self {
                    Self::Owned(vec_arc) => Arc::make_mut(vec_arc),
                    Self::Flat { .. } => unreachable!(),
                }
            }
            Self::Owned(vec_arc) => Arc::make_mut(vec_arc),
        }
    }

    fn iter_range(&self, local_range: Range<usize>) -> LineChunkSliceIter<'_> {
        let clamped_start = local_range.start.min(self.len());
        let clamped_end = local_range.end.clamp(clamped_start, self.len());
        match self {
            Self::Flat { flat, line_range } => LineChunkSliceIter::Flat {
                text: flat.text(),
                spans: &flat.spans
                    [(line_range.start + clamped_start)..(line_range.start + clamped_end)],
                pos: 0,
            },
            Self::Owned(lines) => LineChunkSliceIter::Owned {
                slice: &lines[clamped_start..clamped_end],
                pos: 0,
            },
        }
    }
}

enum LineChunkSliceIter<'a> {
    Flat {
        text: &'a str,
        spans: &'a [LineSpan],
        pos: usize,
    },
    Owned {
        slice: &'a [String],
        pos: usize,
    },
}

impl<'a> Iterator for LineChunkSliceIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat { text, spans, pos } => {
                let span = spans.get(*pos)?;
                *pos += 1;
                Some(text.get(span.range()).unwrap_or(""))
            }
            Self::Owned { slice, pos } => {
                let s = slice.get(*pos)?;
                *pos += 1;
                Some(s.as_str())
            }
        }
    }
}

/// Chunked copy-on-write line storage with `O(log(N/128))` lookups and localized edits.
#[derive(Debug, Clone, Default)]
pub struct ChunkedLines {
    chunks: Vec<LineChunk>,
    chunk_ends: Vec<usize>,
    total_lines: usize,
}

#[inline]
pub(super) fn take_chunk<T>(it: &mut std::vec::IntoIter<T>, max: usize) -> Option<Vec<T>> {
    let count = it.len().min(max);
    if count == 0 {
        return None;
    }
    let mut chunk = Vec::with_capacity(count);
    chunk.extend(it.by_ref().take(count));
    Some(chunk)
}

impl ChunkedLines {
    #[allow(clippy::needless_pass_by_value)]
    pub fn from_flat(flat: FlatLines) -> Self {
        let total_lines = flat.len();
        if total_lines == 0 {
            return Self::default();
        }
        let chunk_count = total_lines.div_ceil(CHUNK_TARGET_LINES);
        let mut chunks = Vec::with_capacity(chunk_count);
        let mut chunk_ends = Vec::with_capacity(chunk_count);
        let mut start = 0usize;
        while start < total_lines {
            let end = (start + CHUNK_TARGET_LINES).min(total_lines);
            chunks.push(LineChunk::Flat {
                flat: flat.clone(),
                line_range: start..end,
            });
            chunk_ends.push(end);
            start = end;
        }
        Self {
            chunks,
            chunk_ends,
            total_lines,
        }
    }

    pub fn from_vec(mut lines: Vec<String>) -> Self {
        let total_lines = lines.len();
        if total_lines == 0 {
            return Self::default();
        }
        if total_lines <= CHUNK_TARGET_LINES {
            if lines.capacity() > CHUNK_TARGET_LINES * 2 {
                lines.shrink_to_fit();
            }
            return Self {
                chunks: vec![LineChunk::Owned(Arc::new(lines))],
                chunk_ends: vec![total_lines],
                total_lines,
            };
        }
        let chunk_count = total_lines.div_ceil(CHUNK_TARGET_LINES);
        let mut chunks = Vec::with_capacity(chunk_count);
        let mut chunk_ends = Vec::with_capacity(chunk_count);
        let mut running = 0usize;
        let mut it = lines.into_iter();
        while let Some(chunk) = take_chunk(&mut it, CHUNK_TARGET_LINES) {
            running += chunk.len();
            chunks.push(LineChunk::Owned(Arc::new(chunk)));
            chunk_ends.push(running);
        }
        Self {
            chunks,
            chunk_ends,
            total_lines,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.total_lines
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.total_lines == 0
    }

    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    #[inline]
    pub fn flat_chunk_count(&self) -> usize {
        self.chunks
            .iter()
            .filter(|c| matches!(c, LineChunk::Flat { .. }))
            .count()
    }

    #[inline]
    pub fn owned_chunk_count(&self) -> usize {
        self.chunks
            .iter()
            .filter(|c| matches!(c, LineChunk::Owned(_)))
            .count()
    }

    #[inline]
    fn locate(&self, row: usize) -> Option<(usize, usize)> {
        if row >= self.total_lines {
            return None;
        }
        let chunk_idx = self.chunk_ends.partition_point(|&end| end <= row);
        let chunk_start = if chunk_idx == 0 {
            0
        } else {
            self.chunk_ends[chunk_idx - 1]
        };
        Some((chunk_idx, row - chunk_start))
    }

    #[inline]
    pub fn line(&self, row: usize) -> Option<&str> {
        let (chunk_idx, local_row) = self.locate(row)?;
        self.chunks.get(chunk_idx)?.line(local_row)
    }

    #[allow(clippy::iter_without_into_iter)]
    pub fn iter(&self) -> ChunkedLineIter<'_> {
        self.iter_range(0..self.total_lines)
    }

    pub fn iter_range(&self, range: Range<usize>) -> ChunkedLineIter<'_> {
        let start = range.start.min(self.total_lines);
        let end = range.end.clamp(start, self.total_lines);
        if start >= end || self.chunks.is_empty() {
            return ChunkedLineIter {
                chunks: &[],
                cur_chunk: 0,
                cur_iter: None,
                end_chunk: 0,
                end_offset: 0,
                remaining: 0,
            };
        }
        let (start_ci, start_off) = self.locate(start).unwrap_or((0, 0));
        let (end_ci, end_last_off) = self.locate(end - 1).unwrap_or((self.chunks.len() - 1, 0));
        let end_off = end_last_off + 1;
        let first_end = if start_ci == end_ci {
            end_off
        } else {
            self.chunks[start_ci].len()
        };
        let first_iter = self.chunks[start_ci].iter_range(start_off..first_end);
        ChunkedLineIter {
            chunks: &self.chunks,
            cur_chunk: start_ci,
            cur_iter: Some(first_iter),
            end_chunk: end_ci,
            end_offset: end_off,
            remaining: end - start,
        }
    }

    pub fn append_joined(&self, out: &mut String) {
        for (idx, line) in self.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
    }

    pub fn text(&self) -> String {
        if self.total_lines == 0 {
            return String::new();
        }
        if self.chunks.len() == 1
            && let LineChunk::Flat { flat, line_range } = &self.chunks[0]
            && line_range.start == 0
            && line_range.end == flat.len()
        {
            return flat
                .text()
                .trim_end_matches('\n')
                .trim_end_matches('\r')
                .to_string();
        }
        let mut out = String::new();
        self.append_joined(&mut out);
        out
    }

    fn rebuild_chunk_ends(&mut self) {
        self.chunk_ends.clear();
        self.chunk_ends.reserve(self.chunks.len());
        let mut running = 0usize;
        for c in &self.chunks {
            running += c.len();
            self.chunk_ends.push(running);
        }
        self.total_lines = running;
    }

    fn split_chunk_if_oversized(&mut self, chunk_idx: usize) {
        if chunk_idx >= self.chunks.len() || self.chunks[chunk_idx].len() <= CHUNK_SPLIT_LIMIT {
            return;
        }
        let LineChunk::Owned(arc_vec) = &mut self.chunks[chunk_idx] else {
            return;
        };
        let remaining = std::mem::take(Arc::make_mut(arc_vec));
        let total = remaining.len();
        let mut it = remaining.into_iter();
        let first = take_chunk(&mut it, CHUNK_TARGET_LINES).unwrap_or_default();
        *Arc::make_mut(arc_vec) = first;

        let extra_count = total
            .saturating_sub(CHUNK_TARGET_LINES)
            .div_ceil(CHUNK_TARGET_LINES);
        let mut extra_chunks = Vec::with_capacity(extra_count);
        while let Some(chunk) = take_chunk(&mut it, CHUNK_TARGET_LINES) {
            extra_chunks.push(LineChunk::Owned(Arc::new(chunk)));
        }
        self.chunks
            .splice((chunk_idx + 1)..=chunk_idx, extra_chunks);
    }

    /// Replaces `range` (`start..end` row indices) with `replacement` rows, mutating only touched chunks.
    pub fn splice_line_range(&mut self, range: Range<usize>, replacement: Vec<String>) {
        let start = range.start.min(self.total_lines);
        let end = range.end.clamp(start, self.total_lines);

        if start == self.total_lines && end == self.total_lines {
            if !replacement.is_empty() {
                self.chunks
                    .reserve(replacement.len().div_ceil(CHUNK_TARGET_LINES));
                let mut it = replacement.into_iter();
                while let Some(chunk) = take_chunk(&mut it, CHUNK_TARGET_LINES) {
                    self.chunks.push(LineChunk::Owned(Arc::new(chunk)));
                }
                self.rebuild_chunk_ends();
            }
            return;
        }

        if start == end {
            let Some((ci, local)) = self.locate(start) else {
                return;
            };
            if replacement.is_empty() {
                return;
            }
            self.chunks[ci]
                .make_mut_vec()
                .splice(local..local, replacement);
            self.split_chunk_if_oversized(ci);
            self.rebuild_chunk_ends();
            return;
        }

        let Some((start_ci, local_s)) = self.locate(start) else {
            return;
        };
        let Some((end_ci, local_e)) = self.locate(end - 1) else {
            return;
        };

        if start_ci == end_ci {
            self.chunks[start_ci]
                .make_mut_vec()
                .splice(local_s..=local_e, replacement);
            if self.chunks[start_ci].is_empty() {
                self.chunks.remove(start_ci);
            } else {
                self.split_chunk_if_oversized(start_ci);
            }
        } else {
            if end_ci > start_ci + 1 {
                self.chunks.drain((start_ci + 1)..end_ci);
            }
            let next_ci = start_ci + 1;
            {
                let start_vec = self.chunks[start_ci].make_mut_vec();
                start_vec.truncate(local_s);
                start_vec.extend(replacement);
            }
            {
                let end_vec = self.chunks[next_ci].make_mut_vec();
                end_vec.drain(..=local_e);
            }
            if self.chunks[next_ci].is_empty() {
                self.chunks.remove(next_ci);
            }
            if self.chunks[start_ci].is_empty() {
                self.chunks.remove(start_ci);
            } else {
                self.split_chunk_if_oversized(start_ci);
            }
        }

        self.rebuild_chunk_ends();
    }

    fn replace_range(
        &mut self,
        s: BufferPoint,
        e: BufferPoint,
        normalized_rep: &str,
    ) -> Range<BufferPoint> {
        if self.is_empty() {
            let inserted: Vec<String> = normalized_rep.split('\n').map(str::to_string).collect();
            let end_row = inserted.len().saturating_sub(1);
            let end_col = inserted.last().map_or(0, String::len);
            *self = Self::from_vec(inserted);
            return BufferPoint::ZERO..BufferPoint::new(end_row, end_col);
        }

        if s.row == e.row && !normalized_rep.contains('\n') {
            if let Some((ci, local_row)) = self.locate(s.row) {
                self.chunks[ci].make_mut_vec()[local_row]
                    .replace_range(s.col..e.col, normalized_rep);
            }
            return s..BufferPoint::new(s.row, s.col + normalized_rep.len());
        }

        let prefix = self
            .line(s.row)
            .and_then(|l| l.get(..s.col))
            .unwrap_or("")
            .to_string();
        let suffix = self
            .line(e.row)
            .and_then(|l| l.get(e.col..))
            .unwrap_or("")
            .to_string();

        let rep_parts: Vec<&str> = normalized_rep.split('\n').collect();
        let (new_rows, end_point) = if rep_parts.len() <= 1 {
            let mid = rep_parts.first().copied().unwrap_or("");
            let combined = format!("{prefix}{mid}{suffix}");
            let end_pt = BufferPoint::new(s.row, prefix.len() + mid.len());
            (vec![combined], end_pt)
        } else {
            let mut rows = Vec::with_capacity(rep_parts.len());
            for (idx, part) in rep_parts.iter().enumerate() {
                if idx == 0 {
                    rows.push(format!("{prefix}{part}"));
                } else if idx + 1 == rep_parts.len() {
                    rows.push(format!("{part}{suffix}"));
                } else {
                    rows.push((*part).to_string());
                }
            }
            let end_row = s.row + rows.len() - 1;
            let end_col = rep_parts.last().map_or(0, |p| p.len());
            (rows, BufferPoint::new(end_row, end_col))
        };

        self.splice_line_range(s.row..(e.row + 1), new_rows);
        s..end_point
    }
}

/// Iterator over borrowed `&str` lines in a [`ChunkedLines`] range.
pub struct ChunkedLineIter<'a> {
    chunks: &'a [LineChunk],
    cur_chunk: usize,
    cur_iter: Option<LineChunkSliceIter<'a>>,
    end_chunk: usize,
    end_offset: usize,
    remaining: usize,
}

impl std::fmt::Debug for ChunkedLineIter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkedLineIter")
            .field("remaining", &self.remaining)
            .finish()
    }
}

impl<'a> Iterator for ChunkedLineIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(ref mut it) = self.cur_iter
                && let Some(line) = it.next()
            {
                self.remaining = self.remaining.saturating_sub(1);
                return Some(line);
            }
            if self.cur_chunk >= self.end_chunk {
                self.cur_iter = None;
                return None;
            }
            self.cur_chunk += 1;
            let end = if self.cur_chunk == self.end_chunk {
                self.end_offset
            } else {
                self.chunks[self.cur_chunk].len()
            };
            self.cur_iter = Some(self.chunks[self.cur_chunk].iter_range(0..end));
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for ChunkedLineIter<'_> {}
impl FusedIterator for ChunkedLineIter<'_> {}

/// Abstraction over how lines are stored in a [`Buffer`].
#[derive(Debug, Clone)]
pub enum BufferStorage {
    /// Unpromoted git diff buffer: holds 0 materialized line strings until promoted from disk.
    LazyDiff { line_count: usize },
    /// Chunked `CoW` line storage for full-file or in-memory buffers.
    Chunked(ChunkedLines),
}

impl BufferStorage {
    #[inline]
    pub fn line_count(&self) -> usize {
        match self {
            Self::LazyDiff { line_count } => *line_count,
            Self::Chunked(chunks) => chunks.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.line_count() == 0
    }

    #[inline]
    pub fn line(&self, row: usize) -> Option<&str> {
        match self {
            Self::LazyDiff { .. } => None,
            Self::Chunked(chunks) => chunks.line(row),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::LazyDiff { .. } => String::new(),
            Self::Chunked(chunks) => chunks.text(),
        }
    }

    #[allow(clippy::iter_without_into_iter)]
    pub fn iter(&self) -> BufferLineIter<'_> {
        match self {
            Self::LazyDiff { .. } => BufferLineIter::Empty,
            Self::Chunked(chunks) => BufferLineIter::Chunked(chunks.iter()),
        }
    }

    pub fn iter_range(&self, range: Range<usize>) -> BufferLineIter<'_> {
        match self {
            Self::LazyDiff { .. } => BufferLineIter::Empty,
            Self::Chunked(chunks) => BufferLineIter::Chunked(chunks.iter_range(range)),
        }
    }
}

/// Iterator over borrowed `&str` lines in a [`Buffer`].
#[derive(Debug)]
pub enum BufferLineIter<'a> {
    Empty,
    Chunked(ChunkedLineIter<'a>),
    Flat(FlatLineIter<'a>),
}

impl<'a> Iterator for BufferLineIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::Chunked(it) => it.next(),
            Self::Flat(it) => it.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Empty => (0, Some(0)),
            Self::Chunked(it) => it.size_hint(),
            Self::Flat(it) => it.size_hint(),
        }
    }
}

impl ExactSizeIterator for BufferLineIter<'_> {}
impl FusedIterator for BufferLineIter<'_> {}

/// Baseline text storage for live diff comparison (`HEAD` / initial disk state).
///
/// Shared via `Arc` with the initial buffer until promoted/reconstructed, avoiding duplicate copies.
#[derive(Debug, Clone, Default)]
pub enum BaselineLines {
    #[default]
    None,
    Flat(FlatLines),
    Chunked(ChunkedLines),
}

impl BaselineLines {
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Flat(flat) => flat.len(),
            Self::Chunked(chunks) => chunks.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn line(&self, row: usize) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Flat(flat) => flat.line(row),
            Self::Chunked(chunks) => chunks.line(row),
        }
    }

    #[allow(clippy::iter_without_into_iter)]
    pub fn iter(&self) -> BufferLineIter<'_> {
        match self {
            Self::None => BufferLineIter::Empty,
            Self::Flat(flat) => BufferLineIter::Flat(flat.iter()),
            Self::Chunked(chunks) => BufferLineIter::Chunked(chunks.iter()),
        }
    }

    pub fn to_vec(&self) -> Vec<String> {
        self.iter().map(str::to_string).collect()
    }

    /// Returns `true` when two baselines are backed by the exact same immutable line storage.
    pub(crate) fn shares_storage_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Flat(a), Self::Flat(b)) => a.shares_storage_with(b),
            (Self::Chunked(a), Self::Chunked(b)) => {
                a.total_lines == b.total_lines
                    && a.chunks.len() == b.chunks.len()
                    && a.chunks
                        .iter()
                        .zip(&b.chunks)
                        .all(|(ca, cb)| match (ca, cb) {
                            (
                                LineChunk::Flat {
                                    flat: fa,
                                    line_range: ra,
                                },
                                LineChunk::Flat {
                                    flat: fb,
                                    line_range: rb,
                                },
                            ) => fa.shares_storage_with(fb) && ra == rb,
                            (LineChunk::Owned(va), LineChunk::Owned(vb)) => Arc::ptr_eq(va, vb),
                            _ => false,
                        })
            }
            _ => false,
        }
    }
}

/// Splits text into lines while preserving whether the source ended with `\n`.
pub fn split_lines_preserving_trailing_newline(text: &str) -> (Vec<String>, bool) {
    if text.is_empty() {
        return (Vec::new(), false);
    }
    let has_trailing_newline = text.ends_with('\n');
    let lines: Vec<String> = text.lines().map(String::from).collect();
    (lines, has_trailing_newline)
}

fn clamp_utf8_col(s: &str, col: usize) -> usize {
    aera_text::clamp_char_boundary(s, col)
}

/// Text buffer representing a file or diff snapshot.
#[derive(Debug, Clone)]
pub struct Buffer {
    pub id: BufferId,
    pub file_path: Arc<str>,
    pub language: &'static str,
    storage: BufferStorage,
    baseline: BaselineLines,
    pub start_line_number: usize,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub version: u64,
    pub is_dirty: bool,
    pub is_full_file: bool,
    pub has_trailing_newline: bool,
    pub full_disk_path: Option<PathBuf>,
    pub last_saved_line_count: usize,
    pub disk_file_line_count: Option<usize>,
    pub saved_disk_state: Option<FileDiskState>,
}

impl Buffer {
    pub fn new(
        file_path: impl Into<Arc<str>>,
        lines: Vec<String>,
        start_line_number: usize,
        additions: usize,
        deletions: usize,
    ) -> Self {
        let file_path = file_path.into();
        let language = Self::detect_language(&file_path);
        let line_count = lines.len();
        let chunked = ChunkedLines::from_vec(lines);
        let baseline = BaselineLines::Chunked(chunked.clone());
        Self {
            id: BufferId::new(),
            file_path,
            language,
            storage: BufferStorage::Chunked(chunked),
            baseline,
            start_line_number: start_line_number.max(1),
            total_additions: additions,
            total_deletions: deletions,
            version: 0,
            is_dirty: false,
            is_full_file: true,
            has_trailing_newline: false,
            full_disk_path: None,
            last_saved_line_count: line_count,
            disk_file_line_count: None,
            saved_disk_state: None,
        }
    }

    /// Creates an unpromoted lazy git-diff buffer holding 0 materialized line strings.
    pub fn new_lazy_diff(
        file_path: impl Into<Arc<str>>,
        start_line_number: usize,
        line_count: usize,
        additions: usize,
        deletions: usize,
    ) -> Self {
        let file_path = file_path.into();
        let language = Self::detect_language(&file_path);
        Self {
            id: BufferId::new(),
            file_path,
            language,
            storage: BufferStorage::LazyDiff { line_count },
            baseline: BaselineLines::None,
            start_line_number: start_line_number.max(1),
            total_additions: additions,
            total_deletions: deletions,
            version: 0,
            is_dirty: false,
            is_full_file: false,
            has_trailing_newline: false,
            full_disk_path: None,
            last_saved_line_count: line_count,
            disk_file_line_count: None,
            saved_disk_state: None,
        }
    }

    pub fn from_disk_lines(
        file_path: impl Into<Arc<str>>,
        mut lines: Vec<String>,
        has_trailing_newline: bool,
        full_disk_path: Option<PathBuf>,
        saved_disk_state: Option<FileDiskState>,
    ) -> Self {
        if lines.is_empty() {
            lines.push(String::new());
        }
        let mut buf = Self::new(file_path, lines, 1, 0, 0);
        buf.is_full_file = true;
        buf.has_trailing_newline = has_trailing_newline;
        buf.full_disk_path = full_disk_path;
        buf.saved_disk_state = saved_disk_state;
        buf
    }

    /// Creates a clean full-file buffer from a single owned disk `String`,
    /// sharing the same flat `Arc<str>` between storage and baseline with zero per-line `String`s.
    pub fn from_disk_text(
        file_path: impl Into<Arc<str>>,
        text: String,
        full_disk_path: Option<PathBuf>,
        saved_disk_state: Option<FileDiskState>,
    ) -> Self {
        let file_path = file_path.into();
        let language = Self::detect_language(&file_path);
        let (flat, has_trailing_newline) = FlatLines::from_owned_string(text);
        let flat = flat.ensure_non_empty();
        let line_count = flat.len();
        let storage = BufferStorage::Chunked(ChunkedLines::from_flat(flat.clone()));
        let baseline = BaselineLines::Flat(flat);
        Self {
            id: BufferId::new(),
            file_path,
            language,
            storage,
            baseline,
            start_line_number: 1,
            total_additions: 0,
            total_deletions: 0,
            version: 0,
            is_dirty: false,
            is_full_file: true,
            has_trailing_newline,
            full_disk_path,
            last_saved_line_count: line_count,
            disk_file_line_count: Some(line_count),
            saved_disk_state,
        }
    }

    pub fn from_text(file_path: impl Into<Arc<str>>, text: &str) -> Self {
        let file_path = file_path.into();
        let language = Self::detect_language(&file_path);
        let (flat, has_trailing_newline) = FlatLines::from_text(text);
        let flat = flat.ensure_non_empty();
        let line_count = flat.len();
        let storage = BufferStorage::Chunked(ChunkedLines::from_flat(flat.clone()));
        let baseline = BaselineLines::Flat(flat);
        Self {
            id: BufferId::new(),
            file_path,
            language,
            storage,
            baseline,
            start_line_number: 1,
            total_additions: 0,
            total_deletions: 0,
            version: 0,
            is_dirty: false,
            is_full_file: true,
            has_trailing_newline,
            full_disk_path: None,
            last_saved_line_count: line_count,
            disk_file_line_count: None,
            saved_disk_state: None,
        }
    }

    #[inline]
    pub fn storage(&self) -> &BufferStorage {
        &self.storage
    }

    #[inline]
    pub fn is_lazy_diff(&self) -> bool {
        matches!(self.storage, BufferStorage::LazyDiff { .. })
    }

    #[inline]
    pub fn baseline(&self) -> &BaselineLines {
        &self.baseline
    }

    #[inline]
    pub fn baseline_line(&self, row: usize) -> Option<&str> {
        self.baseline.line(row)
    }

    #[inline]
    pub fn baseline_line_count(&self) -> usize {
        self.baseline.len()
    }

    pub fn baseline_lines_vec(&self) -> Vec<String> {
        self.baseline.to_vec()
    }

    pub fn baseline_iter(&self) -> BufferLineIter<'_> {
        self.baseline.iter()
    }

    pub fn lines_iter(&self) -> BufferLineIter<'_> {
        self.storage.iter()
    }

    pub fn lines_iter_range(&self, range: Range<usize>) -> BufferLineIter<'_> {
        self.storage.iter_range(range)
    }

    pub fn lines_vec(&self) -> Vec<String> {
        self.storage.iter().map(str::to_string).collect()
    }

    /// Fast equality check between current buffer lines (or a range) and baseline lines,
    /// skipping shared `LineChunk::Flat` chunks in `O(1)`.
    pub fn lines_match_baseline(&self) -> bool {
        match (&self.storage, &self.baseline) {
            (BufferStorage::LazyDiff { .. }, BaselineLines::None) => true,
            (BufferStorage::LazyDiff { .. }, _) | (_, BaselineLines::None) => false,
            (BufferStorage::Chunked(cur), BaselineLines::Flat(base)) => {
                if cur.len() != base.len() {
                    return false;
                }
                let mut row = 0usize;
                for chunk in &cur.chunks {
                    let clen = chunk.len();
                    if let LineChunk::Flat { flat, line_range } = chunk
                        && flat.shares_text_with(base)
                        && line_range.start == row
                        && line_range.end == row + clen
                    {
                        row += clen;
                        continue;
                    }
                    for local in 0..clen {
                        if chunk.line(local) != base.line(row + local) {
                            return false;
                        }
                    }
                    row += clen;
                }
                true
            }
            (BufferStorage::Chunked(cur), BaselineLines::Chunked(base)) => {
                if cur.len() != base.len() {
                    return false;
                }
                if cur.chunks.len() == base.chunks.len() {
                    let mut all_chunks_aligned = true;
                    for (ca, cb) in cur.chunks.iter().zip(&base.chunks) {
                        if ca.len() != cb.len() {
                            all_chunks_aligned = false;
                            break;
                        }
                        if let (LineChunk::Owned(va), LineChunk::Owned(vb)) = (ca, cb)
                            && Arc::ptr_eq(va, vb)
                        {
                            continue;
                        }
                        if let (
                            LineChunk::Flat {
                                flat: fa,
                                line_range: ra,
                            },
                            LineChunk::Flat {
                                flat: fb,
                                line_range: rb,
                            },
                        ) = (ca, cb)
                            && fa.shares_text_with(fb)
                            && ra == rb
                        {
                            continue;
                        }
                        for i in 0..ca.len() {
                            if ca.line(i) != cb.line(i) {
                                return false;
                            }
                        }
                    }
                    if all_chunks_aligned {
                        return true;
                    }
                }
                cur.iter().eq(base.iter())
            }
        }
    }

    pub fn range_matches_baseline(&self, range: Range<usize>) -> bool {
        if range.start == 0 && range.end == self.line_count() {
            return self.lines_match_baseline();
        }
        range.len() == self.baseline.len() && self.lines_iter_range(range).eq(self.baseline_iter())
    }

    #[inline]
    pub fn line_count(&self) -> usize {
        self.storage.line_count()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.storage.is_empty()
    }

    #[inline]
    pub fn line(&self, row: usize) -> Option<&str> {
        self.storage.line(row)
    }

    pub fn text(&self) -> String {
        self.storage.text()
    }

    pub fn full_text_for_save(&self) -> String {
        let mut out = self.storage.text();
        if self.has_trailing_newline && !self.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    #[inline]
    pub fn line_len(&self, row: usize) -> usize {
        self.line(row).map_or(0, str::len)
    }

    pub fn detect_language(path: &str) -> &'static str {
        SyntaxHighlighter::detect_language(path)
    }

    pub fn clamp_point(&self, point: BufferPoint) -> BufferPoint {
        let count = self.line_count();
        if count == 0 {
            return BufferPoint::ZERO;
        }
        let row = point.row.min(count - 1);
        let line = self.line(row).unwrap_or("");
        BufferPoint::new(row, clamp_utf8_col(line, point.col))
    }

    pub fn text_in_range(&self, start: BufferPoint, end: BufferPoint) -> String {
        if self.is_empty() || self.is_lazy_diff() {
            return String::new();
        }
        let a = self.clamp_point(start);
        let b = self.clamp_point(end);
        let (s, e) = if a <= b { (a, b) } else { (b, a) };
        if s == e {
            return String::new();
        }
        if s.row == e.row {
            let line = self.line(s.row).unwrap_or("");
            return line[s.col..e.col].to_string();
        }
        let mut out = String::new();
        let first_line = self.line(s.row).unwrap_or("");
        out.push_str(&first_line[s.col..]);
        for row in (s.row + 1)..e.row {
            out.push('\n');
            out.push_str(self.line(row).unwrap_or(""));
        }
        out.push('\n');
        let last_line = self.line(e.row).unwrap_or("");
        out.push_str(&last_line[..e.col]);
        out
    }

    /// Replaces `start..end` with `replacement`, returning the inserted range in buffer coordinates.
    pub fn replace(
        &mut self,
        start: BufferPoint,
        end: BufferPoint,
        replacement: &str,
    ) -> Range<BufferPoint> {
        if self.is_lazy_diff() {
            return BufferPoint::ZERO..BufferPoint::ZERO;
        }
        let normalized_rep: Cow<'_, str> = if replacement.contains('\r') {
            Cow::Owned(replacement.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            Cow::Borrowed(replacement)
        };

        let a = self.clamp_point(start);
        let b = self.clamp_point(end);
        let (s, e) = if a <= b { (a, b) } else { (b, a) };

        let result = match &mut self.storage {
            BufferStorage::LazyDiff { .. } => return BufferPoint::ZERO..BufferPoint::ZERO,
            BufferStorage::Chunked(chunks) => chunks.replace_range(s, e, &normalized_rep),
        };
        self.is_dirty = true;
        if self.disk_file_line_count.is_some() {
            self.disk_file_line_count = Some(self.line_count());
        }
        self.version = self.version.wrapping_add(1);
        result
    }

    pub fn promote_to_full_file_chunked(
        &mut self,
        storage_chunks: ChunkedLines,
        baseline: BaselineLines,
        has_trailing_newline: bool,
        full_disk_path: Option<PathBuf>,
        saved_disk_state: Option<FileDiskState>,
    ) {
        let count = storage_chunks.len();
        self.storage = BufferStorage::Chunked(storage_chunks);
        self.baseline = baseline;
        self.is_full_file = true;
        self.has_trailing_newline = has_trailing_newline;
        self.start_line_number = 1;
        self.last_saved_line_count = count;
        self.disk_file_line_count = Some(count);
        if full_disk_path.is_some() {
            self.full_disk_path = full_disk_path;
        }
        self.saved_disk_state = saved_disk_state;
        self.version = self.version.wrapping_add(1);
    }

    pub fn promote_to_full_file(
        &mut self,
        disk_lines: Vec<String>,
        baseline_lines: Vec<String>,
        has_trailing_newline: bool,
        full_disk_path: Option<PathBuf>,
        saved_disk_state: Option<FileDiskState>,
    ) {
        let storage_chunks = ChunkedLines::from_vec(disk_lines);
        let baseline = BaselineLines::Chunked(ChunkedLines::from_vec(baseline_lines));
        self.promote_to_full_file_chunked(
            storage_chunks,
            baseline,
            has_trailing_newline,
            full_disk_path,
            saved_disk_state,
        );
    }

    pub fn mark_saved(&mut self, disk_state: Option<FileDiskState>) {
        self.is_dirty = false;
        self.last_saved_line_count = self.line_count();
        if self.is_full_file {
            self.disk_file_line_count = Some(self.last_saved_line_count);
        }
        self.saved_disk_state = disk_state;
        self.version = self.version.wrapping_add(1);
    }

    pub fn resolve_disk_path(&self, base_directory: Option<&Path>) -> Option<PathBuf> {
        if let Some(ref p) = self.full_disk_path {
            return Some(p.clone());
        }
        if let Some(base) = base_directory {
            return Some(base.join(&*self.file_path));
        }
        let candidate = Path::new(&*self.file_path);
        candidate.is_absolute().then(|| candidate.to_path_buf())
    }

    pub fn save_to_file(&mut self, base_directory: Option<&Path>) -> std::io::Result<()> {
        if !self.is_dirty {
            return Ok(());
        }
        let target_path = self.resolve_disk_path(base_directory).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("Cannot resolve disk path for {}", self.file_path),
            )
        })?;

        let content_to_write = if self.is_full_file {
            self.full_text_for_save()
        } else {
            let existing = std::fs::read_to_string(&target_path)?;
            let (mut disk_lines, disk_has_nl) = split_lines_preserving_trailing_newline(&existing);
            let start_idx = self
                .start_line_number
                .saturating_sub(1)
                .min(disk_lines.len());
            let old_count = self.last_saved_line_count;
            let end_idx = (start_idx + old_count).min(disk_lines.len());
            let new_slice: Vec<String> = self.lines_vec();
            disk_lines.splice(start_idx..end_idx, new_slice);
            let mut out = disk_lines.join("\n");
            if (disk_has_nl || self.has_trailing_newline) && !disk_lines.is_empty() {
                out.push('\n');
            }
            out
        };

        std::fs::write(&target_path, content_to_write)?;
        let state = FileDiskState::query(&target_path);
        self.full_disk_path = Some(target_path);
        self.mark_saved(state);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_replace_and_text_in_range_handle_multiline_and_utf8() {
        let mut buf = Buffer::from_text("demo.rs", "let a = \"привет\";\nlet b = 2;\n");
        assert!(buf.has_trailing_newline);
        assert_eq!(buf.line_count(), 2);

        let cyr_start = buf.line(0).expect("line 0").find("привет").expect("cyr");
        let cyr_end = cyr_start + "привет".len();
        assert_eq!(
            buf.text_in_range(BufferPoint::new(0, cyr_start), BufferPoint::new(0, cyr_end)),
            "привет"
        );

        let inserted = buf.replace(
            BufferPoint::new(0, cyr_start),
            BufferPoint::new(0, cyr_end),
            "мир\n// next",
        );
        assert_eq!(inserted.start, BufferPoint::new(0, cyr_start));
        assert_eq!(inserted.end, BufferPoint::new(1, "// next".len()));
        assert_eq!(buf.line_count(), 3);
        assert_eq!(buf.line(0), Some("let a = \"мир"));
        assert_eq!(buf.line(1), Some("// next\";"));
        assert_eq!(buf.line(2), Some("let b = 2;"));
        assert!(buf.is_dirty);

        // Save preserves trailing newline.
        let dir = std::env::temp_dir().join(format!("aera-buf-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        buf.save_to_file(Some(&dir)).expect("save");
        assert!(!buf.is_dirty);
        assert!(buf.saved_disk_state.is_some());
        let saved = std::fs::read_to_string(dir.join("demo.rs")).expect("read");
        assert_eq!(saved, "let a = \"мир\n// next\";\nlet b = 2;\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flat_lines_match_std_str_lines_edge_cases() {
        let cases = [
            "",
            "\n",
            "\r\n",
            "a\nb\n",
            "a\nb",
            "a\r\nb\r\n",
            "a\r\nb",
            "single",
            "a\rb\nc",
        ];
        for sample in cases {
            let (flat, nl) = FlatLines::from_text(sample);
            let (vec_lines, expected_nl) = split_lines_preserving_trailing_newline(sample);
            assert_eq!(nl, expected_nl, "trailing nl mismatch for {sample:?}");
            let got: Vec<&str> = flat.iter().collect();
            let exp: Vec<&str> = vec_lines.iter().map(String::as_str).collect();
            assert_eq!(got, exp, "lines mismatch for {sample:?}");
        }
    }

    #[test]
    fn empty_file_buffer_has_one_editable_line_and_saves_cleanly() {
        let mut buf = Buffer::from_disk_text("test.py", String::new(), None, None);
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line(0), Some(""));
        assert!(!buf.has_trailing_newline);
        assert!(buf.lines_match_baseline());
        assert_eq!(buf.full_text_for_save(), "");

        // Inserting into line 0 works immediately.
        let inserted = buf.replace(BufferPoint::ZERO, BufferPoint::ZERO, "print(1)");
        assert_eq!(inserted, BufferPoint::ZERO..BufferPoint::new(0, 8));
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line(0), Some("print(1)"));
        assert_eq!(buf.full_text_for_save(), "print(1)");
        assert!(!buf.lines_match_baseline());

        // Deleting everything back matches the empty baseline and saves as 0 bytes.
        buf.replace(BufferPoint::ZERO, BufferPoint::new(0, 8), "");
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line(0), Some(""));
        assert!(buf.lines_match_baseline());
        assert_eq!(buf.full_text_for_save(), "");
    }

    #[test]
    fn chunked_giant_file_only_materializes_edited_chunk_and_splits_oversized() {
        let mut raw = String::with_capacity(200_000 * 14);
        for i in 0..200_000 {
            raw.push_str("line ");
            raw.push_str(&i.to_string());
            raw.push('\n');
        }
        let mut buf = Buffer::from_disk_text("giant.rs", raw, None, None);
        assert_eq!(buf.line_count(), 200_000);
        assert!(buf.lines_match_baseline());

        let BufferStorage::Chunked(ref chunks) = *buf.storage() else {
            panic!("expected chunked storage");
        };
        let initial_chunks = chunks.chunk_count();
        assert_eq!(chunks.flat_chunk_count(), initial_chunks);
        assert_eq!(chunks.owned_chunk_count(), 0);

        // Edit line 0: only chunk 0 materializes.
        buf.replace(BufferPoint::new(0, 0), BufferPoint::new(0, 0), "// ");
        assert_eq!(buf.line(0), Some("// line 0"));
        assert!(!buf.lines_match_baseline());
        let BufferStorage::Chunked(ref chunks_after) = *buf.storage() else {
            panic!("expected chunked storage");
        };
        assert_eq!(chunks_after.owned_chunk_count(), 1);
        assert_eq!(chunks_after.flat_chunk_count(), initial_chunks - 1);

        // Insert 200 newlines inside chunk 0 -> splits oversized chunk (>256 lines).
        let many_newlines = "\n".repeat(200);
        buf.replace(
            BufferPoint::new(0, 3),
            BufferPoint::new(0, 3),
            &many_newlines,
        );
        assert_eq!(buf.line_count(), 200_200);
        assert_eq!(buf.line(200), Some("line 0"));
        assert_eq!(buf.line(201), Some("line 1"));
    }

    #[test]
    fn chunked_lines_from_vec_and_splits_keep_exact_chunk_capacity() {
        let total = 10_000;
        let input: Vec<String> = (0..total).map(|i| format!("line-{i}")).collect();
        let mut chunked = ChunkedLines::from_vec(input);
        assert_eq!(chunked.len(), total);
        assert_eq!(chunked.chunk_count(), total.div_ceil(CHUNK_TARGET_LINES));
        for chunk in &chunked.chunks {
            let LineChunk::Owned(vec) = chunk else {
                panic!("expected owned chunk");
            };
            assert!(
                vec.capacity() <= CHUNK_TARGET_LINES,
                "from_vec retained excess capacity: {}",
                vec.capacity()
            );
        }
        for i in 0..total {
            assert_eq!(chunked.line(i), Some(format!("line-{i}").as_str()));
        }

        // Small Vec with oversized capacity should be shrunk instead of retained forever.
        let mut oversized_small = Vec::with_capacity(10_000);
        oversized_small.push("only".to_string());
        let small_chunked = ChunkedLines::from_vec(oversized_small);
        let LineChunk::Owned(small_vec) = &small_chunked.chunks[0] else {
            panic!("expected owned chunk");
        };
        assert!(small_vec.capacity() <= CHUNK_TARGET_LINES);

        // Append-at-end splice preserves order and bounds chunk capacity.
        let append: Vec<String> = (0..2_000).map(|i| format!("tail-{i}")).collect();
        chunked.splice_line_range(total..total, append);
        assert_eq!(chunked.len(), total + 2_000);
        assert_eq!(chunked.line(total), Some("tail-0"));
        assert_eq!(chunked.line(total + 1_999), Some("tail-1999"));

        // Mid-chunk splice exceeding CHUNK_SPLIT_LIMIT splits without retaining bloated capacity.
        let mid: Vec<String> = (0..1_500).map(|i| format!("mid-{i}")).collect();
        chunked.splice_line_range(10..10, mid);
        assert_eq!(chunked.len(), total + 3_500);
        assert_eq!(chunked.line(9), Some("line-9"));
        assert_eq!(chunked.line(10), Some("mid-0"));
        assert_eq!(chunked.line(1_509), Some("mid-1499"));
        assert_eq!(chunked.line(1_510), Some("line-10"));
        for chunk in &chunked.chunks {
            let LineChunk::Owned(vec) = chunk else {
                panic!("expected owned chunk");
            };
            assert!(
                vec.capacity() <= CHUNK_TARGET_LINES,
                "split/splice retained excess capacity: {}",
                vec.capacity()
            );
        }
    }
}
