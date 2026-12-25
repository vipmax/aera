pub mod inline;
pub use inline::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTable {
    pub alignments: Vec<TableAlign>,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl ParsedTable {
    pub fn to_raw_tsv(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.headers.join("\t"));
        for row in &self.rows {
            out.push('\n');
            out.push_str(&row.join("\t"));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedBlockKind {
    Heading,
    Paragraph,
    ListItem,
    Quote,
    Code,
    Table,
    ThematicBreak,
    Image { alt: String, url: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBlock {
    pub kind: ParsedBlockKind,
    pub markdown: String,
    pub raw_text: String,
    pub code_lang: String,
    pub fence_closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrackedParsedBlock {
    pub(crate) block: ParsedBlock,
    pub(crate) start_byte: usize,
}

#[derive(Clone, Copy)]
struct LineSlice<'a> {
    text: &'a str,
    start_byte: usize,
}

fn split_lines_with_offsets(input: &str) -> Vec<LineSlice<'_>> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    for chunk in input.split_inclusive('\n') {
        let len = chunk.len();
        let text = chunk
            .strip_suffix("\r\n")
            .or_else(|| chunk.strip_suffix('\n'))
            .unwrap_or(chunk);
        out.push(LineSlice {
            text,
            start_byte: start,
        });
        start += len;
    }
    out
}

fn join_line_slices(slices: &[LineSlice<'_>], sep: &str) -> String {
    let total_len: usize = slices.iter().map(|s| s.text.len()).sum::<usize>()
        + sep.len() * slices.len().saturating_sub(1);
    let mut out = String::with_capacity(total_len);
    for (ix, s) in slices.iter().enumerate() {
        if ix > 0 {
            out.push_str(sep);
        }
        out.push_str(s.text);
    }
    out
}

/// Splits a user-authored prompt into quote blocks (`> ...`) and verbatim text
/// paragraphs, preserving explicit newlines and indentation inside user prose.
pub fn split_user_markdown_blocks(input: &str) -> Vec<ParsedBlock> {
    if !input.lines().any(|l| l.trim_start().starts_with('>')) {
        if input.trim().is_empty() {
            return Vec::new();
        }
        return vec![ParsedBlock {
            kind: ParsedBlockKind::Paragraph,
            markdown: input.to_string(),
            raw_text: input.to_string(),
            code_lang: String::new(),
            fence_closed: true,
        }];
    }

    let mut blocks = Vec::new();
    let lines: Vec<&str> = input
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if let Some(first_quote) = strip_quote_prefix(trimmed) {
            let mut quote_lines = vec![first_quote];
            i += 1;
            while i < lines.len() {
                let next_trim = lines[i].trim();
                if let Some(q) = strip_quote_prefix(next_trim) {
                    quote_lines.push(q);
                    i += 1;
                } else {
                    break;
                }
            }
            let raw_joined = quote_lines.join("\n");
            blocks.push(ParsedBlock {
                kind: ParsedBlockKind::Quote,
                markdown: raw_joined.clone(),
                raw_text: raw_joined,
                code_lang: String::new(),
                fence_closed: true,
            });
            continue;
        }

        let start = i;
        i += 1;
        while i < lines.len() {
            let next_trim = lines[i].trim();
            if strip_quote_prefix(next_trim).is_some() {
                break;
            }
            i += 1;
        }
        let mut end = i;
        while end > start && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        if start < end {
            let raw_joined = lines[start..end].join("\n");
            blocks.push(ParsedBlock {
                kind: ParsedBlockKind::Paragraph,
                markdown: raw_joined.clone(),
                raw_text: raw_joined,
                code_lang: String::new(),
                fence_closed: true,
            });
        }
    }

    blocks
}

pub(crate) fn split_markdown_blocks_tracked(input: &str) -> Vec<TrackedParsedBlock> {
    let mut blocks = Vec::new();
    let lines = split_lines_with_offsets(input);
    let mut i = 0;

    while i < lines.len() {
        let line_slice = lines[i];
        let trimmed = line_slice.text.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        let block_start = line_slice.start_byte;

        if let Some(after_fence) = trimmed.strip_prefix("```") {
            let lang = after_fence.trim().to_string();
            i += 1;
            let code_start = i;
            let mut code_end = i;
            let mut fence_closed = false;
            while i < lines.len() {
                if lines[i].text.trim().starts_with("```") {
                    code_end = i;
                    i += 1;
                    fence_closed = true;
                    break;
                }
                i += 1;
                code_end = i;
            }
            let code = join_line_slices(&lines[code_start..code_end], "\n");
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::Code,
                    markdown: code.clone(),
                    raw_text: code,
                    code_lang: if lang.is_empty() {
                        "text".to_string()
                    } else {
                        lang
                    },
                    fence_closed,
                },
                start_byte: block_start,
            });
            continue;
        }

        if let Some(heading_text) = strip_heading(trimmed) {
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::Heading,
                    markdown: format!("### {heading_text}"),
                    raw_text: heading_text.to_string(),
                    code_lang: String::new(),
                    fence_closed: true,
                },
                start_byte: block_start,
            });
            i += 1;
            continue;
        }

        if let Some(first_quote) = strip_quote_prefix(trimmed) {
            let mut raw_joined = String::from(first_quote);
            i += 1;
            while i < lines.len() {
                let next_trim = lines[i].text.trim();
                if let Some(q) = strip_quote_prefix(next_trim) {
                    raw_joined.push('\n');
                    raw_joined.push_str(q);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::Quote,
                    markdown: raw_joined.clone(),
                    raw_text: raw_joined,
                    code_lang: String::new(),
                    fence_closed: true,
                },
                start_byte: block_start,
            });
            continue;
        }

        if is_thematic_break(trimmed) {
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::ThematicBreak,
                    markdown: String::new(),
                    raw_text: String::new(),
                    code_lang: String::new(),
                    fence_closed: true,
                },
                start_byte: block_start,
            });
            i += 1;
            continue;
        }

        if let Some((alt, url)) = parse_standalone_markdown_image(trimmed) {
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::Image {
                        alt: alt.to_string(),
                        url: url.to_string(),
                    },
                    markdown: trimmed.to_string(),
                    raw_text: alt.to_string(),
                    code_lang: String::new(),
                    fence_closed: true,
                },
                start_byte: block_start,
            });
            i += 1;
            continue;
        }

        if let Some((bullet, item_first)) = strip_list_prefix(trimmed) {
            let mut raw_joined = String::from(item_first);
            i += 1;
            while i < lines.len() {
                let next = lines[i].text;
                let next_trim = next.trim();
                if next_trim.is_empty()
                    || next_trim.starts_with("```")
                    || strip_heading(next_trim).is_some()
                    || strip_quote_prefix(next_trim).is_some()
                    || is_thematic_break(next_trim)
                    || strip_list_prefix(next_trim).is_some()
                    || is_table_start_slices(&lines, i)
                {
                    break;
                }
                if next.starts_with("  ") || next.starts_with('\t') {
                    raw_joined.push(' ');
                    raw_joined.push_str(next_trim);
                    i += 1;
                } else {
                    break;
                }
            }
            let md_marker = if bullet == "•" {
                "-"
            } else {
                bullet.as_str()
            };
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::ListItem,
                    markdown: format!("{md_marker} {raw_joined}"),
                    raw_text: format!("{bullet} {raw_joined}"),
                    code_lang: bullet,
                    fence_closed: true,
                },
                start_byte: block_start,
            });
            continue;
        }

        if is_table_start_slices(&lines, i) {
            let table_start = i;
            i += 2;
            while i < lines.len() {
                let row_trim = lines[i].text.trim();
                if row_trim.is_empty()
                    || row_trim.starts_with("```")
                    || strip_heading(row_trim).is_some()
                    || strip_quote_prefix(row_trim).is_some()
                    || strip_list_prefix(row_trim).is_some()
                    || !row_trim.contains('|')
                {
                    break;
                }
                i += 1;
            }
            let raw_md = join_line_slices(&lines[table_start..i], "\n");
            let raw_text =
                parse_table_block(&raw_md).map_or_else(|| raw_md.clone(), |t| t.to_raw_tsv());
            blocks.push(TrackedParsedBlock {
                block: ParsedBlock {
                    kind: ParsedBlockKind::Table,
                    markdown: raw_md,
                    raw_text,
                    code_lang: String::new(),
                    fence_closed: true,
                },
                start_byte: block_start,
            });
            continue;
        }

        let mut raw_joined = String::from(trimmed);
        i += 1;
        while i < lines.len() {
            let next_trim = lines[i].text.trim();
            if next_trim.is_empty()
                || next_trim.starts_with("```")
                || strip_heading(next_trim).is_some()
                || strip_quote_prefix(next_trim).is_some()
                || is_thematic_break(next_trim)
                || parse_standalone_markdown_image(next_trim).is_some()
                || strip_list_prefix(next_trim).is_some()
                || is_table_start_slices(&lines, i)
            {
                break;
            }
            raw_joined.push(' ');
            raw_joined.push_str(next_trim);
            i += 1;
        }
        blocks.push(TrackedParsedBlock {
            block: ParsedBlock {
                kind: ParsedBlockKind::Paragraph,
                markdown: raw_joined.clone(),
                raw_text: raw_joined,
                code_lang: String::new(),
                fence_closed: true,
            },
            start_byte: block_start,
        });
    }

    if blocks.is_empty() && !input.trim().is_empty() {
        let t = input.trim().to_string();
        blocks.push(TrackedParsedBlock {
            block: ParsedBlock {
                kind: ParsedBlockKind::Paragraph,
                markdown: t.clone(),
                raw_text: t,
                code_lang: String::new(),
                fence_closed: true,
            },
            start_byte: input.len() - input.trim_start().len(),
        });
    }

    blocks
}

