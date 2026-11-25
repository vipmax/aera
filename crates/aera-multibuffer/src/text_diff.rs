//! Line-level diff statistics and [`DiffHunk`] construction powered by `imara-diff`.

use imara_diff::{Algorithm, Diff, InternedInput};

use crate::{DiffHunk, DiffLine, DiffLineKind, process_word_diffs};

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

/// Computes a unified [`DiffHunk`] with word-level diff highlights and `(added, deleted)` counts.
pub fn compute_diff_hunk(old_text: Option<&str>, new_text: &str) -> (DiffHunk, usize, usize) {
    let Some(old_str) = old_text else {
        let lines: Vec<DiffLine> = new_text
            .lines()
            .enumerate()
            .map(|(i, t)| DiffLine {
                kind: DiffLineKind::Added,
                text: t.to_string(),
                old_lineno: None,
                new_lineno: Some(i + 1),
                word_diff_ranges: None,
            })
            .collect();
        let added = lines.len();
        return (
            DiffHunk {
                old_range: 1..1,
                new_range: 1..(added + 1),
                lines,
            },
            added,
            0,
        );
    };

    let (input, diff) = compute_imara_diff(old_str, new_text);
    let hunks: Vec<_> = diff.hunks().collect();
    if hunks.is_empty() {
        return (
            DiffHunk {
                old_range: 1..1,
                new_range: 1..1,
                lines: Vec::new(),
            },
            0,
            0,
        );
    }

    let old_total = input.before.len();
    let new_total = input.after.len();
    let first = &hunks[0];
    let last = &hunks[hunks.len() - 1];

    let ctx_start_old = (first.before.start as usize).saturating_sub(HUNK_CONTEXT_LINES);
    let ctx_start_new = (first.after.start as usize).saturating_sub(HUNK_CONTEXT_LINES);
    let ctx_end_old = (last.before.end as usize + HUNK_CONTEXT_LINES).min(old_total);
    let ctx_end_new = (last.after.end as usize + HUNK_CONTEXT_LINES).min(new_total);

    let mut lines = Vec::new();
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
            lines.push(DiffLine {
                kind: DiffLineKind::Unchanged,
                text: input.interner[input.before[cur_old]].to_string(),
                old_lineno: Some(cur_old + 1),
                new_lineno: Some(cur_new + 1),
                word_diff_ranges: None,
            });
            cur_old += 1;
            cur_new += 1;
        }

        for old_ix in b_start..b_end {
            lines.push(DiffLine {
                kind: DiffLineKind::Deleted,
                text: input.interner[input.before[old_ix]].to_string(),
                old_lineno: Some(old_ix + 1),
                new_lineno: None,
                word_diff_ranges: None,
            });
            deleted += 1;
        }
        for new_ix in a_start..a_end {
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                text: input.interner[input.after[new_ix]].to_string(),
                old_lineno: None,
                new_lineno: Some(new_ix + 1),
                word_diff_ranges: None,
            });
            added += 1;
        }

        cur_old = b_end;
        cur_new = a_end;
    }

    while cur_old < ctx_end_old && cur_new < ctx_end_new {
        lines.push(DiffLine {
            kind: DiffLineKind::Unchanged,
            text: input.interner[input.before[cur_old]].to_string(),
            old_lineno: Some(cur_old + 1),
            new_lineno: Some(cur_new + 1),
            word_diff_ranges: None,
        });
        cur_old += 1;
        cur_new += 1;
    }

    process_word_diffs(&mut lines);
    let hunk = DiffHunk {
        old_range: (ctx_start_old + 1)..(ctx_end_old + 1),
        new_range: (ctx_start_new + 1)..(ctx_end_new + 1),
        lines,
    };
    (hunk, added, deleted)
}

#[cfg(test)]
mod tests {
    use super::{compute_diff_hunk, diff_line_counts};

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
}
