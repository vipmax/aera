use crate::multibuffer::{DiffLine, DiffLineKind, DiffLineMeta};
use std::ops::Range;
use std::sync::Arc;

const MAX_WORD_DIFF_LEN: usize = 512;
const MAX_LCS_TOKENS: usize = 200;
const MAX_HUNK_LINES: usize = 250;
const MIN_SIMILARITY: f64 = 0.60;

const FNV_OFFSET_BASIS: u32 = 2_166_136_261;
const FNV_PRIME: u32 = 16_777_619;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub hash: u32,
    pub range: Range<usize>,
}

#[derive(Default)]
struct Scratch {
    old_tokens: Vec<Token>,
    new_tokens: Vec<Token>,
    lcs: Vec<u32>,
    dp: Vec<u8>,
}

pub type WordDiffRanges = Option<Arc<[Range<usize>]>>;

/// Computes intra-line word-level diff byte ranges for a pair of old and new lines.
///
/// Returns `(old_diff_ranges, new_diff_ranges)` as `Option<Arc<[Range<usize>]>>`
/// (with `None` when there are no ranges to highlight, avoiding heap allocations).
pub fn diff_words(old_text: &str, new_text: &str) -> (WordDiffRanges, WordDiffRanges) {
    let mut scratch = Scratch::default();
    diff_words_with_scratch(old_text, new_text, &mut scratch)
}

fn diff_words_with_scratch(
    old_text: &str,
    new_text: &str,
    scratch: &mut Scratch,
) -> (WordDiffRanges, WordDiffRanges) {
    if old_text == new_text {
        return (None, None);
    }

    if old_text.len() > MAX_WORD_DIFF_LEN || new_text.len() > MAX_WORD_DIFF_LEN {
        return (None, None);
    }

    if is_whitespace_or_empty(old_text) && is_whitespace_or_empty(new_text) {
        return diff_whitespace_lines(old_text, new_text);
    }

    tokenize_into(old_text, &mut scratch.old_tokens);
    tokenize_into(new_text, &mut scratch.new_tokens);

    if scratch.old_tokens.is_empty() || scratch.new_tokens.is_empty() {
        return (None, None);
    }

    let total_tokens = scratch.old_tokens.len() + scratch.new_tokens.len();
    let max_possible_lcs = scratch.old_tokens.len().min(scratch.new_tokens.len());
    let max_possible_similarity = (max_possible_lcs * 2) as f64 / total_tokens as f64;
    if max_possible_similarity < MIN_SIMILARITY {
        return (None, None);
    }

    compute_lcs_into(
        &scratch.old_tokens,
        &scratch.new_tokens,
        &mut scratch.dp,
        &mut scratch.lcs,
    );
    if scratch.lcs.is_empty() {
        return (None, None);
    }

    let similarity = (scratch.lcs.len() * 2) as f64 / total_tokens as f64;
    if similarity < MIN_SIMILARITY {
        return (None, None);
    }

    let old_tokens = &scratch.old_tokens;
    let new_tokens = &scratch.new_tokens;
    let lcs = &scratch.lcs;

    let mut old_diffs = Vec::new();
    let mut new_diffs = Vec::new();

    let mut old_idx = 0;
    let mut new_idx = 0;
    let mut lcs_idx = 0;

    while old_idx < old_tokens.len() || new_idx < new_tokens.len() {
        if lcs_idx < lcs.len()
            && old_idx < old_tokens.len()
            && new_idx < new_tokens.len()
            && old_tokens[old_idx].hash == lcs[lcs_idx]
            && new_tokens[new_idx].hash == lcs[lcs_idx]
        {
            old_idx += 1;
            new_idx += 1;
            lcs_idx += 1;
        } else {
            let old_start = old_idx;
            while old_idx < old_tokens.len()
                && (lcs_idx >= lcs.len() || old_tokens[old_idx].hash != lcs[lcs_idx])
            {
                old_idx += 1;
            }
            if old_idx > old_start {
                let start = old_tokens[old_start].range.start;
                let end = old_tokens[old_idx - 1].range.end;
                old_diffs.push(start..end);
            }

            let new_start = new_idx;
            while new_idx < new_tokens.len()
                && (lcs_idx >= lcs.len() || new_tokens[new_idx].hash != lcs[lcs_idx])
            {
                new_idx += 1;
            }
            if new_idx > new_start {
                let start = new_tokens[new_start].range.start;
                let end = new_tokens[new_idx - 1].range.end;
                new_diffs.push(start..end);
            }

            // Safety guarantee: always advance to prevent any infinite loop.
            if old_idx == old_start && new_idx == new_start {
                if old_idx < old_tokens.len()
                    && (lcs_idx >= lcs.len() || old_tokens[old_idx].hash != lcs[lcs_idx])
                {
                    old_diffs.push(old_tokens[old_idx].range.clone());
                    old_idx += 1;
                } else if new_idx < new_tokens.len()
                    && (lcs_idx >= lcs.len() || new_tokens[new_idx].hash != lcs[lcs_idx])
                {
                    new_diffs.push(new_tokens[new_idx].range.clone());
                    new_idx += 1;
                } else {
                    if old_idx < old_tokens.len() {
                        old_diffs.push(old_tokens[old_idx].range.clone());
                        old_idx += 1;
                    }
                    if new_idx < new_tokens.len() {
                        new_diffs.push(new_tokens[new_idx].range.clone());
                        new_idx += 1;
                    }
                    if lcs_idx < lcs.len() {
                        lcs_idx += 1;
                    }
                }
            }
        }
    }

    (
        if old_diffs.is_empty() {
            None
        } else {
            Some(Arc::from(old_diffs))
        },
        if new_diffs.is_empty() {
            None
        } else {
            Some(Arc::from(new_diffs))
        },
    )
}

