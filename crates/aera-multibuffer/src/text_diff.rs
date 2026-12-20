//! Line-level diff statistics and [`DiffHunk`] construction powered by `imara-diff`.

use imara_diff::{Algorithm, Diff, InternedInput};
use std::sync::Arc;

use crate::{DiffHunk, DiffLine, DiffLineKind, DiffLineMeta, process_word_diffs_flat};

const HUNK_CONTEXT_LINES: usize = 3;

/// Line-aligned byte pruning of common leading and trailing lines between `old_str` and `new_text`.
///
/// Returns `(prefix_bytes, mid_old, mid_new)` where `prefix_bytes` is always `0` or ends right
/// after `b'\n'`, and `mid_old` / `mid_new` preserve identical `.lines()` semantics relative to
/// the original strings (including `HUNK_CONTEXT_LINES` when `keep_context > 0`).
fn prune_common_line_bounds<'a>(
    old_str: &'a str,
    new_text: &'a str,
    keep_context: usize,
) -> (usize, &'a str, &'a str) {
    let ob = old_str.as_bytes();
    let nb = new_text.as_bytes();
    let min_len = ob.len().min(nb.len());

    let mut raw_prefix = 0usize;
    while raw_prefix < min_len && ob[raw_prefix] == nb[raw_prefix] {
        raw_prefix += 1;
    }

    let mut prefix_bytes = if raw_prefix == 0 {
        0
    } else {
        ob[..raw_prefix]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |idx| idx + 1)
    };

    let old_rem_len = ob.len() - prefix_bytes;
    let new_rem_len = nb.len() - prefix_bytes;
    let max_suffix = old_rem_len.min(new_rem_len);

    let mut raw_suffix = 0usize;
    while raw_suffix < max_suffix && ob[ob.len() - 1 - raw_suffix] == nb[nb.len() - 1 - raw_suffix]
    {
        raw_suffix += 1;
    }

    let old_split = ob.len() - raw_suffix;
    let new_split = nb.len() - raw_suffix;
    let mut suffix_len = 0usize;
    for k in 0..=raw_suffix {
        let os = old_split + k;
        let ns = new_split + k;
        let old_ok = os == 0 || ob[os - 1] == b'\n';
        let new_ok = ns == 0 || nb[ns - 1] == b'\n';
        if old_ok && new_ok {
            suffix_len = raw_suffix - k;
            break;
        }
    }

    if keep_context > 0 {
        if prefix_bytes > 0 {
            let mut newlines = 0usize;
            let mut new_prefix = 0usize;
            for idx in (0..prefix_bytes).rev() {
                if ob[idx] == b'\n' {
                    newlines += 1;
                    if newlines == keep_context + 1 {
                        new_prefix = idx + 1;
                        break;
                    }
                }
            }
            prefix_bytes = new_prefix;
        }

        if suffix_len > 0 {
            let suffix_start = ob.len() - suffix_len;
            let mut newlines = 0usize;
            let mut new_suffix_start = ob.len();
            for (offset, &b) in ob[suffix_start..].iter().enumerate() {
                if b == b'\n' {
                    newlines += 1;
                    if newlines == keep_context {
                        new_suffix_start = suffix_start + offset + 1;
                        break;
                    }
                }
            }
            suffix_len = ob.len() - new_suffix_start;
        }
    }

    let old_end = ob.len() - suffix_len;
    let new_end = nb.len() - suffix_len;
    let mid_old = &old_str[prefix_bytes..old_end];
    let mid_new = &new_text[prefix_bytes..new_end];
    (prefix_bytes, mid_old, mid_new)
}

fn compute_imara_diff<'a>(old_str: &'a str, new_text: &'a str) -> (InternedInput<&'a str>, Diff) {
    let mut input = InternedInput::default();
    input.update_before(old_str.lines());
    input.update_after(new_text.lines());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    (input, diff)
}

