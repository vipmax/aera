use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Entity, FocusHandle, HighlightStyle, SharedString, Subscription, WeakEntity,
    Window,
};

use crate::inline_image::INLINE_IMAGE_MARKER;
use crate::markdown::MarkdownLink;
use crate::selection::clamp_char_boundary;
use crate::text_input::PromptInput;

const FOCUSED_MARKER_PREFIX: &str = "\n(Focused on: \"";
const FOCUSED_MARKER_SUFFIX: &str = "\")";

#[derive(Clone, Debug)]
pub struct MultibufferQuoteTarget {
    pub item_id: Option<u64>,
    pub mb_view: WeakEntity<aera_multibuffer::MultiBufferView>,
    pub block_id: u64,
    pub start_excerpt_index: usize,
    pub start_code_offset: usize,
    pub start_col: usize,
    pub end_excerpt_index: usize,
    pub end_code_offset: usize,
    pub end_col: usize,
    pub file_path: String,
    pub end_file_path: Option<String>,
    pub start_lineno: Option<usize>,
    pub end_lineno: Option<usize>,
    pub detached: bool,
}

pub type TerminalSlotHeightCallback = Arc<dyn Fn(u64, usize, &mut App)>;
pub type TerminalSlotRemoveCallback = Arc<dyn Fn(u64, &mut App)>;
pub type TerminalFocusSourceCallback = Arc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct TerminalQuoteCallbacks {
    pub set_height: TerminalSlotHeightCallback,
    pub remove_slot: TerminalSlotRemoveCallback,
    pub focus_source: TerminalFocusSourceCallback,
}

impl std::fmt::Debug for TerminalQuoteCallbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalQuoteCallbacks")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct TerminalQuoteTarget {
    pub slot_id: u64,
    pub tab_id: u64,
    pub start_line_idx: usize,
    pub start_col: usize,
    pub command: String,
    pub working_directory: String,
    pub detached: bool,
    pub callbacks: TerminalQuoteCallbacks,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalInlineQuoteRequest {
    pub tab_id: u64,
    pub start_block_id: u64,
    pub start_line_idx: usize,
    pub start_col: usize,
    pub end_block_id: u64,
    pub end_line_idx: usize,
    pub end_col: usize,
    pub command: String,
    pub working_directory: String,
    pub selected_text: String,
    pub context_text: String,
    pub initial_char: String,
    pub line_height: f32,
}

pub type RenderTerminalInlineQuoteSlotFn = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

pub struct OpenedTerminalInlineQuote {
    pub slot_id: u64,
    pub focus_handle: FocusHandle,
    pub render: RenderTerminalInlineQuoteSlotFn,
}

impl std::fmt::Debug for OpenedTerminalInlineQuote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenedTerminalInlineQuote")
            .field("slot_id", &self.slot_id)
            .finish_non_exhaustive()
    }
}

pub type MarkdownSlotRemoveCallback = Arc<dyn Fn(u64, &mut App)>;
pub type MarkdownFocusSourceCallback = Arc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct MarkdownQuoteCallbacks {
    pub remove_slot: MarkdownSlotRemoveCallback,
    pub focus_source: MarkdownFocusSourceCallback,
}

impl std::fmt::Debug for MarkdownQuoteCallbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownQuoteCallbacks")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct MarkdownQuoteTarget {
    pub slot_id: u64,
    pub file_path: String,
    pub start_block_id: usize,
    pub start_offset: usize,
    pub start_lineno: Option<usize>,
    pub end_lineno: Option<usize>,
    pub detached: bool,
    pub callbacks: MarkdownQuoteCallbacks,
}

#[derive(Clone, Debug)]
pub struct SubagentQuoteTarget {
    pub child_chat: WeakEntity<crate::chat_view::ChatView>,
    pub subagent_session_id: String,
    pub subagent_title: String,
    pub child_item_id: u64,
    pub detached: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownInlineQuoteRequest {
    pub file_path: String,
    pub start_block_id: usize,
    pub start_offset: usize,
    pub end_block_id: usize,
    pub end_offset: usize,
    pub start_lineno: Option<usize>,
    pub end_lineno: Option<usize>,
    pub selected_text: String,
    pub context_text: String,
    pub initial_char: String,
}

pub type RenderMarkdownInlineQuoteSlotFn = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement>;
pub type DismissMarkdownInlineQuoteSlotFn = Arc<dyn Fn(&mut Window, &mut App)>;

pub struct OpenedMarkdownInlineQuote {
    pub slot_id: u64,
    pub focus_handle: FocusHandle,
    pub render: RenderMarkdownInlineQuoteSlotFn,
    pub dismiss: DismissMarkdownInlineQuoteSlotFn,
}

impl std::fmt::Debug for OpenedMarkdownInlineQuote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenedMarkdownInlineQuote")
            .field("slot_id", &self.slot_id)
            .finish_non_exhaustive()
    }
}