/// Computes intra-line word diffs for adjacent deleted/added lines in a flat hunk
/// backed by `text`, storing byte ranges directly on each [`DiffLineMeta`].
pub fn process_word_diffs_flat(text: &str, lines: &mut [DiffLineMeta]) {
    if lines.len() > MAX_HUNK_LINES {
        return;
    }

    let mut scratch = Scratch::default();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == DiffLineKind::Deleted {
            let del_start = i;
            while i < lines.len() && lines[i].kind == DiffLineKind::Deleted {
                i += 1;
            }
            let del_count = i - del_start;

            let add_start = i;
            while i < lines.len() && lines[i].kind == DiffLineKind::Added {
                i += 1;
            }
            let add_count = i - add_start;

            if del_count == 1 && add_count == 1 {
                let del_text = text.get(lines[del_start].text_range()).unwrap_or("");
                let add_text = text.get(lines[add_start].text_range()).unwrap_or("");
                let (old_ranges, new_ranges) =
                    diff_words_with_scratch(del_text, add_text, &mut scratch);
                lines[del_start].word_diff_ranges = old_ranges;
                lines[add_start].word_diff_ranges = new_ranges;
            }
        } else {
            i += 1;
        }
    }
}

/// Computes intra-line word diffs for adjacent deleted/added lines in a hunk
/// following balanced word-diff rules:
/// 1. Only one deleted line paired with one added line.
/// 2. Similarity check (skips completely unrelated code rewrites).
pub fn process_word_diffs(lines: &mut [DiffLine]) {
    if lines.len() > MAX_HUNK_LINES {
        return;
    }

    let mut scratch = Scratch::default();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == DiffLineKind::Deleted {
            let del_start = i;
            while i < lines.len() && lines[i].kind == DiffLineKind::Deleted {
                i += 1;
            }
            let del_count = i - del_start;

            let add_start = i;
            while i < lines.len() && lines[i].kind == DiffLineKind::Added {
                i += 1;
            }
            let add_count = i - add_start;

            // Only perform word diff for a single-line replacement. Multi-line
            // replacements are easier to read with line-level highlighting only.
            if del_count == 1 && add_count == 1 {
                let (old_ranges, new_ranges) = diff_words_with_scratch(
                    &lines[del_start].text,
                    &lines[add_start].text,
                    &mut scratch,
                );
                lines[del_start].word_diff_ranges = old_ranges;
                lines[add_start].word_diff_ranges = new_ranges;
            }
        } else {
            i += 1;
        }
    }
}

