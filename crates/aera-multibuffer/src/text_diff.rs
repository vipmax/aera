//! Line-level diff statistics and [`DiffHunk`] construction powered by `imara-diff`.

use imara_diff::{Algorithm, Diff, InternedInput};
use std::sync::Arc;

use crate::{DiffHunk, DiffLine, DiffLineKind, DiffLineMeta, process_word_diffs_flat};

const HUNK_CONTEXT_LINES: usize = 3;

fn compute_imara_diff<'a>(old_str: &'a str, new_text: &'a str) -> (InternedInput<&'a str>, Diff) {
    let mut input = InternedInput::default();
    input.update_before(old_str.lines());
    input.update_after(new_text.lines());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    (input, diff)
}

/// Counts `(added, deleted)` lines between `old_text` and `new_text` using `imara-diff`
/// without allocating [`DiffHunk`] or [`DiffLine`] entries.
pub fn diff_line_counts(old_text: Option<&str>, new_text: &str) -> (usize, usize) {
    let Some(old_str) = old_text else {
        return (new_text.lines().count(), 0);
    };
    if old_str == new_text {
        return (0, 0);
    }
    let (_, diff) = compute_imara_diff(old_str, new_text);
    let mut added = 0usize;
    let mut deleted = 0usize;
    for hunk in diff.hunks() {
        deleted += hunk.before.len();
        added += hunk.after.len();
    }
    (added, deleted)
}

#[inline]
fn push_flat_line(
    flat_text: &mut String,
    metas: &mut Vec<DiffLineMeta>,
    kind: DiffLineKind,
    line_str: &str,
    old_lineno: Option<usize>,
    new_lineno: Option<usize>,
) {
    let start = flat_text.len();
    flat_text.push_str(line_str);
    let end = flat_text.len();
    metas.push(DiffLineMeta::new(
        kind,
        start..end,
        old_lineno,
        new_lineno,
        None,
    ));
}

/// Computes a full flat [`DiffHunk`] directly from line iterators across `old_lines` and `new_lines`
/// without stripping leading/trailing context lines or allocating per-line [`String`]s.
pub fn compute_hunk_from_line_iters<'a, I1, I2>(
    old_lines: I1,
    old_start_lineno: usize,
    new_lines: I2,
    new_start_lineno: usize,
) -> (DiffHunk, usize, usize)
where
    I1: IntoIterator<Item = &'a str>,
    I2: IntoIterator<Item = &'a str>,
{
    let old_base = old_start_lineno.max(1);
    let new_base = new_start_lineno.max(1);

    let mut input = InternedInput::default();
    input.update_before(old_lines.into_iter());
    input.update_after(new_lines.into_iter());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);

    let old_len = input.before.len();
    let new_len = input.after.len();
    let mut flat_text = String::with_capacity(
        input
            .after
            .iter()
            .map(|&tok| input.interner[tok].len())
            .sum::<usize>()
            + 64,
    );
    let mut metas = Vec::with_capacity(old_len.max(new_len) + 4);
    let mut added = 0usize;
    let mut deleted = 0usize;
    let mut cur_old = 0usize;
    let mut cur_new = 0usize;

    for hunk in diff.hunks() {
        let b_start = hunk.before.start as usize;
        let b_end = hunk.before.end as usize;
        let a_start = hunk.after.start as usize;
        let a_end = hunk.after.end as usize;

        while cur_old < b_start && cur_new < a_start {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Unchanged,
                input.interner[input.after[cur_new]],
                Some(old_base + cur_old),
                Some(new_base + cur_new),
            );
            cur_old += 1;
            cur_new += 1;
        }

        for old_ix in b_start..b_end {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Deleted,
                input.interner[input.before[old_ix]],
                Some(old_base + old_ix),
                None,
            );
            deleted += 1;
        }
        for new_ix in a_start..a_end {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Added,
                input.interner[input.after[new_ix]],
                None,
                Some(new_base + new_ix),
            );
            added += 1;
        }

        cur_old = b_end;
        cur_new = a_end;
    }

    while cur_old < old_len && cur_new < new_len {
        push_flat_line(
            &mut flat_text,
            &mut metas,
            DiffLineKind::Unchanged,
            input.interner[input.after[cur_new]],
            Some(old_base + cur_old),
            Some(new_base + cur_new),
        );
        cur_old += 1;
        cur_new += 1;
    }

    while cur_old < old_len {
        push_flat_line(
            &mut flat_text,
            &mut metas,
            DiffLineKind::Deleted,
            input.interner[input.before[cur_old]],
            Some(old_base + cur_old),
            None,
        );
        deleted += 1;
        cur_old += 1;
    }

    while cur_new < new_len {
        push_flat_line(
            &mut flat_text,
            &mut metas,
            DiffLineKind::Added,
            input.interner[input.after[cur_new]],
            None,
            Some(new_base + cur_new),
        );
        added += 1;
        cur_new += 1;
    }

    process_word_diffs_flat(&flat_text, &mut metas);
    let hunk = DiffHunk::from_flat(
        old_base..(old_base + old_len),
        new_base..(new_base + new_len),
        Arc::from(flat_text),
        metas,
    );
    (hunk, added, deleted)
}

