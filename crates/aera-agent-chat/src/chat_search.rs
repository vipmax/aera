use crate::chat_view::ChatRenderCache;
use crate::markdown::parse_markdown_inline_plain;
use crate::model::{BlockKind, ChatBlockItem};
use crate::selection::table_plain_text;
use aera_ui::TextInput;
use gpui::Entity;
use std::cell::Cell;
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
    pub input: Entity<TextInput>,
    pub results: Option<ChatSearchResults>,
    pub last_query: String,
    pub has_cached_scan: bool,
    pub last_is_streaming: bool,
    pub last_current_anchor: Option<(u64, usize)>,
    pub pending_reveal_match: Option<ChatSearchMatch>,
    pub pending_reveal_retries: u8,
    /// Earliest item index modified since the last search scan (`None` = clean).
    pub dirty_from_idx: Cell<Option<usize>>,
}

impl ChatSearchState {
    pub fn new(input: Entity<TextInput>) -> Self {
        Self {
            open: false,
            input,
            results: None,
            last_query: String::new(),
            has_cached_scan: false,
            last_is_streaming: false,
            last_current_anchor: None,
            pending_reveal_match: None,
            pending_reveal_retries: 0,
            dirty_from_idx: Cell::new(None),
        }
    }

    pub fn mark_dirty_from(&self, idx: usize) {
        let next = self.dirty_from_idx.get().map_or(idx, |prev| prev.min(idx));
        self.dirty_from_idx.set(Some(next));
    }

    pub fn clear_dirty(&self) {
        self.dirty_from_idx.set(None);
    }
}

pub(crate) fn find_case_insensitive_in_text(
    text: &str,
    query_lower: &str,
    q_chars: &[char],
    item_idx: usize,
    out: &mut Vec<ChatSearchMatch>,
) {
    aera_text::find_case_insensitive_ranges(text, query_lower, q_chars, |range| {
        out.push(ChatSearchMatch {
            item_idx,
            start_col: range.start,
            end_col: range.end,
        });
    });
}

#[cfg(test)]
pub(crate) fn recompute_matches(
    items: &[ChatBlockItem],
    query: &str,
    anchor_item_idx: Option<usize>,
) -> Option<ChatSearchResults> {
    recompute_matches_with_cache(items, query, anchor_item_idx, false, None)
}

#[cfg(test)]
pub(crate) fn recompute_matches_with_cache(
    items: &[ChatBlockItem],
    query: &str,
    anchor_item_idx: Option<usize>,
    is_streaming: bool,
    render_cache: Option<&ChatRenderCache>,
) -> Option<ChatSearchResults> {
    recompute_matches_incremental_with_cache(
        items,
        query,
        anchor_item_idx,
        is_streaming,
        render_cache,
        None,
        0,
    )
}

