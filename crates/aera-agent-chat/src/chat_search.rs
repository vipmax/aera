use crate::model::{BlockKind, ChatBlockItem};
use crate::selection::{parse_markdown_inline_with_links, plain_text_for_item};
use crate::text_input::PromptInput;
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
    pub input: Entity<PromptInput>,
    pub results: Option<ChatSearchResults>,
    pub last_query: String,
    pub last_current_anchor: Option<(u64, usize)>,
    pub pending_reveal_match: Option<ChatSearchMatch>,
    pub pending_reveal_retries: u8,
    pub dirty: Cell<bool>,
}

impl ChatSearchState {
    pub fn new(input: Entity<PromptInput>) -> Self {
        Self {
            open: false,
            input,
            results: None,
            last_query: String::new(),
            last_current_anchor: None,
            pending_reveal_match: None,
            pending_reveal_retries: 0,
            dirty: Cell::new(false),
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..10u64 {
                let mut b = make_block(1000 + i, BlockKind::Text);
                b.markdown = format!("Row {i}: таблиц первый и таблиц второй");
                items.push(b);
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
        cx.simulate_keystrokes("cmd-f");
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

        cx.simulate_keystrokes("cmd-g");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(3));
        });

        // Simulate multiple 530ms cursor blink ticks and explicit input notify:
        // current match MUST NOT snap back to 0!
        for _ in 0..3 {
            cx.background_executor
                .advance_clock(Duration::from_millis(600));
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        // 1. Tall code block (~1800px tall) with needle at top and bottom.
        let mut lines = Vec::new();
        lines.push("needle top line".to_string());
        for i in 0..100 {
            lines.push(format!("filler line {i}"));
        }
        lines.push("needle bottom line".to_string());
        let tall_code = lines.join("\n");

        view.update(cx, |v, cx| {
            let mut top_filler = make_block(2000, BlockKind::Text);
            top_filler.markdown = "earlier needle item".into();
            let mut b = make_block(2001, BlockKind::Code);
            b.raw_text = tall_code;
            let mut bot_filler = make_block(2002, BlockKind::Text);
            bot_filler.markdown = "later needle item".into();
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
                let mut item = make_block(3000 + i, BlockKind::Text);
                if i == 0 || i == 39 {
                    item.markdown = format!("alpha item {i}");
                } else {
                    item.markdown = format!("spacer item {i}\nline 2\nline 3");
                }
                items.push(item);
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        // Start pinned at bottom so items 35..39 get measured.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..40u64 {
                let mut item = make_block(4000 + i, BlockKind::Text);
                if i == 0 || i == 39 {
                    item.markdown = format!("needle target {i}");
                } else {
                    item.markdown = format!("filler {i}\nline two\nline three");
                }
                items.push(item);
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
        cx.simulate_keystrokes("cmd-f");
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        // 30 items, pinned at bottom. Item 4 (immediately above target item 5) is a tall ~1250px
        // unmeasured code block (> viewport height): when revealing item 5 and scrolling -38px
        // for top_pad, the unmeasured 48px hint on item 4 causes frame-1 overshoot that pushes
        // item 5 completely off the bottom of the viewport unless retries recover it.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..30u64 {
                if i == 4 {
                    let mut code = make_block(5000 + i, BlockKind::Code);
                    code.raw_text = (0..68)
                        .map(|l| format!("tall_above_target code line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    items.push(code);
                } else {
                    let mut item = make_block(5000 + i, BlockKind::Text);
                    let filler_lines = (0..10)
                        .map(|l| format!("paragraph {i} padding line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if i == 5 {
                        item.markdown = format!("unique_top_target\n{filler_lines}");
                    } else {
                        item.markdown = filler_lines;
                    }
                    items.push(item);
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
        cx.simulate_keystrokes("cmd-f");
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        // Tall unmeasured items above item 15, and item 15 is a 1200px code block with needle at top.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..20u64 {
                if i == 15 {
                    let mut b = make_block(6000 + i, BlockKind::Code);
                    let mut lines = vec!["deep_code_needle line 0".to_string()];
                    for l in 1..70 {
                        lines.push(format!("code filler line {l}"));
                    }
                    b.raw_text = lines.join("\n");
                    items.push(b);
                } else {
                    let mut b = make_block(6000 + i, BlockKind::Text);
                    b.markdown = (0..11)
                        .map(|l| format!("tall filler {i} line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    items.push(b);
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
        cx.simulate_keystrokes("cmd-f");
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..25u64 {
                match i {
                    1 => {
                        let mut b = make_block(7000 + i, BlockKind::Heading);
                        b.markdown = "## Heading with needle".into();
                        items.push(b);
                    }
                    4 => {
                        let mut b = make_block(7000 + i, BlockKind::Table);
                        b.markdown =
                            "| ColA | ColB |\n|---|---|\n| needle | ok |\n| x | needle |".into();
                        items.push(b);
                    }
                    9 => {
                        let mut b = make_block(7000 + i, BlockKind::Code);
                        let mut lines = vec!["needle_top".to_string()];
                        for l in 0..45 {
                            lines.push(format!("code mid {l}"));
                        }
                        lines.push("needle_mid".to_string());
                        for l in 0..45 {
                            lines.push(format!("code bot {l}"));
                        }
                        lines.push("needle_bot".to_string());
                        b.raw_text = lines.join("\n");
                        items.push(b);
                    }
                    16 => {
                        let mut b = make_block(7000 + i, BlockKind::Quote);
                        b.author = AuthorRole::User;
                        b.markdown = "Quoted needle line".into();
                        items.push(b);
                    }
                    23 => {
                        let mut b = make_block(7000 + i, BlockKind::Text);
                        b.markdown = "Final **needle** near bottom".into();
                        items.push(b);
                    }
                    _ => {
                        let mut b = make_block(7000 + i, BlockKind::Text);
                        b.markdown = (0..8)
                            .map(|l| format!("spacer {i} row {l}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        items.push(b);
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
        cx.simulate_keystrokes("cmd-f");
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        // Tall item near top of bottom-pinned viewport: top match is offscreen above vp.top(),
        // bottom item match is visible inside viewport.
        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..10u64 {
                let mut b = make_block(8000 + i, BlockKind::Text);
                b.markdown = format!("alpha item {i}");
                items.push(b);
            }
            let mut tall = make_block(8010, BlockKind::Code);
            let mut lines = vec!["alpha offscreen top of tall item".to_string()];
            for l in 0..60 {
                lines.push(format!("tall filler {l}"));
            }
            tall.raw_text = lines.join("\n");
            items.push(tall);
            let mut last = make_block(8011, BlockKind::Text);
            last.markdown = "alpha visible at bottom".into();
            items.push(last);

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
        cx.simulate_keystrokes("cmd-f");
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
        cx.simulate_keystrokes("cmd-f");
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..24u64 {
                let mut item = make_block(9000 + i, BlockKind::Text);
                if i == 1 {
                    item.markdown = "First needle and query target".into();
                } else if i == 12 {
                    item.markdown = "Middle query item".into();
                } else if i == 22 {
                    item.markdown = "Bottom query target".into();
                } else {
                    item.markdown = (0..6)
                        .map(|l| format!("padding {i} line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                items.push(item);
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
                v.selection = Some(ChatSelection {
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

        cx.simulate_keystrokes("cmd-f");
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
        cx.simulate_keystrokes("cmd-g");
        settle_frames(cx, 4);
        view.read_with(cx, |v, _| {
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(2));
        });
        assert_current_match_visible(&view, cx, "cmd-g from chat-viewport");

        cx.simulate_keystrokes("cmd-shift-g");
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        // Start as a short chat (`is_top_aligned == true`) with 2 matches.
        view.update(cx, |v, cx| {
            let mut b0 = make_block(10_000, BlockKind::Text);
            b0.markdown = "First streamtoken block".into();
            let mut b1 = make_block(10_001, BlockKind::Text);
            b1.markdown = "Second streamtoken block".into();
            v.model.items = vec![b0, b1];
            v.model.is_streaming = true;
            v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
            cx.notify();
        });
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            assert!(v.is_top_aligned, "short chat starts top-aligned");
        });

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes("cmd-f s t r e a m t o k e n");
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
                let mut filler = make_block(10_100 + i, BlockKind::Text);
                filler.markdown = (0..6)
                    .map(|l| format!("streamed filler {i} line {l}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                v.model.items.push(filler);
            }
            let mut tail = make_block(10_200, BlockKind::Text);
            tail.markdown = "Third streamtoken at streamed tail".into();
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
        let (view, cx) = cx.add_window_view(ChatView::new);

        view.update(cx, |v, cx| {
            let mut items = Vec::new();
            for i in 0..18u64 {
                if i == 2 {
                    let mut q = make_block(11_000 + i, BlockKind::Quote);
                    q.author = AuthorRole::User;
                    q.raw_text = "Контекст для цитаты с кириллицей (Focused on: \"цитаты\")".into();
                    items.push(q);
                } else if i == 15 {
                    let mut li = make_block(11_000 + i, BlockKind::ListItem);
                    li.markdown = "• Пункт списка: **цитаты** внутри строки".into();
                    items.push(li);
                } else {
                    let mut filler = make_block(11_000 + i, BlockKind::Text);
                    filler.markdown = (0..7)
                        .map(|l| format!("spacer {i} line {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    items.push(filler);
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
        cx.simulate_keystrokes("cmd-f m i s s i n g _ t o k");
        settle_frames(cx, 3);
        view.read_with(cx, |v, _| {
            assert!(v.search.results.is_none());
        });
        cx.simulate_keystrokes("enter");
        settle_frames(cx, 2);

        // Stream in a block matching "missing_tok" -> updates to 1/1; Enter reveals it.
        view.update(cx, |v, cx| {
            let mut extra = make_block(11_999, BlockKind::Text);
            extra.markdown = "Now missing_tok arrived via stream".into();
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
        cx.simulate_keystrokes("cmd-f");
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
