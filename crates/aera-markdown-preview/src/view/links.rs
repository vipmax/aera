#[allow(clippy::wildcard_imports)]
use super::*;

#[derive(Clone, Debug)]
pub(super) struct BlockSourceInfo {
    pub(super) source_range: Range<usize>,
    pub(super) is_code_block: bool,
}

pub(super) fn collect_plain_blocks(
    doc: &ParsedDocument,
) -> (Vec<(usize, String)>, HashMap<usize, BlockSourceInfo>) {
    let mut out = Vec::new();
    let mut sources = HashMap::new();
    let mut cursor = 0usize;
    for block in &doc.blocks {
        collect_block_plain(block, &mut cursor, &mut out, &mut sources);
    }
    for fn_block in &doc.footnotes {
        collect_block_plain(fn_block, &mut cursor, &mut out, &mut sources);
    }
    (out, sources)
}

fn collect_block_plain(
    block: &MdBlock,
    cursor: &mut usize,
    out: &mut Vec<(usize, String)>,
    sources: &mut HashMap<usize, BlockSourceInfo>,
) {
    match block {
        MdBlock::Heading {
            text, source_range, ..
        }
        | MdBlock::Paragraph { text, source_range } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, text.plain.clone()));
            sources.insert(
                id,
                BlockSourceInfo {
                    source_range: source_range.clone(),
                    is_code_block: false,
                },
            );
        }
        MdBlock::CodeBlock {
            code, source_range, ..
        } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, code.clone()));
            sources.insert(
                id,
                BlockSourceInfo {
                    source_range: source_range.clone(),
                    is_code_block: true,
                },
            );
        }
        MdBlock::MetadataBlock {
            content,
            source_range,
            ..
        } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, content.clone()));
            sources.insert(
                id,
                BlockSourceInfo {
                    source_range: source_range.clone(),
                    is_code_block: false,
                },
            );
        }
        MdBlock::HtmlBlock { raw, source_range } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, raw.clone()));
            sources.insert(
                id,
                BlockSourceInfo {
                    source_range: source_range.clone(),
                    is_code_block: false,
                },
            );
        }
        MdBlock::List { items, .. } => {
            for item in items {
                for b in &item.blocks {
                    collect_block_plain(b, cursor, out, sources);
                }
            }
        }
        MdBlock::BlockQuote { blocks, .. } | MdBlock::FootnoteDefinition { blocks, .. } => {
            for b in blocks {
                collect_block_plain(b, cursor, out, sources);
            }
        }
        MdBlock::Table {
            headers,
            rows,
            source_range,
            ..
        } => {
            let col_count = headers
                .len()
                .max(rows.iter().map(Vec::len).max().unwrap_or(0))
                .max(1);
            if !headers.is_empty() {
                for col_idx in 0..col_count {
                    let id = *cursor;
                    *cursor += 1;
                    let text = headers.get(col_idx).map_or("", |rt| rt.plain.as_str());
                    out.push((id, text.to_string()));
                    sources.insert(
                        id,
                        BlockSourceInfo {
                            source_range: source_range.clone(),
                            is_code_block: false,
                        },
                    );
                }
            }
            for row in rows {
                for col_idx in 0..col_count {
                    let id = *cursor;
                    *cursor += 1;
                    let text = row.get(col_idx).map_or("", |rt| rt.plain.as_str());
                    out.push((id, text.to_string()));
                    sources.insert(
                        id,
                        BlockSourceInfo {
                            source_range: source_range.clone(),
                            is_code_block: false,
                        },
                    );
                }
            }
        }
        MdBlock::Images { .. } => {
            *cursor += 1;
        }
        MdBlock::ThematicBreak => {}
    }
}

pub(super) fn line_number_at_byte(source: &str, byte_offset: usize) -> usize {
    let clamped = crate::selection::clamp_char_boundary(source, byte_offset.min(source.len()));
    source[..clamped].bytes().filter(|&b| b == b'\n').count() + 1
}

pub(super) fn block_line_range(
    source: &str,
    info: &BlockSourceInfo,
    plain: Option<&str>,
    sel_offsets: Option<Range<usize>>,
) -> Option<(usize, usize)> {
    let start_byte =
        crate::selection::clamp_char_boundary(source, info.source_range.start.min(source.len()));
    let mut end_byte =
        crate::selection::clamp_char_boundary(source, info.source_range.end.min(source.len()));
    if start_byte > end_byte {
        return None;
    }
    while end_byte > start_byte && matches!(source.as_bytes()[end_byte - 1], b'\n' | b'\r') {
        end_byte -= 1;
    }
    let block_start_line = line_number_at_byte(source, start_byte);
    let block_end_line = line_number_at_byte(source, end_byte.max(start_byte));

    if info.is_code_block
        && let (Some(code), Some(offsets)) = (plain, sel_offsets)
    {
        let snippet = &source[start_byte..end_byte];
        let trimmed_start = snippet.trim_start();
        let has_fence = trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~");
        let code_first_line = if has_fence {
            block_start_line + 1
        } else {
            block_start_line
        };
        let s = crate::selection::clamp_char_boundary(code, offsets.start.min(code.len()));
        let mut e = crate::selection::clamp_char_boundary(code, offsets.end.min(code.len())).max(s);
        if e > s && code.as_bytes()[e - 1] == b'\n' {
            e -= 1;
        }
        let s_line = code_first_line + code[..s].bytes().filter(|&b| b == b'\n').count();
        let e_line = code_first_line + code[..e].bytes().filter(|&b| b == b'\n').count();
        return Some((
            s_line.min(block_end_line),
            e_line.max(s_line).min(block_end_line),
        ));
    }

    Some((block_start_line, block_end_line.max(block_start_line)))
}

pub(super) fn extract_context_for_selection(plain: &str, range: Range<usize>) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let start = crate::selection::clamp_char_boundary(plain, range.start.min(plain.len()));
    let end = crate::selection::clamp_char_boundary(plain, range.end.min(plain.len())).max(start);
    let effective_end = if end > start && plain.as_bytes()[end - 1] == b'\n' {
        end - 1
    } else {
        end
    };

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

pub(super) fn split_line_suffix(path: &str) -> (&str, Option<usize>) {
    if let Some((prefix, tail)) = path.rsplit_once(':')
        && !prefix.is_empty()
        && let Ok(line) = tail.parse::<usize>()
    {
        return (prefix, Some(line));
    }
    (path, None)
}

pub(super) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}
