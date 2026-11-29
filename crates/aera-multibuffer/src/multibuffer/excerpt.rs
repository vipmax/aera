use super::buffer::BufferId;
use std::iter::FusedIterator;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_EXCERPT_ID: AtomicU64 = AtomicU64::new(1);
const NONE_LINENO: u32 = u32::MAX;

#[inline]
fn encode_lineno(lineno: Option<usize>) -> u32 {
    match lineno {
        Some(n) => u32::try_from(n)
            .unwrap_or(NONE_LINENO - 1)
            .min(NONE_LINENO - 1),
        None => NONE_LINENO,
    }
}

#[inline]
fn decode_lineno(raw: u32) -> Option<usize> {
    (raw != NONE_LINENO).then_some(raw as usize)
}

#[inline]
fn encode_offset(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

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

/// Owned representation of a line within a diff hunk (used as builder/test DTO).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
    pub old_lineno: Option<usize>,
    pub new_lineno: Option<usize>,
    pub word_diff_ranges: Option<Arc<[Range<usize>]>>,
}

/// Compact per-line metadata inside [`DiffHunk`], indexing into [`DiffHunk::text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLineMeta {
    pub kind: DiffLineKind,
    text_start: u32,
    text_end: u32,
    old_lineno_raw: u32,
    new_lineno_raw: u32,
    pub word_diff_ranges: Option<Arc<[Range<usize>]>>,
}

impl DiffLineMeta {
    pub fn new(
        kind: DiffLineKind,
        text_range: Range<usize>,
        old_lineno: Option<usize>,
        new_lineno: Option<usize>,
        word_diff_ranges: Option<Arc<[Range<usize>]>>,
    ) -> Self {
        Self {
            kind,
            text_start: encode_offset(text_range.start),
            text_end: encode_offset(text_range.end),
            old_lineno_raw: encode_lineno(old_lineno),
            new_lineno_raw: encode_lineno(new_lineno),
            word_diff_ranges,
        }
    }

    #[inline]
    pub fn text_range(&self) -> Range<usize> {
        self.text_start as usize..self.text_end as usize
    }

    #[inline]
    pub fn old_lineno(&self) -> Option<usize> {
        decode_lineno(self.old_lineno_raw)
    }

    #[inline]
    pub fn new_lineno(&self) -> Option<usize> {
        decode_lineno(self.new_lineno_raw)
    }

    #[inline]
    pub fn set_old_lineno(&mut self, lineno: Option<usize>) {
        self.old_lineno_raw = encode_lineno(lineno);
    }

    #[inline]
    pub fn set_new_lineno(&mut self, lineno: Option<usize>) {
        self.new_lineno_raw = encode_lineno(lineno);
    }

    #[inline]
    pub fn shift_text_range(&mut self, delta: usize) {
        self.text_start = encode_offset(self.text_start as usize + delta);
        self.text_end = encode_offset(self.text_end as usize + delta);
    }

    #[inline]
    pub fn shift_new_lineno(&mut self, delta: isize) {
        if let Some(n) = self.new_lineno() {
            let shifted = (n as isize + delta).max(1) as usize;
            self.new_lineno_raw = encode_lineno(Some(shifted));
        }
    }
}

/// Zero-copy borrowed view of a line inside a [`DiffHunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffLineView<'a> {
    pub kind: DiffLineKind,
    pub text: &'a str,
    pub old_lineno: Option<usize>,
    pub new_lineno: Option<usize>,
    pub word_diff_ranges: &'a [Range<usize>],
}

/// Iterator over [`DiffLineView`] items in a [`DiffHunk`].
#[derive(Debug, Clone)]
pub struct DiffHunkLines<'a> {
    text: &'a str,
    iter: std::slice::Iter<'a, DiffLineMeta>,
}

impl<'a> DiffHunkLines<'a> {
    #[inline]
    fn map_meta(&self, meta: &'a DiffLineMeta) -> DiffLineView<'a> {
        let range = meta.text_range();
        let line_text = self.text.get(range).unwrap_or("");
        DiffLineView {
            kind: meta.kind,
            text: line_text,
            old_lineno: meta.old_lineno(),
            new_lineno: meta.new_lineno(),
            word_diff_ranges: meta.word_diff_ranges.as_deref().unwrap_or(&[]),
        }
    }
}

impl<'a> Iterator for DiffHunkLines<'a> {
    type Item = DiffLineView<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let meta = self.iter.next()?;
        Some(self.map_meta(meta))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl DoubleEndedIterator for DiffHunkLines<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        let meta = self.iter.next_back()?;
        Some(self.map_meta(meta))
    }
}

impl ExactSizeIterator for DiffHunkLines<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.iter.len()
    }
}

impl FusedIterator for DiffHunkLines<'_> {}

/// Diff hunk associated with an excerpt, backed by a single flat `Arc<str>` + compact line metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_range: Range<usize>,
    pub new_range: Range<usize>,
    text: Arc<str>,
    lines: Vec<DiffLineMeta>,
}