/// Incrementally updates search results by keeping cached matches with `item_idx < scan_from`
/// and scanning only `scan_from..items.len()`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recompute_matches_incremental_with_cache(
    items: &[ChatBlockItem],
    query: &str,
    anchor_item_idx: Option<usize>,
    is_streaming: bool,
    render_cache: Option<&ChatRenderCache>,
    prev_matches: Option<&[ChatSearchMatch]>,
    scan_from: usize,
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

    let text_cache = render_cache.map(|c| c.text.borrow());
    let table_cache = render_cache.map(|c| c.table.borrow());

    let start_idx = scan_from.min(items.len());
    let mut found = if let Some(prev) = prev_matches
        && start_idx > 0
    {
        let keep_end = prev.partition_point(|m| m.item_idx < start_idx);
        let mut v = Vec::with_capacity(keep_end + 8);
        v.extend_from_slice(&prev[..keep_end]);
        v
    } else {
        Vec::new()
    };
    for (offset, item) in items[start_idx..].iter().enumerate() {
        let idx = start_idx + offset;
        let allow_incomplete_links = is_streaming && idx + 1 == items.len();
        match item.kind() {
            BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
                let is_heading = item.kind() == BlockKind::Heading;
                let markdown = item.markdown();
                if let Some(entry) = text_cache.as_ref().and_then(|c| c.peek(item.id))
                    && !entry.is_focused_quote
                    && entry.is_heading == is_heading
                    && entry.allow_incomplete_links == allow_incomplete_links
                    && entry.source == markdown
                {
                    find_case_insensitive_in_text(
                        entry.plain.as_ref(),
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                } else {
                    let plain = parse_markdown_inline_plain(markdown, allow_incomplete_links);
                    find_case_insensitive_in_text(
                        plain.as_ref(),
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                }
            }
            BlockKind::Quote => {
                let raw = item.raw_text();
                if let Some(entry) = text_cache.as_ref().and_then(|c| c.peek(item.id))
                    && entry.is_focused_quote
                    && entry.source == raw
                {
                    find_case_insensitive_in_text(
                        entry.plain.as_ref(),
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                } else if let Some(focused) = crate::quote::extract_focused_quote(raw) {
                    find_case_insensitive_in_text(
                        &focused.context_text,
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                } else {
                    let markdown = item.markdown();
                    if let Some(entry) = text_cache.as_ref().and_then(|c| c.peek(item.id))
                        && !entry.is_focused_quote
                        && !entry.is_heading
                        && !entry.allow_incomplete_links
                        && entry.source == markdown
                    {
                        find_case_insensitive_in_text(
                            entry.plain.as_ref(),
                            &query_lower,
                            &query_chars,
                            idx,
                            &mut found,
                        );
                    } else {
                        let plain = parse_markdown_inline_plain(markdown, false);
                        find_case_insensitive_in_text(
                            plain.as_ref(),
                            &query_lower,
                            &query_chars,
                            idx,
                            &mut found,
                        );
                    }
                }
            }
            BlockKind::Table => {
                let markdown = item.markdown();
                if let Some(entry) = table_cache.as_ref().and_then(|c| c.peek(item.id))
                    && entry.allow_incomplete_links == allow_incomplete_links
                    && entry.source == markdown
                {
                    find_case_insensitive_in_text(
                        entry.plain_text.as_ref(),
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                } else if let Some(entry) = text_cache.as_ref().and_then(|c| c.peek(item.id))
                    && !entry.is_heading
                    && entry.allow_incomplete_links == allow_incomplete_links
                    && entry.source == markdown
                {
                    find_case_insensitive_in_text(
                        entry.plain.as_ref(),
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                } else {
                    let plain = table_plain_text(markdown, allow_incomplete_links);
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
                    item.raw_text(),
                    &query_lower,
                    &query_chars,
                    idx,
                    &mut found,
                );
            }
            BlockKind::SessionMessage => {
                if let Some(msg) = item.as_session_message()
                    && !msg.markdown.trim().is_empty()
                {
                    let plain = crate::selection::session_message_plain_text(&msg.markdown);
                    find_case_insensitive_in_text(
                        &plain,
                        &query_lower,
                        &query_chars,
                        idx,
                        &mut found,
                    );
                }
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

    fn make_text_block(
        id: u64,
        kind: crate::model::TextKind,
        markdown: impl Into<Box<str>>,
    ) -> ChatBlockItem {
        ChatBlockItem::text(id, 1, AuthorRole::Agent, kind, markdown, None)
            .with_group_id(1)
            .with_turn_bounds(id == 1, false)
    }

    fn make_code_block(id: u64, code: impl Into<Box<str>>) -> ChatBlockItem {
        ChatBlockItem::code(id, 1, AuthorRole::Agent, "", code)
            .with_group_id(1)
            .with_turn_bounds(id == 1, false)
    }

    #[test]
    fn test_recompute_matches_markdown_and_code() {
        let text_item = make_text_block(
            1,
            crate::model::TextKind::Paragraph,
            "Use **cargo test** now",
        );
        let code_item = make_code_block(2, "cargo test -p aera");
        let table_item = make_text_block(
            3,
            crate::model::TextKind::Table,
            "| Cmd | Scope |\n|---|---|\n| `cargo` | workspace |",
        );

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

    #[test]
    fn test_recompute_matches_with_cache_reuses_entries_and_matches_uncached() {
        use crate::chat_view::{
            BoundedBlockCache, CachedTableBlock, CachedTextBlock, ChatRenderCache,
            tool_multibuffer_theme,
        };
        use crate::markdown::parse_markdown_inline_plain;
        use crate::theme::ChatTheme;
        use std::cell::{Cell, RefCell};
        use std::collections::{BTreeMap, HashMap};
        use std::rc::Rc;

        let p_item = make_text_block(
            1,
            crate::model::TextKind::Paragraph,
            "Look at **target** [here](https://example.com)",
        );
        let h_item = make_text_block(2, crate::model::TextKind::Heading, "## Heading target");
        let t_item = make_text_block(
            3,
            crate::model::TextKind::Table,
            "| Col | Val |\n|---|---|\n| target | ok |",
        );
        let q_item = ChatBlockItem::text(
            4,
            1,
            AuthorRole::User,
            crate::model::TextKind::Quote,
            "> Quoted **target** line",
            None,
        )
        .with_group_id(1);
        let c_item = make_code_block(5, "let target = 1;");
        let stream_item = make_text_block(
            6,
            crate::model::TextKind::Paragraph,
            "Tail **target** [pending",
        );
        let items = vec![p_item, h_item, t_item, q_item, c_item, stream_item];

        let render_cache = ChatRenderCache {
            tool_multibuffers: RefCell::new(BTreeMap::new()),
            tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
            tool_multibuffer_last_used: RefCell::new(HashMap::new()),
            tool_multibuffer_clock: Cell::new(0),
            pending_tool_mb_prune: Cell::new(false),
            last_pruned_tool_mb_vis: Cell::new((0, 0, 0, 0)),
            last_pruned_image_state: Cell::new((0, 0, 0, 0)),
            tool_mb_theme: Arc::new(tool_multibuffer_theme(&ChatTheme::vesper())),
            inline_images: Rc::new(RefCell::new(
                crate::inline_image::BoundedInlineImageCache::new(),
            )),
            inline_videos: RefCell::new(HashMap::new()),
            failed_inline_videos: RefCell::new(std::collections::HashSet::new()),
            markdown_images: RefCell::new(crate::blocks_ui::MarkdownImageCache::default()),
            text: RefCell::new(BoundedBlockCache::new()),
            code: RefCell::new(BoundedBlockCache::new()),
            table: RefCell::new(BoundedBlockCache::new()),
            session_messages: RefCell::new(BoundedBlockCache::new()),
            table_scrolls: RefCell::new(HashMap::new()),
            mermaid: RefCell::new(aera_mermaid::MermaidCache::new()),
            mermaid_states: RefCell::new(HashMap::new()),
            mermaid_theme: Arc::new(crate::blocks_ui::mermaid_theme_from_chat(
                &ChatTheme::vesper(),
            )),
            mermaid_theme_fingerprint: 0,
            pending_mermaid_retain: Cell::new(false),
            tool_headers: Rc::new(RefCell::new(BoundedBlockCache::new())),
            badge_labels: Rc::new(RefCell::new(Vec::new())),
            edited_files: RefCell::new(BoundedBlockCache::new()),
            pressed_tool_row: Rc::new(Cell::new(None)),
            hovered_tool_row: Cell::new(None),
            hovered_review_item: Cell::new(None),
            shaped_texts: Rc::new(RefCell::new(crate::selection::ShapedTextCache::new())),
            row_cache: crate::chat_view::ChatRowCache::default(),
            empty_highlights: Rc::from([]),
            empty_links: Rc::from([]),
        };

        render_cache.text.borrow_mut().insert_bounded(
            1,
            CachedTextBlock {
                source: items[0].markdown().to_string(),
                is_heading: false,
                is_list_item: false,
                allow_incomplete_links: false,
                is_focused_quote: false,
                quote_highlight: None,
                base_color: gpui::black(),
                bold_color: gpui::black(),
                plain: parse_markdown_inline_plain(items[0].markdown(), false)
                    .into_owned()
                    .into(),
                highlights: Rc::clone(&render_cache.empty_highlights),
                links: Rc::clone(&render_cache.empty_links),
                list_body: None,
            },
            32,
        );
        render_cache.table.borrow_mut().insert_bounded(
            3,
            Rc::new(CachedTableBlock {
                source: items[2].markdown().to_string(),
                allow_incomplete_links: false,
                header_color: gpui::black(),
                body_color: gpui::black(),
                bold_color: gpui::black(),
                alignments: Vec::new(),
                header_cells: Vec::new(),
                body_rows: Vec::new(),
                plain_text: table_plain_text(items[2].markdown(), false).into(),
            }),
            32,
        );

        let uncached = recompute_matches_with_cache(&items, "target", Some(0), true, None)
            .expect("uncached matches");
        let cached =
            recompute_matches_with_cache(&items, "target", Some(0), true, Some(&render_cache))
                .expect("cached matches");
        assert_eq!(cached.matches.as_ref(), uncached.matches.as_ref());
        assert_eq!(cached.matches.len(), 6);

        // Verify stale `allow_incomplete_links` in cache on streaming tail falls back properly.
        render_cache.text.borrow_mut().insert_bounded(
            6,
            CachedTextBlock {
                source: items[5].markdown().to_string(),
                is_heading: false,
                is_list_item: false,
                allow_incomplete_links: false,
                is_focused_quote: false,
                quote_highlight: None,
                base_color: gpui::black(),
                bold_color: gpui::black(),
                plain: "STALE_WITHOUT_NEEDLE".into(),
                highlights: Rc::clone(&render_cache.empty_highlights),
                links: Rc::clone(&render_cache.empty_links),
                list_body: None,
            },
            32,
        );
        let after_stale =
            recompute_matches_with_cache(&items, "target", Some(0), true, Some(&render_cache))
                .expect("should ignore stale allow_incomplete_links entry");
        assert_eq!(after_stale.matches.as_ref(), uncached.matches.as_ref());
    }

    #[test]
    fn test_incremental_search_matches_full_rescan_on_tail_updates() {
        let mk = |id, text| {
            ChatBlockItem::text(
                id,
                1,
                AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                text,
                None,
            )
        };
        let mut items = vec![
            mk(1, "alpha needle one"),
            mk(2, "no match here"),
            mk(3, "beta needle two"),
            mk(4, "streaming tail"),
        ];
        let initial = recompute_matches_with_cache(&items, "needle", Some(0), true, None)
            .expect("initial matches");
        assert_eq!(initial.matches.len(), 2);

        // Mutate only the tail item and run incremental scan from index 3.
        items[3] = mk(4, "streaming tail needle three");
        let inc = recompute_matches_incremental_with_cache(
            &items,
            "needle",
            None,
            true,
            None,
            Some(&initial.matches),
            3,
        )
        .expect("incremental matches");
        let full =
            recompute_matches_with_cache(&items, "needle", None, true, None).expect("full matches");
        assert_eq!(inc.matches.as_ref(), full.matches.as_ref());
        assert_eq!(inc.matches.len(), 3);
    }

    #[gpui::test]
    fn test_chat_view_search_open_step_and_close(cx: &mut gpui::TestAppContext) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        view.update(cx, |v, cx| {
            let b1 = make_text_block(100, crate::model::TextKind::Paragraph, "first alpha match");
            let b2 = make_code_block(101, "second alpha match");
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

    #[gpui::test]
    fn test_search_does_not_loop_or_reset_on_input_blink_and_steps_via_keys(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;
        use std::time::Duration;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..10u64 {
                items.push(make_text_block(
                    1000 + i,
                    crate::model::TextKind::Paragraph,
                    format!("Row {i}: таблиц первый и таблиц второй"),
                ));
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Open search via Cmd+F and type "таблиц".
        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("таблиц", cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("search results");
            assert_eq!(res.matches.len(), 20);
            assert_eq!(res.current, Some(0));
        });

        // Step forward with Enter, Down, and Cmd+G: each must advance by exactly 1.
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });

        cx.simulate_keystrokes("down");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });

        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-g"));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(3));
        });

        // Simulate multiple 530ms cursor blink ticks and explicit input notify:
        // current match MUST NOT snap back to 0!
        for _ in 0..3 {
            gpui::TestBackgroundExecutorExt::advance_clock(
                cx.background_executor(),
                Duration::from_millis(600),
            );
            view.update(cx, |v, cx| {
                v.search.input.update(cx, |_, cx| cx.notify());
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            view.read_with(cx, |v, _| {
                assert_eq!(
                    v.search.results.as_ref().and_then(|r| r.current),
                    Some(3),
                    "cursor blink / input notify must not reset search position"
                );
            });
        }

        // Step backward with Up and Shift+Enter.
        cx.simulate_keystrokes("up");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });

        cx.simulate_keystrokes("shift-enter");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });
    }

    #[gpui::test]
    fn test_search_scrolls_within_tall_item_and_anchors_at_bottom(cx: &mut gpui::TestAppContext) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        // 1. Tall code block (~1800px tall) with needle at top and bottom.
        let mut lines = Vec::new();
        lines.push("needle top line".to_string());
        for i in 0..100 {
            lines.push(format!("filler line {i}"));
        }
        lines.push("needle bottom line".to_string());
        let tall_code = lines.join("\n");

        view.update(cx, |v, cx| {
            let top_filler = make_text_block(
                2000,
                crate::model::TextKind::Paragraph,
                "earlier needle item",
            );
            let b = make_code_block(2001, tall_code);
            let bot_filler =
                make_text_block(2002, crate::model::TextKind::Paragraph, "later needle item");
            v.model.items = vec![top_filler, b, bot_filler];
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        view.update(cx, |v, cx| {
            v.search.open = true;
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("needle", cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Match 0: top_filler; Match 1: tall code top; Match 2: tall code bottom; Match 3: bot_filler.
        // Step to Match 2 (bottom of tall code block) and ensure it scrolls into the viewport.
        view.update(cx, |v, cx| {
            v.step_match(true, cx);
            v.step_match(true, cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.current, Some(2));
            let vp = v.list_state.viewport_bounds();
            let (m_top, m_bottom) = v
                .search_match_y_range(res.matches[2])
                .expect("bottom match in tall item must be rendered in viewport");
            assert!(
                m_top >= vp.top() && m_bottom <= vp.bottom(),
                "match y ({m_top:?}..{m_bottom:?}) must be visible in viewport ({:?}..{:?})",
                vp.top(),
                vp.bottom()
            );
        });

        // Step back to Match 1 (top of tall code block) and ensure it scrolls back up into view.
        view.update(cx, |v, cx| {
            v.step_match(false, cx);
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.current, Some(1));
            let vp = v.list_state.viewport_bounds();
            let (m_top, m_bottom) = v
                .search_match_y_range(res.matches[1])
                .expect("top match in tall item must be rendered in viewport");
            assert!(
                m_top >= vp.top() && m_bottom <= vp.bottom(),
                "match y ({m_top:?}..{m_bottom:?}) must be visible in viewport ({:?}..{:?})",
                vp.top(),
                vp.bottom()
            );
        });

        // 2. When pinned at bottom of a long list, starting search anchors to a visible match
        // near the bottom instead of jumping to match 0 at the very top.
        view.update(cx, |v, cx| {
            v.search.open = false;
            v.search.results = None;
            v.search.last_query.clear();
            let mut items = Vec::new();
            for i in 0..40u64 {
                let md = if i == 0 || i == 39 {
                    format!("alpha item {i}")
                } else {
                    format!("spacer item {i}\nline 2\nline 3")
                };
                items.push(make_text_block(
                    3000 + i,
                    crate::model::TextKind::Paragraph,
                    md,
                ));
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.scroll_to_end();
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |v, cx| {
            v.search.open = true;
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("alpha", cx));
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.matches.len(), 2);
            assert_eq!(
                res.current,
                Some(1),
                "starting search at bottom should pick the visible bottom match, not match 0 at top"
            );
        });
    }

    fn settle_frames(cx: &mut gpui::VisualTestContext, count: usize) {
        cx.run_until_parked();
        for _ in 0..count {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
    }

    fn assert_current_match_visible(
        view: &Entity<crate::chat_view::ChatView>,
        cx: &gpui::VisualTestContext,
        label: &str,
    ) {
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("search results");
            let cur_ix = res.current.expect("current match");
            let m = res.matches[cur_ix];
            let vp = v.list_state.viewport_bounds();
            let (m_top, m_bottom) = v.search_match_y_range(m).unwrap_or_else(|| {
                panic!("{label}: match {cur_ix} ({m:?}) is not rendered in viewport")
            });
            assert!(
                m_top >= vp.top() && m_bottom <= vp.bottom(),
                "{label}: match {cur_ix} y=({m_top:?}..{m_bottom:?}) outside viewport ({:?}..{:?})",
                vp.top(),
                vp.bottom()
            );
        });
    }

    #[gpui::test]
    fn test_search_jumps_down_to_already_measured_offscreen_match(cx: &mut gpui::TestAppContext) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        // Start pinned at bottom so items 35..39 get measured.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..40u64 {
                let md = if i == 0 || i == 39 {
                    format!("needle target {i}")
                } else {
                    format!("filler {i}\nline two\nline three")
                };
                items.push(make_text_block(
                    4000 + i,
                    crate::model::TextKind::Paragraph,
                    md,
                ));
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.scroll_to_end();
            cx.notify();
        });
        settle_frames(cx, 3);

        // Now scroll to item 0 (top), open search, and step forward to already-measured item 39!
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        settle_frames(cx, 2);

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("needle", cx));
        });
        settle_frames(cx, 3);
        assert_current_match_visible(&view, cx, "initial match at top");

        cx.simulate_keystrokes("enter");
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });
        assert_current_match_visible(&view, cx, "step down to previously-measured item 39");
    }

    #[gpui::test]
    fn test_search_jumps_up_across_tall_unmeasured_items_without_overshoot(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        // 30 items, pinned at bottom. Item 4 (immediately above target item 5) is a tall ~1250px
        // unmeasured code block (> viewport height): when revealing item 5 and scrolling -38px
        // for top_pad, the unmeasured 48px hint on item 4 causes frame-1 overshoot that pushes
        // item 5 completely off the bottom of the viewport unless retries recover it.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..30u64 {
                if i == 4 {
                    let code_str = (0..68)
                        .map(|l| format!("tall_above_target code line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    items.push(make_code_block(5000 + i, code_str));
                } else {
                    let filler_lines = (0..10)
                        .map(|l| format!("paragraph {i} padding line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let md = if i == 5 {
                        format!("unique_top_target\n{filler_lines}")
                    } else {
                        filler_lines
                    };
                    items.push(make_text_block(
                        5000 + i,
                        crate::model::TextKind::Paragraph,
                        md,
                    ));
                }
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.scroll_to_end();
            cx.notify();
        });
        settle_frames(cx, 3);

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("unique_top_target", cx));
        });
        settle_frames(cx, 6);
        assert_current_match_visible(&view, cx, "jump up across tall unmeasured items");
    }

    #[gpui::test]
    fn test_search_jumps_down_across_tall_unmeasured_items_to_top_of_tall_block(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        // Tall unmeasured items above item 15, and item 15 is a 1200px code block with needle at top.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..20u64 {
                if i == 15 {
                    let mut lines = vec!["deep_code_needle line 0".to_string()];
                    for l in 1..70 {
                        lines.push(format!("code filler line {l}"));
                    }
                    items.push(make_code_block(6000 + i, lines.join("\n")));
                } else {
                    let md = (0..11)
                        .map(|l| format!("tall filler {i} line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    items.push(make_text_block(
                        6000 + i,
                        crate::model::TextKind::Paragraph,
                        md,
                    ));
                }
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        settle_frames(cx, 3);

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("deep_code_needle", cx));
        });
        settle_frames(cx, 5);
        assert_current_match_visible(&view, cx, "jump down to top of tall block");
    }

    #[gpui::test]
    fn test_search_stepping_all_matches_forward_and_backward_keeps_every_match_visible(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..25u64 {
                match i {
                    1 => {
                        items.push(make_text_block(
                            7000 + i,
                            crate::model::TextKind::Heading,
                            "## Heading with needle",
                        ));
                    }
                    4 => {
                        items.push(make_text_block(
                            7000 + i,
                            crate::model::TextKind::Table,
                            "| ColA | ColB |\n|---|---|\n| needle | ok |\n| x | needle |",
                        ));
                    }
                    9 => {
                        let mut lines = vec!["needle_top".to_string()];
                        for l in 0..45 {
                            lines.push(format!("code mid {l}"));
                        }
                        lines.push("needle_mid".to_string());
                        for l in 0..45 {
                            lines.push(format!("code bot {l}"));
                        }
                        lines.push("needle_bot".to_string());
                        items.push(make_code_block(7000 + i, lines.join("\n")));
                    }
                    16 => {
                        items.push(
                            ChatBlockItem::text(
                                7000 + i,
                                1,
                                AuthorRole::User,
                                crate::model::TextKind::Quote,
                                "Quoted needle line",
                                None,
                            )
                            .with_group_id(1),
                        );
                    }
                    23 => {
                        items.push(make_text_block(
                            7000 + i,
                            crate::model::TextKind::Paragraph,
                            "Final **needle** near bottom",
                        ));
                    }
                    _ => {
                        let md = (0..8)
                            .map(|l| format!("spacer {i} row {l}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        items.push(make_text_block(
                            7000 + i,
                            crate::model::TextKind::Paragraph,
                            md,
                        ));
                    }
                }
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.scroll_to_end();
            cx.notify();
        });
        settle_frames(cx, 3);

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("needle", cx));
        });
        settle_frames(cx, 5);

        let total = view.read_with(cx, |v, _| {
            v.search.results.as_ref().expect("results").matches.len()
        });
        assert_eq!(total, 8);

        for step in 0..total {
            assert_current_match_visible(&view, cx, &format!("forward step {step}"));
            cx.simulate_keystrokes("enter");
            settle_frames(cx, 4);
        }
        for step in 0..total {
            assert_current_match_visible(&view, cx, &format!("backward step {step}"));
            cx.simulate_keystrokes("shift-enter");
            settle_frames(cx, 4);
        }
    }

    #[gpui::test]
    fn test_search_cmd_f_from_composer_and_reopen_preserves_match_and_bottom_anchor_tall_top(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        // Tall item near top of bottom-pinned viewport: top match is offscreen above vp.top(),
        // bottom item match is visible inside viewport.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..10u64 {
                items.push(make_text_block(
                    8000 + i,
                    crate::model::TextKind::Paragraph,
                    format!("alpha item {i}"),
                ));
            }
            let mut lines = vec!["alpha offscreen top of tall item".to_string()];
            for l in 0..60 {
                lines.push(format!("tall filler {l}"));
            }
            items.push(make_code_block(8010, lines.join("\n")));
            items.push(make_text_block(
                8011,
                crate::model::TextKind::Paragraph,
                "alpha visible at bottom",
            ));

            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.scroll_to_end();
            cx.notify();
        });
        settle_frames(cx, 3);

        // Open search via Cmd+F while focus is in composer (`input_state`).
        cx.update(|window, cx| {
            let focus = view.read(cx).input_focus_handle(cx);
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            assert!(v.search.open, "Cmd+F from composer must open search");
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("alpha", cx));
        });
        settle_frames(cx, 4);

        // Must pick the actually visible match ("alpha visible at bottom", last index = 11),
        // NOT the offscreen match at the top of the tall item that clips above vp.top()!
        let last_idx = view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.current, Some(res.matches.len() - 1));
            res.matches.len() - 1
        });
        assert_current_match_visible(&view, cx, "bottom anchor skips offscreen top of tall item");

        // Step to match 2, click focus back into chat-viewport, then press Cmd+F again
        // (with search already open and no selection): must refocus search input and select all
        // WITHOUT jumping away from match 2!
        cx.simulate_keystrokes("enter enter enter");
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });
        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.search.results.as_ref().and_then(|r| r.current),
                Some(2),
                "Cmd+F while search is already open must preserve current match (last_idx={last_idx})"
            );
        });
    }

    #[gpui::test]
    fn test_search_interactive_typing_buttons_cmd_g_escape_and_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::selection::{ChatSelection, TextAnchor};
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..24u64 {
                let md = if i == 1 {
                    "First needle and query target".to_string()
                } else if i == 12 {
                    "Middle query item".to_string()
                } else if i == 22 {
                    "Bottom query target".to_string()
                } else {
                    (0..6)
                        .map(|l| format!("padding {i} line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                items.push(make_text_block(
                    9000 + i,
                    crate::model::TextKind::Paragraph,
                    md,
                ));
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        settle_frames(cx, 3);

        // Select "needle" inside item 1 and press Cmd+F -> populates search input & focuses it.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection_state.selection = Some(ChatSelection {
                    anchor: TextAnchor {
                        item_id: 9001,
                        offset: 6,
                    },
                    focus: TextAnchor {
                        item_id: 9001,
                        offset: 12,
                    },
                });
                window.focus(&v.focus_handle, cx);
                cx.notify();
            });
        });
        settle_frames(cx, 1);

        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        settle_frames(cx, 3);
        view.read_with(cx, |v, cx| {
            assert!(v.search.open);
            assert_eq!(v.search.input.read(cx).value(), "needle");
            assert_eq!(v.search.results.as_ref().map(|r| r.matches.len()), Some(1));
        });

        // Typing overwrites selected "needle" with "query", then backspace + retype live updates.
        cx.simulate_keystrokes("q u e r y backspace y");
        settle_frames(cx, 4);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.search.input.read(cx).value(), "query");
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.matches.len(), 3);
            assert_eq!(res.current, Some(0));
        });
        assert_current_match_visible(&view, cx, "typed query match 0");

        // Click next / prev buttons in search bar.
        let next_pt = cx
            .debug_bounds("chat-search-next")
            .expect("chat-search-next bounds")
            .center();
        cx.simulate_mouse_down(next_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(next_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });
        assert_current_match_visible(&view, cx, "clicked next to match 1");

        cx.simulate_mouse_down(next_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(next_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });
        assert_current_match_visible(&view, cx, "clicked next to match 2");

        let prev_pt = cx
            .debug_bounds("chat-search-prev")
            .expect("chat-search-prev bounds")
            .center();
        cx.simulate_mouse_down(prev_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(prev_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });
        assert_current_match_visible(&view, cx, "clicked prev to match 1");

        // Move focus to chat-viewport and step via Cmd+G / Cmd+Shift+G.
        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-g"));
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });
        assert_current_match_visible(&view, cx, "cmd-g from chat-viewport");

        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-g"));
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });
        assert_current_match_visible(&view, cx, "cmd-shift-g from chat-viewport");

        // Escape closes search and restores focus to chat-viewport.
        cx.simulate_keystrokes("escape");
        settle_frames(cx, 2);
        cx.update(|window, cx| {
            let v = view.read(cx);
            assert!(!v.search.open);
            assert!(v.search.results.is_none());
            assert!(v.focus_handle.is_focused(window));
        });
    }

    #[gpui::test]
    fn test_search_streaming_updates_preserve_current_match_and_short_chat_overflow(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        // Start as a short chat (`is_top_aligned == true`) with 2 matches.
        view.update(cx, |v, cx| {
            let b0 = make_text_block(
                10_000,
                crate::model::TextKind::Paragraph,
                "First streamtoken block",
            );
            let b1 = make_text_block(
                10_001,
                crate::model::TextKind::Paragraph,
                "Second streamtoken block",
            );
            v.model.items = vec![b0, b1];
            v.model.is_streaming = true;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            cx.notify();
        });
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            assert!(v.scroll.is_top_aligned, "short chat starts top-aligned");
        });

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
            "cmd-f s t r e a m t o k e n",
        ));
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.matches.len(), 2);
            assert_eq!(res.current, Some(0));
        });
        assert_current_match_visible(&view, cx, "short chat initial match");

        // Step to match 1 (id 10_001).
        cx.simulate_keystrokes("enter");
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
        });

        // Stream in many filler blocks + a third matching block at the end, causing overflow
        // (`is_top_aligned` -> `false`). Current match MUST remain anchored on match 1 (id 10_001)!
        view.update(cx, |v, cx| {
            let start = v.model.items.len();
            for i in 0..20u64 {
                let md = (0..6)
                    .map(|l| format!("streamed filler {i} line {l}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                v.model.items.push(make_text_block(
                    10_100 + i,
                    crate::model::TextKind::Paragraph,
                    md,
                ));
            }
            let tail = make_text_block(
                10_200,
                crate::model::TextKind::Paragraph,
                "Third streamtoken at streamed tail",
            );
            v.model.items.push(tail);
            v.apply_ops(vec![ListOp::Splice {
                range: start..start,
                count: 21,
            }]);
            cx.notify();
        });
        settle_frames(cx, 4);

        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("results");
            assert_eq!(res.matches.len(), 3);
            assert_eq!(
                res.current,
                Some(1),
                "streaming must preserve current match anchor"
            );
        });

        // Step forward to the newly streamed match 2 at the tail -> must reveal it cleanly.
        cx.simulate_keystrokes("enter");
        settle_frames(cx, 5);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });
        assert_current_match_visible(&view, cx, "newly streamed tail match");
    }

    #[gpui::test]
    fn test_search_focused_quote_listitem_zero_to_streamed_match_and_close_button(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::chat_view::{ChatView, bind_chat_keys};
        use crate::model::ListOp;
        use crate::text_input::bind_keys;

        cx.update(bind_keys);
        cx.update(bind_chat_keys);
        let (view, mut cx) = cx.add_window_view(ChatView::new);
        let cx = &mut cx;

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..18u64 {
                if i == 2 {
                    items.push(
                        ChatBlockItem::text(
                            11_000 + i,
                            1,
                            AuthorRole::User,
                            crate::model::TextKind::Quote,
                            "",
                            Some("Контекст для цитаты с кириллицей\n(Focused on: \"цитаты\")"),
                        )
                        .with_group_id(1),
                    );
                } else if i == 15 {
                    items.push(make_text_block(
                        11_000 + i,
                        crate::model::TextKind::ListItem,
                        "• Пункт списка: **цитаты** внутри строки",
                    ));
                } else {
                    let md = (0..7)
                        .map(|l| format!("spacer {i} line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    items.push(make_text_block(
                        11_000 + i,
                        crate::model::TextKind::Paragraph,
                        md,
                    ));
                }
            }
            v.model.items = items;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            v.scroll_to_end();
            cx.notify();
        });
        settle_frames(cx, 3);

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        // Search for missing token -> 0/0, Enter must not panic or move unexpectedly.
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
            "cmd-f m i s s i n g _ t o k",
        ));
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            assert!(v.search.results.is_none());
        });
        cx.simulate_keystrokes("enter");
        settle_frames(cx, 2);

        // Stream in a block matching "missing_tok" -> updates to 1/1; Enter reveals it.
        view.update(cx, |v, cx| {
            let extra = make_text_block(
                11_999,
                crate::model::TextKind::Paragraph,
                "Now missing_tok arrived via stream",
            );
            let pos = v.model.items.len();
            v.model.items.push(extra);
            v.apply_ops(vec![ListOp::Splice {
                range: pos..pos,
                count: 1,
            }]);
            cx.notify();
        });
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("streamed match appears");
            assert_eq!(res.matches.len(), 1);
            assert_eq!(res.current, Some(0));
        });
        cx.simulate_keystrokes("enter");
        settle_frames(cx, 4);
        assert_current_match_visible(&view, cx, "streamed match after 0/0");

        // Now replace query via Cmd+F -> type Cyrillic query matching focused Quote & ListItem.
        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        view.update(cx, |v, cx| {
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("цитаты", cx));
        });
        settle_frames(cx, 5);
        view.read_with(cx, |v, _| {
            let res = v.search.results.as_ref().expect("cyrillic results");
            assert_eq!(res.matches.len(), 2);
        });
        assert_current_match_visible(&view, cx, "cyrillic match 1");
        cx.simulate_keystrokes("enter");
        settle_frames(cx, 5);
        assert_current_match_visible(&view, cx, "cyrillic match 2");

        // Click close button (✕) -> closes search & focuses chat-viewport.
        let close_pt = cx
            .debug_bounds("chat-search-close")
            .expect("chat-search-close bounds")
            .center();
        cx.simulate_mouse_down(
            close_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            close_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        settle_frames(cx, 2);
        cx.update(|window, cx| {
            let v = view.read(cx);
            assert!(!v.search.open);
            assert!(v.search.results.is_none());
            assert!(v.focus_handle.is_focused(window));
        });
    }
}