pub(crate) fn compute_imara_diff_from_slices<'a>(
    old_lines: &[&'a str],
    new_lines: &[&'a str],
) -> (InternedInput<&'a str>, Diff) {
    let mut input = InternedInput::default();
    input.update_before(old_lines.iter().copied());
    input.update_after(new_lines.iter().copied());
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
    let (_, mid_old, mid_new) = prune_common_line_bounds(old_str, new_text, 0);
    if mid_old == mid_new {
        return (0, 0);
    }
    let (_, diff) = compute_imara_diff(mid_old, mid_new);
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

    let old_vec: Vec<&'a str> = old_lines.into_iter().collect();
    let new_vec: Vec<&'a str> = new_lines.into_iter().collect();
    let old_len = old_vec.len();
    let new_len = new_vec.len();

    let mut prefix = 0usize;
    let min_len = old_len.min(new_len);
    while prefix < min_len && old_vec[prefix] == new_vec[prefix] {
        prefix += 1;
    }

    let max_suffix = min_len - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix && old_vec[old_len - 1 - suffix] == new_vec[new_len - 1 - suffix] {
        suffix += 1;
    }

    let total_bytes: usize = new_vec
        .iter()
        .map(|s| s.len())
        .sum::<usize>()
        .max(old_vec.iter().map(|s| s.len()).sum::<usize>());
    let mut flat_text = String::with_capacity(total_bytes + 64);
    let mut metas = Vec::with_capacity(old_len.max(new_len) + 4);

    for (i, line) in new_vec[..prefix].iter().enumerate() {
        push_flat_line(
            &mut flat_text,
            &mut metas,
            DiffLineKind::Unchanged,
            line,
            Some(old_base + i),
            Some(new_base + i),
        );
    }

    let mid_old = &old_vec[prefix..(old_len - suffix)];
    let mid_new = &new_vec[prefix..(new_len - suffix)];
    let mut added = 0usize;
    let mut deleted = 0usize;

    if !mid_old.is_empty() || !mid_new.is_empty() {
        let (input, diff) = compute_imara_diff_from_slices(mid_old, mid_new);
        let mid_old_len = input.before.len();
        let mid_new_len = input.after.len();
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
                    Some(old_base + prefix + cur_old),
                    Some(new_base + prefix + cur_new),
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
                    Some(old_base + prefix + old_ix),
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
                    Some(new_base + prefix + new_ix),
                );
                added += 1;
            }

            cur_old = b_end;
            cur_new = a_end;
        }

        while cur_old < mid_old_len && cur_new < mid_new_len {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Unchanged,
                input.interner[input.after[cur_new]],
                Some(old_base + prefix + cur_old),
                Some(new_base + prefix + cur_new),
            );
            cur_old += 1;
            cur_new += 1;
        }

        while cur_old < mid_old_len {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Deleted,
                input.interner[input.before[cur_old]],
                Some(old_base + prefix + cur_old),
                None,
            );
            deleted += 1;
            cur_old += 1;
        }

        while cur_new < mid_new_len {
            push_flat_line(
                &mut flat_text,
                &mut metas,
                DiffLineKind::Added,
                input.interner[input.after[cur_new]],
                None,
                Some(new_base + prefix + cur_new),
            );
            added += 1;
            cur_new += 1;
        }
    }

    let tail_old_start = old_len - suffix;
    let tail_new_start = new_len - suffix;
    for (i, line) in new_vec[tail_new_start..].iter().enumerate() {
        push_flat_line(
            &mut flat_text,
            &mut metas,
            DiffLineKind::Unchanged,
            line,
            Some(old_base + tail_old_start + i),
            Some(new_base + tail_new_start + i),
        );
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

fn next_hunk_group_end(raw_hunks: &[imara_diff::Hunk], group_start: usize) -> usize {
    let mut group_end = group_start + 1;
    while group_end < raw_hunks.len() {
        let prev = &raw_hunks[group_end - 1];
        let next = &raw_hunks[group_end];
        let old_gap = (next.before.start as usize).saturating_sub(prev.before.end as usize);
        let new_gap = (next.after.start as usize).saturating_sub(prev.after.end as usize);
        if old_gap <= 2 * HUNK_CONTEXT_LINES && new_gap <= 2 * HUNK_CONTEXT_LINES {
            group_end += 1;
        } else {
            break;
        }
    }
    group_end
}

fn group_context_bounds(
    input: &InternedInput<&str>,
    group: &[imara_diff::Hunk],
) -> (usize, usize, usize, usize) {
    let old_total = input.before.len();
    let new_total = input.after.len();
    let first = &group[0];
    let last = &group[group.len() - 1];

    let lead = (first.before.start as usize)
        .min(first.after.start as usize)
        .min(HUNK_CONTEXT_LINES);
    let trail = (old_total.saturating_sub(last.before.end as usize))
        .min(new_total.saturating_sub(last.after.end as usize))
        .min(HUNK_CONTEXT_LINES);

    let ctx_start_old = first.before.start as usize - lead;
    let ctx_start_new = first.after.start as usize - lead;
    let ctx_end_old = last.before.end as usize + trail;
    let ctx_end_new = last.after.end as usize + trail;
    (ctx_start_old, ctx_start_new, ctx_end_old, ctx_end_new)
}

fn build_hunk_from_group(
    input: &InternedInput<&str>,
    group: &[imara_diff::Hunk],
    prefix_lines: usize,
    with_word_diffs: bool,
) -> (DiffHunk, usize, usize) {
    let (ctx_start_old, ctx_start_new, ctx_end_old, ctx_end_new) =
        group_context_bounds(input, group);

    let added_lines: usize = group.iter().map(|h| h.after.len()).sum();
    let line_cap = (ctx_end_old - ctx_start_old) + added_lines;
    let mut flat_text = String::with_capacity(line_cap.saturating_mul(32));
    let mut metas = Vec::with_capacity(line_cap);
    let mut added = 0usize;
    let mut deleted = 0usize;
    let mut cur_old = ctx_start_old;
    let mut cur_new = ctx_start_new;

    for hunk in group {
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
                Some(prefix_lines + cur_old + 1),
                Some(prefix_lines + cur_new + 1),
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
                Some(prefix_lines + old_ix + 1),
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
                Some(prefix_lines + new_ix + 1),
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
            Some(prefix_lines + cur_old + 1),
            Some(prefix_lines + cur_new + 1),
        );
        cur_old += 1;
        cur_new += 1;
    }

    if with_word_diffs {
        process_word_diffs_flat(&flat_text, &mut metas);
    }
    let hunk = DiffHunk::from_flat(
        (prefix_lines + ctx_start_old + 1)..(prefix_lines + ctx_end_old + 1),
        (prefix_lines + ctx_start_new + 1)..(prefix_lines + ctx_end_new + 1),
        Arc::from(flat_text),
        metas,
    );
    (hunk, added, deleted)
}