impl DiffHunk {
    /// Packs owned [`DiffLine`] items into a flat [`DiffHunk`].
    pub fn new(old_range: Range<usize>, new_range: Range<usize>, lines: Vec<DiffLine>) -> Self {
        let total_bytes: usize = lines.iter().map(|l| l.text.len()).sum();
        let mut flat = String::with_capacity(total_bytes);
        let mut metas = Vec::with_capacity(lines.len());
        for line in lines {
            let start = flat.len();
            flat.push_str(&line.text);
            let end = flat.len();
            metas.push(DiffLineMeta::new(
                line.kind,
                start..end,
                line.old_lineno,
                line.new_lineno,
                line.word_diff_ranges,
            ));
        }
        Self {
            old_range,
            new_range,
            text: Arc::from(flat),
            lines: metas,
        }
    }

    /// Constructs a [`DiffHunk`] directly from pre-packed flat storage.
    pub fn from_flat(
        old_range: Range<usize>,
        new_range: Range<usize>,
        text: Arc<str>,
        lines: Vec<DiffLineMeta>,
    ) -> Self {
        Self {
            old_range,
            new_range,
            text,
            lines,
        }
    }

    pub fn empty() -> Self {
        Self {
            old_range: 1..1,
            new_range: 1..1,
            text: Arc::from(""),
            lines: Vec::new(),
        }
    }

    #[inline]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Count of non-deleted (editable) lines in this hunk.
    pub fn editable_line_count(&self) -> usize {
        self.lines
            .iter()
            .filter(|l| l.kind != DiffLineKind::Deleted)
            .count()
    }

    /// Count of non-deleted lines strictly before index `idx`.
    pub fn editable_lines_before(&self, idx: usize) -> usize {
        let end = idx.min(self.lines.len());
        self.lines[..end]
            .iter()
            .filter(|l| l.kind != DiffLineKind::Deleted)
            .count()
    }

    /// Finds the code offset of the `target_editable_offset`-th non-deleted line.
    pub fn nth_editable_code_offset(&self, target_editable_offset: usize) -> Option<usize> {
        let mut seen = 0usize;
        for (off, meta) in self.lines.iter().enumerate() {
            if meta.kind != DiffLineKind::Deleted {
                if seen == target_editable_offset {
                    return Some(off);
                }
                seen += 1;
            }
        }
        None
    }

    #[inline]
    pub fn line(&self, idx: usize) -> Option<DiffLineView<'_>> {
        let meta = self.lines.get(idx)?;
        let line_text = self.text.get(meta.text_range()).unwrap_or("");
        Some(DiffLineView {
            kind: meta.kind,
            text: line_text,
            old_lineno: meta.old_lineno(),
            new_lineno: meta.new_lineno(),
            word_diff_ranges: meta.word_diff_ranges.as_deref().unwrap_or(&[]),
        })
    }

    #[inline]
    pub fn line_text(&self, idx: usize) -> Option<&str> {
        let meta = self.lines.get(idx)?;
        self.text.get(meta.text_range())
    }

    #[inline]
    pub fn word_diff_arc(&self, idx: usize) -> Option<Arc<[Range<usize>]>> {
        self.lines.get(idx)?.word_diff_ranges.clone()
    }

    #[inline]
    pub fn lines(&self) -> DiffHunkLines<'_> {
        DiffHunkLines {
            text: &self.text,
            iter: self.lines.iter(),
        }
    }

    #[inline]
    pub fn meta(&self) -> &[DiffLineMeta] {
        &self.lines
    }

    #[inline]
    pub fn meta_mut(&mut self) -> &mut [DiffLineMeta] {
        &mut self.lines
    }

    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn text_and_meta_mut(&mut self) -> (&str, &mut [DiffLineMeta]) {
        (&self.text, &mut self.lines)
    }

    pub fn shift_new_lines(&mut self, delta: isize) {
        let hs = (self.new_range.start as isize + delta).max(1) as usize;
        let he = (self.new_range.end as isize + delta).max(hs as isize) as usize;
        self.new_range = hs..he;
        for meta in &mut self.lines {
            meta.shift_new_lineno(delta);
        }
    }

    pub fn prepend_unchanged_lines<'a>(
        &mut self,
        extra_bytes_hint: usize,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        new_start_lineno: usize,
        added_count: usize,
    ) {
        let mut prefix_text = String::with_capacity(extra_bytes_hint + self.text.len());
        let mut prefix_metas = Vec::with_capacity(added_count + self.lines.len());
        for (line_text, old_lineno, new_lineno) in items {
            let start = prefix_text.len();
            prefix_text.push_str(line_text);
            let end = prefix_text.len();
            prefix_metas.push(DiffLineMeta::new(
                DiffLineKind::Unchanged,
                start..end,
                Some(old_lineno),
                Some(new_lineno),
                None,
            ));
        }
        let byte_shift = prefix_text.len();
        prefix_text.push_str(&self.text);
        for mut meta in self.lines.drain(..) {
            meta.shift_text_range(byte_shift);
            prefix_metas.push(meta);
        }
        self.text = Arc::from(prefix_text);
        self.lines = prefix_metas;
        self.new_range.start = new_start_lineno;
        self.old_range.start = self.old_range.start.saturating_sub(added_count).max(1);
    }

    pub fn append_unchanged_lines<'a>(
        &mut self,
        extra_bytes_hint: usize,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        new_end_lineno: usize,
        added_count: usize,
    ) {
        let mut combined_text = String::with_capacity(self.text.len() + extra_bytes_hint);
        combined_text.push_str(&self.text);
        for (line_text, old_lineno, new_lineno) in items {
            let start = combined_text.len();
            combined_text.push_str(line_text);
            let end = combined_text.len();
            self.lines.push(DiffLineMeta::new(
                DiffLineKind::Unchanged,
                start..end,
                Some(old_lineno),
                Some(new_lineno),
                None,
            ));
        }
        self.text = Arc::from(combined_text);
        self.new_range.end = new_end_lineno;
        self.old_range.end += added_count;
    }

    pub fn merge_with<'a>(
        h1: &DiffHunk,
        bridge: impl Iterator<Item = (&'a str, usize, usize)>,
        h2: &DiffHunk,
    ) -> DiffHunk {
        let mut combined_text = String::with_capacity(h1.text.len() + h2.text.len() + 128);
        let mut combined_metas = Vec::with_capacity(h1.lines.len() + h2.lines.len() + 4);

        combined_text.push_str(&h1.text);
        combined_metas.extend(h1.lines.iter().cloned());

        for (line_text, old_lineno, new_lineno) in bridge {
            let start = combined_text.len();
            combined_text.push_str(line_text);
            let end = combined_text.len();
            combined_metas.push(DiffLineMeta::new(
                DiffLineKind::Unchanged,
                start..end,
                Some(old_lineno),
                Some(new_lineno),
                None,
            ));
        }

        let h2_shift = combined_text.len();
        combined_text.push_str(&h2.text);
        for mut meta in h2.lines.iter().cloned() {
            meta.shift_text_range(h2_shift);
            combined_metas.push(meta);
        }

        DiffHunk {
            old_range: h1.old_range.start..h2.old_range.end.max(h1.old_range.end),
            new_range: h1.new_range.start..h2.new_range.end.max(h1.new_range.end),
            text: Arc::from(combined_text),
            lines: combined_metas,
        }
    }
}

