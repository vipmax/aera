#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedBlockKind {
    Heading,
    Paragraph,
    ListItem,
    Quote,
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBlock {
    pub kind: ParsedBlockKind,
    pub markdown: String,
    pub raw_text: String,
    pub code_lang: String,
}

pub fn split_markdown_blocks(input: &str) -> Vec<ParsedBlock> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if let Some(after_fence) = trimmed.strip_prefix("```") {
            let lang = after_fence.trim().to_string();
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if lines[i].trim().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            let code = code_lines.join("\n");
            blocks.push(ParsedBlock {
                kind: ParsedBlockKind::Code,
                markdown: code.clone(),
                raw_text: code,
                code_lang: if lang.is_empty() {
                    "text".to_string()
                } else {
                    lang
                },
            });
            continue;
        }

        if let Some(heading_text) = strip_heading(trimmed) {
            blocks.push(ParsedBlock {
                kind: ParsedBlockKind::Heading,
                markdown: format!("### {heading_text}"),
                raw_text: heading_text.to_string(),
                code_lang: String::new(),
            });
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
            });
            continue;
        }

        if let Some((bullet, item_first)) = strip_list_prefix(trimmed) {
            let mut raw_parts = vec![item_first.to_string()];
            i += 1;
            while i < lines.len() {
                let next = lines[i];
                let next_trim = next.trim();
                if next_trim.is_empty()
                    || next_trim.starts_with("```")
                    || strip_heading(next_trim).is_some()
                    || strip_quote_prefix(next_trim).is_some()
                    || strip_list_prefix(next_trim).is_some()
                {
                    break;
                }
                if next.starts_with("  ") || next.starts_with('\t') {
                    raw_parts.push(next_trim.to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            let raw_joined = raw_parts.join(" ");
            blocks.push(ParsedBlock {
                kind: ParsedBlockKind::ListItem,
                markdown: format!("- {raw_joined}"),
                raw_text: format!("{bullet} {raw_joined}"),
                code_lang: bullet,
            });
            continue;
        }

        let mut para_lines = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let next_trim = lines[i].trim();
            if next_trim.is_empty()
                || next_trim.starts_with("```")
                || strip_heading(next_trim).is_some()
                || strip_quote_prefix(next_trim).is_some()
                || strip_list_prefix(next_trim).is_some()
            {
                break;
            }
            para_lines.push(next_trim);
            i += 1;
        }
        let raw_joined = para_lines.join(" ");
        blocks.push(ParsedBlock {
            kind: ParsedBlockKind::Paragraph,
            markdown: raw_joined.clone(),
            raw_text: raw_joined,
            code_lang: String::new(),
        });
    }

    if blocks.is_empty() && !input.trim().is_empty() {
        let t = input.trim().to_string();
        blocks.push(ParsedBlock {
            kind: ParsedBlockKind::Paragraph,
            markdown: t.clone(),
            raw_text: t,
            code_lang: String::new(),
        });
    }

    blocks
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

fn strip_list_prefix(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("•".to_string(), rest.trim()));
    }
    if let Some(rest) = line.strip_prefix("• ") {
        return Some(("•".to_string(), rest.trim()));
    }
    let digits = line.bytes().take_while(|b| b.is_ascii_digit()).count();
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
}
