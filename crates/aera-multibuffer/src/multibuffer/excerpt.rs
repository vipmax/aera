use super::Buffer;
use super::buffer::BufferId;
use super::sparse_hunk::{SparseEditOutcome, SparseHunk, SparseHunkLines};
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

/// Compact per-line metadata inside flat [`DiffHunk`] storage or [`super::sparse_hunk::SparseHunk`] clusters.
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
pub enum DiffHunkLines<'a> {
    Flat {
        text: &'a str,
        iter: std::slice::Iter<'a, DiffLineMeta>,
    },
    Sparse(SparseHunkLines<'a>),
}

impl<'a> DiffHunkLines<'a> {
    #[inline]
    fn map_flat_meta(text: &'a str, meta: &'a DiffLineMeta) -> DiffLineView<'a> {
        let range = meta.text_range();
        let line_text = text.get(range).unwrap_or("");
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
        match self {
            Self::Flat { text, iter } => {
                let meta = iter.next()?;
                Some(Self::map_flat_meta(text, meta))
            }
            Self::Sparse(it) => it.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Flat { iter, .. } => iter.size_hint(),
            Self::Sparse(it) => it.size_hint(),
        }
    }
}

impl DoubleEndedIterator for DiffHunkLines<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat { text, iter } => {
                let meta = iter.next_back()?;
                Some(Self::map_flat_meta(text, meta))
            }
            Self::Sparse(it) => it.next_back(),
        }
    }
}

impl ExactSizeIterator for DiffHunkLines<'_> {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Flat { iter, .. } => iter.len(),
            Self::Sparse(it) => it.len(),
        }
    }
}

impl FusedIterator for DiffHunkLines<'_> {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DiffHunkStorage {
    Flat {
        text: Arc<str>,
        lines: Vec<DiffLineMeta>,
    },
    Sparse(SparseHunk),
}

/// Diff hunk associated with an excerpt.
///
/// Internally uses either compact flat storage (`Arc<str>` + `Vec<DiffLineMeta>`) for
/// read-only git diffs / standalone snippets, or sparse run-length storage backed by
/// [`super::BaselineLines`] for full-file editable buffers.
#[derive(Debug, Clone)]
pub struct DiffHunk {
    pub old_range: Range<usize>,
    pub new_range: Range<usize>,
    storage: DiffHunkStorage,
}

impl PartialEq for DiffHunk {
    fn eq(&self, other: &Self) -> bool {
        self.old_range == other.old_range
            && self.new_range == other.new_range
            && self.line_count() == other.line_count()
            && self.lines().eq(other.lines())
    }
}