/// A slice/window of a file [`super::Buffer`] displayed within a [`super::MultiBuffer`].
#[derive(Debug, Clone)]
pub struct Excerpt {
    pub id: ExcerptId,
    pub buffer_id: BufferId,
    pub file_path: Arc<str>,
    pub file_status: FileDiffStatus,
    /// The zero-based row range in the underlying [`super::Buffer`] that this excerpt exposes.
    pub buffer_range: Range<usize>,
    /// Optional diff hunk associated with this excerpt (shared via `Arc` so cloning `MultiBuffer` is O(1) per hunk).
    pub hunk: Option<Arc<DiffHunk>>,
    /// Whether this excerpt is currently collapsed.
    pub is_collapsed: bool,
    /// Whether this excerpt starts a new file (so a file header should be shown).
    pub is_file_start: bool,
}

impl Excerpt {
    pub fn new(
        buffer_id: BufferId,
        file_path: impl Into<Arc<str>>,
        file_status: FileDiffStatus,
        buffer_range: Range<usize>,
        hunk: Option<Arc<DiffHunk>>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lineno_encoding_preserves_none_and_regular_values() {
        assert_eq!(decode_lineno(encode_lineno(None)), None);
        assert_eq!(decode_lineno(encode_lineno(Some(1))), Some(1));
        assert_eq!(decode_lineno(encode_lineno(Some(123_456))), Some(123_456));
    }

    #[test]
    fn diff_hunk_from_lines_roundtrips_text_and_counts() {
        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Unchanged,
                text: "ctx".to_string(),
                old_lineno: Some(1),
                new_lineno: Some(1),
                word_diff_ranges: None,
            },
            DiffLine {
                kind: DiffLineKind::Deleted,
                text: "old".to_string(),
                old_lineno: Some(2),
                new_lineno: None,
                word_diff_ranges: None,
            },
            DiffLine {
                kind: DiffLineKind::Added,
                text: "new".to_string(),
                old_lineno: None,
                new_lineno: Some(2),
                word_diff_ranges: None,
            },
        ];
        let hunk = DiffHunk::new(1..3, 1..3, lines);
        assert_eq!(hunk.line_count(), 3);
        let collected: Vec<(&str, DiffLineKind, Option<usize>, Option<usize>)> = hunk
            .lines()
            .map(|l| (l.text, l.kind, l.old_lineno, l.new_lineno))
            .collect();
        assert_eq!(
            collected,
            vec![
                ("ctx", DiffLineKind::Unchanged, Some(1), Some(1)),
                ("old", DiffLineKind::Deleted, Some(2), None),
                ("new", DiffLineKind::Added, None, Some(2)),
            ]
        );
    }
}