fn compute_diff_hunks_impl(
    old_text: Option<&str>,
    new_text: &str,
    with_word_diffs: bool,
) -> (Vec<DiffHunk>, usize, usize) {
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
        if added == 0 {
            return (Vec::new(), 0, 0);
        }
        return (
            vec![DiffHunk::from_flat(
                1..1,
                1..(added + 1),
                Arc::from(flat_text),
                metas,
            )],
            added,
            0,
        );
    };

    if old_str == new_text {
        return (Vec::new(), 0, 0);
    }

    let (prefix_bytes, mid_old, mid_new) =
        prune_common_line_bounds(old_str, new_text, HUNK_CONTEXT_LINES);
    if mid_old == mid_new {
        return (Vec::new(), 0, 0);
    }
    let prefix_lines = old_str[..prefix_bytes].match_indices('\n').count();

    let (input, diff) = compute_imara_diff(mid_old, mid_new);
    let raw_hunks: Vec<_> = diff.hunks().collect();
    if raw_hunks.is_empty() {
        return (Vec::new(), 0, 0);
    }

    let mut result = Vec::new();
    let mut total_added = 0usize;
    let mut total_deleted = 0usize;
    let mut group_start = 0usize;
    while group_start < raw_hunks.len() {
        let group_end = next_hunk_group_end(&raw_hunks, group_start);
        let (hunk, added, deleted) = build_hunk_from_group(
            &input,
            &raw_hunks[group_start..group_end],
            prefix_lines,
            with_word_diffs,
        );
        total_added += added;
        total_deleted += deleted;
        result.push(hunk);
        group_start = group_end;
    }

    (result, total_added, total_deleted)
}

/// Computes separate unified [`DiffHunk`]s (with 3 lines of context around each change group,
/// hiding longer unchanged gaps between distant edits), plus total `(added, deleted)` counts.
pub fn compute_diff_hunks(old_text: Option<&str>, new_text: &str) -> (Vec<DiffHunk>, usize, usize) {
    compute_diff_hunks_impl(old_text, new_text, true)
}

/// Computes separate unified [`DiffHunk`]s without word-level diff highlights.
/// Faster and avoids word-diff allocations when only line text and line numbers are needed
/// (e.g. compacting diffs for persistence).
pub fn compute_diff_hunks_plain(
    old_text: Option<&str>,
    new_text: &str,
) -> (Vec<DiffHunk>, usize, usize) {
    compute_diff_hunks_impl(old_text, new_text, false)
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

    if old_str == new_text {
        return (DiffHunk::empty(), 0, 0);
    }

    let (prefix_bytes, mid_old, mid_new) =
        prune_common_line_bounds(old_str, new_text, HUNK_CONTEXT_LINES);
    if mid_old == mid_new {
        return (DiffHunk::empty(), 0, 0);
    }
    let prefix_lines = old_str[..prefix_bytes].match_indices('\n').count();

    let (input, diff) = compute_imara_diff(mid_old, mid_new);
    let hunks: Vec<_> = diff.hunks().collect();
    if hunks.is_empty() {
        return (DiffHunk::empty(), 0, 0);
    }

    build_hunk_from_group(&input, &hunks, prefix_lines, true)
}

#[cfg(test)]
mod tests {
    use super::{
        compute_diff_hunk, compute_diff_hunks, compute_hunk_lines_from_slices, diff_line_counts,
    };
    use crate::DiffLineKind;

