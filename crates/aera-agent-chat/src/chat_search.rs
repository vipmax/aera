use crate::model::{BlockKind, ChatBlockItem};
use crate::selection::{parse_markdown_inline_with_links, plain_text_for_item};
use crate::text_input::PromptInput;
use gpui::Entity;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatSearchMatch {
    pub item_idx: usize,
    pub start_col: usize,
    pub end_col: usize,
}

#[derive(Clone, Debug)]
pub struct ChatSearchResults {
    pub matches: Arc<[ChatSearchMatch]>,
    pub current: Option<usize>,
}

#[derive(Debug)]
pub struct ChatSearchState {
    pub open: bool,
    pub input: Entity<PromptInput>,
    pub results: Option<ChatSearchResults>,
}

impl ChatSearchState {
    pub fn new(input: Entity<PromptInput>) -> Self {
        Self {
            open: false,
            input,
            results: None,
        }
    }
}

pub(crate) fn find_case_insensitive_in_text(
    text: &str,
    query_lower: &str,
    q_chars: &[char],
    item_idx: usize,
    out: &mut Vec<ChatSearchMatch>,
) {
    if query_lower.is_empty() || text.is_empty() {
        return;
    }
    if text.is_ascii() && query_lower.is_ascii() {
        let tb = text.as_bytes();
        let qb = query_lower.as_bytes();
        if qb.len() > tb.len() {
            return;
        }
        let mut i = 0;
        while i + qb.len() <= tb.len() {
            if tb[i..i + qb.len()].eq_ignore_ascii_case(qb) {
                out.push(ChatSearchMatch {
                    item_idx,
                    start_col: i,
                    end_col: i + qb.len(),
                });
                i += qb.len();
            } else {
                i += 1;
            }
        }
        return;
    }

    let q_chars_owned;
    let q_slice = if q_chars.is_empty() {
        q_chars_owned = query_lower.chars().collect::<Vec<_>>();
        &q_chars_owned[..]
    } else {
        q_chars
    };
    if q_slice.is_empty() {
        return;
    }

    let mut iter = text.char_indices();
    while let Some((start_col, first_ch)) = iter.next() {
        if first_ch.to_lowercase().next() != Some(q_slice[0]) {
            continue;
        }
        let mut lookahead = iter.clone();
        let mut matched = true;
        let mut last_end = start_col + first_ch.len_utf8();
        for &qc in &q_slice[1..] {
            if let Some((idx, ch)) = lookahead.next() {
                if ch.to_lowercase().next() != Some(qc) {
                    matched = false;
                    break;
                }
                last_end = idx + ch.len_utf8();
            } else {
                matched = false;
                break;
            }
        }
        if matched {
            out.push(ChatSearchMatch {
                item_idx,
                start_col,
                end_col: last_end,
            });
            iter = lookahead;
        }
    }
}

pub(crate) fn recompute_matches(
    items: &[ChatBlockItem],
    query: &str,
    anchor_item_idx: Option<usize>,
) -> Option<ChatSearchResults> {
    if query.is_empty() {
        return None;
    }
    let query_lower = query.to_lowercase();
    let query_chars: Vec<char> = if query_lower.is_ascii() {
        Vec::new()
    } else {
        query_lower.chars().collect()
    };

    let mut found = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        match item.kind {
            BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
                let (plain, _, _) =
                    parse_markdown_inline_with_links(&item.markdown, gpui::black(), gpui::black());
                find_case_insensitive_in_text(&plain, &query_lower, &query_chars, idx, &mut found);
            }
            BlockKind::Quote | BlockKind::Table => {
                if let Some(plain) = plain_text_for_item(item) {
                    find_case_insensitive_in_text(
                        &plain,
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                }
            }
            BlockKind::Code => {
                find_case_insensitive_in_text(
                    &item.raw_text,
                    &query_lower,
                    &query_chars,
                    idx,
                    &mut found,
                );
            }
            _ => {}
        }
    }

    if found.is_empty() {
        return None;
    }

    let current = anchor_item_idx
        .and_then(|ar| found.iter().position(|m| m.item_idx >= ar))
        .unwrap_or(0);
    Some(ChatSearchResults {
        matches: Arc::from(found),
        current: Some(current),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AuthorRole;

    #[test]
    fn test_chat_search_ascii_and_utf8() {
        let mut out = Vec::new();
        find_case_insensitive_in_text("Hello HELLO", "hello", &[], 2, &mut out);
        assert_eq!(
            out,
            vec![
                ChatSearchMatch {
                    item_idx: 2,
                    start_col: 0,
                    end_col: 5,
                },
                ChatSearchMatch {
                    item_idx: 2,
                    start_col: 6,
                    end_col: 11,
                },
            ]
        );

        out.clear();
        let q_chars: Vec<char> = "поиск".chars().collect();
        find_case_insensitive_in_text("Поиск и ПОИСК", "поиск", &q_chars, 0, &mut out);
        assert_eq!(out.len(), 2);
    }

    fn make_block(id: u64, kind: BlockKind) -> ChatBlockItem {
        ChatBlockItem {
            id,
            kind,
            turn_id: 1,
            group_id: 1,
            author: AuthorRole::Agent,
            is_first_in_turn: id == 1,
            is_last_in_turn: false,
            markdown: String::new(),
            raw_text: String::new(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        }
    }

    #[test]
    fn test_recompute_matches_markdown_and_code() {
        let mut text_item = make_block(1, BlockKind::Text);
        text_item.markdown = "Use **cargo test** now".into();

        let mut code_item = make_block(2, BlockKind::Code);
        code_item.raw_text = "cargo test -p aera".into();

        let mut table_item = make_block(3, BlockKind::Table);
        table_item.markdown = "| Cmd | Scope |\n|---|---|\n| `cargo` | workspace |".into();

        let items = vec![text_item, code_item, table_item];
        let res = recompute_matches(&items, "cargo", Some(1)).expect("matches should exist");
        assert_eq!(res.matches.len(), 3);
        assert_eq!(res.current, Some(1));
        assert_eq!(res.matches[0].item_idx, 0);
        // "**cargo test**" strips markdown markers -> "Use cargo test now"
        assert_eq!(res.matches[0].start_col, 4);
        assert_eq!(res.matches[0].end_col, 9);
        assert_eq!(res.matches[1].item_idx, 1);
        assert_eq!(res.matches[2].item_idx, 2);
        assert_eq!(res.matches[2].start_col, "Cmd\tScope\n".len());
        assert_eq!(res.matches[2].end_col, "Cmd\tScope\n".len() + "cargo".len());
    }

    #[gpui::test]
    fn test_chat_view_search_open_step_and_close(cx: &mut gpui::TestAppContext) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, cx) = cx.add_window_view(ChatView::new);

        view.update(cx, |v, cx| {
            let mut b1 = make_block(100, BlockKind::Text);
            b1.markdown = "first alpha match".into();
            let mut b2 = make_block(101, BlockKind::Code);
            b2.raw_text = "second alpha match".into();
            v.model.items = vec![b1, b2];

            v.search.open = true;
            v.search.input.update(cx, |input, cx| {
                input.set_value("alpha", cx);
            });
        });

        cx.run_until_parked();

        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results should exist");
            assert_eq!(res.matches.len(), 2);
            assert_eq!(res.current, Some(0));
        });

        view.update(cx, |v, cx| {
            v.step_match(true, cx);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
            v.step_match(true, cx);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(0));
            v.step_match(false, cx);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));

            v.search.open = false;
            v.search.results = None;
            assert!(v.active_search_results().is_none());
        });
    }
}
