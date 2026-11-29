#[allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn collect_plain_blocks(doc: &ParsedDocument) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for block in &doc.blocks {
        collect_block_plain(block, &mut cursor, &mut out);
    }
    for fn_block in &doc.footnotes {
        collect_block_plain(fn_block, &mut cursor, &mut out);
    }
    out
}

fn collect_block_plain(block: &MdBlock, cursor: &mut usize, out: &mut Vec<(usize, String)>) {
    match block {
        MdBlock::Heading { text, .. } | MdBlock::Paragraph { text, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, text.plain.clone()));
        }
        MdBlock::CodeBlock { code, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, code.clone()));
        }
        MdBlock::MetadataBlock { content, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, content.clone()));
        }
        MdBlock::HtmlBlock { raw, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, raw.clone()));
        }
        MdBlock::List { items, .. } => {
            for item in items {
                for b in &item.blocks {
                    collect_block_plain(b, cursor, out);
                }
            }
        }
        MdBlock::BlockQuote { blocks, .. } | MdBlock::FootnoteDefinition { blocks, .. } => {
            for b in blocks {
                collect_block_plain(b, cursor, out);
            }
        }
        MdBlock::Table { headers, rows, .. } => {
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
                }
            }
            for row in rows {
                for col_idx in 0..col_count {
                    let id = *cursor;
                    *cursor += 1;
                    let text = row.get(col_idx).map_or("", |rt| rt.plain.as_str());
                    out.push((id, text.to_string()));
                }
            }
        }
        MdBlock::Images { .. } => {
            *cursor += 1;
        }
        MdBlock::ThematicBreak => {}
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