#[inline]
fn is_whitespace_or_empty(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

fn diff_whitespace_lines(old_text: &str, new_text: &str) -> (WordDiffRanges, WordDiffRanges) {
    let mut prefix_bytes = 0;
    for (oc, nc) in old_text.chars().zip(new_text.chars()) {
        if oc == nc {
            prefix_bytes += oc.len_utf8();
        } else {
            break;
        }
    }

    let old_rem = &old_text[prefix_bytes..];
    let new_rem = &new_text[prefix_bytes..];

    let mut old_suffix_bytes = 0;
    let mut new_suffix_bytes = 0;
    for (oc, nc) in old_rem.chars().rev().zip(new_rem.chars().rev()) {
        if oc == nc {
            old_suffix_bytes += oc.len_utf8();
            new_suffix_bytes += nc.len_utf8();
        } else {
            break;
        }
    }

    let old_end = old_text.len() - old_suffix_bytes;
    let new_end = new_text.len() - new_suffix_bytes;

    #[allow(clippy::single_range_in_vec_init)]
    let old_diffs = if prefix_bytes < old_end {
        Some(Arc::from([prefix_bytes..old_end]))
    } else {
        None
    };
    #[allow(clippy::single_range_in_vec_init)]
    let new_diffs = if prefix_bytes < new_end {
        Some(Arc::from([prefix_bytes..new_end]))
    } else {
        None
    };

    (old_diffs, new_diffs)
}

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Splits `text` into word, whitespace, and punctuation tokens with UTF-8 byte ranges
/// and 32-bit FNV-1a hashes.
pub fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    tokenize_into(text, &mut tokens);
    tokens
}

fn tokenize_into(text: &str, tokens: &mut Vec<Token>) {
    tokens.clear();
    if text.is_empty() {
        return;
    }

    let mut chars = text.char_indices().peekable();

    while let Some(&(start, ch)) = chars.peek() {
        let mut h = FNV_OFFSET_BASIS;
        let mut end = start;

        if ch.is_whitespace() {
            while let Some(&(idx, c)) = chars.peek() {
                if !c.is_whitespace() {
                    break;
                }
                h = (h ^ (c as u32)).wrapping_mul(FNV_PRIME);
                end = idx + c.len_utf8();
                chars.next();
            }
        } else if is_word_char(ch) {
            while let Some(&(idx, c)) = chars.peek() {
                if !is_word_char(c) {
                    break;
                }
                h = (h ^ (c as u32)).wrapping_mul(FNV_PRIME);
                end = idx + c.len_utf8();
                chars.next();
            }
        } else {
            h = (h ^ (ch as u32)).wrapping_mul(FNV_PRIME);
            end = start + ch.len_utf8();
            chars.next();
        }

        tokens.push(Token {
            hash: h,
            range: start..end,
        });
    }
}