/// Computes full [`DiffLine`] entries across `old_lines` and `new_lines` without stripping
/// leading/trailing context lines so `editable_line_count == new_lines.len()` always holds.
pub fn compute_hunk_lines_from_slices(
    old_lines: &[String],
    old_start_lineno: usize,
    new_lines: &[String],
    new_start_lineno: usize,
) -> (Vec<DiffLine>, usize, usize) {
    let (hunk, added, deleted) = compute_hunk_from_line_iters(
        old_lines.iter().map(String::as_str),
        old_start_lineno,
        new_lines.iter().map(String::as_str),
        new_start_lineno,
    );
    let lines = hunk
        .lines()
        .enumerate()
        .map(|(idx, v)| DiffLine {
            kind: v.kind,
            text: v.text.to_string(),
            old_lineno: v.old_lineno,
            new_lineno: v.new_lineno,
            word_diff_ranges: hunk.word_diff_arc(idx),
        })
        .collect();
    (lines, added, deleted)
}

/// Computes a unified [`DiffHunk`] with word-level diff highlights and `(added, deleted)` counts.
pub fn compute_diff_hunk(old_text: Option<&str>, new_text: &str) -> (DiffHunk, usize, usize) {
    let Some(old_str) = old_text else {
        let mut flat_text = String::with_capacity(new_text.len());
        let mut metas = Vec::new();
        for (i, t) in new_text.lines().enumerate() {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Added,
                t,
                None,
                Some(i + 1),
            );
        }
        let added = metas.len();
        return (
            DiffHunk::from_flat(1..1, 1..(added + 1), Arc::from(flat_text), metas),
            added,
            0,
        );
    };

    let (input, diff) = compute_imara_diff(old_str, new_text);
    let hunks: Vec<_> = diff.hunks().collect();
    if hunks.is_empty() {
        return (DiffHunk::empty(), 0, 0);
    }

    let old_total = input.before.len();
    let new_total = input.after.len();
    let first = &hunks[0];
    let last = &hunks[hunks.len() - 1];

    let ctx_start_old = (first.before.start as usize).saturating_sub(HUNK_CONTEXT_LINES);
    let ctx_start_new = (first.after.start as usize).saturating_sub(HUNK_CONTEXT_LINES);
    let ctx_end_old = (last.before.end as usize + HUNK_CONTEXT_LINES).min(old_total);
    let ctx_end_new = (last.after.end as usize + HUNK_CONTEXT_LINES).min(new_total);

    let mut flat_text = String::new();
    let mut metas = Vec::new();
    let mut added = 0usize;
    let mut deleted = 0usize;
    let mut cur_old = ctx_start_old;
    let mut cur_new = ctx_start_new;

    for hunk in &hunks {
        let b_start = hunk.before.start as usize;
        let b_end = hunk.before.end as usize;
        let a_start = hunk.after.start as usize;
        let a_end = hunk.after.end as usize;

        while cur_old < b_start && cur_new < a_start {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Unchanged,
                input.interner[input.before[cur_old]],
                Some(cur_old + 1),
                Some(cur_new + 1),
            );
            cur_old += 1;
            cur_new += 1;
        }

        for old_ix in b_start..b_end {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Deleted,
                input.interner[input.before[old_ix]],
                Some(old_ix + 1),
                None,
            );
            deleted += 1;
        }
        for new_ix in a_start..a_end {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Added,
                input.interner[input.after[new_ix]],
                None,
                Some(new_ix + 1),
            );
            added += 1;
        }

        cur_old = b_end;
        cur_new = a_end;
    }

    while cur_old < ctx_end_old && cur_new < ctx_end_new {
        push_flat_line(
            &mut flat_text,
            &mut metas,
            DiffLineKind::Unchanged,
            input.interner[input.before[cur_old]],
            Some(cur_old + 1),
            Some(cur_new + 1),
        );
        cur_old += 1;
        cur_new += 1;
    }

    process_word_diffs_flat(&flat_text, &mut metas);
    let hunk = DiffHunk::from_flat(
        (ctx_start_old + 1)..(ctx_end_old + 1),
        (ctx_start_new + 1)..(ctx_end_new + 1),
        Arc::from(flat_text),
        metas,
    );
    (hunk, added, deleted)
}

#[cfg(test)]
mod tests {
    use super::{compute_diff_hunk, compute_hunk_lines_from_slices, diff_line_counts};
    use crate::DiffLineKind;

    #[test]
    fn diff_line_counts_matches_compute_diff_hunk() {
        let cases = [
            (None, ""),
            (None, "a\nb\nc"),
            (Some(""), "a\nb"),
            (Some("a\nb\nc"), "a\nb\nc"),
            (Some("a\nb\nc\nd"), "a\nx\ny\nd\ne"),
            (Some("a\nb\nc\nd"), "a\nd"),
            (
                Some("fn main() {\n    let a = 1;\n}\n"),
                "fn main() {\n    let a = 2;\n    let b = 3;\n}\n",
            ),
        ];
        for (old_text, new_text) in cases {
            let (_, added, deleted) = compute_diff_hunk(old_text, new_text);
            assert_eq!(
                diff_line_counts(old_text, new_text),
                (added, deleted),
                "mismatch for old={old_text:?} new={new_text:?}"
            );
        }
    }

    #[test]
    fn compute_hunk_lines_from_slices_preserves_editable_count() {
        let old = vec!["fn a() {".into(), "    let x = 1;".into(), "}".into()];
        let new = vec![
            "fn a() {".into(),
            "    let x = 2;".into(),
            "    let y = 3;".into(),
            "}".into(),
        ];
        let (lines, added, deleted) = compute_hunk_lines_from_slices(&old, 10, &new, 10);
        assert_eq!(added, 2);
        assert_eq!(deleted, 1);
        let non_deleted = lines
            .iter()
            .filter(|l| l.kind != DiffLineKind::Deleted)
            .count();
        assert_eq!(non_deleted, new.len());
    }
}