impl Eq for DiffHunk {}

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
            storage: DiffHunkStorage::Flat {
                text: Arc::from(flat),
                lines: metas,
            },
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
            storage: DiffHunkStorage::Flat { text, lines },
        }
    }

    pub(crate) fn from_first_edit_sparse(
        buf: &Buffer,
        pre_old_start_row: usize,
        pre_old_end_row: usize,
        post_new_end_row: usize,
        line_delta: isize,
    ) -> Option<Self> {
        let (sparse, old_range, new_range) = SparseHunk::from_first_edit(
            buf,
            pre_old_start_row,
            pre_old_end_row,
            post_new_end_row,
            line_delta,
        )?;
        Some(Self {
            old_range,
            new_range,
            storage: DiffHunkStorage::Sparse(sparse),
        })
    }

    pub(crate) fn from_full_diff_sparse(buf: &Buffer) -> Option<Self> {
        let (sparse, old_range, new_range) = SparseHunk::from_full_diff(buf);
        if sparse.is_clean_unchanged() {
            return None;
        }
        Some(Self {
            old_range,
            new_range,
            storage: DiffHunkStorage::Sparse(sparse),
        })
    }

    pub fn empty() -> Self {
        Self {
            old_range: 1..1,
            new_range: 1..1,
            storage: DiffHunkStorage::Flat {
                text: Arc::from(""),
                lines: Vec::new(),
            },
        }
    }

    #[inline]
    pub fn is_sparse(&self) -> bool {
        matches!(self.storage, DiffHunkStorage::Sparse(_))
    }

    pub(crate) fn apply_sparse_edit(
        &mut self,
        buf: &Buffer,
        pre_old_start_row: usize,
        pre_old_end_row: usize,
        post_new_end_row: usize,
        new_ex_range: Range<usize>,
    ) -> Option<SparseEditOutcome> {
        match &mut self.storage {
            DiffHunkStorage::Flat { .. } => None,
            DiffHunkStorage::Sparse(sparse) => Some(sparse.apply_edit(
                buf,
                &self.old_range,
                &mut self.new_range,
                pre_old_start_row,
                pre_old_end_row,
                post_new_end_row,
                new_ex_range,
            )),
        }
    }

    #[inline]
    pub fn line_count(&self) -> usize {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => lines.len(),
            DiffHunkStorage::Sparse(sparse) => sparse.line_count(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.line_count() == 0
    }

    /// Count of non-deleted (editable) lines in this hunk.
    pub fn editable_line_count(&self) -> usize {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => lines
                .iter()
                .filter(|l| l.kind != DiffLineKind::Deleted)
                .count(),
            DiffHunkStorage::Sparse(sparse) => sparse.editable_line_count(),
        }
    }

    /// Count of non-deleted lines strictly before index `idx`.
    pub fn editable_lines_before(&self, idx: usize) -> usize {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => {
                let end = idx.min(lines.len());
                lines[..end]
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Deleted)
                    .count()
            }
            DiffHunkStorage::Sparse(sparse) => sparse.editable_lines_before(idx),
        }
    }

    /// Finds the code offset of the `target_editable_offset`-th non-deleted line.
    pub fn nth_editable_code_offset(&self, target_editable_offset: usize) -> Option<usize> {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => {
                let mut seen = 0usize;
                for (off, meta) in lines.iter().enumerate() {
                    if meta.kind != DiffLineKind::Deleted {
                        if seen == target_editable_offset {
                            return Some(off);
                        }
                        seen += 1;
                    }
                }
                None
            }
            DiffHunkStorage::Sparse(sparse) => {
                sparse.nth_editable_code_offset(target_editable_offset)
            }
        }
    }

    /// Returns `(additions, deletions)` counts for this hunk in `O(1)` when backed by sparse storage.
    pub fn diff_counts(&self) -> (usize, usize) {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => {
                let mut adds = 0usize;
                let mut dels = 0usize;
                for hl in lines {
                    match hl.kind {
                        DiffLineKind::Added => adds += 1,
                        DiffLineKind::Deleted => dels += 1,
                        _ => {}
                    }
                }
                (adds, dels)
            }
            DiffHunkStorage::Sparse(sparse) => sparse.diff_counts(),
        }
    }

    /// Finds the code offset of the line matching `lineno` (1-based) in either old (`is_deleted`)
    /// or new (`!is_deleted`) coordinates.
    pub fn find_line_offset(&self, is_deleted: bool, lineno: usize) -> Option<usize> {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => lines.iter().position(|meta| {
                if is_deleted {
                    meta.kind == DiffLineKind::Deleted && meta.old_lineno() == Some(lineno)
                } else {
                    meta.kind != DiffLineKind::Deleted && meta.new_lineno() == Some(lineno)
                }
            }),
            DiffHunkStorage::Sparse(sparse) => sparse.find_line_offset(is_deleted, lineno),
        }
    }

    /// Finds the closest line `(code_offset, line_distance)` to `lineno` (1-based) in either old
    /// (`is_deleted`) or new (`!is_deleted`) coordinates.
    pub fn find_closest_line_offset(
        &self,
        is_deleted: bool,
        lineno: usize,
    ) -> Option<(usize, usize)> {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => {
                let mut best: Option<(usize, usize, bool)> = None;
                for (offset, meta) in lines.iter().enumerate() {
                    let (candidate, kind_match) = if is_deleted {
                        (meta.old_lineno(), meta.kind == DiffLineKind::Deleted)
                    } else {
                        (meta.new_lineno(), meta.kind != DiffLineKind::Deleted)
                    };
                    if let Some(n) = candidate {
                        let dist = lineno.abs_diff(n);
                        let better = match best {
                            None => true,
                            Some((_, best_dist, best_kind)) => {
                                dist < best_dist || (dist == best_dist && kind_match && !best_kind)
                            }
                        };
                        if better {
                            best = Some((offset, dist, kind_match));
                            if dist == 0 && kind_match {
                                break;
                            }
                        }
                    }
                }
                best.map(|(offset, dist, _)| (offset, dist))
            }
            DiffHunkStorage::Sparse(sparse) => sparse.find_closest_line_offset(is_deleted, lineno),
        }
    }

    /// Approximate total byte size of all line strings in this hunk (used for buffer capacity hints).
    #[inline]
    pub fn estimated_text_bytes(&self) -> usize {
        match &self.storage {
            DiffHunkStorage::Flat { text, .. } => text.len(),
            DiffHunkStorage::Sparse(sparse) => sparse.estimated_text_bytes(),
        }
    }

    #[inline]
    pub fn line(&self, idx: usize) -> Option<DiffLineView<'_>> {
        match &self.storage {
            DiffHunkStorage::Flat { text, lines } => {
                let meta = lines.get(idx)?;
                let line_text = text.get(meta.text_range()).unwrap_or("");
                Some(DiffLineView {
                    kind: meta.kind,
                    text: line_text,
                    old_lineno: meta.old_lineno(),
                    new_lineno: meta.new_lineno(),
                    word_diff_ranges: meta.word_diff_ranges.as_deref().unwrap_or(&[]),
                })
            }
            DiffHunkStorage::Sparse(sparse) => sparse.line(idx),
        }
    }

    #[inline]
    pub fn line_text(&self, idx: usize) -> Option<&str> {
        match &self.storage {
            DiffHunkStorage::Flat { text, lines } => {
                let meta = lines.get(idx)?;
                text.get(meta.text_range())
            }
            DiffHunkStorage::Sparse(sparse) => sparse.line_text(idx),
        }
    }

    #[inline]
    pub fn word_diff_arc(&self, idx: usize) -> Option<Arc<[Range<usize>]>> {
        match &self.storage {
            DiffHunkStorage::Flat { lines, .. } => lines.get(idx)?.word_diff_ranges.clone(),
            DiffHunkStorage::Sparse(sparse) => sparse.word_diff_arc(idx),
        }
    }

    #[inline]
    pub fn lines(&self) -> DiffHunkLines<'_> {
        match &self.storage {
            DiffHunkStorage::Flat { text, lines } => DiffHunkLines::Flat {
                text,
                iter: lines.iter(),
            },
            DiffHunkStorage::Sparse(sparse) => DiffHunkLines::Sparse(sparse.lines()),
        }
    }

    fn materialize_flat(&self) -> (Arc<str>, Vec<DiffLineMeta>) {
        match &self.storage {
            DiffHunkStorage::Flat { text, lines } => (Arc::clone(text), lines.clone()),
            DiffHunkStorage::Sparse(sparse) => {
                let mut flat = String::with_capacity(sparse.estimated_text_bytes());
                let mut metas = Vec::with_capacity(sparse.line_count());
                for hl in sparse.lines() {
                    let start = flat.len();
                    flat.push_str(hl.text);
                    let end = flat.len();
                    metas.push(DiffLineMeta::new(
                        hl.kind,
                        start..end,
                        hl.old_lineno,
                        hl.new_lineno,
                        if hl.word_diff_ranges.is_empty() {
                            None
                        } else {
                            Some(Arc::from(hl.word_diff_ranges))
                        },
                    ));
                }
                (Arc::from(flat), metas)
            }
        }
    }

    fn ensure_flat_mut(&mut self) -> (&mut Arc<str>, &mut Vec<DiffLineMeta>) {
        if matches!(self.storage, DiffHunkStorage::Sparse(_)) {
            let (text, lines) = self.materialize_flat();
            self.storage = DiffHunkStorage::Flat { text, lines };
        }
        match &mut self.storage {
            DiffHunkStorage::Flat { text, lines } => (text, lines),
            DiffHunkStorage::Sparse(_) => unreachable!(),
        }
    }

    pub fn shift_new_lines(&mut self, delta: isize) {
        let hs = (self.new_range.start as isize + delta).max(1) as usize;
        let he = (self.new_range.end as isize + delta).max(hs as isize) as usize;
        self.new_range = hs..he;
        match &mut self.storage {
            DiffHunkStorage::Flat { lines, .. } => {
                for meta in lines {
                    meta.shift_new_lineno(delta);
                }
            }
            DiffHunkStorage::Sparse(sparse) => {
                sparse.shift_new_lines(delta);
            }
        }
    }

    pub fn prepend_unchanged_lines<'a>(
        &mut self,
        extra_bytes_hint: usize,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        new_start_lineno: usize,
        added_count: usize,
    ) {
        if let DiffHunkStorage::Sparse(sparse) = &mut self.storage {
            let collected: Vec<(&'a str, usize, usize)> = items.collect();
            if sparse.try_prepend_unchanged(
                collected.iter().copied(),
                &mut self.old_range,
                &mut self.new_range,
                new_start_lineno,
                added_count,
            ) {
                return;
            }
            self.ensure_flat_mut();
            self.prepend_unchanged_lines_flat(
                extra_bytes_hint,
                collected.into_iter(),
                new_start_lineno,
                added_count,
            );
            return;
        }
        self.prepend_unchanged_lines_flat(extra_bytes_hint, items, new_start_lineno, added_count);
    }

    fn prepend_unchanged_lines_flat<'a>(
        &mut self,
        extra_bytes_hint: usize,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        new_start_lineno: usize,
        added_count: usize,
    ) {
        let (flat_text_arc, lines) = self.ensure_flat_mut();
        let mut prefix_text = String::with_capacity(extra_bytes_hint + flat_text_arc.len());
        let mut prefix_metas = Vec::with_capacity(added_count + lines.len());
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
        prefix_text.push_str(flat_text_arc);
        for mut meta in lines.drain(..) {
            meta.shift_text_range(byte_shift);
            prefix_metas.push(meta);
        }
        *flat_text_arc = Arc::from(prefix_text);
        *lines = prefix_metas;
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
        if let DiffHunkStorage::Sparse(sparse) = &mut self.storage {
            let collected: Vec<(&'a str, usize, usize)> = items.collect();
            if sparse.try_append_unchanged(
                collected.iter().copied(),
                &mut self.old_range,
                &mut self.new_range,
                new_end_lineno,
                added_count,
            ) {
                return;
            }
            self.ensure_flat_mut();
            self.append_unchanged_lines_flat(
                extra_bytes_hint,
                collected.into_iter(),
                new_end_lineno,
                added_count,
            );
            return;
        }
        self.append_unchanged_lines_flat(extra_bytes_hint, items, new_end_lineno, added_count);
    }

    fn append_unchanged_lines_flat<'a>(
        &mut self,
        extra_bytes_hint: usize,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        new_end_lineno: usize,
        added_count: usize,
    ) {
        let (flat_text_arc, lines) = self.ensure_flat_mut();
        let mut combined_text = String::with_capacity(flat_text_arc.len() + extra_bytes_hint);
        combined_text.push_str(flat_text_arc);
        for (line_text, old_lineno, new_lineno) in items {
            let start = combined_text.len();
            combined_text.push_str(line_text);
            let end = combined_text.len();
            lines.push(DiffLineMeta::new(
                DiffLineKind::Unchanged,
                start..end,
                Some(old_lineno),
                Some(new_lineno),
                None,
            ));
        }
        *flat_text_arc = Arc::from(combined_text);
        self.new_range.end = new_end_lineno;
        self.old_range.end += added_count;
    }

    pub fn merge_with<'a>(
        h1: &DiffHunk,
        bridge: impl Iterator<Item = (&'a str, usize, usize)>,
        h2: &DiffHunk,
    ) -> DiffHunk {
        let old_range = h1.old_range.start..h2.old_range.end.max(h1.old_range.end);
        let new_range = h1.new_range.start..h2.new_range.end.max(h1.new_range.end);
        let bridge_items: Vec<(&'a str, usize, usize)> = bridge.collect();

        match (&h1.storage, &h2.storage) {
            (DiffHunkStorage::Sparse(s1), DiffHunkStorage::Sparse(s2)) => {
                if let Some(merged) = SparseHunk::merge_runs(
                    s1,
                    h1.old_range.end,
                    h1.new_range.end,
                    bridge_items.iter().copied(),
                    s2,
                ) {
                    return DiffHunk {
                        old_range,
                        new_range,
                        storage: DiffHunkStorage::Sparse(merged),
                    };
                }
            }
            (DiffHunkStorage::Sparse(s1), DiffHunkStorage::Flat { .. }) => {
                if let Some(s2) = SparseHunk::from_flat_lines(
                    s1.baseline(),
                    h2.old_range.start.saturating_sub(1),
                    h2.new_range.start.saturating_sub(1),
                    h2.lines(),
                ) && let Some(merged) = SparseHunk::merge_runs(
                    s1,
                    h1.old_range.end,
                    h1.new_range.end,
                    bridge_items.iter().copied(),
                    &s2,
                ) {
                    return DiffHunk {
                        old_range,
                        new_range,
                        storage: DiffHunkStorage::Sparse(merged),
                    };
                }
            }
            (DiffHunkStorage::Flat { .. }, DiffHunkStorage::Sparse(s2)) => {
                if let Some(s1) = SparseHunk::from_flat_lines(
                    s2.baseline(),
                    h1.old_range.start.saturating_sub(1),
                    h1.new_range.start.saturating_sub(1),
                    h1.lines(),
                ) && let Some(merged) = SparseHunk::merge_runs(
                    &s1,
                    h1.old_range.end,
                    h1.new_range.end,
                    bridge_items.iter().copied(),
                    s2,
                ) {
                    return DiffHunk {
                        old_range,
                        new_range,
                        storage: DiffHunkStorage::Sparse(merged),
                    };
                }
            }
            (DiffHunkStorage::Flat { .. }, DiffHunkStorage::Flat { .. }) => {}
        }

        let (t1, m1) = h1.materialize_flat();
        let (t2, m2) = h2.materialize_flat();
        let mut combined_text = String::with_capacity(t1.len() + t2.len() + 128);
        let mut combined_metas = Vec::with_capacity(m1.len() + m2.len() + bridge_items.len() + 4);

        combined_text.push_str(&t1);
        combined_metas.extend(m1);

        for (line_text, old_lineno, new_lineno) in bridge_items {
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
        combined_text.push_str(&t2);
        for mut meta in m2 {
            meta.shift_text_range(h2_shift);
            combined_metas.push(meta);
        }

        DiffHunk {
            old_range,
            new_range,
            storage: DiffHunkStorage::Flat {
                text: Arc::from(combined_text),
                lines: combined_metas,
            },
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