fn compute_lcs_into(a: &[Token], b: &[Token], dp: &mut Vec<u8>, lcs: &mut Vec<u32>) {
    lcs.clear();
    let n = a.len().min(MAX_LCS_TOKENS);
    let m = b.len().min(MAX_LCS_TOKENS);
    if n == 0 || m == 0 {
        return;
    }

    let stride = m + 1;
    let total_size = (n + 1) * stride;
    dp.clear();
    dp.resize(total_size, 0);

    for (i, a_tok) in a.iter().enumerate().take(n) {
        let row_offset = (i + 1) * stride;
        let prev_row_offset = i * stride;
        let a_hash = a_tok.hash;
        for (j, b_tok) in b.iter().enumerate().take(m) {
            if a_hash == b_tok.hash {
                dp[row_offset + j + 1] = dp[prev_row_offset + j].wrapping_add(1);
            } else {
                dp[row_offset + j + 1] = dp[prev_row_offset + j + 1].max(dp[row_offset + j]);
            }
        }
    }

    let mut i = n;
    let mut j = m;
    while i > 0 && j > 0 {
        let row_offset = i * stride;
        let prev_row_offset = (i - 1) * stride;
        if a[i - 1].hash == b[j - 1].hash {
            lcs.push(a[i - 1].hash);
            i -= 1;
            j -= 1;
        } else if dp[prev_row_offset + j] >= dp[row_offset + j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }

    lcs.reverse();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(kind: DiffLineKind, text: &str) -> DiffLine {
        DiffLine {
            kind,
            text: text.to_string(),
            old_lineno: None,
            new_lineno: None,
            word_diff_ranges: None,
        }
    }

    #[test]
    fn test_basic_word_diff() {
        let old = "let count = items.len();";
        let new = "let total = items.len();";
        let (old_ranges, new_ranges) = diff_words(old, new);
        let old_ranges = old_ranges.expect("old ranges");
        let new_ranges = new_ranges.expect("new ranges");
        assert_eq!(old_ranges.len(), 1);
        assert_eq!(new_ranges.len(), 1);
        assert_eq!(&old[old_ranges[0].clone()], "count");
        assert_eq!(&new[new_ranges[0].clone()], "total");
    }

    #[test]
    fn test_utf8_and_emoji_word_diff() {
        let old = "let msg = \"Привет 👋 мир\";";
        let new = "let msg = \"Привет 🚀 мир\";";
        let (old_ranges, new_ranges) = diff_words(old, new);
        let old_ranges = old_ranges.expect("old ranges");
        let new_ranges = new_ranges.expect("new ranges");
        assert_eq!(old_ranges.len(), 1);
        assert_eq!(new_ranges.len(), 1);
        assert_eq!(&old[old_ranges[0].clone()], "👋");
        assert_eq!(&new[new_ranges[0].clone()], "🚀");
    }

    #[test]
    fn test_dissimilar_lines_suppressed() {
        let old = "fn alpha(x: i32) -> i32 { x + 1 }";
        let new = "println!(\"completely different {}\", value);";
        let (old_ranges, new_ranges) = diff_words(old, new);
        assert!(old_ranges.is_none());
        assert!(new_ranges.is_none());
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn test_whitespace_only_lines() {
        let (o1, n1) = diff_words("", "    ");
        assert!(o1.is_none());
        assert_eq!(n1.as_deref(), Some(&[0..4][..]));

        let (o2, n2) = diff_words("    ", "");
        assert_eq!(o2.as_deref(), Some(&[0..4][..]));
        assert!(n2.is_none());

        let (o3, n3) = diff_words("  ", "    ");
        assert!(o3.is_none());
        assert_eq!(n3.as_deref(), Some(&[2..4][..]));
    }

    #[test]
    fn test_long_line_skipped() {
        let old = "a".repeat(600);
        let new = "b".repeat(600);
        let (old_ranges, new_ranges) = diff_words(&old, &new);
        assert!(old_ranges.is_none());
        assert!(new_ranges.is_none());
    }

    #[test]
    fn test_process_word_diffs_single_vs_multiline() {
        let mut single = vec![
            line(DiffLineKind::Unchanged, "fn main() {"),
            line(DiffLineKind::Deleted, "    let a = 1;"),
            line(DiffLineKind::Added, "    let a = 2;"),
            line(DiffLineKind::Unchanged, "}"),
        ];
        process_word_diffs(&mut single);
        let del_r = single[1].word_diff_ranges.as_ref().expect("deleted diff");
        let add_r = single[2].word_diff_ranges.as_ref().expect("added diff");
        assert_eq!(del_r.len(), 1);
        assert_eq!(add_r.len(), 1);
        assert_eq!(&single[1].text[del_r[0].clone()], "1");
        assert_eq!(&single[2].text[add_r[0].clone()], "2");

        let mut multi = vec![
            line(DiffLineKind::Deleted, "    let a = 1;"),
            line(DiffLineKind::Deleted, "    let b = 2;"),
            line(DiffLineKind::Added, "    let a = 3;"),
            line(DiffLineKind::Added, "    let b = 4;"),
        ];
        process_word_diffs(&mut multi);
        assert!(multi.iter().all(|l| l.word_diff_ranges.is_none()));
    }
}
