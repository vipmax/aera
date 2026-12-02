//! Pure-Rust text, UTF-8 boundary, search, numeric clamping, and base64 utilities.

use std::ops::{ControlFlow, Range};
use std::path::Path;

/// Clamps `idx` down to the nearest valid UTF-8 character boundary within `0..=s.len()`.
pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Returns the byte offset of the previous UTF-8 character before `idx`, or `0`.
pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Returns the byte offset of the next UTF-8 character after `idx`, or `s.len()`.
pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Returns `true` if `c` is considered part of an identifier/word.
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Prose word selection: selects the enclosing word run if `raw_offset` lands on a word char,
/// or just the single non-word character otherwise.
pub fn word_range_at(s: &str, raw_offset: usize) -> Range<usize> {
    if s.is_empty() {
        return 0..0;
    }
    let off = clamp_char_boundary(s, raw_offset);
    let probe = if off == s.len() {
        s.char_indices().next_back().map_or(0, |(i, _)| i)
    } else {
        off
    };
    let Some(ch) = s[probe..].chars().next() else {
        return off..off;
    };
    if !is_word_char(ch) {
        return probe..(probe + ch.len_utf8());
    }

    let start = s[..probe]
        .char_indices()
        .rev()
        .find(|(_, c)| !is_word_char(*c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = s[probe..]
        .char_indices()
        .find(|(_, c)| !is_word_char(*c))
        .map_or(s.len(), |(i, _)| probe + i);
    start..end
}

/// Editor token-run selection: groups contiguous word, whitespace, or punctuation characters
/// around `byte_offset`. When `bias_prev_word` is `true`, landing on a non-word character
/// immediately after a word character biases selection onto the preceding word (terminal behavior).
pub fn token_range_at(s: &str, byte_offset: usize, bias_prev_word: bool) -> Range<usize> {
    if s.is_empty() {
        return 0..0;
    }
    let idx = clamp_char_boundary(s, byte_offset);
    let mut target = idx;
    if target == s.len() && target > 0 {
        target = prev_char_boundary(s, target);
    } else if bias_prev_word && target > 0 {
        let cur_is_word = s[target..].chars().next().is_some_and(is_word_char);
        if !cur_is_word {
            let prev = prev_char_boundary(s, target);
            if s[prev..target].chars().next().is_some_and(is_word_char) {
                target = prev;
            }
        }
    }
    let ch = s[target..].chars().next().unwrap_or(' ');
    let target_is_word = is_word_char(ch);

    let mut start = target;
    while start > 0 {
        let prev = prev_char_boundary(s, start);
        let c = s[prev..start].chars().next().unwrap_or(' ');
        if is_word_char(c) != target_is_word || c.is_whitespace() != ch.is_whitespace() {
            break;
        }
        start = prev;
    }

    let mut end = next_char_boundary(s, target);
    while end < s.len() {
        let c = s[end..].chars().next().unwrap_or(' ');
        if is_word_char(c) != target_is_word || c.is_whitespace() != ch.is_whitespace() {
            break;
        }
        end = next_char_boundary(s, end);
    }
    start..end
}

/// Moves backward from `byte_offset` to the start of the previous word.
pub fn prev_word_boundary(s: &str, byte_offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_offset);
    let mut i = clamped;
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let c = s[prev..i].chars().next().unwrap_or(' ');
        if !c.is_whitespace() {
            break;
        }
        i = prev;
    }
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let c = s[prev..i].chars().next().unwrap_or(' ');
        if c.is_whitespace() || !is_word_char(c) {
            break;
        }
        i = prev;
    }
    if i == clamped && i > 0 {
        prev_char_boundary(s, i)
    } else {
        i
    }
}

/// Moves forward from `byte_offset` to the end of the next word.
pub fn next_word_boundary(s: &str, byte_offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_offset);
    let mut i = clamped;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if !c.is_whitespace() {
            break;
        }
        i = next_char_boundary(s, i);
    }
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if c.is_whitespace() || !is_word_char(c) {
            break;
        }
        i = next_char_boundary(s, i);
    }
    if i == clamped && i < s.len() {
        next_char_boundary(s, i)
    } else {
        i
    }
}