pub struct InlineQuoteDraft {
    pub id: u64,
    pub item_id: u64,
    pub source_label: SharedString,
    pub selected_range: Range<usize>,
    /// Per-item highlight spans for earlier items in a multi-item chat selection.
    /// Empty for single-item quotes (which highlight `(item_id, selected_range)` directly).
    pub extra_highlights: Vec<(u64, Range<usize>)>,
    pub selected_text: String,
    pub context_text: String,
    pub input: Entity<PromptInput>,
    pub composer_input: Entity<PromptInput>,
    pub last_content_len: usize,
    pub last_image_count: usize,
    pub last_explicit_lines: usize,
    pub multibuffer: Option<MultibufferQuoteTarget>,
    pub terminal: Option<TerminalQuoteTarget>,
    pub markdown: Option<MarkdownQuoteTarget>,
    pub subagent: Option<SubagentQuoteTarget>,
    #[allow(clippy::pub_underscore_fields)]
    pub _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for InlineQuoteDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineQuoteDraft")
            .field("id", &self.id)
            .field("item_id", &self.item_id)
            .field("selected_range", &self.selected_range)
            .field("extra_highlights_len", &self.extra_highlights.len())
            .field("selected_text_len", &self.selected_text.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusedQuote {
    pub context_text: String,
    pub selected_text: String,
    pub highlight_range: Option<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextSplitSegment {
    pub text_range: Option<Range<usize>>,
    pub draft_ids_after: Vec<u64>,
}

fn effective_selection_end(plain: &str, start: usize, end: usize) -> usize {
    if end > start && plain.as_bytes()[end - 1] == b'\n' {
        end - 1
    } else {
        end
    }
}

/// Extracts the surrounding line/paragraph context for a byte selection range in `plain`.
pub fn extract_context_for_selection(plain: &str, range: Range<usize>) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let start = clamp_char_boundary(plain, range.start);
    let end = clamp_char_boundary(plain, range.end).max(start);
    let effective_end = effective_selection_end(plain, start, end);

    let line_start = plain[..start].rfind('\n').map_or(0, |idx| idx + 1);
    let line_end = plain[effective_end..]
        .find('\n')
        .map_or(plain.len(), |rel| effective_end + rel);

    let context = plain[line_start..line_end].trim();
    if context.is_empty() {
        plain[start..end].trim().to_string()
    } else {
        context.to_string()
    }
}

/// Computes how a plain text block should be split into text segments and interleaved inline
/// quote composers. Matches `Inline (Expand Paragraph)` behavior: each quote expands immediately
/// after the paragraph/line (`\n`) containing the end of its selection, pushing following lines
/// and subsequent chat blocks downward.
pub fn compute_text_split_plan(
    plain: &str,
    drafts: &[(u64, Range<usize>)],
) -> Vec<TextSplitSegment> {
    let len = plain.len();
    if drafts.is_empty() {
        return vec![TextSplitSegment {
            text_range: (len > 0).then_some(0..len),
            draft_ids_after: Vec::new(),
        }];
    }
    if len == 0 {
        return vec![TextSplitSegment {
            text_range: None,
            draft_ids_after: drafts.iter().map(|(id, _)| *id).collect(),
        }];
    }

    let mut ordered_drafts: Vec<(u64, Range<usize>)> = drafts.to_vec();
    ordered_drafts.sort_by_key(|(id, r)| (r.start, r.end, *id));

    let mut groups_by_para_end: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
    for (id, raw_range) in ordered_drafts {
        let sel_start = clamp_char_boundary(plain, raw_range.start);
        let sel_end = clamp_char_boundary(plain, raw_range.end).max(sel_start);
        let effective_end = effective_selection_end(plain, sel_start, sel_end);
        let para_end = if effective_end < len {
            plain[effective_end..]
                .find('\n')
                .map_or(len, |rel| effective_end + rel)
        } else {
            len
        };
        groups_by_para_end.entry(para_end).or_default().push(id);
    }

    let mut plan = Vec::new();
    let mut cursor = 0usize;

    for (para_end, draft_ids) in groups_by_para_end {
        let mut seg_end = para_end.max(cursor);
        while seg_end > cursor && plain.as_bytes()[seg_end - 1] == b'\n' {
            seg_end -= 1;
        }
        let text_range = (seg_end > cursor).then_some(cursor..seg_end);
        plan.push(TextSplitSegment {
            text_range,
            draft_ids_after: draft_ids,
        });

        let mut next_cursor = para_end.max(cursor);
        while next_cursor < len && plain.as_bytes()[next_cursor] == b'\n' {
            next_cursor += 1;
        }
        cursor = next_cursor;
    }

    if cursor < len {
        plan.push(TextSplitSegment {
            text_range: Some(cursor..len),
            draft_ids_after: Vec::new(),
        });
    }

    plan
}

pub fn slice_highlights_for_segment(
    highlights: &[(Range<usize>, HighlightStyle)],
    seg: &Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    highlights
        .iter()
        .filter_map(|(r, style)| {
            let s = r.start.max(seg.start);
            let e = r.end.min(seg.end);
            (s < e).then(|| ((s - seg.start)..(e - seg.start), *style))
        })
        .collect()
}

pub fn slice_links_for_segment(links: &[MarkdownLink], seg: &Range<usize>) -> Vec<MarkdownLink> {
    links
        .iter()
        .filter_map(|link| {
            let s = link.range.start.max(seg.start);
            let e = link.range.end.min(seg.end);
            (s < e).then(|| MarkdownLink {
                range: (s - seg.start)..(e - seg.start),
                url: link.url.clone(),
            })
        })
        .collect()
}

pub fn slice_range_for_segment(
    range: Option<Range<usize>>,
    seg: &Range<usize>,
) -> Option<Range<usize>> {
    let r = range?;
    let s = r.start.max(seg.start);
    let e = r.end.min(seg.end);
    (s < e).then(|| (s - seg.start)..(e - seg.start))
}

/// Formats one inline quote entry as a markdown blockquote with a `(Focused on: "...")`
/// marker when the selection is a sub-phrase of `context_text`, followed by `user_text`.
pub fn format_inline_quote_prompt(
    context_text: &str,
    selected_text: &str,
    user_text: &str,
) -> String {
    let clean_user = user_text
        .replace(INLINE_IMAGE_MARKER, "")
        .trim()
        .to_string();
    let quoted_context = context_text.trim();
    let selected = selected_text.trim();

    let mut quote_lines: Vec<String> = Vec::new();
    if !quoted_context.is_empty() {
        for line in quoted_context.lines() {
            quote_lines.push(format!("> {line}"));
        }
        if !selected.is_empty() && selected != quoted_context {
            let single_line_selected = selected.split_whitespace().collect::<Vec<_>>().join(" ");
            quote_lines.push(format!("> (Focused on: \"{single_line_selected}\")"));
        }
    } else if !selected.is_empty() {
        for line in selected.lines() {
            quote_lines.push(format!("> {line}"));
        }
    }

    let quote_block = quote_lines.join("\n");
    match (quote_block.is_empty(), clean_user.is_empty()) {
        (true, _) => clean_user,
        (false, true) => quote_block,
        (false, false) => format!("{quote_block}\n\n{clean_user}"),
    }
}

/// Formats an inline quote taken from a read-only subagent view for submission to the parent agent.
pub fn format_subagent_quote_prompt(
    subagent_title: &str,
    context_text: &str,
    selected_text: &str,
    user_text: &str,
) -> String {
    let body = format_inline_quote_prompt(context_text, selected_text, user_text);
    let title = subagent_title.trim();
    if title.is_empty() || body.is_empty() {
        body
    } else {
        format!("From subagent \"{title}\":\n{body}")
    }
}

pub fn format_code_location(
    file_path: &str,
    start_lineno: Option<usize>,
    end_lineno: Option<usize>,
) -> String {
    let trimmed = file_path.trim();
    match (trimmed.is_empty(), start_lineno, end_lineno) {
        (true, Some(s), Some(e)) if s == e => format!("line {s}"),
        (true, Some(s), Some(e)) => format!("lines {s}-{e}"),
        (true, Some(s), None) | (true, None, Some(s)) => format!("line {s}"),
        (true, None, None) => String::new(),
        (false, Some(s), Some(e)) if s == e => format!("{trimmed}:{s}"),
        (false, Some(s), Some(e)) => format!("{trimmed}:{s}-{e}"),
        (false, Some(s), None) | (false, None, Some(s)) => format!("{trimmed}:{s}"),
        (false, None, None) => trimmed.to_string(),
    }
}

pub fn format_code_location_range(
    file_path: &str,
    end_file_path: Option<&str>,
    start_lineno: Option<usize>,
    end_lineno: Option<usize>,
) -> String {
    if let Some(end_fp) = end_file_path {
        let start_trimmed = file_path.trim();
        let end_trimmed = end_fp.trim();
        if !end_trimmed.is_empty() && end_trimmed != start_trimmed {
            let start_loc = format_code_location(start_trimmed, start_lineno, start_lineno);
            let end_loc = format_code_location(end_trimmed, end_lineno, end_lineno);
            return match (start_loc.is_empty(), end_loc.is_empty()) {
                (false, false) => format!("{start_loc} – {end_loc}"),
                (false, true) => start_loc,
                (true, false) => end_loc,
                (true, true) => String::new(),
            };
        }
    }
    format_code_location(file_path, start_lineno, end_lineno)
}

pub fn format_code_quote_prompt(
    file_path: &str,
    end_file_path: Option<&str>,
    start_lineno: Option<usize>,
    end_lineno: Option<usize>,
    context_text: &str,
    selected_text: &str,
    user_text: &str,
) -> String {
    let clean_user = user_text
        .replace(INLINE_IMAGE_MARKER, "")
        .trim()
        .to_string();
    let quoted_context = context_text.trim_matches('\n');
    let selected = selected_text.trim();
    let location = format_code_location_range(file_path, end_file_path, start_lineno, end_lineno);

    let mut quote_lines: Vec<String> = Vec::new();
    if !location.is_empty() {
        quote_lines.push(format!("> `{location}`"));
    }
    if !quoted_context.is_empty() {
        for line in quoted_context.lines() {
            quote_lines.push(format!("> {line}"));
        }
        let single_line_ctx = !quoted_context.contains('\n');
        if single_line_ctx && !selected.is_empty() && selected != quoted_context.trim() {
            let single_line_selected = selected.split_whitespace().collect::<Vec<_>>().join(" ");
            quote_lines.push(format!("> (Focused on: \"{single_line_selected}\")"));
        }
    } else if !selected.is_empty() {
        for line in selected.lines() {
            quote_lines.push(format!("> {line}"));
        }
    }

    let quote_block = quote_lines.join("\n");
    match (quote_block.is_empty(), clean_user.is_empty()) {
        (true, _) => clean_user,
        (false, true) => quote_block,
        (false, false) => format!("{quote_block}\n\n{clean_user}"),
    }
}

pub fn terminal_source_label(command: &str, working_directory: &str) -> String {
    let cmd = command.trim();
    if !cmd.is_empty() {
        return format!("Terminal • $ {cmd}");
    }
    let cwd = working_directory.trim();
    if !cwd.is_empty() {
        return format!("Terminal • {cwd}");
    }
    "Terminal".to_string()
}

pub fn format_terminal_quote_prompt(
    command: &str,
    working_directory: &str,
    context_text: &str,
    selected_text: &str,
    user_text: &str,
) -> String {
    let clean_user = user_text
        .replace(INLINE_IMAGE_MARKER, "")
        .trim()
        .to_string();
    let quoted_context = context_text.trim_matches('\n');
    let selected = selected_text.trim();
    let cmd = command.trim();
    let cwd = working_directory.trim();

    let mut quote_lines: Vec<String> = Vec::new();
    match (cwd.is_empty(), cmd.is_empty()) {
        (false, false) => quote_lines.push(format!("> Terminal (`{cwd}`): `$ {cmd}`")),
        (true, false) => quote_lines.push(format!("> Terminal: `$ {cmd}`")),
        (false, true) => quote_lines.push(format!("> Terminal (`{cwd}`)")),
        (true, true) => quote_lines.push("> Terminal".to_string()),
    }
    if !quoted_context.is_empty() {
        for line in quoted_context.lines() {
            quote_lines.push(format!("> {line}"));
        }
        let single_line_ctx = !quoted_context.contains('\n');
        if single_line_ctx && !selected.is_empty() && selected != quoted_context.trim() {
            let single_line_selected = selected.split_whitespace().collect::<Vec<_>>().join(" ");
            quote_lines.push(format!("> (Focused on: \"{single_line_selected}\")"));
        }
    } else if !selected.is_empty() {
        for line in selected.lines() {
            quote_lines.push(format!("> {line}"));
        }
    }

    let quote_block = quote_lines.join("\n");
    match (quote_block.is_empty(), clean_user.is_empty()) {
        (true, _) => clean_user,
        (false, true) => quote_block,
        (false, false) => format!("{quote_block}\n\n{clean_user}"),
    }
}

/// Extracts `(Focused on: "...")` from a blockquote's raw text so user messages can
/// highlight the focused phrase directly inside `context_text`.
pub fn extract_focused_quote(raw_quote_text: &str) -> Option<FocusedQuote> {
    let normalized = raw_quote_text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim_matches('\n');
    let marker_idx = trimmed.rfind(FOCUSED_MARKER_PREFIX)?;
    let context_text = trimmed[..marker_idx].trim().to_string();
    if context_text.is_empty() {
        return None;
    }
    let remainder = trimmed[marker_idx + FOCUSED_MARKER_PREFIX.len()..].trim();
    let selected_raw = remainder.strip_suffix(FOCUSED_MARKER_SUFFIX)?;
    let highlight_range = best_highlight_range(selected_raw, &context_text);
    Some(FocusedQuote {
        context_text,
        selected_text: selected_raw.to_string(),
        highlight_range,
    })
}

fn best_highlight_range(selected: &str, context: &str) -> Option<Range<usize>> {
    if context.is_empty() {
        return None;
    }
    let flattened = selected.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut candidates = Vec::new();
    for raw in [selected, flattened.as_str()] {
        let t = raw.trim();
        if !t.is_empty() && !candidates.iter().any(|c: &String| c == t) {
            candidates.push(t.to_string());
        }
    }
    if candidates.is_empty() {
        return None;
    }

    let context_mid = context.len() / 2;
    for case_insensitive in [false, true] {
        for candidate in &candidates {
            if let Some(range) =
                find_closest_match(context, candidate, context_mid, case_insensitive)
            {
                return Some(range);
            }
        }
    }
    None
}

fn find_closest_match(
    haystack: &str,
    needle: &str,
    target_mid: usize,
    case_insensitive: bool,
) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let mut best: Option<(usize, Range<usize>)> = None;

    if !case_insensitive {
        let mut start = 0usize;
        while start < haystack.len() {
            let Some(rel) = haystack[start..].find(needle) else {
                break;
            };
            let s = start + rel;
            let e = s + needle.len();
            let dist = (s + (e - s) / 2).abs_diff(target_mid);
            if best.as_ref().is_none_or(|(bd, _)| dist < *bd) {
                best = Some((dist, s..e));
            }
            start = s + haystack[s..].chars().next().map_or(1, char::len_utf8);
        }
        return best.map(|(_, r)| r);
    }

    // Unicode-safe case-insensitive search preserving exact byte offsets in `haystack`.
    let n_chars: Vec<char> = needle.to_lowercase().chars().collect();
    if n_chars.is_empty() {
        return None;
    }
    let mut iter = haystack.char_indices();
    while let Some((s, first_ch)) = iter.next() {
        if first_ch.to_lowercase().next() != Some(n_chars[0]) {
            continue;
        }
        let mut lookahead = iter.clone();
        let mut e = s + first_ch.len_utf8();
        let mut matched = true;
        for &nc in &n_chars[1..] {
            if let Some((idx, ch)) = lookahead.next() {
                if ch.to_lowercase().next() != Some(nc) {
                    matched = false;
                    break;
                }
                e = idx + ch.len_utf8();
            } else {
                matched = false;
                break;
            }
        }
        if matched {
            let dist = (s + (e - s) / 2).abs_diff(target_mid);
            if best.as_ref().is_none_or(|(bd, _)| dist < *bd) {
                best = Some((dist, s..e));
            }
        }
    }
    best.map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_extraction_picks_containing_line() {
        let text = "First line.\nSecond line with target phrase here.\nThird line.";
        let start = text.find("target phrase").expect("target");
        let end = start + "target phrase".len();
        assert_eq!(
            extract_context_for_selection(text, start..end),
            "Second line with target phrase here."
        );
    }

    #[test]
    fn context_extraction_trailing_newline_stays_on_line() {
        let text = "First line.\nSecond line.\n";
        let end = "First line.\n".len();
        assert_eq!(extract_context_for_selection(text, 0..end), "First line.");
    }

    #[test]
    fn split_plan_expands_single_paragraph_at_end() {
        let plain = "Single paragraph with focus phrase inside.";
        let start = plain.find("focus").expect("focus");
        let plan = compute_text_split_plan(plain, &[(10, start..start + 5)]);
        assert_eq!(
            plan,
            vec![TextSplitSegment {
                text_range: Some(0..plain.len()),
                draft_ids_after: vec![10],
            }]
        );
    }

    #[test]
    fn split_plan_splits_multiline_text_and_pushes_tail_down() {
        let plain = "Paragraph one.\nParagraph two.\nParagraph three.";
        let start = plain.find("one").expect("one");
        let plan = compute_text_split_plan(plain, &[(7, start..start + 3)]);
        assert_eq!(plan.len(), 2);
        assert_eq!(
            plan[0].text_range.clone().map(|r| &plain[r]),
            Some("Paragraph one.")
        );
        assert_eq!(plan[0].draft_ids_after, vec![7]);
        assert_eq!(
            plan[1].text_range.clone().map(|r| &plain[r]),
            Some("Paragraph two.\nParagraph three.")
        );
        assert_eq!(plan[1].draft_ids_after, [] as [u64; 0]);
    }

    #[test]
    fn slice_helpers_handle_disjoint_before_and_after_ranges_without_overflow() {
        let seg = 20..35;
        assert_eq!(slice_range_for_segment(Some(2..10), &seg), None);
        assert_eq!(slice_range_for_segment(Some(40..50), &seg), None);
        assert_eq!(slice_range_for_segment(Some(15..25), &seg), Some(0..5));
        assert_eq!(slice_range_for_segment(Some(30..45), &seg), Some(10..15));

        let style = HighlightStyle::default();
        let hl = vec![(0..8, style), (18..24, style), (40..48, style)];
        assert_eq!(slice_highlights_for_segment(&hl, &seg), vec![(0..4, style)]);
    }

    #[test]
    fn format_and_extract_focused_quote_roundtrips_cyrillic_and_ascii() {
        let context = "Переносим буфер на новый пайплайн для стабильности.";
        let selected = "новый пайплайн";
        let formatted = format_inline_quote_prompt(context, selected, "Почему это нужно?");
        assert_eq!(
            formatted,
            "> Переносим буфер на новый пайплайн для стабильности.\n> (Focused on: \"новый пайплайн\")\n\nПочему это нужно?"
        );

        let raw_quote =
            "Переносим буфер на новый пайплайн для стабильности.\n(Focused on: \"новый пайплайн\")";
        let extracted = extract_focused_quote(raw_quote).expect("focused quote");
        assert_eq!(extracted.context_text, context);
        let r = extracted.highlight_range.expect("highlight range");
        assert_eq!(&extracted.context_text[r], selected);
    }

    #[test]
    fn format_terminal_quote_prompt_includes_header_output_and_focus() {
        let formatted = format_terminal_quote_prompt(
            "cargo test",
            "/Users/dev/aera",
            "error[E0308]: mismatched types",
            "mismatched types",
            "How do I fix this?",
        );
        assert_eq!(
            formatted,
            "> Terminal (`/Users/dev/aera`): `$ cargo test`\n> error[E0308]: mismatched types\n> (Focused on: \"mismatched types\")\n\nHow do I fix this?"
        );

        let multi = format_terminal_quote_prompt(
            "ls -la",
            "",
            "src\nCargo.toml",
            "src\nCargo.toml",
            "Explain",
        );
        assert_eq!(
            multi,
            "> Terminal: `$ ls -la`\n> src\n> Cargo.toml\n\nExplain"
        );
    }

    #[test]
    fn format_code_quote_prompt_handles_empty_line_with_location() {
        let formatted = format_code_quote_prompt(
            "src/demo.rs",
            None,
            Some(42),
            Some(42),
            "",
            "",
            "Add comment here",
        );
        assert_eq!(formatted, "> `src/demo.rs:42`\n\nAdd comment here");
    }
}
