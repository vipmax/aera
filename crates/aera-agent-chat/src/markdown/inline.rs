use std::borrow::Cow;
use std::ops::Range;

use gpui::{FontStyle, FontWeight, HighlightStyle, Hsla, UnderlineStyle, px};

#[cfg(test)]
use crate::theme::ChatTheme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownLink {
    pub range: Range<usize>,
    pub url: String,
}

pub type HighlightRuns = Vec<(Range<usize>, HighlightStyle)>;

#[cfg(test)]
pub fn parse_markdown_inline_with_links(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    parse_markdown_inline_with_links_streaming(src, base_color, bold_color, false)
}

pub fn parse_markdown_inline_plain(src: &str, allow_incomplete_links: bool) -> Cow<'_, str> {
    let trimmed = strip_heading_prefix(src.trim_end());
    let bytes = trimmed.as_bytes();
    if !bytes.iter().any(|&b| matches!(b, b'*' | b'`' | b'['))
        && !has_angle_autolink_candidate(bytes)
    {
        return Cow::Borrowed(trimmed);
    }
    let mut plain = String::with_capacity(trimmed.len());
    parse_inline_span(
        trimmed,
        InlineParseCtx {
            bold_color: gpui::black(),
            link_color: gpui::black(),
            code_color: gpui::black(),
            code_bg: None,
            bold: false,
            italic: false,
            allow_incomplete_links,
        },
        &mut plain,
        None,
        None,
    );
    Cow::Owned(plain)
}

fn strip_heading_prefix(trimmed: &str) -> &str {
    for prefix in ["### ", "## ", "# "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest;
        }
    }
    trimmed
}

#[cfg(test)]
pub fn parse_markdown_inline_with_links_streaming(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    allow_incomplete_links: bool,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    let defaults = ChatTheme::vesper();
    parse_markdown_inline_with_links_streaming_themed(
        src,
        base_color,
        bold_color,
        defaults.info,
        defaults.success,
        None,
        allow_incomplete_links,
    )
}

pub fn parse_markdown_inline_with_links_streaming_themed(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Option<Hsla>,
    allow_incomplete_links: bool,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    let trimmed = strip_heading_prefix(src.trim_end());

    parse_inline_fragment_themed(
        trimmed,
        base_color,
        bold_color,
        link_color,
        code_color,
        code_bg,
        allow_incomplete_links,
    )
}

pub fn parse_inline_fragment_themed(
    src: &str,
    base_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Option<Hsla>,
    allow_incomplete_links: bool,
) -> (String, HighlightRuns, Vec<MarkdownLink>) {
    let trimmed = src.trim_end();
    let mut plain = String::with_capacity(trimmed.len());
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<MarkdownLink> = Vec::new();
    parse_inline_span(
        trimmed,
        InlineParseCtx {
            bold_color,
            link_color,
            code_color,
            code_bg,
            bold: false,
            italic: false,
            allow_incomplete_links,
        },
        &mut plain,
        Some(&mut highlights),
        Some(&mut links),
    );

    if highlights.is_empty() && !plain.is_empty() {
        highlights.push((
            0..plain.len(),
            HighlightStyle {
                color: Some(base_color),
                ..Default::default()
            },
        ));
    }

    (plain, highlights, links)
}

#[derive(Clone, Debug)]
pub struct TableCellLayout {
    pub plain: String,
    pub highlights: HighlightRuns,
    pub links: Vec<MarkdownLink>,
    pub base_offset: usize,
}

#[derive(Clone, Debug)]
pub struct ParsedTableLayout {
    pub alignments: Vec<super::TableAlign>,
    pub header_cells: Vec<TableCellLayout>,
    pub body_rows: Vec<Vec<TableCellLayout>>,
    pub plain_text: String,
}

