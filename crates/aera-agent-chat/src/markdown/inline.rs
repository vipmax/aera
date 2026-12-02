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
    if !trimmed
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'*' | b'`' | b'['))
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
        if bytes[i] == b'['
            && let Some((label, url, consumed)) =
                parse_markdown_link(&src[i..], ctx.allow_incomplete_links)
        {
            let start = plain.len();
            plain.push_str(label);
            let end = plain.len();
            if start < end {
                if let Some(hl) = highlights.as_deref_mut() {
                    let link_color = ctx.link_color;
                    hl.push((
                        start..end,
                        HighlightStyle {
                            color: Some(link_color),
                            font_weight,
                            font_style,
                            underline: Some(UnderlineStyle {
                                thickness: px(1.),
                                color: Some(link_color),
                                wavy: false,
                            }),
                            ..Default::default()
                        },
                    ));
                }
                if let Some(url) = url
                    && let Some(lnks) = links.as_deref_mut()
                {
                    lnks.push(MarkdownLink {
                        range: start..end,
                        url: url.to_string(),
                    });
                }
            }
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
        if bytes[i] == b'`'
            && let Some(end_rel) = src[i + 1..].find('`')
        {
            let inner = &src[i + 1..i + 1 + end_rel];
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

fn parse_markdown_link(input: &str, allow_incomplete: bool) -> Option<(&str, Option<&str>, usize)> {
    let rest = input.strip_prefix('[')?;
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
    let url_start = after_bracket.strip_prefix('(')?;
    let mut depth = 1usize;
    let mut url_end = None;
    for (idx, b) in url_start.bytes().enumerate() {
        match b {
            b'\n' | b'\r' | b' ' | b'\t' => return None,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    url_end = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let label = raw_label
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .or_else(|| {
            raw_label
                .strip_prefix("**")
                .and_then(|s| s.strip_suffix("**"))
        })
        .unwrap_or(raw_label);

    if let Some(url_end) = url_end {
        let url = &url_start[..url_end];
        if url.is_empty() {
            return None;
        }
        let consumed = 1 + label_end + 1 + 1 + url_end + 1;
        Some((label, Some(url), consumed))
    } else if allow_incomplete && !label.is_empty() {
        // Streaming link whose URL has started (`[label](partial...`) but `)` has not arrived yet:
        // render `label` cleanly without flashing raw `(file:///...)` until the closing paren arrives.
        Some((label, None, input.len()))
    } else {
        None
    }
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
}