pub fn split_markdown_blocks(input: &str) -> Vec<ParsedBlock> {
    split_markdown_blocks_tracked(input)
        .into_iter()
        .map(|tracked| tracked.block)
        .collect()
}

fn is_thematic_break(trimmed: &str) -> bool {
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for b in trimmed.bytes() {
        match b {
            b'-' | b'*' | b'_' => {
                if let Some(m) = marker {
                    if b != m {
                        return false;
                    }
                } else {
                    marker = Some(b);
                }
                count += 1;
            }
            b' ' | b'\t' => {}
            _ => return false,
        }
    }
    count >= 3
}

fn find_closing_backtick_run(s: &str, start: usize, tick_count: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut run = 0;
            while i + run < bytes.len() && bytes[i + run] == b'`' {
                run += 1;
            }
            if run == tick_count {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

pub fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let s = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let bytes = s.as_bytes();

    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut i = 0usize;
    let mut ended_with_pipe = false;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'|' {
                cur.push('|');
                i += 2;
                ended_with_pipe = false;
                continue;
            }
            if bytes[i + 1] == b'\\' {
                cur.push_str("\\\\");
                i += 2;
                ended_with_pipe = false;
                continue;
            }
        }
        if bytes[i] == b'`' {
            let mut tick_count = 0;
            while i + tick_count < bytes.len() && bytes[i + tick_count] == b'`' {
                tick_count += 1;
            }
            if let Some(close_idx) = find_closing_backtick_run(s, i + tick_count, tick_count) {
                for _ in 0..tick_count {
                    cur.push('`');
                }
                let mut k = i + tick_count;
                while k < close_idx {
                    if bytes[k] == b'\\' && k + 1 < close_idx && bytes[k + 1] == b'|' {
                        cur.push('|');
                        k += 2;
                    } else if let Some(ch) = s[k..close_idx].chars().next() {
                        cur.push(ch);
                        k += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                for _ in 0..tick_count {
                    cur.push('`');
                }
                i = close_idx + tick_count;
                ended_with_pipe = false;
                continue;
            }
            for _ in 0..tick_count {
                cur.push('`');
            }
            i += tick_count;
            ended_with_pipe = false;
            continue;
        }
        if bytes[i] == b'|' {
            cells.push(cur.trim().to_string());
            cur.clear();
            i += 1;
            ended_with_pipe = true;
            continue;
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        cur.push(ch);
        i += ch.len_utf8();
        ended_with_pipe = false;
    }

    if !ended_with_pipe {
        cells.push(cur.trim().to_string());
    }

    cells
}

pub fn parse_table_delimiter_row(line: &str) -> Option<Vec<TableAlign>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let cells = split_table_row(trimmed);
    if cells.is_empty() {
        return None;
    }
    let mut alignments = Vec::with_capacity(cells.len());
    for cell in cells {
        if cell.is_empty() {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let inner = cell.strip_prefix(':').unwrap_or(&cell);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        let align = match (left, right) {
            (true, true) => TableAlign::Center,
            (true, false) => TableAlign::Left,
            (false, true) => TableAlign::Right,
            (false, false) => TableAlign::None,
        };
        alignments.push(align);
    }
    Some(alignments)
}

fn is_table_start_slices(lines: &[LineSlice<'_>], idx: usize) -> bool {
    if idx + 1 >= lines.len() {
        return false;
    }
    let hdr_trim = lines[idx].text.trim();
    let delim_trim = lines[idx + 1].text.trim();
    if !hdr_trim.contains('|') || !delim_trim.contains('|') {
        return false;
    }
    let Some(alignments) = parse_table_delimiter_row(delim_trim) else {
        return false;
    };
    let headers = split_table_row(hdr_trim);
    !alignments.is_empty() && headers.len() == alignments.len()
}

pub fn parse_table_block(markdown: &str) -> Option<ParsedTable> {
    let mut lines = markdown.lines();
    let hdr_line = lines.next()?;
    let delim_line = lines.next()?;
    let alignments = parse_table_delimiter_row(delim_line)?;
    let col_count = alignments.len();
    if col_count == 0 {
        return None;
    }
    let headers = split_table_row(hdr_line);
    if headers.len() != col_count {
        return None;
    }

    let mut rows = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let mut cells = split_table_row(line);
        cells.truncate(col_count);
        while cells.len() < col_count {
            cells.push(String::new());
        }
        rows.push(cells);
    }

    Some(ParsedTable {
        alignments,
        headers,
        rows,
    })
}

fn strip_quote_prefix(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix("> ") {
        return Some(rest);
    }
    if line == ">" {
        return Some("");
    }
    if let Some(rest) = line.strip_prefix('>') {
        return Some(rest.trim_start());
    }
    None
}

fn strip_heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=4).contains(&hashes) {
        let rest = &line[hashes..];
        if rest.starts_with(' ') {
            return Some(rest.trim());
        }
    }
    None
}