#[allow(clippy::too_many_arguments)]
pub fn build_table_layout(
    markdown: &str,
    header_color: Hsla,
    body_color: Hsla,
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Option<Hsla>,
    allow_incomplete_links: bool,
) -> Option<ParsedTableLayout> {
    let parsed = super::parse_table_block(markdown)?;
    let mut plain_text = String::new();

    let mut header_cells = Vec::with_capacity(parsed.headers.len());
    for (col_ix, cell_md) in parsed.headers.iter().enumerate() {
        if col_ix > 0 {
            plain_text.push('\t');
        }
        let base_offset = plain_text.len();
        let (cell_plain, highlights, links) = parse_inline_fragment_themed(
            cell_md,
            header_color,
            bold_color,
            link_color,
            code_color,
            code_bg,
            allow_incomplete_links,
        );
        plain_text.push_str(&cell_plain);
        header_cells.push(TableCellLayout {
            plain: cell_plain,
            highlights,
            links,
            base_offset,
        });
    }

    let mut body_rows = Vec::with_capacity(parsed.rows.len());
    for row in &parsed.rows {
        plain_text.push('\n');
        let mut row_cells = Vec::with_capacity(row.len());
        for (col_ix, cell_md) in row.iter().enumerate() {
            if col_ix > 0 {
                plain_text.push('\t');
            }
            let base_offset = plain_text.len();
            let (cell_plain, highlights, links) = parse_inline_fragment_themed(
                cell_md,
                body_color,
                bold_color,
                link_color,
                code_color,
                code_bg,
                allow_incomplete_links,
            );
            plain_text.push_str(&cell_plain);
            row_cells.push(TableCellLayout {
                plain: cell_plain,
                highlights,
                links,
                base_offset,
            });
        }
        body_rows.push(row_cells);
    }

    Some(ParsedTableLayout {
        alignments: parsed.alignments,
        header_cells,
        body_rows,
        plain_text,
    })
}

fn find_closing_single_star(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            if bytes[i..].starts_with(b"**") {
                i += 2;
                continue;
            }
            if !s[..i].ends_with(char::is_whitespace) {
                return Some(i);
            }
        }
        let ch = s[i..].chars().next()?;
        i += ch.len_utf8();
    }
    None
}

fn fill_span_gaps(
    start: usize,
    end: usize,
    prev_hl_len: usize,
    style: HighlightStyle,
    highlights: &mut Vec<(Range<usize>, HighlightStyle)>,
) {
    if start >= end {
        return;
    }
    if highlights.len() == prev_hl_len {
        highlights.push((start..end, style));
        return;
    }
    let mut cursor = start;
    let mut extra = Vec::new();
    for (range, _) in &highlights[prev_hl_len..] {
        if cursor < range.start {
            extra.push((cursor..range.start, style));
        }
        cursor = cursor.max(range.end);
    }
    if cursor < end {
        extra.push((cursor..end, style));
    }
    highlights.extend(extra);
    highlights[prev_hl_len..].sort_by_key(|(r, _)| r.start);
}

#[derive(Clone, Copy)]
struct InlineParseCtx {
    bold_color: Hsla,
    link_color: Hsla,
    code_color: Hsla,
    code_bg: Option<Hsla>,
    bold: bool,
    italic: bool,
    allow_incomplete_links: bool,
}

