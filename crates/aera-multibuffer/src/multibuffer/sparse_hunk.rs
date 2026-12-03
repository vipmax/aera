use super::buffer::{BaselineLines, Buffer};
use super::excerpt::{DiffLineKind, DiffLineMeta, DiffLineView};
use crate::text_diff::compute_imara_diff_from_slices;
use crate::word_diff::process_word_diffs_flat;
use std::ops::Range;
use std::sync::Arc;

const LOCAL_DIFF_CONTEXT_LINES: usize = 2;

#[inline]
fn shift_u32(val: u32, delta: isize) -> u32 {
    let shifted = val as isize + delta;
    debug_assert!(shifted >= 0);
    shifted.max(0) as u32
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditedCluster {
    old_len: u32,
    new_len: u32,
    additions: u32,
    deletions: u32,
    text: Arc<str>,
    /// Line metadata where `old_lineno` and `new_lineno` are stored 0-based RELATIVE
    /// to the enclosing [`SparseRun`]'s `old_start` and `new_start`.
    lines: Vec<DiffLineMeta>,
}

impl EditedCluster {
    fn from_slices(old_lines: &[&str], new_lines: &[&str]) -> Self {
        let total_bytes: usize = old_lines
            .iter()
            .chain(new_lines.iter())
            .map(|s| s.len())
            .sum();
        let mut flat_text = String::with_capacity(total_bytes);
        let mut metas = Vec::with_capacity(old_lines.len() + new_lines.len());

        for (i, line) in old_lines.iter().enumerate() {
            let start = flat_text.len();
            flat_text.push_str(line);
            let end = flat_text.len();
            metas.push(DiffLineMeta::new(
                DiffLineKind::Deleted,
                start..end,
                Some(i),
                None,
                None,
            ));
        }

        for (i, line) in new_lines.iter().enumerate() {
            let start = flat_text.len();
            flat_text.push_str(line);
            let end = flat_text.len();
            metas.push(DiffLineMeta::new(
                DiffLineKind::Added,
                start..end,
                None,
                Some(i),
                None,
            ));
        }

        process_word_diffs_flat(&flat_text, &mut metas);
        Self {
            old_len: u32::try_from(old_lines.len()).unwrap_or(u32::MAX),
            new_len: u32::try_from(new_lines.len()).unwrap_or(u32::MAX),
            additions: u32::try_from(new_lines.len()).unwrap_or(u32::MAX),
            deletions: u32::try_from(old_lines.len()).unwrap_or(u32::MAX),
            text: Arc::from(flat_text),
            lines: metas,
        }
    }

    #[inline]
    fn single_replacement(old_line: &str, new_line: &str) -> Self {
        Self::from_slices(&[old_line], &[new_line])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SparseRunKind {
    Unchanged { len: u32 },
    Edited(Arc<EditedCluster>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SparseRun {
    code_offset: usize,
    editable_offset: usize,
    old_start: u32,
    new_start: u32,
    kind: SparseRunKind,
}

impl SparseRun {
    #[inline]
    fn unchanged(
        code_offset: usize,
        editable_offset: usize,
        old_start: usize,
        new_start: usize,
        len: usize,
    ) -> Self {
        Self {
            code_offset,
            editable_offset,
            old_start: u32::try_from(old_start).unwrap_or(u32::MAX),
            new_start: u32::try_from(new_start).unwrap_or(u32::MAX),
            kind: SparseRunKind::Unchanged {
                len: u32::try_from(len).unwrap_or(u32::MAX),
            },
        }
    }

    #[inline]
    fn edited(
        code_offset: usize,
        editable_offset: usize,
        old_start: usize,
        new_start: usize,
        cluster: EditedCluster,
    ) -> Self {
        Self {
            code_offset,
            editable_offset,
            old_start: u32::try_from(old_start).unwrap_or(u32::MAX),
            new_start: u32::try_from(new_start).unwrap_or(u32::MAX),
            kind: SparseRunKind::Edited(Arc::new(cluster)),
        }
    }

    #[inline]
    fn is_unchanged(&self) -> bool {
        matches!(self.kind, SparseRunKind::Unchanged { .. })
    }

    #[inline]
    fn is_edited(&self) -> bool {
        matches!(self.kind, SparseRunKind::Edited(_))
    }

    #[inline]
    fn line_count(&self) -> usize {
        match &self.kind {
            SparseRunKind::Unchanged { len } => *len as usize,
            SparseRunKind::Edited(c) => c.lines.len(),
        }
    }

    #[inline]
    fn old_len(&self) -> usize {
        match &self.kind {
            SparseRunKind::Unchanged { len } => *len as usize,
            SparseRunKind::Edited(c) => c.old_len as usize,
        }
    }

    #[inline]
    fn editable_len(&self) -> usize {
        match &self.kind {
            SparseRunKind::Unchanged { len } => *len as usize,
            SparseRunKind::Edited(c) => c.new_len as usize,
        }
    }

    #[inline]
    fn additions(&self) -> usize {
        match &self.kind {
            SparseRunKind::Unchanged { .. } => 0,
            SparseRunKind::Edited(c) => c.additions as usize,
        }
    }

    #[inline]
    fn deletions(&self) -> usize {
        match &self.kind {
            SparseRunKind::Unchanged { .. } => 0,
            SparseRunKind::Edited(c) => c.deletions as usize,
        }
    }

    #[inline]
    fn old_end(&self) -> usize {
        self.old_start as usize + self.old_len()
    }

    #[inline]
    fn new_end(&self) -> usize {
        self.new_start as usize + self.editable_len()
    }

    #[inline]
    fn code_end(&self) -> usize {
        self.code_offset + self.line_count()
    }

    #[inline]
    fn editable_end(&self) -> usize {
        self.editable_offset + self.editable_len()
    }

    #[inline]
    fn line<'a>(&'a self, baseline: &'a BaselineLines, local_idx: usize) -> DiffLineView<'a> {
        match &self.kind {
            SparseRunKind::Unchanged { .. } => {
                let row0 = self.old_start as usize + local_idx;
                DiffLineView {
                    kind: DiffLineKind::Unchanged,
                    text: baseline.line(row0).unwrap_or(""),
                    old_lineno: Some(row0 + 1),
                    new_lineno: Some(self.new_start as usize + local_idx + 1),
                    word_diff_ranges: &[],
                }
            }
            SparseRunKind::Edited(cluster) => {
                let meta = &cluster.lines[local_idx];
                DiffLineView {
                    kind: meta.kind,
                    text: cluster.text.get(meta.text_range()).unwrap_or(""),
                    old_lineno: meta
                        .old_lineno()
                        .map(|rel| self.old_start as usize + rel + 1),
                    new_lineno: meta
                        .new_lineno()
                        .map(|rel| self.new_start as usize + rel + 1),
                    word_diff_ranges: meta.word_diff_ranges.as_deref().unwrap_or(&[]),
                }
            }
        }
    }

    #[inline]
    fn line_text<'a>(&'a self, baseline: &'a BaselineLines, local_idx: usize) -> Option<&'a str> {
        match &self.kind {
            SparseRunKind::Unchanged { len } => {
                if local_idx < *len as usize {
                    baseline.line(self.old_start as usize + local_idx)
                } else {
                    None
                }
            }
            SparseRunKind::Edited(cluster) => {
                let meta = cluster.lines.get(local_idx)?;
                cluster.text.get(meta.text_range())
            }
        }
    }

    #[inline]
    fn word_diff_arc(&self, local_idx: usize) -> Option<Arc<[Range<usize>]>> {
        match &self.kind {
            SparseRunKind::Unchanged { .. } => None,
            SparseRunKind::Edited(cluster) => {
                cluster.lines.get(local_idx)?.word_diff_ranges.clone()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SparseEditOutcome {
    Updated,
    CollapsedToBaseline,
}

#[derive(Debug, Clone)]
pub(crate) struct SparseHunk {
    baseline: BaselineLines,
    runs: Vec<SparseRun>,
    total_lines: usize,
    total_editable: usize,
    additions: usize,
    deletions: usize,
    estimated_edited_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct SparseHunkLines<'a> {
    baseline: &'a BaselineLines,
    runs: &'a [SparseRun],
    front_run: usize,
    front_offset: usize,
    back_run: usize,
    back_end_offset: usize,
    remaining: usize,
}

impl<'a> Iterator for SparseHunkLines<'a> {
    type Item = DiffLineView<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        while self.front_offset >= self.runs[self.front_run].line_count() {
            self.front_run += 1;
            self.front_offset = 0;
        }
        let item = self.runs[self.front_run].line(self.baseline, self.front_offset);
        self.front_offset += 1;
        self.remaining -= 1;
        Some(item)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl DoubleEndedIterator for SparseHunkLines<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        while self.back_end_offset == 0 {
            self.back_run -= 1;
            self.back_end_offset = self.runs[self.back_run].line_count();
        }
        self.back_end_offset -= 1;
        self.remaining -= 1;
        Some(self.runs[self.back_run].line(self.baseline, self.back_end_offset))
    }
}

impl ExactSizeIterator for SparseHunkLines<'_> {
    #[inline]
    fn len(&self) -> usize {
        self.remaining
    }
}

impl std::iter::FusedIterator for SparseHunkLines<'_> {}

fn push_coalesced_run(runs: &mut Vec<SparseRun>, run: SparseRun) {
    if run.line_count() == 0 {
        return;
    }
    if let Some(last) = runs.last_mut()
        && let (
            SparseRunKind::Unchanged { len: prev_len },
            SparseRunKind::Unchanged { len: cur_len },
        ) = (&mut last.kind, &run.kind)
        && last.old_start + *prev_len == run.old_start
        && last.new_start + *prev_len == run.new_start
    {
        *prev_len += *cur_len;
        return;
    }
    runs.push(run);
}

fn diff_window_to_runs(
    baseline: &BaselineLines,
    old_range: Range<usize>,
    buf: &Buffer,
    new_range: Range<usize>,
) -> Vec<SparseRun> {
    let mut runs = Vec::new();
    let min_len = old_range.len().min(new_range.len());

    let mut prefix = 0usize;
    while prefix < min_len
        && baseline.line(old_range.start + prefix) == buf.line(new_range.start + prefix)
    {
        prefix += 1;
    }

    let max_suffix = min_len - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix
        && baseline.line(old_range.end - 1 - suffix) == buf.line(new_range.end - 1 - suffix)
    {
        suffix += 1;
    }

    if prefix > 0 {
        push_coalesced_run(
            &mut runs,
            SparseRun::unchanged(0, 0, old_range.start, new_range.start, prefix),
        );
    }

    let mid_old = (old_range.start + prefix)..(old_range.end - suffix);
    let mid_new = (new_range.start + prefix)..(new_range.end - suffix);

    if !mid_old.is_empty() || !mid_new.is_empty() {
        if mid_old.len() <= 1 && mid_new.len() <= 1 {
            let old_slice: [&str; 1];
            let old_lines: &[&str] = if mid_old.is_empty() {
                &[]
            } else {
                old_slice = [baseline.line(mid_old.start).unwrap_or("")];
                &old_slice
            };
            let new_slice: [&str; 1];
            let new_lines: &[&str] = if mid_new.is_empty() {
                &[]
            } else {
                new_slice = [buf.line(mid_new.start).unwrap_or("")];
                &new_slice
            };
            let cluster = EditedCluster::from_slices(old_lines, new_lines);
            push_coalesced_run(
                &mut runs,
                SparseRun::edited(0, 0, mid_old.start, mid_new.start, cluster),
            );
        } else {
            let old_vec: Vec<&str> = mid_old
                .clone()
                .map(|r| baseline.line(r).unwrap_or(""))
                .collect();
            let new_vec: Vec<&str> = mid_new.clone().map(|r| buf.line(r).unwrap_or("")).collect();
            let (input, diff) = compute_imara_diff_from_slices(&old_vec, &new_vec);

            let mut cur_old = 0usize;
            let mut cur_new = 0usize;
            for hunk in diff.hunks() {
                let b_start = hunk.before.start as usize;
                let b_end = hunk.before.end as usize;
                let a_start = hunk.after.start as usize;
                let a_end = hunk.after.end as usize;

                let common_len = (b_start - cur_old).min(a_start - cur_new);
                if common_len > 0 {
                    push_coalesced_run(
                        &mut runs,
                        SparseRun::unchanged(
                            0,
                            0,
                            mid_old.start + cur_old,
                            mid_new.start + cur_new,
                            common_len,
                        ),
                    );
                    cur_old += common_len;
                    cur_new += common_len;
                }
                if cur_old < b_start || cur_new < a_start {
                    let cluster = EditedCluster::from_slices(
                        &old_vec[cur_old..b_start],
                        &new_vec[cur_new..a_start],
                    );
                    push_coalesced_run(
                        &mut runs,
                        SparseRun::edited(
                            0,
                            0,
                            mid_old.start + cur_old,
                            mid_new.start + cur_new,
                            cluster,
                        ),
                    );
                }

                let cluster =
                    EditedCluster::from_slices(&old_vec[b_start..b_end], &new_vec[a_start..a_end]);
                push_coalesced_run(
                    &mut runs,
                    SparseRun::edited(
                        0,
                        0,
                        mid_old.start + b_start,
                        mid_new.start + a_start,
                        cluster,
                    ),
                );
                cur_old = b_end;
                cur_new = a_end;
            }

            let tail_common = (old_vec.len() - cur_old).min(new_vec.len() - cur_new);
            if tail_common > 0 {
                push_coalesced_run(
                    &mut runs,
                    SparseRun::unchanged(
                        0,
                        0,
                        mid_old.start + cur_old,
                        mid_new.start + cur_new,
                        tail_common,
                    ),
                );
                cur_old += tail_common;
                cur_new += tail_common;
            }
            if cur_old < old_vec.len() || cur_new < new_vec.len() {
                let cluster = EditedCluster::from_slices(&old_vec[cur_old..], &new_vec[cur_new..]);
                push_coalesced_run(
                    &mut runs,
                    SparseRun::edited(
                        0,
                        0,
                        mid_old.start + cur_old,
                        mid_new.start + cur_new,
                        cluster,
                    ),
                );
            }
            let _ = input;
        }
    }

    if suffix > 0 {
        push_coalesced_run(
            &mut runs,
            SparseRun::unchanged(0, 0, old_range.end - suffix, new_range.end - suffix, suffix),
        );
    }

    runs
}

impl SparseHunk {
    fn from_runs(baseline: BaselineLines, runs: Vec<SparseRun>) -> Self {
        let mut hunk = Self {
            baseline,
            runs,
            total_lines: 0,
            total_editable: 0,
            additions: 0,
            deletions: 0,
            estimated_edited_bytes: 0,
        };
        hunk.recompute_metadata();
        hunk
    }

    fn recompute_metadata(&mut self) {
        let mut code_offset = 0usize;
        let mut editable_offset = 0usize;
        let mut additions = 0usize;
        let mut deletions = 0usize;
        let mut edited_bytes = 0usize;

        for run in &mut self.runs {
            run.code_offset = code_offset;
            run.editable_offset = editable_offset;
            code_offset += run.line_count();
            editable_offset += run.editable_len();
            additions += run.additions();
            deletions += run.deletions();
            if let SparseRunKind::Edited(ref c) = run.kind {
                edited_bytes += c.text.len();
            }
        }

        self.total_lines = code_offset;
        self.total_editable = editable_offset;
        self.additions = additions;
        self.deletions = deletions;
        self.estimated_edited_bytes = edited_bytes;
    }

    fn coalesce_runs(&mut self) {
        if self.runs.len() <= 1 {
            return;
        }
        let mut merged = Vec::with_capacity(self.runs.len());
        for run in self.runs.drain(..) {
            push_coalesced_run(&mut merged, run);
        }
        self.runs = merged;
    }

    pub(crate) fn from_full_diff(buf: &Buffer) -> (Self, Range<usize>, Range<usize>) {
        let baseline = buf.baseline().clone();
        let old_len = baseline.len();
        let new_len = buf.line_count();
        let runs = diff_window_to_runs(&baseline, 0..old_len, buf, 0..new_len);
        (
            Self::from_runs(baseline, runs),
            1..(old_len + 1),
            1..(new_len + 1),
        )
    }

    /// Builds a [`SparseHunk`] from the first edit on an initially clean full-file buffer
    /// without scanning untouched lines.
    ///
    /// Returns `None` if the edited lines still match `baseline`.
    pub(crate) fn from_first_edit(
        buf: &Buffer,
        pre_old_start_row: usize,
        pre_old_end_row: usize,
        post_new_end_row: usize,
        line_delta: isize,
    ) -> Option<(Self, Range<usize>, Range<usize>)> {
        let baseline = buf.baseline();
        let old_len = baseline.len();
        let new_len = buf.line_count();
        let pre_buf_len = new_len as isize - line_delta;
        if pre_buf_len != old_len as isize {
            let (hunk, old_r, new_r) = Self::from_full_diff(buf);
            if hunk.is_clean_unchanged() {
                return None;
            }
            return Some((hunk, old_r, new_r));
        }

        // Single-line no-delta fast path: zero `imara_diff`, zero file scan.
        if line_delta == 0 && pre_old_start_row == pre_old_end_row && pre_old_start_row < new_len {
            let old_line = baseline.line(pre_old_start_row).unwrap_or("");
            let new_line = buf.line(pre_old_start_row).unwrap_or("");
            if old_line == new_line {
                return None;
            }
            let mut runs = Vec::with_capacity(3);
            if pre_old_start_row > 0 {
                runs.push(SparseRun::unchanged(0, 0, 0, 0, pre_old_start_row));
            }
            runs.push(SparseRun::edited(
                0,
                0,
                pre_old_start_row,
                pre_old_start_row,
                EditedCluster::single_replacement(old_line, new_line),
            ));
            let tail_start = pre_old_start_row + 1;
            if tail_start < new_len {
                runs.push(SparseRun::unchanged(
                    0,
                    0,
                    tail_start,
                    tail_start,
                    new_len - tail_start,
                ));
            }
            return Some((
                Self::from_runs(baseline.clone(), runs),
                1..(old_len + 1),
                1..(new_len + 1),
            ));
        }

        // Local window with context around the edit.
        let win_start = pre_old_start_row
            .saturating_sub(LOCAL_DIFF_CONTEXT_LINES)
            .min(old_len);
        let win_old_end = if old_len == 0 {
            0
        } else {
            (pre_old_end_row + 1 + LOCAL_DIFF_CONTEXT_LINES).min(old_len)
        };
        let win_new_end = if new_len == 0 {
            0
        } else {
            (post_new_end_row + 1 + LOCAL_DIFF_CONTEXT_LINES).min(new_len)
        };

        let mid_runs = diff_window_to_runs(
            baseline,
            win_start..win_old_end,
            buf,
            win_start..win_new_end,
        );
        if mid_runs.iter().all(SparseRun::is_unchanged) {
            return None;
        }

        let mut runs = Vec::with_capacity(mid_runs.len() + 2);
        if win_start > 0 {
            push_coalesced_run(&mut runs, SparseRun::unchanged(0, 0, 0, 0, win_start));
        }
        for r in mid_runs {
            push_coalesced_run(&mut runs, r);
        }
        if win_old_end < old_len || win_new_end < new_len {
            let tail_len = old_len - win_old_end;
            debug_assert_eq!(tail_len, new_len - win_new_end);
            push_coalesced_run(
                &mut runs,
                SparseRun::unchanged(0, 0, win_old_end, win_new_end, tail_len),
            );
        }

        Some((
            Self::from_runs(baseline.clone(), runs),
            1..(old_len + 1),
            1..(new_len + 1),
        ))
    }

    pub(crate) fn from_flat_lines<'a>(
        baseline: &BaselineLines,
        old_start_row: usize,
        new_start_row: usize,
        lines: impl Iterator<Item = DiffLineView<'a>>,
    ) -> Option<Self> {
        let mut runs = Vec::new();
        let mut cur_old = old_start_row;
        let mut cur_new = new_start_row;
        let mut pending_del: Vec<&'a str> = Vec::new();
        let mut pending_add: Vec<&'a str> = Vec::new();

        let flush_edited = |runs: &mut Vec<SparseRun>,
                            cur_old: &mut usize,
                            cur_new: &mut usize,
                            del: &mut Vec<&'a str>,
                            add: &mut Vec<&'a str>| {
            if del.is_empty() && add.is_empty() {
                return;
            }
            let cluster = EditedCluster::from_slices(del, add);
            push_coalesced_run(runs, SparseRun::edited(0, 0, *cur_old, *cur_new, cluster));
            *cur_old += del.len();
            *cur_new += add.len();
            del.clear();
            add.clear();
        };

        for hl in lines {
            match hl.kind {
                DiffLineKind::Header => return None,
                DiffLineKind::Unchanged => {
                    flush_edited(
                        &mut runs,
                        &mut cur_old,
                        &mut cur_new,
                        &mut pending_del,
                        &mut pending_add,
                    );
                    if hl.old_lineno != Some(cur_old + 1)
                        || hl.new_lineno != Some(cur_new + 1)
                        || baseline.line(cur_old) != Some(hl.text)
                    {
                        return None;
                    }
                    push_coalesced_run(&mut runs, SparseRun::unchanged(0, 0, cur_old, cur_new, 1));
                    cur_old += 1;
                    cur_new += 1;
                }
                DiffLineKind::Deleted => {
                    if !pending_add.is_empty() {
                        flush_edited(
                            &mut runs,
                            &mut cur_old,
                            &mut cur_new,
                            &mut pending_del,
                            &mut pending_add,
                        );
                    }
                    let del_old_row = cur_old + pending_del.len();
                    if hl.old_lineno != Some(del_old_row + 1)
                        || baseline.line(del_old_row) != Some(hl.text)
                    {
                        return None;
                    }
                    pending_del.push(hl.text);
                }
                DiffLineKind::Added => {
                    let add_new_row = cur_new + pending_add.len();
                    if hl.new_lineno != Some(add_new_row + 1) {
                        return None;
                    }
                    pending_add.push(hl.text);
                }
            }
        }

        flush_edited(
            &mut runs,
            &mut cur_old,
            &mut cur_new,
            &mut pending_del,
            &mut pending_add,
        );

        Some(Self::from_runs(baseline.clone(), runs))
    }

    #[inline]
    pub(crate) fn baseline(&self) -> &BaselineLines {
        &self.baseline
    }

    #[inline]
    pub(crate) fn is_clean_unchanged(&self) -> bool {
        self.additions == 0 && self.deletions == 0
    }

    #[inline]
    pub(crate) fn line_count(&self) -> usize {
        self.total_lines
    }

    #[inline]
    pub(crate) fn editable_line_count(&self) -> usize {
        self.total_editable
    }

    #[inline]
    pub(crate) fn diff_counts(&self) -> (usize, usize) {
        (self.additions, self.deletions)
    }

    #[inline]
    pub(crate) fn estimated_text_bytes(&self) -> usize {
        // Only edited bytes are known in O(1); unchanged lines average ~40 bytes.
        let unchanged_lines = self
            .total_lines
            .saturating_sub(self.additions + self.deletions);
        self.estimated_edited_bytes + unchanged_lines * 40
    }

    pub(crate) fn editable_lines_before(&self, idx: usize) -> usize {
        let idx = idx.min(self.total_lines);
        if idx == self.total_lines {
            return self.total_editable;
        }
        let run_idx = self.runs.partition_point(|r| r.code_end() <= idx);
        let Some(run) = self.runs.get(run_idx) else {
            return self.total_editable;
        };
        let local = idx - run.code_offset;
        match &run.kind {
            SparseRunKind::Unchanged { .. } => run.editable_offset + local,
            SparseRunKind::Edited(c) => {
                let extra = c.lines[..local]
                    .iter()
                    .filter(|m| m.kind != DiffLineKind::Deleted)
                    .count();
                run.editable_offset + extra
            }
        }
    }

    pub(crate) fn nth_editable_code_offset(&self, target_editable_offset: usize) -> Option<usize> {
        if target_editable_offset >= self.total_editable {
            return None;
        }
        let run_idx = self
            .runs
            .partition_point(|r| r.editable_end() <= target_editable_offset);
        let run = self.runs.get(run_idx)?;
        let rel = target_editable_offset - run.editable_offset;
        match &run.kind {
            SparseRunKind::Unchanged { .. } => Some(run.code_offset + rel),
            SparseRunKind::Edited(c) => {
                let mut seen = 0usize;
                for (i, meta) in c.lines.iter().enumerate() {
                    if meta.kind != DiffLineKind::Deleted {
                        if seen == rel {
                            return Some(run.code_offset + i);
                        }
                        seen += 1;
                    }
                }
                None
            }
        }
    }

    #[inline]
    pub(crate) fn line(&self, idx: usize) -> Option<DiffLineView<'_>> {
        if idx >= self.total_lines {
            return None;
        }
        let run_idx = self.runs.partition_point(|r| r.code_end() <= idx);
        let run = self.runs.get(run_idx)?;
        Some(run.line(&self.baseline, idx - run.code_offset))
    }

    #[inline]
    pub(crate) fn line_text(&self, idx: usize) -> Option<&str> {
        if idx >= self.total_lines {
            return None;
        }
        let run_idx = self.runs.partition_point(|r| r.code_end() <= idx);
        let run = self.runs.get(run_idx)?;
        run.line_text(&self.baseline, idx - run.code_offset)
    }

    #[inline]
    pub(crate) fn word_diff_arc(&self, idx: usize) -> Option<Arc<[Range<usize>]>> {
        if idx >= self.total_lines {
            return None;
        }
        let run_idx = self.runs.partition_point(|r| r.code_end() <= idx);
        let run = self.runs.get(run_idx)?;
        run.word_diff_arc(idx - run.code_offset)
    }

    #[inline]
    pub(crate) fn lines(&self) -> SparseHunkLines<'_> {
        let back_run = self.runs.len().saturating_sub(1);
        let back_end_offset = self.runs.last().map_or(0, SparseRun::line_count);
        SparseHunkLines {
            baseline: &self.baseline,
            runs: &self.runs,
            front_run: 0,
            front_offset: 0,
            back_run,
            back_end_offset,
            remaining: self.total_lines,
        }
    }

    pub(crate) fn find_line_offset(&self, is_deleted: bool, lineno: usize) -> Option<usize> {
        let row0 = lineno.checked_sub(1)?;
        if is_deleted {
            let run_idx = self.runs.partition_point(|r| r.old_end() <= row0);
            let run = self.runs.get(run_idx)?;
            if row0 < run.old_start as usize {
                return None;
            }
            match &run.kind {
                SparseRunKind::Unchanged { .. } => None,
                SparseRunKind::Edited(c) => {
                    let target_rel = row0 - run.old_start as usize;
                    c.lines
                        .iter()
                        .position(|m| {
                            m.kind == DiffLineKind::Deleted && m.old_lineno() == Some(target_rel)
                        })
                        .map(|i| run.code_offset + i)
                }
            }
        } else {
            let run_idx = self.runs.partition_point(|r| r.new_end() <= row0);
            let run = self.runs.get(run_idx)?;
            if row0 < run.new_start as usize {
                return None;
            }
            let target_rel = row0 - run.new_start as usize;
            match &run.kind {
                SparseRunKind::Unchanged { .. } => Some(run.code_offset + target_rel),
                SparseRunKind::Edited(c) => c
                    .lines
                    .iter()
                    .position(|m| {
                        m.kind != DiffLineKind::Deleted && m.new_lineno() == Some(target_rel)
                    })
                    .map(|i| run.code_offset + i),
            }
        }
    }

    /// Finds the closest line `(code_offset, line_distance)` to `lineno` (1-based) in either old
    /// (`is_deleted`) or new (`!is_deleted`) coordinates in `O(log R)`.
    pub(crate) fn find_closest_line_offset(
        &self,
        is_deleted: bool,
        lineno: usize,
    ) -> Option<(usize, usize)> {
        if self.runs.is_empty() || self.total_lines == 0 {
            return None;
        }
        let row0 = lineno.saturating_sub(1);
        let mut best: Option<(usize, usize)> = None;
        let mut consider = |offset: usize, dist: usize| {
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((offset, dist));
            }
        };

        let eval_run = |run: &SparseRun, consider: &mut dyn FnMut(usize, usize)| {
            if is_deleted {
                match &run.kind {
                    SparseRunKind::Unchanged { len } => {
                        let len = *len as usize;
                        if len == 0 {
                            return;
                        }
                        let start = run.old_start as usize + 1;
                        let end = run.old_start as usize + len;
                        let clamped = lineno.clamp(start, end);
                        let local_idx = clamped - start;
                        consider(run.code_offset + local_idx, lineno.abs_diff(clamped));
                    }
                    SparseRunKind::Edited(c) => {
                        for (i, meta) in c.lines.iter().enumerate() {
                            if let Some(rel) = meta.old_lineno() {
                                let actual = run.old_start as usize + rel + 1;
                                consider(run.code_offset + i, lineno.abs_diff(actual));
                            }
                        }
                    }
                }
            } else {
                match &run.kind {
                    SparseRunKind::Unchanged { len } => {
                        let len = *len as usize;
                        if len == 0 {
                            return;
                        }
                        let start = run.new_start as usize + 1;
                        let end = run.new_start as usize + len;
                        let clamped = lineno.clamp(start, end);
                        let local_idx = clamped - start;
                        consider(run.code_offset + local_idx, lineno.abs_diff(clamped));
                    }
                    SparseRunKind::Edited(c) => {
                        for (i, meta) in c.lines.iter().enumerate() {
                            if meta.kind != DiffLineKind::Deleted
                                && let Some(rel) = meta.new_lineno()
                            {
                                let actual = run.new_start as usize + rel + 1;
                                consider(run.code_offset + i, lineno.abs_diff(actual));
                            }
                        }
                    }
                }
            }
        };

        if is_deleted {
            let run_idx = self.runs.partition_point(|r| r.old_end() <= row0);
            if let Some(prev_idx) = self.runs[..run_idx].iter().rposition(|r| r.old_len() > 0) {
                eval_run(&self.runs[prev_idx], &mut consider);
            }
            if let Some(rel_next) = self.runs[run_idx..].iter().position(|r| r.old_len() > 0) {
                eval_run(&self.runs[run_idx + rel_next], &mut consider);
            }
        } else {
            let run_idx = self.runs.partition_point(|r| r.new_end() <= row0);
            if let Some(prev_idx) = self.runs[..run_idx]
                .iter()
                .rposition(|r| r.editable_len() > 0)
            {
                eval_run(&self.runs[prev_idx], &mut consider);
            }
            if let Some(rel_next) = self.runs[run_idx..]
                .iter()
                .position(|r| r.editable_len() > 0)
            {
                eval_run(&self.runs[run_idx + rel_next], &mut consider);
            }
        }

        best
    }

    pub(crate) fn shift_new_lines(&mut self, delta: isize) {
        if delta == 0 {
            return;
        }
        for run in &mut self.runs {
            run.new_start = shift_u32(run.new_start, delta);
        }
    }

    pub(crate) fn try_prepend_unchanged<'a>(
        &mut self,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        old_range: &mut Range<usize>,
        new_range: &mut Range<usize>,
        new_start_lineno: usize,
        added_count: usize,
    ) -> bool {
        if added_count == 0 {
            return true;
        }
        let old_start_0 = old_range.start.saturating_sub(1);
        if old_start_0 < added_count {
            return false;
        }
        let expected_old_start = old_start_0 - added_count;
        let expected_new_start = new_start_lineno.saturating_sub(1);
        let mut count = 0usize;
        for (idx, (text, old_num, new_num)) in items.enumerate() {
            if old_num != expected_old_start + idx + 1
                || new_num != expected_new_start + idx + 1
                || self.baseline.line(expected_old_start + idx) != Some(text)
            {
                return false;
            }
            count += 1;
        }
        if count != added_count {
            return false;
        }

        if let Some(first) = self.runs.first_mut()
            && let SparseRunKind::Unchanged { len } = &mut first.kind
            && first.old_start as usize == old_start_0
            && first.new_start as usize == expected_new_start + added_count
        {
            first.old_start = expected_old_start as u32;
            first.new_start = expected_new_start as u32;
            *len += added_count as u32;
        } else {
            self.runs.insert(
                0,
                SparseRun::unchanged(0, 0, expected_old_start, expected_new_start, added_count),
            );
        }

        old_range.start = expected_old_start + 1;
        new_range.start = new_start_lineno;
        self.recompute_metadata();
        true
    }

    pub(crate) fn try_append_unchanged<'a>(
        &mut self,
        items: impl Iterator<Item = (&'a str, usize, usize)>,
        old_range: &mut Range<usize>,
        new_range: &mut Range<usize>,
        new_end_lineno: usize,
        added_count: usize,
    ) -> bool {
        if added_count == 0 {
            return true;
        }
        let old_end_0 = old_range.end.saturating_sub(1);
        let new_end_0 = new_range.end.saturating_sub(1);
        if old_end_0 + added_count > self.baseline.len() {
            return false;
        }
        let mut count = 0usize;
        for (idx, (text, old_num, new_num)) in items.enumerate() {
            if old_num != old_end_0 + idx + 1
                || new_num != new_end_0 + idx + 1
                || self.baseline.line(old_end_0 + idx) != Some(text)
            {
                return false;
            }
            count += 1;
        }
        if count != added_count {
            return false;
        }

        if let Some(last) = self.runs.last_mut()
            && let SparseRunKind::Unchanged { len } = &mut last.kind
            && last.old_start as usize + *len as usize == old_end_0
            && last.new_start as usize + *len as usize == new_end_0
        {
            *len += added_count as u32;
        } else {
            self.runs.push(SparseRun::unchanged(
                0,
                0,
                old_end_0,
                new_end_0,
                added_count,
            ));
        }

        old_range.end += added_count;
        new_range.end = new_end_lineno;
        self.recompute_metadata();
        true
    }

    pub(crate) fn merge_runs<'a>(
        h1: &Self,
        h1_old_end: usize,
        h1_new_end: usize,
        bridge: impl Iterator<Item = (&'a str, usize, usize)>,
        h2: &Self,
    ) -> Option<Self> {
        if !h1.baseline.shares_storage_with(&h2.baseline) {
            return None;
        }
        let base_old = h1_old_end.saturating_sub(1);
        let base_new = h1_new_end.saturating_sub(1);
        if let Some(last) = h1.runs.last()
            && (last.old_end() != base_old || last.new_end() != base_new)
        {
            return None;
        }

        let mut runs = Vec::with_capacity(h1.runs.len() + h2.runs.len() + 1);
        for r in &h1.runs {
            push_coalesced_run(&mut runs, r.clone());
        }

        let mut bridge_len = 0usize;
        for (idx, (text, old_num, new_num)) in bridge.enumerate() {
            let cur_old = base_old + idx;
            let cur_new = base_new + idx;
            if old_num != cur_old + 1
                || new_num != cur_new + 1
                || h1.baseline.line(cur_old) != Some(text)
            {
                return None;
            }
            bridge_len += 1;
        }

        let expected_h2_old = base_old + bridge_len;
        let expected_h2_new = base_new + bridge_len;
        if let Some(first) = h2.runs.first()
            && (first.old_start as usize != expected_h2_old
                || first.new_start as usize != expected_h2_new)
        {
            return None;
        }

        if bridge_len > 0 {
            push_coalesced_run(
                &mut runs,
                SparseRun::unchanged(0, 0, base_old, base_new, bridge_len),
            );
        }

        for r in &h2.runs {
            push_coalesced_run(&mut runs, r.clone());
        }
        Some(Self::from_runs(h1.baseline.clone(), runs))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_edit(
        &mut self,
        buf: &Buffer,
        hunk_old_range: &Range<usize>,
        hunk_new_range: &mut Range<usize>,
        pre_old_start_row: usize,
        pre_old_end_row: usize,
        post_new_end_row: usize,
        new_ex_range: Range<usize>,
    ) -> SparseEditOutcome {
        let hunk_old_start_0 = hunk_old_range.start.saturating_sub(1);
        let hunk_old_end_0 = hunk_old_range.end.saturating_sub(1);
        let hunk_new_start_0 = hunk_new_range.start.saturating_sub(1);
        let old_total_editable = self.total_editable;
        let new_total_editable = new_ex_range.len();
        let actual_delta: isize = new_total_editable as isize - old_total_editable as isize;
        let hunk_pre_new_end_0 = hunk_new_start_0 + old_total_editable;

        // Safety fallback if an edit spanned outside this hunk's start boundary.
        if self.runs.is_empty() || pre_old_start_row < hunk_new_start_0 {
            self.runs = diff_window_to_runs(
                &self.baseline,
                hunk_old_start_0..hunk_old_end_0,
                buf,
                new_ex_range.clone(),
            );
            *hunk_new_range = (new_ex_range.start + 1)..(new_ex_range.end + 1);
            self.recompute_metadata();
            return if self.is_clean_unchanged() {
                SparseEditOutcome::CollapsedToBaseline
            } else {
                SparseEditOutcome::Updated
            };
        }

        let pre_start = pre_old_start_row.min(hunk_pre_new_end_0);
        let pre_end = if old_total_editable == 0 {
            pre_start
        } else {
            (pre_old_end_row + 1).clamp(pre_start, hunk_pre_new_end_0)
        };
        let post_end = if new_total_editable == 0 {
            pre_start
        } else {
            (post_new_end_row + 1).clamp(pre_start, new_ex_range.end)
        };

        if (post_end as isize - pre_end as isize) != actual_delta {
            self.runs = diff_window_to_runs(
                &self.baseline,
                hunk_old_start_0..hunk_old_end_0,
                buf,
                new_ex_range.clone(),
            );
            *hunk_new_range = (new_ex_range.start + 1)..(new_ex_range.end + 1);
            self.recompute_metadata();
            return if self.is_clean_unchanged() {
                SparseEditOutcome::CollapsedToBaseline
            } else {
                SparseEditOutcome::Updated
            };
        }

        // Fast path: single-line edit with zero line delta.
        if actual_delta == 0 && pre_end == pre_start + 1 {
            let row = pre_start;
            let run_idx = self.runs.partition_point(|r| r.new_end() <= row);
            if let Some(run) = self.runs.get(run_idx)
                && row >= run.new_start as usize
            {
                match &run.kind {
                    SparseRunKind::Unchanged { len } => {
                        let r_start = run.new_start as usize;
                        let r_end = r_start + *len as usize;
                        let touches_prev_edited =
                            row == r_start && run_idx > 0 && self.runs[run_idx - 1].is_edited();
                        let touches_next_edited = row + 1 == r_end
                            && run_idx + 1 < self.runs.len()
                            && self.runs[run_idx + 1].is_edited();
                        if !touches_prev_edited && !touches_next_edited {
                            let rel = row - r_start;
                            let old_row = run.old_start as usize + rel;
                            let old_line = self.baseline.line(old_row).unwrap_or("");
                            let new_line = buf.line(row).unwrap_or("");
                            if old_line == new_line {
                                return SparseEditOutcome::Updated;
                            }
                            let old_start = run.old_start as usize;
                            let total_len = *len as usize;
                            let mut rep = Vec::with_capacity(3);
                            if rel > 0 {
                                rep.push(SparseRun::unchanged(0, 0, old_start, r_start, rel));
                            }
                            rep.push(SparseRun::edited(
                                0,
                                0,
                                old_row,
                                row,
                                EditedCluster::single_replacement(old_line, new_line),
                            ));
                            let after_len = total_len - rel - 1;
                            if after_len > 0 {
                                rep.push(SparseRun::unchanged(
                                    0,
                                    0,
                                    old_row + 1,
                                    row + 1,
                                    after_len,
                                ));
                            }
                            self.runs.splice(run_idx..=run_idx, rep);
                            self.recompute_metadata();
                            return SparseEditOutcome::Updated;
                        }
                    }
                    SparseRunKind::Edited(cluster)
                        if cluster.old_len == 1
                            && cluster.new_len == 1
                            && (run_idx == 0 || !self.runs[run_idx - 1].is_edited())
                            && (run_idx + 1 >= self.runs.len()
                                || !self.runs[run_idx + 1].is_edited()) =>
                    {
                        let old_row = run.old_start as usize;
                        let old_line = self.baseline.line(old_row).unwrap_or("");
                        let new_line = buf.line(row).unwrap_or("");
                        if old_line == new_line {
                            self.runs[run_idx].kind = SparseRunKind::Unchanged { len: 1 };
                            self.coalesce_runs();
                            self.recompute_metadata();
                            return if self.is_clean_unchanged() {
                                SparseEditOutcome::CollapsedToBaseline
                            } else {
                                SparseEditOutcome::Updated
                            };
                        }
                        self.runs[run_idx].kind = SparseRunKind::Edited(Arc::new(
                            EditedCluster::single_replacement(old_line, new_line),
                        ));
                        self.recompute_metadata();
                        return SparseEditOutcome::Updated;
                    }
                    SparseRunKind::Edited(_) => {}
                }
            }
        }

        // General local window path: only re-diff affected runs + tiny context.
        let mut first_run = if pre_start < pre_end {
            self.runs.partition_point(|r| r.new_end() <= pre_start)
        } else {
            self.runs.partition_point(|r| r.new_end() < pre_start)
        };
        if first_run >= self.runs.len() {
            first_run = self.runs.len() - 1;
        }
        while first_run > 0
            && self.runs[first_run - 1].is_edited()
            && pre_start <= self.runs[first_run].new_start as usize
        {
            first_run -= 1;
        }

        let mut last_run = if pre_start < pre_end {
            self.runs
                .partition_point(|r| (r.new_start as usize) < pre_end)
        } else {
            self.runs
                .partition_point(|r| (r.new_start as usize) <= pre_start)
        };
        while last_run < self.runs.len()
            && self.runs[last_run].is_edited()
            && (self.runs[last_run].new_start as usize) <= pre_end
        {
            last_run += 1;
        }
        if last_run <= first_run {
            last_run = (first_run + 1).min(self.runs.len());
        }

        let compute_trims = |runs: &[SparseRun], first: usize, last: usize| -> (usize, usize) {
            let first_keep = match runs[first].kind {
                SparseRunKind::Unchanged { len } => {
                    let r_start = runs[first].new_start as usize;
                    let cut = pre_start
                        .saturating_sub(LOCAL_DIFF_CONTEXT_LINES)
                        .max(r_start)
                        .min(r_start + len as usize);
                    cut - r_start
                }
                SparseRunKind::Edited(_) => 0,
            };
            let last_keep = match runs[last - 1].kind {
                SparseRunKind::Unchanged { len } => {
                    let r_start = runs[last - 1].new_start as usize;
                    let r_end = r_start + len as usize;
                    let cut = (pre_end + LOCAL_DIFF_CONTEXT_LINES).clamp(r_start, r_end);
                    let keep = r_end - cut;
                    if first == last - 1 {
                        keep.min((len as usize).saturating_sub(first_keep))
                    } else {
                        keep
                    }
                }
                SparseRunKind::Edited(_) => 0,
            };
            (first_keep, last_keep)
        };

        let (mut first_unchanged_len, mut last_unchanged_keep) =
            compute_trims(&self.runs, first_run, last_run);

        // Also absorb neighboring Edited runs if no Unchanged context separates them after trimming.
        let mut expanded = false;
        while first_unchanged_len == 0 && first_run > 0 && self.runs[first_run - 1].is_edited() {
            first_run -= 1;
            expanded = true;
        }
        while last_unchanged_keep == 0
            && last_run < self.runs.len()
            && self.runs[last_run].is_edited()
        {
            last_run += 1;
            expanded = true;
        }
        if expanded {
            (first_unchanged_len, last_unchanged_keep) =
                compute_trims(&self.runs, first_run, last_run);
        }

        let win_old_start = self.runs[first_run].old_start as usize + first_unchanged_len;
        let win_old_end = self.runs[last_run - 1].old_end() - last_unchanged_keep;
        let win_new_start = self.runs[first_run].new_start as usize + first_unchanged_len;
        let win_new_end_pre = self.runs[last_run - 1].new_end() - last_unchanged_keep;
        let win_new_end =
            (win_new_end_pre as isize + actual_delta).max(win_new_start as isize) as usize;

        let mid_runs = diff_window_to_runs(
            &self.baseline,
            win_old_start..win_old_end,
            buf,
            win_new_start..win_new_end,
        );

        let mut replacement = Vec::with_capacity(mid_runs.len() + 2);
        if first_unchanged_len > 0 {
            push_coalesced_run(
                &mut replacement,
                SparseRun::unchanged(
                    0,
                    0,
                    self.runs[first_run].old_start as usize,
                    self.runs[first_run].new_start as usize,
                    first_unchanged_len,
                ),
            );
        }
        for r in mid_runs {
            push_coalesced_run(&mut replacement, r);
        }
        if last_unchanged_keep > 0 {
            push_coalesced_run(
                &mut replacement,
                SparseRun::unchanged(0, 0, win_old_end, win_new_end, last_unchanged_keep),
            );
        }

        if actual_delta != 0 {
            for r in &mut self.runs[last_run..] {
                r.new_start = shift_u32(r.new_start, actual_delta);
            }
        }

        self.runs.splice(first_run..last_run, replacement);
        self.coalesce_runs();
        self.recompute_metadata();
        hunk_new_range.end = hunk_new_range.start + self.total_editable;

        if self.is_clean_unchanged() {
            SparseEditOutcome::CollapsedToBaseline
        } else {
            SparseEditOutcome::Updated
        }
    }
}

impl PartialEq for SparseHunk {
    fn eq(&self, other: &Self) -> bool {
        self.total_lines == other.total_lines
            && self.total_editable == other.total_editable
            && self.additions == other.additions
            && self.deletions == other.deletions
            && self.lines().eq(other.lines())
    }
}

impl Eq for SparseHunk {}

#[cfg(test)]
mod tests {
    use super::{EditedCluster, SparseEditOutcome, SparseHunk, SparseRun};
    use crate::multibuffer::{
        Buffer, BufferPoint, DiffHunk, DiffLine, DiffLineKind, EditTransaction, Excerpt,
        FileDiffStatus, MultiBuffer,
    };
    use std::sync::Arc;

    #[test]
    fn sparse_hunk_100k_line_edits_word_diff_and_collapse() {
        use std::fmt::Write;
        let mut raw = String::with_capacity(100_000 * 16);
        for i in 0..100_000 {
            let _ = writeln!(raw, "let var_{i} = {i};");
        }
        let buf = Buffer::from_text("huge.rs", &raw);
        let mut mb = MultiBuffer::new();
        let buf_id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            buf_id,
            "huge.rs",
            FileDiffStatus::Unmodified,
            0..100_000,
            None,
            true,
        ));

        // 1. Edit line 50_000: must create a Sparse hunk with working word_diff (no 250-line limit!).
        let e1 = mb
            .replace_buffer_range(
                buf_id,
                BufferPoint::new(50_000, 16),
                BufferPoint::new(50_000, 21),
                "99999",
            )
            .expect("edit 1");
        mb.undo_manager.push(EditTransaction::new(vec![e1]));
        {
            let hunk = mb.excerpts[0].hunk.as_ref().expect("sparse hunk created");
            assert!(hunk.is_sparse());
            assert_eq!(hunk.diff_counts(), (1, 1));
            assert_eq!(hunk.line_count(), 100_001);
            assert_eq!(hunk.editable_line_count(), 100_000);
            let del = hunk.line(50_000).expect("del line");
            let add = hunk.line(50_001).expect("add line");
            assert_eq!(del.kind, DiffLineKind::Deleted);
            assert_eq!(add.kind, DiffLineKind::Added);
            assert_eq!(del.old_lineno, Some(50_001));
            assert_eq!(add.new_lineno, Some(50_001));
            assert_ne!(del.word_diff_ranges.len(), 0);
            assert_ne!(add.word_diff_ranges.len(), 0);
        }

        // 2. Insert a newline at line 10: must shift downstream cluster at 50_000 cleanly!
        let e2 = mb
            .replace_buffer_range(
                buf_id,
                BufferPoint::new(10, 0),
                BufferPoint::new(10, 0),
                "// inserted\n",
            )
            .expect("edit 2");
        mb.undo_manager.push(EditTransaction::new(vec![e2]));
        {
            let hunk = mb.excerpts[0].hunk.as_ref().expect("sparse hunk");
            assert!(hunk.is_sparse());
            assert_eq!(hunk.diff_counts(), (2, 1));
            assert_eq!(hunk.editable_line_count(), 100_001);
            assert_eq!(hunk.line_count(), 100_002);

            // Check shifted Added line at buffer row 50_001 (1-based line 50_002).
            let add_off = hunk
                .find_line_offset(false, 50_002)
                .expect("shifted added line");
            let add_view = hunk.line(add_off).expect("line view");
            assert_eq!(add_view.kind, DiffLineKind::Added);
            assert_eq!(add_view.text, "let var_50000 = 99999;");
            assert_eq!(add_view.new_lineno, Some(50_002));
            assert_eq!(
                hunk.nth_editable_code_offset(50_001),
                Some(add_off),
                "nth_editable_code_offset must match shifted added line"
            );
            assert_eq!(hunk.editable_lines_before(add_off), 50_001);

            // Check Deleted line stays anchored at baseline 50_001.
            let del_off = hunk.find_line_offset(true, 50_001).expect("deleted line");
            assert_eq!(del_off + 1, add_off);
        }

        // 3. Pure deletion of 3 lines near line 20_000 -> test zero-length interval binary search.
        let e3 = mb
            .replace_buffer_range(
                buf_id,
                BufferPoint::new(20_000, 0),
                BufferPoint::new(20_003, 0),
                "",
            )
            .expect("edit 3");
        mb.undo_manager.push(EditTransaction::new(vec![e3]));
        {
            let hunk = mb.excerpts[0].hunk.as_ref().expect("sparse hunk");
            assert!(hunk.is_sparse());
            assert_eq!(hunk.lines().len(), hunk.line_count());
            for idx in [
                0, 9, 10, 11, 19_999, 20_000, 20_001, 20_002, 20_003, 50_000, 100_001,
            ] {
                if idx < hunk.line_count() {
                    assert!(hunk.line(idx).is_some());
                }
            }
            let tail_from_back: Vec<_> = hunk.lines().rev().take(5).collect();
            for (k, v) in tail_from_back.into_iter().enumerate() {
                assert_eq!(Some(v), hunk.line(hunk.line_count() - 1 - k));
            }
            for ed in [0, 10, 19_999, 20_000, 20_001, 49_998, 49_999] {
                let off = hunk.nth_editable_code_offset(ed).expect("editable offset");
                assert_eq!(hunk.editable_lines_before(off), ed);
                assert_ne!(hunk.line(off).expect("line").kind, DiffLineKind::Deleted);
            }
        }

        // 4. Undo all 3 edits -> must collapse cleanly back to `ex.hunk == None`!
        assert!(mb.undo().is_some());
        assert!(mb.undo().is_some());
        assert!(mb.undo().is_some());
        assert!(
            mb.excerpts[0].hunk.is_none(),
            "undoing back to baseline must drop SparseHunk to None"
        );
        let buf_ref = mb.buffer(buf_id).expect("buffer");
        assert_eq!((buf_ref.total_additions, buf_ref.total_deletions), (0, 0));
    }

    #[test]
    fn sparse_hunk_merges_with_flat_and_preserves_lines() {
        let baseline_text = "l1\nl2\nl3\nl4\nl5\n";
        let mut buf = Buffer::from_text("merge.rs", baseline_text);
        buf.replace(BufferPoint::new(0, 0), BufferPoint::new(0, 2), "l1_edit");
        let h_sparse =
            Arc::new(DiffHunk::from_first_edit_sparse(&buf, 0, 0, 0, 0).expect("sparse hunk"));
        assert!(h_sparse.is_sparse());

        let h_flat = Arc::new(DiffHunk::new(
            7..9,
            7..9,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "l7".into(),
                    old_lineno: Some(7),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "l7_edit".into(),
                    old_lineno: None,
                    new_lineno: Some(7),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "l8".into(),
                    old_lineno: Some(8),
                    new_lineno: Some(8),
                    word_diff_ranges: None,
                },
            ],
        ));

        let merged = DiffHunk::merge_with(&h_sparse, [("l6", 6, 6)].into_iter(), &h_flat);
        assert_eq!(merged.line(0).expect("l0").text, "l1");
        assert_eq!(merged.line(1).expect("l1").text, "l1_edit");
        assert_eq!(merged.line(6).expect("bridge").text, "l6");
        assert_eq!(merged.line(7).expect("l7 del").text, "l7");
        assert_eq!(merged.line(8).expect("l7 add").text, "l7_edit");
        assert_eq!(merged.line(9).expect("l8").text, "l8");
    }

    #[test]
    fn partial_excerpt_edit_then_expand_all_and_second_edit_preserves_first_edit() {
        use std::fmt::Write;
        let mut raw = String::new();
        for i in 0..100 {
            let _ = writeln!(raw, "line {i}");
        }
        let buf = Buffer::from_text("search.rs", &raw);
        let mut mb = MultiBuffer::new();
        let buf_id = mb.add_buffer(buf);
        // Partial excerpt without a hunk, matching Global Search (`project_search.rs`).
        mb.add_excerpt(Excerpt::new(
            buf_id,
            "search.rs",
            FileDiffStatus::Unmodified,
            50..60,
            None,
            true,
        ));

        // 1. Edit line 55 while excerpt is partial (`covers_full_buffer == false`, so `ex.hunk` stays `None`).
        mb.replace_buffer_range(
            buf_id,
            BufferPoint::new(55, 0),
            BufferPoint::new(55, 7),
            "line 55 EDITED",
        )
        .expect("edit 55");
        assert!(mb.excerpts[0].hunk.is_none());

        // 2. Expand to full file (`ex.buffer_range` becomes `0..100`, `ex.hunk` is still `None`).
        mb.expand_excerpt_all(0);
        assert_eq!(mb.excerpts[0].buffer_range, 0..100);

        // 3. Edit line 10 -> must NOT drop the earlier edit on line 55!
        mb.replace_buffer_range(
            buf_id,
            BufferPoint::new(10, 0),
            BufferPoint::new(10, 7),
            "line 10 EDITED",
        )
        .expect("edit 10");

        let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
        assert_eq!(
            hunk.diff_counts(),
            (2, 2),
            "both line 10 and line 55 edits must be reflected in diff counts"
        );
        let line55_off = hunk
            .find_line_offset(false, 56)
            .expect("line 55 (1-based 56) offset");
        let line55_view = hunk.line(line55_off).expect("line 55 view");
        assert_eq!(line55_view.kind, DiffLineKind::Added);
        assert_eq!(line55_view.text, "line 55 EDITED");
    }

    #[test]
    fn merge_sparse_with_mismatched_flat_deleted_line_does_not_corrupt_on_edit() {
        let mut buf = Buffer::from_text("mismatch.rs", "l1\nl2\nl3\nl4\nl5\n");
        buf.replace(BufferPoint::new(0, 0), BufferPoint::new(0, 2), "l1_edit");
        let h_sparse =
            Arc::new(DiffHunk::from_first_edit_sparse(&buf, 0, 0, 0, 0).expect("sparse hunk"));
        assert!(h_sparse.is_sparse());

        // Flat hunk with NO `Unchanged` lines whose `Deleted` line does not exist in `h_sparse`'s baseline.
        let h_flat = Arc::new(DiffHunk::new(
            6..7,
            6..7,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "external_old_l6".into(),
                    old_lineno: Some(6),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "external_new_l6".into(),
                    old_lineno: None,
                    new_lineno: Some(6),
                    word_diff_ranges: None,
                },
            ],
        ));

        let merged = DiffHunk::merge_with(&h_sparse, std::iter::empty(), &h_flat);
        assert!(
            !merged.is_sparse(),
            "merging a flat hunk whose Deleted lines do not match baseline must fall back to Flat"
        );
    }

    #[test]
    fn merge_two_sparse_hunks_with_different_baselines_preserves_second_hunk_lines() {
        let mut buf1 = Buffer::from_text("a.rs", "a1\na2\na3\n");
        buf1.replace(BufferPoint::new(0, 0), BufferPoint::new(0, 2), "a1_edit");
        let h1 = Arc::new(DiffHunk::from_first_edit_sparse(&buf1, 0, 0, 0, 0).expect("h1"));

        let mut buf2 = Buffer::from_text("b.rs", "b1\nb2\nb3\n");
        buf2.replace(BufferPoint::new(0, 0), BufferPoint::new(0, 2), "b1_edit");
        let mut h2 = DiffHunk::from_first_edit_sparse(&buf2, 0, 0, 0, 0).expect("h2");
        h2.old_range = 4..7;
        h2.new_range = 4..7;
        let h2 = Arc::new(h2);

        let merged = DiffHunk::merge_with(&h1, std::iter::empty(), &h2);
        let texts: Vec<&str> = merged.lines().map(|l| l.text).collect();
        assert_eq!(
            texts,
            vec!["a1", "a1_edit", "a2", "a3", "b1", "b1_edit", "b2", "b3"]
        );
    }

    #[test]
    fn apply_edit_absorbs_chain_of_adjacent_edited_runs_on_restore() {
        let mut buf = Buffer::from_text("chain.rs", "l0\nl1\nl2\nl3\nl4\nl5\n");
        // Build a SparseHunk with 3 adjacent pure-deletion Edited runs at new_row = 1.
        let mut hunk = SparseHunk::from_runs(
            buf.baseline().clone(),
            vec![
                SparseRun::unchanged(0, 0, 0, 0, 1),
                SparseRun::edited(0, 0, 1, 1, EditedCluster::from_slices(&["l1"], &[])),
                SparseRun::edited(0, 0, 2, 1, EditedCluster::from_slices(&["l2"], &[])),
                SparseRun::edited(0, 0, 3, 1, EditedCluster::from_slices(&["l3"], &[])),
                SparseRun::unchanged(0, 0, 4, 1, 2),
            ],
        );
        // Buffer currently matches the hunk (lines l1, l2, l3 deleted): ["l0", "l4", "l5"].
        buf.replace(BufferPoint::new(1, 0), BufferPoint::new(4, 0), "");
        assert_eq!(buf.line_count(), 3);

        // Restore all three deleted lines at row 1 -> buffer matches baseline identically!
        let inserted = buf.replace(
            BufferPoint::new(1, 0),
            BufferPoint::new(1, 0),
            "l1\nl2\nl3\n",
        );
        assert_eq!(buf.line_count(), 6);
        assert!(buf.lines_match_baseline());

        let old_range = 1..7;
        let mut new_range = 1..4;
        let outcome = hunk.apply_edit(
            &buf,
            &old_range,
            &mut new_range,
            1,
            1,
            inserted.end.row,
            0..6,
        );
        assert_eq!(
            outcome,
            SparseEditOutcome::CollapsedToBaseline,
            "restoring all 3 deleted lines across adjacent Edited runs must collapse to baseline, got diff_counts={:?}",
            hunk.diff_counts()
        );
    }
}