fn scan_case_insensitive_ranges(
    text: &str,
    query_lower: &str,
    query_chars: &[char],
    mut on_match: impl FnMut(Range<usize>) -> ControlFlow<()>,
) -> ControlFlow<()> {
    if query_lower.is_empty() || text.is_empty() {
        return ControlFlow::Continue(());
    }
    if text.is_ascii() && query_lower.is_ascii() {
        let tb = text.as_bytes();
        let qb = query_lower.as_bytes();
        if qb.len() > tb.len() {
            return ControlFlow::Continue(());
        }
        let mut i = 0;
        while i + qb.len() <= tb.len() {
            if tb[i..i + qb.len()].eq_ignore_ascii_case(qb) {
                on_match(i..(i + qb.len()))?;
                i += qb.len();
            } else {
                i += 1;
            }
        }
        return ControlFlow::Continue(());
    }

    let owned_chars;
    let q_slice = if query_chars.is_empty() {
        owned_chars = query_lower.chars().collect::<Vec<_>>();
        &owned_chars[..]
    } else {
        query_chars
    };
    if q_slice.is_empty() {
        return ControlFlow::Continue(());
    }

    let mut iter = text.char_indices();
    while let Some((start_col, first_ch)) = iter.next() {
        let mut q_idx = 0usize;
        let mut matched = true;
        for lc in first_ch.to_lowercase() {
            if q_idx >= q_slice.len() || lc != q_slice[q_idx] {
                matched = false;
                break;
            }
            q_idx += 1;
        }
        if !matched {
            continue;
        }

        let mut lookahead = iter.clone();
        let mut last_end = start_col + first_ch.len_utf8();
        while q_idx < q_slice.len() {
            let Some((idx, ch)) = lookahead.next() else {
                matched = false;
                break;
            };
            for lc in ch.to_lowercase() {
                if q_idx >= q_slice.len() || lc != q_slice[q_idx] {
                    matched = false;
                    break;
                }
                q_idx += 1;
            }
            if !matched {
                break;
            }
            last_end = idx + ch.len_utf8();
        }

        if matched && q_idx == q_slice.len() {
            on_match(start_col..last_end)?;
            iter = lookahead;
        }
    }
    ControlFlow::Continue(())
}

/// Returns `true` if `text` contains at least one case-insensitive match of `query_lower`,
/// short-circuiting immediately on the first hit with zero heap allocations when `query_chars`
/// is supplied (or both inputs are ASCII).
pub fn has_case_insensitive_match(text: &str, query_lower: &str, query_chars: &[char]) -> bool {
    scan_case_insensitive_ranges(text, query_lower, query_chars, |_| ControlFlow::Break(()))
        .is_break()
}

/// Finds non-overlapping case-insensitive matches of `query_lower` in `text`, invoking `on_match`
/// with exact UTF-8 byte ranges in `text`.
///
/// `query_lower` must already be lowercased; `query_chars` may optionally supply its pre-collected
/// `char` slice to avoid re-collecting across many lines.
pub fn find_case_insensitive_ranges(
    text: &str,
    query_lower: &str,
    query_chars: &[char],
    mut on_match: impl FnMut(Range<usize>),
) {
    let _ = scan_case_insensitive_ranges(text, query_lower, query_chars, |range| {
        on_match(range);
        ControlFlow::Continue(())
    });
}

/// Clamps `value` into `[min, max]`, safely handling `NaN`, non-finite values, and inverted bounds.
pub fn clamp_finite_f64(value: f64, min: f64, max: f64) -> f64 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    }
}

/// Clamps `value` into `[min, max]`, safely handling `NaN`, non-finite values, and inverted bounds.
pub fn clamp_finite_f32(value: f32, min: f32, max: f32) -> f32 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    }
}

/// Clamps `value` into `[min, max]`, substituting `fallback` (also clamped) if `value` is non-finite.
pub fn clamp_finite_f32_or(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else if fallback.is_finite() {
        fallback.clamp(lo, hi)
    } else {
        lo
    }
}

/// Returns `true` if `path` has a recognized Markdown file extension.
pub fn is_markdown_path(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("md")
            || ext.eq_ignore_ascii_case("markdown")
            || ext.eq_ignore_ascii_case("mdx")
    })
}