/// Splits a rendered list marker prefix (`"- "`, `"• "`, `"1. "`, etc.) from plain text.
/// Returns `(marker, body_byte_offset)` where `body_byte_offset` points to the first body byte
/// after the separator space.
#[must_use]
pub fn split_list_marker_prefix(text: &str) -> Option<(&str, usize)> {
    if text.starts_with("- ") {
        return Some(("-", 2));
    }
    if let Some(rest) = text.strip_prefix("• ") {
        return Some(("•", text.len() - rest.len()));
    }
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && text[digits..].starts_with(". ") {
        return Some((&text[..=digits], digits + 2));
    }
    None
}

fn strip_list_prefix(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("•".to_string(), rest.trim()));
    }
    if let Some(rest) = line.strip_prefix("• ") {
        return Some(("•".to_string(), rest.trim()));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let after = &line[digits..];
        if let Some(rest) = after.strip_prefix(". ") {
            return Some((format!("{}.", &line[..digits]), rest.trim()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_list_marker_prefix_handles_unordered_ordered_and_plain_text() {
        assert_eq!(split_list_marker_prefix("- hello"), Some(("-", 2)));
        assert_eq!(split_list_marker_prefix("• пункт"), Some(("•", "• ".len())));
        assert_eq!(split_list_marker_prefix("1. first"), Some(("1.", 3)));
        assert_eq!(split_list_marker_prefix("42. answer"), Some(("42.", 4)));
        assert_eq!(split_list_marker_prefix("— em-dash text"), None);
        assert_eq!(split_list_marker_prefix("1.no space"), None);
        assert_eq!(split_list_marker_prefix("plain text"), None);
    }

    #[test]
    fn splits_markdown_into_atomic_blocks() {
        let md = "### Title\n\nParagraph text with `code`.\n\n- First item\n- Second item\n\n```rust\nlet x = 1;\n```";
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].kind, ParsedBlockKind::Heading);
        assert_eq!(blocks[1].kind, ParsedBlockKind::Paragraph);
        assert_eq!(blocks[2].kind, ParsedBlockKind::ListItem);
        assert_eq!(blocks[3].kind, ParsedBlockKind::ListItem);
        assert_eq!(blocks[4].kind, ParsedBlockKind::Code);
        assert_eq!(blocks[4].code_lang, "rust");
        assert!(blocks[4].fence_closed);
    }

    #[test]
    fn tracks_open_and_closed_mermaid_fences_with_scale_info() {
        let streaming = "```mermaid 150\ngraph TD\n  A --> B";
        let open_blocks = split_markdown_blocks(streaming);
        assert_eq!(open_blocks.len(), 1);
        assert_eq!(open_blocks[0].kind, ParsedBlockKind::Code);
        assert_eq!(open_blocks[0].code_lang, "mermaid 150");
        assert!(!open_blocks[0].fence_closed);

        let closed = format!("{streaming}\n```");
        let closed_blocks = split_markdown_blocks(&closed);
        assert_eq!(closed_blocks.len(), 1);
        assert_eq!(closed_blocks[0].code_lang, "mermaid 150");
        assert!(closed_blocks[0].fence_closed);
    }

    #[test]
    fn splits_blockquote_with_focused_marker_preserving_newlines() {
        let md =
            "> The quick brown fox\n> (Focused on: \"brown fox\")\n\nPlease explain this part.";
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, ParsedBlockKind::Quote);
        assert_eq!(
            blocks[0].raw_text,
            "The quick brown fox\n(Focused on: \"brown fox\")"
        );
        assert_eq!(blocks[1].kind, ParsedBlockKind::Paragraph);
        assert_eq!(blocks[1].raw_text, "Please explain this part.");
    }

    #[test]
    fn user_markdown_blocks_preserve_multiline_replies_after_quotes_and_indentation() {
        let md = "> - Если текущая память тебя пока не душит\n> (Focused on: \"пока не душит\")\n\nвот именно, особо нет разницы че то\nпонимаешь?\n\n  с отступом\n\n> Вторая цитата\n\nстрока 1\n\nстрока 2";
        let blocks = split_user_markdown_blocks(md);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].kind, ParsedBlockKind::Quote);
        assert_eq!(
            blocks[0].raw_text,
            "- Если текущая память тебя пока не душит\n(Focused on: \"пока не душит\")"
        );
        assert_eq!(blocks[1].kind, ParsedBlockKind::Paragraph);
        assert_eq!(
            blocks[1].raw_text,
            "вот именно, особо нет разницы че то\nпонимаешь?\n\n  с отступом"
        );
        assert_eq!(blocks[2].kind, ParsedBlockKind::Quote);
        assert_eq!(blocks[2].raw_text, "Вторая цитата");
        assert_eq!(blocks[3].kind, ParsedBlockKind::Paragraph);
        assert_eq!(blocks[3].raw_text, "строка 1\n\nстрока 2");
    }

    #[test]
    fn parses_gfm_table_with_alignments_and_surrounding_blocks() {
        let md = "Intro line\n| Name | Role | Score |\n| :--- | :---: | ---: |\n| Alice | **Admin** | 10 |\n| Bob | `User` | 7 |\nOutro line";
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].kind, ParsedBlockKind::Paragraph);
        assert_eq!(blocks[0].raw_text, "Intro line");
        assert_eq!(blocks[1].kind, ParsedBlockKind::Table);
        assert_eq!(blocks[2].kind, ParsedBlockKind::Paragraph);
        assert_eq!(blocks[2].raw_text, "Outro line");

        let table = parse_table_block(&blocks[1].markdown).expect("valid table");
        assert_eq!(
            table.alignments,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        assert_eq!(table.headers, vec!["Name", "Role", "Score"]);
        assert_eq!(
            table.rows,
            vec![vec!["Alice", "**Admin**", "10"], vec!["Bob", "`User`", "7"],]
        );
    }

    #[test]
    fn table_row_handles_escaped_pipes_inline_code_missing_outer_pipes_and_ragged_rows() {
        let md = "Key | Expr | Notes\n--- | --- | ---\n`a | b` | x \\| y\nonly_one | two | three | extra";
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, ParsedBlockKind::Table);

        let table = parse_table_block(&blocks[0].markdown).expect("valid table");
        assert_eq!(
            table.alignments,
            vec![TableAlign::None, TableAlign::None, TableAlign::None]
        );
        assert_eq!(table.headers, vec!["Key", "Expr", "Notes"]);
        assert_eq!(table.rows[0], vec!["`a | b`", "x | y", ""]);
        assert_eq!(table.rows[1], vec!["only_one", "two", "three"]);
    }

    #[test]
    fn setext_heading_or_hr_without_pipe_is_not_parsed_as_table() {
        let md = "Some heading | text\n---\n\nAnother paragraph\n---";
        let blocks = split_markdown_blocks(md);
        assert!(blocks.iter().all(|b| b.kind != ParsedBlockKind::Table));
    }

    #[test]
    fn table_directly_after_list_item_splits_cleanly() {
        let md = "- Item 1\n| A | B |\n|---|---|\n| 1 | 2 |";
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, ParsedBlockKind::ListItem);
        assert_eq!(blocks[1].kind, ParsedBlockKind::Table);
    }

    #[test]
    fn parses_thematic_breaks_and_does_not_confuse_with_lists_or_code() {
        let md = "Intro\n\n---\n\n1. Section\n\n- - -\n\n* * *\n\n___\n\n- item\n---\n```md\n---\n```\n\n--";
        let blocks = split_markdown_blocks(md);
        let kinds: Vec<ParsedBlockKind> = blocks.iter().map(|b| b.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                ParsedBlockKind::Paragraph,
                ParsedBlockKind::ThematicBreak,
                ParsedBlockKind::ListItem,
                ParsedBlockKind::ThematicBreak,
                ParsedBlockKind::ThematicBreak,
                ParsedBlockKind::ThematicBreak,
                ParsedBlockKind::ListItem,
                ParsedBlockKind::ThematicBreak,
                ParsedBlockKind::Code,
                ParsedBlockKind::Paragraph,
            ]
        );
    }

    #[test]
    fn tracked_block_start_bytes_allow_suffix_reparsing_crlf_and_mixed_blocks() {
        let md = "### Title\r\n\r\nFirst para\r\n\r\n```rs\nfn a() {}\n\nfn b() {}\n```\n- item\n> quote\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nTail";
        let tracked = split_markdown_blocks_tracked(md);
        assert!(tracked.len() >= 6);
        for (ix, tb) in tracked.iter().enumerate() {
            let suffix = split_markdown_blocks(&md[tb.start_byte..]);
            let expected: Vec<ParsedBlock> =
                tracked[ix..].iter().map(|t| t.block.clone()).collect();
            assert_eq!(suffix, expected, "suffix mismatch at block {ix}");
        }
    }

    #[test]
    fn standalone_markdown_image_splits_from_adjacent_prose() {
        let md = "Готово:\n![Силуэт](/tmp/silhouette.jpg)\nФайл готов.";
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].markdown, "Готово:");
        assert_eq!(
            blocks[1].kind,
            ParsedBlockKind::Image {
                alt: "Силуэт".to_string(),
                url: "/tmp/silhouette.jpg".to_string(),
            }
        );
        assert_eq!(blocks[2].markdown, "Файл готов.");
    }
}