fn parse_inline_span(
    src: &str,
    ctx: InlineParseCtx,
    plain: &mut String,
    mut highlights: Option<&mut HighlightRuns>,
    mut links: Option<&mut Vec<MarkdownLink>>,
) {
    let bytes = src.as_bytes();
    let mut i = 0;
    let font_weight = ctx.bold.then_some(FontWeight::BOLD);
    let font_style = ctx.italic.then_some(FontStyle::Italic);

    while i < bytes.len() {
        if bytes[i] == b'!'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some((alt, url, consumed)) =
                parse_markdown_image(&src[i..], ctx.allow_incomplete_links)
        {
            // Complete inline images inside mixed prose fall back to a clickable link
            // so the user never sees a stray leading `!`.
            let display = if url.is_some() && alt.is_empty() {
                "image"
            } else {
                alt
            };
            push_inline_link_span(
                display,
                url,
                url.is_some(),
                ctx.link_color,
                font_weight,
                font_style,
                plain,
                highlights.as_deref_mut(),
                links.as_deref_mut(),
            );
            i += consumed;
            continue;
        }
        if bytes[i] == b'['
            && let Some((label, url, consumed)) =
                parse_markdown_link(&src[i..], ctx.allow_incomplete_links)
        {
            push_inline_link_span(
                label,
                url,
                true,
                ctx.link_color,
                font_weight,
                font_style,
                plain,
                highlights.as_deref_mut(),
                links.as_deref_mut(),
            );
            i += consumed;
            continue;
        }
        if bytes[i..].starts_with(b"**")
            && !ctx.bold
            && let Some(end_rel) = src[i + 2..].find("**")
        {
            let inner = &src[i + 2..i + 2 + end_rel];
            let start = plain.len();
            let prev_hl_len = highlights.as_ref().map_or(0, |hl| hl.len());
            parse_inline_span(
                inner,
                InlineParseCtx {
                    bold: true,
                    allow_incomplete_links: false,
                    ..ctx
                },
                plain,
                highlights.as_deref_mut(),
                links.as_deref_mut(),
            );
            let end = plain.len();
            if let Some(hl) = highlights.as_deref_mut() {
                fill_span_gaps(
                    start,
                    end,
                    prev_hl_len,
                    HighlightStyle {
                        color: Some(ctx.bold_color),
                        font_weight: Some(FontWeight::BOLD),
                        font_style,
                        ..Default::default()
                    },
                    hl,
                );
            }
            i += 2 + end_rel + 2;
            continue;
        }
        if bytes[i] == b'*'
            && !ctx.italic
            && !bytes[i..].starts_with(b"**")
            && !src[i + 1..].is_empty()
            && !src[i + 1..].starts_with(char::is_whitespace)
            && let Some(end_rel) = find_closing_single_star(&src[i + 1..])
        {
            let inner = &src[i + 1..i + 1 + end_rel];
            let start = plain.len();
            let prev_hl_len = highlights.as_ref().map_or(0, |hl| hl.len());
            parse_inline_span(
                inner,
                InlineParseCtx {
                    italic: true,
                    allow_incomplete_links: false,
                    ..ctx
                },
                plain,
                highlights.as_deref_mut(),
                links.as_deref_mut(),
            );
            let end = plain.len();
            if let Some(hl) = highlights.as_deref_mut() {
                fill_span_gaps(
                    start,
                    end,
                    prev_hl_len,
                    HighlightStyle {
                        color: ctx.bold.then_some(ctx.bold_color),
                        font_weight,
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                    hl,
                );
            }
            i += 1 + end_rel + 1;
            continue;
        }
        if bytes[i] == b'<'
            && let Some((url, consumed)) = parse_angle_autolink(&src[i..])
        {
            push_inline_link_span(
                url,
                Some(url),
                true,
                ctx.link_color,
                font_weight,
                font_style,
                plain,
                highlights.as_deref_mut(),
                links.as_deref_mut(),
            );
            i += consumed;
            continue;
        }
        if matches!(bytes[i], b'h' | b'H')
            && let Some(scheme_len) = http_scheme_len_bytes(&bytes[i..])
            && src[..i]
                .chars()
                .next_back()
                .is_none_or(|prev| !prev.is_alphanumeric() && !matches!(prev, '_' | '/'))
            && let Some((url, consumed)) = parse_bare_url_autolink(&src[i..], scheme_len)
        {
            push_inline_link_span(
                url,
                Some(url),
                true,
                ctx.link_color,
                font_weight,
                font_style,
                plain,
                highlights.as_deref_mut(),
                links.as_deref_mut(),
            );
            i += consumed;
            continue;
        }
        if bytes[i] == b'`'
            && let Some(end_rel) = src[i + 1..].find('`')
        {
            let inner = &src[i + 1..i + 1 + end_rel];
            if let Some(scheme_len) = http_scheme_len_bytes(inner.as_bytes())
                && let Some((url, consumed)) = parse_bare_url_autolink(inner, scheme_len)
                && consumed == inner.len()
            {
                push_inline_link_span(
                    url,
                    Some(url),
                    true,
                    ctx.link_color,
                    font_weight,
                    font_style,
                    plain,
                    highlights.as_deref_mut(),
                    links.as_deref_mut(),
                );
                i += 1 + end_rel + 1;
                continue;
            }
            let start = plain.len();
            plain.push_str(inner);
            let end = plain.len();
            if start < end
                && let Some(hl) = highlights.as_deref_mut()
            {
                hl.push((
                    start..end,
                    HighlightStyle {
                        color: Some(ctx.code_color),
                        background_color: ctx.code_bg,
                        font_weight,
                        font_style,
                        ..Default::default()
                    },
                ));
            }
            i += 1 + end_rel + 1;
            continue;
        }
        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        plain.push(ch);
        i += ch.len_utf8();
    }
}

#[allow(clippy::too_many_arguments)]
fn push_inline_link_span(
    label: &str,
    url: Option<&str>,
    underline: bool,
    link_color: Hsla,
    font_weight: Option<FontWeight>,
    font_style: Option<FontStyle>,
    plain: &mut String,
    highlights: Option<&mut HighlightRuns>,
    links: Option<&mut Vec<MarkdownLink>>,
) {
    let start = plain.len();
    plain.push_str(label);
    let end = plain.len();
    if start >= end {
        return;
    }
    if let Some(hl) = highlights {
        hl.push((
            start..end,
            HighlightStyle {
                color: Some(link_color),
                font_weight,
                font_style,
                underline: underline.then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(link_color),
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
    }
    if let Some(url) = url
        && let Some(lnks) = links
    {
        lnks.push(MarkdownLink {
            range: start..end,
            url: url.to_string(),
        });
    }
}

/// Parses a standalone `CommonMark` image (`![alt](url)`, optional `<url>` and title).
/// Returns `(alt, url)` only when the entire trimmed input is a single image.
#[must_use]
pub fn parse_standalone_markdown_image(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim();
    let (alt, url, consumed) = parse_markdown_image(trimmed, false)?;
    (consumed == trimmed.len()).then_some((alt, url?))
}

fn find_closing_paren_after_optional_title(after_url: &str) -> Option<usize> {
    let bytes = after_url.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b')' {
        return Some(i);
    }
    let quote = bytes[i];
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return None,
            b'\\' if i + 1 < bytes.len() => i += 2,
            b if b == quote => {
                i += 1;
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                return (bytes.get(i) == Some(&b')')).then_some(i);
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_bracketed_destination(
    rest: &str,
    prefix_len: usize,
    allow_incomplete: bool,
) -> Option<(&str, Option<&str>, usize)> {
    let mut label_end = None;
    let mut i = 0;
    let bytes = rest.as_bytes();
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' | b'[' => return None,
            b'\\' if i + 1 < bytes.len() => i += 2,
            b']' => {
                label_end = Some(i);
                break;
            }
            _ => i += 1,
        }
    }
    let label_end = label_end?;
    let raw_label = &rest[..label_end];
    let after_bracket = &rest[label_end + 1..];
    let raw_inner = after_bracket.strip_prefix('(')?;
    let leading_ws = raw_inner.len() - raw_inner.trim_start_matches([' ', '\t']).len();
    let url_start = &raw_inner[leading_ws..];

    if let Some(angle_rest) = url_start.strip_prefix('<') {
        let mut url_end = None;
        for (idx, b) in angle_rest.bytes().enumerate() {
            match b {
                b'\n' | b'\r' | b'<' => return None,
                b'>' => {
                    url_end = Some(idx);
                    break;
                }
                _ => {}
            }
        }
        let Some(url_end) = url_end else {
            return (allow_incomplete && !raw_label.is_empty()).then_some((
                raw_label,
                None,
                prefix_len + rest.len(),
            ));
        };
        let url = angle_rest[..url_end].trim();
        let after_angle = &angle_rest[url_end + 1..];
        let close_idx = find_closing_paren_after_optional_title(after_angle)?;
        if url.is_empty() {
            return None;
        }
        let consumed =
            prefix_len + label_end + 1 + 1 + leading_ws + 1 + url_end + 1 + close_idx + 1;
        return Some((raw_label, Some(url), consumed));
    }

    let mut depth = 1usize;
    let mut close_idx = None;
    let mut dest_end = None;
    for (idx, b) in url_start.bytes().enumerate() {
        match b {
            b'\n' | b'\r' => return None,
            b' ' | b'\t' if depth == 1 => {
                let rel_close = find_closing_paren_after_optional_title(&url_start[idx..])?;
                dest_end = Some(idx);
                close_idx = Some(idx + rel_close);
                break;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    dest_end = Some(idx);
                    close_idx = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let (Some(dest_end), Some(close_idx)) = (dest_end, close_idx) else {
        // Streaming link/image whose URL has started (`[label](partial...`) without `)`:
        // render `label` cleanly without flashing raw `(file:///...)`.
        return (allow_incomplete && !raw_label.is_empty()).then_some((
            raw_label,
            None,
            prefix_len + rest.len(),
        ));
    };
    let url = &url_start[..dest_end];
    if url.is_empty() {
        return None;
    }
    let consumed = prefix_len + label_end + 1 + 1 + leading_ws + close_idx + 1;
    Some((raw_label, Some(url), consumed))
}

fn parse_markdown_image(
    input: &str,
    allow_incomplete: bool,
) -> Option<(&str, Option<&str>, usize)> {
    let rest = input.strip_prefix("![")?;
    parse_bracketed_destination(rest, 2, allow_incomplete)
}

fn parse_markdown_link(input: &str, allow_incomplete: bool) -> Option<(&str, Option<&str>, usize)> {
    let rest = input.strip_prefix('[')?;
    let (raw_label, url, consumed) = parse_bracketed_destination(rest, 1, allow_incomplete)?;
    let label = raw_label
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .or_else(|| {
            raw_label
                .strip_prefix("**")
                .and_then(|s| s.strip_suffix("**"))
        })
        .unwrap_or(raw_label);
    if url.is_none() && label.is_empty() {
        return None;
    }
    Some((label, url, consumed))
}

fn http_scheme_len_bytes(bytes: &[u8]) -> Option<usize> {
    if bytes
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"https://"))
    {
        Some(8)
    } else if bytes
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"http://"))
    {
        Some(7)
    } else {
        None
    }
}

fn has_angle_autolink_candidate(bytes: &[u8]) -> bool {
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        let pos = i + rel;
        if http_scheme_len_bytes(&bytes[pos + 1..]).is_some() {
            return true;
        }
        i = pos + 1;
    }
    false
}

fn has_valid_url_host(after_scheme: &str) -> bool {
    let host = if let Some(after_open) = after_scheme.strip_prefix('[') {
        let Some(close_bracket) = after_open.find(']') else {
            return false;
        };
        &after_scheme[..=close_bracket + 1]
    } else {
        let host_end = after_scheme
            .find(['/', '?', '#', ':'])
            .unwrap_or(after_scheme.len());
        &after_scheme[..host_end]
    };
    !host.is_empty()
        && !host.starts_with('.')
        && !host.starts_with('-')
        && host.bytes().any(|b| b.is_ascii_alphanumeric())
}

fn parse_angle_autolink(input: &str) -> Option<(&str, usize)> {
    let rest = input.strip_prefix('<')?;
    let scheme_len = http_scheme_len_bytes(rest.as_bytes())?;
    let close_idx = rest.find('>')?;
    let url = &rest[..close_idx];
    if url.len() <= scheme_len
        || url
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '<')
        || !has_valid_url_host(&url[scheme_len..])
    {
        return None;
    }
    Some((url, 1 + close_idx + 1))
}

fn parse_bare_url_autolink(input: &str, scheme_len: usize) -> Option<(&str, usize)> {
    let mut open_paren = 0usize;
    let mut close_paren = 0usize;
    let mut open_bracket = 0usize;
    let mut close_bracket = 0usize;
    let mut open_brace = 0usize;
    let mut close_brace = 0usize;
    let mut end = input.len();
    for (rel, ch) in input[scheme_len..].char_indices() {
        match ch {
            '(' => open_paren += 1,
            ')' => close_paren += 1,
            '[' => open_bracket += 1,
            ']' => close_bracket += 1,
            '{' => open_brace += 1,
            '}' => close_brace += 1,
            '<' | '>' | '"' | '`' => {
                end = scheme_len + rel;
                break;
            }
            _ if ch.is_whitespace() || ch.is_control() => {
                end = scheme_len + rel;
                break;
            }
            _ => {}
        }
    }
    while end > scheme_len {
        let Some(last) = input[..end].chars().next_back() else {
            break;
        };
        let trim = match last {
            '.' | ',' | ':' | ';' | '!' | '?' | '\'' | '»' | '›' | '”' | '’' | '*' => true,
            ')' if close_paren > open_paren => {
                close_paren -= 1;
                true
            }
            ']' if close_bracket > open_bracket => {
                close_bracket -= 1;
                true
            }
            '}' if close_brace > open_brace => {
                close_brace -= 1;
                true
            }
            _ => false,
        };
        if !trim {
            break;
        }
        end -= last.len_utf8();
    }
    if end <= scheme_len {
        return None;
    }
    let url = &input[..end];
    if !has_valid_url_host(&url[scheme_len..]) {
        return None;
    }
    Some((url, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_links_cleanly() {
        let src = "- ([chat_selection.rs](file:///tmp/chat_selection.rs), [chat_view.rs](file:///tmp/chat_view.rs)):";
        let (plain, _hl, links) =
            parse_markdown_inline_with_links(src, gpui::black(), gpui::black());
        assert_eq!(plain, "- (chat_selection.rs, chat_view.rs):");
        assert_eq!(links.len(), 2);
        assert_eq!(&plain[links[0].range.clone()], "chat_selection.rs");
        assert_eq!(links[0].url, "file:///tmp/chat_selection.rs");
        assert_eq!(&plain[links[1].range.clone()], "chat_view.rs");
        assert_eq!(links[1].url, "file:///tmp/chat_view.rs");
    }

    #[test]
    fn parses_nested_bold_italic_code_and_links() {
        let src = "- **`agent_panel.rs`**: **[src/git.rs](file:///tmp/git.rs):** *hi `x`*";
        let (plain, _hl, links) =
            parse_markdown_inline_with_links(src, gpui::black(), gpui::black());
        assert_eq!(plain, "- agent_panel.rs: src/git.rs: hi x");
        assert_eq!(links.len(), 1);
        assert_eq!(&plain[links[0].range.clone()], "src/git.rs");
        assert_eq!(links[0].url, "file:///tmp/git.rs");
    }

    #[test]
    fn plain_text_parser_matches_full_parser_and_borrows_plain_strings() {
        let simple = "### Plain heading without formatting   ";
        let cow = parse_markdown_inline_plain(simple, false);
        assert!(matches!(
            cow,
            Cow::Borrowed("Plain heading without formatting")
        ));
        assert_eq!(
            cow.as_ref(),
            parse_markdown_inline_with_links(simple, gpui::black(), gpui::black()).0
        );

        let rich = "- **`agent_panel.rs`**: **[src/git.rs](file:///tmp/git.rs):** *hi `x`*";
        assert_eq!(
            parse_markdown_inline_plain(rich, false).as_ref(),
            parse_markdown_inline_with_links(rich, gpui::black(), gpui::black()).0
        );

        let partial = "- [acp_mock.rs](file:///workspace/src/acp_mock.rs";
        assert_eq!(
            parse_markdown_inline_plain(partial, true).as_ref(),
            parse_markdown_inline_with_links_streaming(partial, gpui::black(), gpui::black(), true)
                .0
        );
    }

    #[test]
    fn hides_incomplete_streaming_link_url_until_closing_paren() {
        let partial =
            "- [acp_mock.rs](file:///workspace/crates/aera-agent-chat/src/acp_mock.rs#L85-L14";
        let (plain_stream, hl_stream, links_stream) =
            parse_markdown_inline_with_links_streaming(partial, gpui::black(), gpui::black(), true);
        assert_eq!(plain_stream, "- acp_mock.rs");
        assert_eq!(links_stream, []);
        assert_eq!(hl_stream.len(), 1);
        assert_eq!(hl_stream[0].0, 2..plain_stream.len());

        // Finished messages never hide unclosed links, and spaces invalidate partial link URLs.
        let (plain_done, _, _) = parse_markdown_inline_with_links_streaming(
            partial,
            gpui::black(),
            gpui::black(),
            false,
        );
        assert_eq!(plain_done, partial);

        let with_space = "- [foo](not a url";
        let (plain_space, _, _) = parse_markdown_inline_with_links_streaming(
            with_space,
            gpui::black(),
            gpui::black(),
            true,
        );
        assert_eq!(plain_space, with_space);
    }

    #[test]
    fn inline_code_has_no_background_color_by_default() {
        let (_plain, hl, _links) =
            parse_markdown_inline_with_links("Use `purple` here", gpui::black(), gpui::black());
        assert_eq!(hl.len(), 1);
        assert_eq!(hl[0].1.background_color, None);
    }

    #[test]
    fn parses_standalone_and_streaming_markdown_images() {
        assert_eq!(
            parse_standalone_markdown_image("![Силуэт](/Users/max/a/img.jpg)"),
            Some(("Силуэт", "/Users/max/a/img.jpg"))
        );
        assert_eq!(
            parse_standalone_markdown_image("![alt](<file:///tmp/my image.png> \"Title (1)\")"),
            Some(("alt", "file:///tmp/my image.png"))
        );
        assert_eq!(
            parse_standalone_markdown_image("![alt](/tmp/foo(1).jpg \"Figure (a)\")"),
            Some(("alt", "/tmp/foo(1).jpg"))
        );
        assert_eq!(
            parse_standalone_markdown_image("prefix ![alt](/tmp/a.png)"),
            None
        );
        assert_eq!(
            parse_standalone_markdown_image("![alt](/tmp/a.png) suffix"),
            None
        );

        let (plain_link_spaces, _, links_spaces) = parse_markdown_inline_with_links(
            "Open [report](<file:///tmp/my report.md> \"Q1 (final)\")",
            gpui::black(),
            gpui::black(),
        );
        assert_eq!(plain_link_spaces, "Open report");
        assert_eq!(links_spaces.len(), 1);
        assert_eq!(links_spaces[0].url, "file:///tmp/my report.md");

        let (plain_stream, _, links_stream) = parse_markdown_inline_with_links_streaming(
            "![Силуэт](/Users/max/profile/img.jp",
            gpui::black(),
            gpui::black(),
            true,
        );
        assert_eq!(plain_stream, "Силуэт");
        assert_eq!(links_stream, []);

        let (plain_mixed, _, links_mixed) = parse_markdown_inline_with_links(
            "See ![preview](file:///tmp/a.png) now",
            gpui::black(),
            gpui::black(),
        );
        assert_eq!(plain_mixed, "See preview now");
        assert_eq!(links_mixed.len(), 1);
        assert_eq!(links_mixed[0].url, "file:///tmp/a.png");
    }

    #[test]
    fn parses_bare_and_angle_bracket_url_autolinks() {
        let src = "- **Motion Forge Pictures**: https://www.youtube.com/watch?v=w7N6SWx0rqY";
        let (plain, hl, links) =
            parse_markdown_inline_with_links(src, gpui::black(), gpui::black());
        assert_eq!(
            plain,
            "- Motion Forge Pictures: https://www.youtube.com/watch?v=w7N6SWx0rqY"
        );
        assert_eq!(links.len(), 1);
        assert_eq!(
            &plain[links[0].range.clone()],
            "https://www.youtube.com/watch?v=w7N6SWx0rqY"
        );
        assert_eq!(links[0].url, "https://www.youtube.com/watch?v=w7N6SWx0rqY");
        assert!(
            hl.iter()
                .any(|(r, s)| *r == links[0].range && s.underline.is_some())
        );

        let punctuation = concat!(
            "See (https://en.wikipedia.org/wiki/Rust_(programming_language)). ",
            "Also https://www.youtube.com/@endlessreference, ",
            "https://www.youtube.com/shorts/RIW_Z2bBmPA! ",
            "Local http://localhost:3000/api and http://[::1]:8080/health: ok"
        );
        let (plain, _, links) =
            parse_markdown_inline_with_links(punctuation, gpui::black(), gpui::black());
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                "https://www.youtube.com/@endlessreference",
                "https://www.youtube.com/shorts/RIW_Z2bBmPA",
                "http://localhost:3000/api",
                "http://[::1]:8080/health",
            ]
        );
        for link in &links {
            assert_eq!(&plain[link.range.clone()], link.url);
        }

        let angle = "Open <https://www.youtube.com/watch?v=G8Veye-N0A4> now";
        let (plain, _, links) =
            parse_markdown_inline_with_links(angle, gpui::black(), gpui::black());
        assert_eq!(
            plain,
            "Open https://www.youtube.com/watch?v=G8Veye-N0A4 now"
        );
        assert_eq!(
            parse_markdown_inline_plain(angle, false).as_ref(),
            plain.as_str()
        );
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://www.youtube.com/watch?v=G8Veye-N0A4");

        // Plain angle brackets without `<http(s)://...>` stay on the zero-alloc borrowed fast path.
        assert!(matches!(
            parse_markdown_inline_plain("compare a < b and Vec<T>", false),
            Cow::Borrowed("compare a < b and Vec<T>")
        ));

        // Mixed code spans, invalid bare prefixes, and embedded word characters must not autolink.
        let non_links = concat!(
            "Code `fetch(\"https://example.com\")` `https://example.com arg` ",
            "prefix foohttps://example.com bar_http://example.com ",
            "bare https:// empty https:/// nested a/https://example.com"
        );
        let (_, _, links) =
            parse_markdown_inline_with_links(non_links, gpui::black(), gpui::black());
        assert!(links.is_empty(), "unexpected autolinks: {links:?}");

        // Standalone full HTTP(S) URLs wrapped in backticks still autolink cleanly.
        let backtick_url = "Open `http://127.0.0.1:5174/?model=kristina&preset=canal` now";
        let (plain, hl, links) =
            parse_markdown_inline_with_links(backtick_url, gpui::black(), gpui::black());
        assert_eq!(
            plain,
            "Open http://127.0.0.1:5174/?model=kristina&preset=canal now"
        );
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].url,
            "http://127.0.0.1:5174/?model=kristina&preset=canal"
        );
        assert!(
            hl.iter()
                .any(|(r, s)| *r == links[0].range && s.underline.is_some())
        );

        // Autolink inside bold keeps both link style and bold wrapper intact.
        let bold_link = "**Watch https://youtu.be/abc123**";
        let (plain, hl, links) =
            parse_markdown_inline_with_links(bold_link, gpui::black(), gpui::black());
        assert_eq!(plain, "Watch https://youtu.be/abc123");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://youtu.be/abc123");
        assert!(hl.iter().any(|(r, s)| {
            *r == links[0].range && s.underline.is_some() && s.font_weight == Some(FontWeight::BOLD)
        }));
    }
}