/// Encodes `bytes` into standard padded Base64.
pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Decodes standard or URL-safe Base64 (optionally prefixed with a `data:...;base64,` URI).
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let payload = input
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,").map(|(_, b)| b))
        .unwrap_or(input);
    let mut out = Vec::with_capacity(payload.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in payload.as_bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_boundaries_handle_multibyte_and_out_of_bounds() {
        let s = "a🚀б";
        assert_eq!(clamp_char_boundary(s, 0), 0);
        assert_eq!(clamp_char_boundary(s, 2), 1);
        assert_eq!(clamp_char_boundary(s, 99), s.len());
        assert_eq!(next_char_boundary(s, 1), 5);
        assert_eq!(prev_char_boundary(s, 5), 1);
        assert_eq!(prev_char_boundary(s, 0), 0);
    }

    #[test]
    fn word_and_token_ranges_handle_ascii_and_cyrillic() {
        let s = "foo_bar  привет!";
        assert_eq!(&s[word_range_at(s, 2)], "foo_bar");
        assert_eq!(&s[word_range_at(s, 7)], " ");
        assert_eq!(&s[token_range_at(s, 7, false)], "  ");
        assert_eq!(&s[token_range_at(s, 7, true)], "foo_bar");
        let cyr_start = s.find("привет").expect("cyrillic");
        assert_eq!(&s[word_range_at(s, cyr_start + 2)], "привет");
    }

    #[test]
    fn search_handles_ascii_cyrillic_and_unicode_case_expansion() {
        let mut out = Vec::new();
        find_case_insensitive_ranges("let x = Let(LET);", "let", &[], |r| out.push(r));
        assert_eq!(out, vec![0..3, 8..11, 12..15]);

        // Turkish dotted capital 'İ' expands to 2 chars ("i\u{307}") when lowercased.
        let text = "İzmir alpha";
        let mut alpha = Vec::new();
        find_case_insensitive_ranges(text, "alpha", &[], |r| alpha.push(r));
        assert_eq!(alpha.len(), 1);
        assert_eq!(&text[alpha[0].clone()], "alpha");

        let mut izmir = Vec::new();
        find_case_insensitive_ranges(text, &"İzmir".to_lowercase(), &[], |r| izmir.push(r));
        assert_eq!(izmir.len(), 1);
        assert_eq!(&text[izmir[0].clone()], "İzmir");
    }

    #[test]
    fn clamp_finite_guards_nan_inf_and_inverted_bounds() {
        assert_eq!(clamp_finite_f64(f64::NAN, 0.0, 100.0), 0.0);
        assert_eq!(clamp_finite_f64(50.0, 0.0, f64::NAN), 0.0);
        assert_eq!(clamp_finite_f64(50.0, f64::NAN, 10.0), 10.0);
        assert_eq!(clamp_finite_f64(50.0, 0.0, -2.0), 0.0);
        assert_eq!(clamp_finite_f32(f32::INFINITY, 1.0, 5.0), 1.0);
        assert_eq!(clamp_finite_f32(0.5, 2.0, 1.0), 2.0);
        assert_eq!(clamp_finite_f32_or(f32::NAN, 8.0, 24.0, 13.0), 13.0);
    }

    #[test]
    fn markdown_path_and_base64_roundtrip() {
        assert!(is_markdown_path("README.md"));
        assert!(is_markdown_path("docs/guide.MDX"));
        assert!(is_markdown_path("notes.markdown"));
        assert!(!is_markdown_path("src/main.rs"));

        let data = b"hello aera\x00\xff!";
        let b64 = encode_base64(data);
        assert_eq!(decode_base64(&b64).as_deref(), Some(data.as_slice()));
        let uri = format!("data:application/octet-stream;base64,{b64}");
        assert_eq!(decode_base64(&uri).as_deref(), Some(data.as_slice()));
    }

    #[test]
    fn has_case_insensitive_match_covers_ascii_unicode_and_non_ascii_haystack() {
        let q_ascii: Vec<char> = "needle".chars().collect();
        assert!(has_case_insensitive_match(
            "foo NEEDLE bar",
            "needle",
            &q_ascii
        ));
        assert!(has_case_insensitive_match(
            "комментарий — Needle тут",
            "needle",
            &q_ascii
        ));
        assert!(!has_case_insensitive_match(
            "комментарий без совпадений",
            "needle",
            &q_ascii
        ));
        assert!(!has_case_insensitive_match("", "needle", &q_ascii));
        assert!(!has_case_insensitive_match("abc", "", &[]));

        let q_cyr: Vec<char> = "привет".chars().collect();
        assert!(has_case_insensitive_match(
            "Скажем ПРИВЕТ миру",
            "привет",
            &q_cyr
        ));
        assert!(!has_case_insensitive_match(
            "Скажем пока миру",
            "привет",
            &q_cyr
        ));
    }
}