    #[test]
    fn diff_line_counts_matches_compute_diff_hunk() {
        let cases = [
            (None, ""),
            (None, "a\nb\nc"),
            (Some(""), "a\nb"),
            (Some("a\nb\nc"), "a\nb\nc"),
            (Some("a\nb\nc"), "a\nb\nc\n"),
            (Some("a\nb\nc\nd"), "a\nx\ny\nd\ne"),
            (Some("a\nb\nc\nd"), "a\nd"),
            (Some("x\na\nb\nc"), "y\na\nb\nc"),
            (Some("\nx"), "y\nx"),
            (Some("foo"), "bar\nfoo"),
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
    fn compute_diff_hunk_pruning_preserves_context_and_line_numbers() {
        use std::fmt::Write;
        let mut old = String::new();
        let mut new = String::new();
        for i in 1..=20 {
            let _ = writeln!(old, "line {i}");
            if i == 10 {
                new.push_str("line 10 edited\n");
            } else {
                let _ = writeln!(new, "line {i}");
            }
        }
        let (hunk, added, deleted) = compute_diff_hunk(Some(&old), &new);
        assert_eq!((added, deleted), (1, 1));
        assert_eq!(hunk.old_range, 7..14);
        assert_eq!(hunk.new_range, 7..14);
        let lines: Vec<_> = hunk
            .lines()
            .map(|l| (l.kind, l.text, l.old_lineno, l.new_lineno))
            .collect();
        assert_eq!(
            lines,
            vec![
                (DiffLineKind::Unchanged, "line 7", Some(7), Some(7)),
                (DiffLineKind::Unchanged, "line 8", Some(8), Some(8)),
                (DiffLineKind::Unchanged, "line 9", Some(9), Some(9)),
                (DiffLineKind::Deleted, "line 10", Some(10), None),
                (DiffLineKind::Added, "line 10 edited", None, Some(10)),
                (DiffLineKind::Unchanged, "line 11", Some(11), Some(11)),
                (DiffLineKind::Unchanged, "line 12", Some(12), Some(12)),
                (DiffLineKind::Unchanged, "line 13", Some(13), Some(13)),
            ]
        );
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

    #[test]
    fn compute_diff_hunks_splits_distant_edits_and_hides_unchanged_gap() {
        use std::fmt::Write;
        let mut old = String::new();
        let mut new = String::new();
        for i in 1..=60 {
            let _ = writeln!(old, "line {i}");
            if i == 10 {
                new.push_str("line 10 edited\nline 10 extra\n");
            } else if i == 50 {
                new.push_str("line 50 edited\n");
            } else {
                let _ = writeln!(new, "line {i}");
            }
        }

        let (hunks, added, deleted) = compute_diff_hunks(Some(&old), &new);
        assert_eq!((added, deleted), (3, 2));
        assert_eq!(
            hunks.len(),
            2,
            "distant edits must split into separate hunks"
        );
        assert_eq!(hunks[0].old_range, 7..14);
        assert_eq!(hunks[0].new_range, 7..15);
        assert_eq!(hunks[1].old_range, 47..54);
        assert_eq!(hunks[1].new_range, 48..55);

        // Unchanged lines between 14..46 must not be included in either hunk.
        for hunk in &hunks {
            for line in hunk.lines() {
                assert_ne!(line.text, "line 25");
                assert_ne!(line.text, "line 30");
            }
        }
    }

    #[test]
    fn compute_diff_hunks_merges_edits_within_double_context() {
        use std::fmt::Write;
        let mut old = String::new();
        let mut new = String::new();
        for i in 1..=30 {
            let _ = writeln!(old, "line {i}");
            if i == 10 || i == 17 {
                // 6 unchanged lines between 10 and 17 (lines 11..=16) -> must merge into 1 hunk.
                let _ = writeln!(new, "line {i} edited");
            } else {
                let _ = writeln!(new, "line {i}");
            }
        }
        let (hunks, added, deleted) = compute_diff_hunks(Some(&old), &new);
        assert_eq!((added, deleted), (2, 2));
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].old_range, 7..21);
        assert_eq!(hunks[0].new_range, 7..21);

        // 7 unchanged lines between 10 and 18 (lines 11..=17) -> must split into 2 hunks.
        let mut new_split = String::new();
        for i in 1..=30 {
            if i == 10 || i == 18 {
                let _ = writeln!(new_split, "line {i} edited");
            } else {
                let _ = writeln!(new_split, "line {i}");
            }
        }
        let (split_hunks, added2, deleted2) = compute_diff_hunks(Some(&old), &new_split);
        assert_eq!((added2, deleted2), (2, 2));
        assert_eq!(split_hunks.len(), 2);
        assert_eq!(split_hunks[0].old_range, 7..14);
        assert_eq!(split_hunks[1].old_range, 15..22);
    }
}
