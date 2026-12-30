use gpui::{Focusable as _, TestAppContext, px};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::model::BlockKind;
use crate::text_input;

#[gpui::test]
fn test_inline_quote_expands_paragraph_pushes_text_down_and_submits(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::quote::extract_focused_quote;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) =
        cx.add_window_view(|window, cx| {
            let mut v = ChatView::new(window, cx);
            v.acp.cmd_tx = Some(cmd_tx);
            v.acp.is_acp = true;
            // Inject a multiline text block followed by a trailing block so we can verify
            // both intra-block text splitting and downstream row pushing.
            let mut ops = v.model.begin_user_and_agent_turn(
            "Line one has target phrase here.\nLine two stays below.\nLine three at bottom.",
        ).1;
            let _ = v.model.finish_acp_turn("end_turn");
            let ops2 = v
                .model
                .begin_user_and_agent_turn("Trailing message below.")
                .1;
            let _ = v.model.finish_acp_turn("end_turn");
            ops.extend(ops2);
            v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
            v
        });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Locate the multiline block and the trailing block right after it.
    let (target_ix, target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("Line one has target phrase here."))
            .expect("multiline block exists");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        let e = s + "target phrase".len();
        (ix, id, s, e)
    });

    // Scroll so target_ix and target_ix + 1 are clearly visible inside the viewport.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.selection_state.selection.is_some());
    });

    let (before_row_h, before_seg_count) = cx.update(|_, cx| {
        let v = view.read(cx);
        let row_h = v
            .row_bounds(target_ix)
            .expect("target row bounds")
            .size
            .height;
        let seg_count = v
            .selection_state
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .count();
        (row_h, seg_count)
    });
    assert_eq!(before_seg_count, 1);

    // Open the inline quote composer from the selection.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.open_inline_quote_from_selection(window, cx));
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.selection_state.selection.is_none());
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.selected_text, "target phrase");
        assert_eq!(draft.context_text, "Line one has target phrase here.");
        assert!(
            draft.input.focus_handle(cx).is_focused(window),
            "inline quote input should be focused immediately"
        );

        let after_row = v.row_bounds(target_ix).expect("expanded target row bounds");
        assert!(
            after_row.size.height > before_row_h + px(40.),
            "row height must expand for inline composer (before={before_row_h:?}, after={:?})",
            after_row.size.height
        );

        let next_row = v.row_bounds(target_ix + 1).expect("trailing row bounds");
        assert!(
            next_row.origin.y >= after_row.bottom() - px(1.),
            "subsequent row must be pushed below expanded row"
        );

        let segs: Vec<_> = v
            .selection_state
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .cloned()
            .collect();
        assert_eq!(
            segs.len(),
            2,
            "multiline block must split into top and bottom segments"
        );
        assert_eq!(segs[0].base_offset, 0);
        assert!(segs[0].plain.contains("Line one"));
        assert!(segs[1].base_offset > 0);
        assert!(segs[1].plain.contains("Line two"));
        assert!(
            segs[1].bounds.top() > segs[0].bounds.bottom() + px(35.),
            "bottom segment must be pushed downward past inline composer"
        );
    });

    // Type a comment and press Enter to submit.
    cx.simulate_keystrokes("e x p l a i n space t h i s enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        let restored_row_h = v
            .row_bounds(target_ix)
            .map_or(before_row_h, |b| b.size.height);
        assert!(
            (restored_row_h - before_row_h).abs() <= px(2.),
            "row height should shrink back after submit (before={before_row_h:?}, restored={restored_row_h:?})"
        );
        assert!(
            v.model.items.iter().any(|b| {
                b.kind() == BlockKind::Quote && extract_focused_quote(b.raw_text()).is_some()
            }),
            "submitted prompt should render as a focused Quote block"
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Line one has target phrase here.\n> (Focused on: \"target phrase\")\n\nexplain this"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_escape_and_queue_during_streaming(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Start streaming an agent turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("first prompt", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).model.is_streaming);
    });

    let (target_ix, target_id, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let (ix, item) = v
            .model
            .items
            .iter()
            .enumerate()
            .find(|(_, b)| {
                b.kind() == BlockKind::Text && plain_text_for_item(b).is_some_and(|p| p.len() > 8)
            })
            .expect("text block");
        (ix, item.id, 6usize)
    });

    // Select and open an inline quote while streaming, then press Escape inside it.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.inline_quote_drafts.len(), 1);
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.queue.inline_quote_drafts.is_empty(),
            "Escape inside inline quote must dismiss the quote draft"
        );
        assert!(
            v.model.is_streaming,
            "Escape inside inline quote must NOT cancel active streaming turn"
        );
    });

    // Re-open inline quote while streaming, type comment + Enter -> should enqueue cleanly.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("q u e u e d space n o t e enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert_eq!(v.queue.queued_prompts.len(), 1);
        match &v.queue.queued_prompts[0].parts(cx)[0] {
            text_input::PromptPart::Text(t) => {
                assert!(t.contains("> (Focused on:"));
                assert!(t.ends_with("queued note"));
            }
            other @ (text_input::PromptPart::Image(_) | text_input::PromptPart::File(_)) => {
                panic!("expected text prompt part, got {other:?}")
            }
        }
    });
}

#[gpui::test]
fn test_multiple_inline_quotes_order_and_code_block_push_down(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let _ = v
            .model
            .begin_user_and_agent_turn("Alpha line one.\nBeta line two.\nGamma line three.");
        let _ = v.model.finish_acp_turn("end_turn");
        {
            use agent_client_protocol::v1::schema::{
                ContentChunk, SessionNotification, SessionUpdate, TextContent,
            };
            let _ = v.model.begin_user_and_agent_turn("show code");
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                v.model.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("```rust\nlet alpha = 1;\nlet beta = 2;\n```"),
                ))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (text_ix, text_id, alpha_range, beta_range, code_ix, code_id, code_range) =
        cx.update(|_, cx| {
            let v = view.read(cx);
            let t_ix = v
                .model
                .items
                .iter()
                .position(|b| b.raw_text().contains("Alpha line one."))
                .expect("text block");
            let t_id = v.model.items[t_ix].id;
            let t_plain = plain_text_for_item(&v.model.items[t_ix]).expect("plain");
            let a_s = t_plain.find("Alpha").expect("Alpha");
            let b_s = t_plain.find("Beta").expect("Beta");

            let c_ix = v
                .model
                .items
                .iter()
                .rposition(|b| b.kind() == BlockKind::Code)
                .expect("code block");
            let c_id = v.model.items[c_ix].id;
            let c_plain = plain_text_for_item(&v.model.items[c_ix]).expect("code plain");
            let c_s = c_plain.find("let beta = 2;").expect("let beta");

            (
                t_ix,
                t_id,
                a_s..a_s + "Alpha".len(),
                b_s..b_s + "Beta".len(),
                c_ix,
                c_id,
                c_s..c_s + "let beta = 2;".len(),
            )
        });

    let before_code_h = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(code_ix)
            .expect("code row bounds")
            .size
            .height
    });

    // Open Beta first, then Alpha (reverse order) -> plan & submit must order Alpha before Beta.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(text_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: text_id,
                    offset: beta_range.start,
                },
                focus: TextAnchor {
                    item_id: text_id,
                    offset: beta_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("s e c o n d");

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: text_id,
                    offset: alpha_range.start,
                },
                focus: TextAnchor {
                    item_id: text_id,
                    offset: alpha_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("f i r s t");

    // Also open an inline quote on the Code block.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(code_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: code_id,
                    offset: code_range.start,
                },
                focus: TextAnchor {
                    item_id: code_id,
                    offset: code_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        let segs: Vec<_> = v
            .selection_state
            .rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == text_id)
            .cloned()
            .collect();
        assert_eq!(
            segs.len(),
            3,
            "two quotes should split text into 3 segments"
        );
        assert!(segs[0].plain.contains("Alpha"));
        assert!(segs[1].plain.contains("Beta"));
        assert!(segs[2].plain.contains("Gamma"));
        assert!(segs[1].bounds.top() > segs[0].bounds.bottom() + px(35.));
        assert!(segs[2].bounds.top() > segs[1].bounds.bottom() + px(35.));

        let after_code_h = v
            .row_bounds(code_ix)
            .expect("expanded code row bounds")
            .size
            .height;
        assert!(after_code_h > before_code_h + px(40.));
    });

    cx.simulate_keystrokes("c o d e space n o t e enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "focus should return to main composer after submitting inline quotes"
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            let pos_alpha = t.text.find("Focused on: \"Alpha\"").expect("Alpha quote");
            let pos_beta = t.text.find("Focused on: \"Beta\"").expect("Beta quote");
            let pos_code = t.text.find("let beta = 2;").expect("Code quote");
            assert!(pos_alpha < pos_beta && pos_beta < pos_code);
            assert!(t.text.contains("first"));
            assert!(t.text.contains("second"));
            assert!(t.text.contains("code note"));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_mirrors_in_bottom_composer_bidirectionally(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        {
            use agent_client_protocol::v1::schema::{
                ContentChunk, SessionNotification, SessionUpdate, TextContent,
            };
            let _ = v.model.begin_user_and_agent_turn("explain");
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                v.model.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Mirror quote phrase inside agent response."),
                ))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (target_ix, target_id, sel_range, composer_ix, base_composer_h) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("Mirror quote phrase"))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain");
        let s = plain.find("quote phrase").expect("quote phrase");
        let c_ix = v.model.items.len();
        let c_h = v
            .row_bounds(c_ix)
            .expect("base composer bounds")
            .size
            .height;
        (ix, id, s..s + "quote phrase".len(), c_ix, c_h)
    });

    // Open inline quote -> bottom composer row must expand with mirrored badge + input.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_range.start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_range.end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.source_label.as_ref(), "Agent response");
        let after_composer_h = v
            .row_bounds(composer_ix)
            .expect("mirrored composer bounds")
            .size
            .height;
        assert!(
            after_composer_h > base_composer_h + px(24.),
            "bottom composer must grow for mirrored quote badge + input (base={base_composer_h:?}, after={after_composer_h:?})"
        );
    });

    // Type in the inline card input -> mirrored composer_input must match.
    cx.simulate_keystrokes("h e l l o");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "hello");
        assert_eq!(draft.composer_input.read(cx).value(), "hello");

        // Now scroll to the bottom composer, focus the mirrored composer_input, and edit from there.
        view.update(cx, |v, cx| {
            v.scroll_to_end();
            let focus = v.queue.inline_quote_drafts[0]
                .composer_input
                .focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("space w o r l d enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        let restored_composer_h = v
            .row_bounds(v.model.items.len())
            .expect("restored composer bounds")
            .size
            .height;
        assert!(
            (restored_composer_h - base_composer_h).abs() <= px(2.),
            "bottom composer should shrink back after submit (base={base_composer_h:?}, restored={restored_composer_h:?})"
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Mirror quote phrase inside agent response.\n> (Focused on: \"quote phrase\")\n\nhello world"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_newline_anchors_top_when_bottom_pinned(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        for i in 0..8 {
            let _ = v
                .model
                .begin_user_and_agent_turn(&format!("Filler prompt {i}"));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        {
            use agent_client_protocol::v1::schema::{
                ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
            };
            let _ = v.model.begin_user_and_agent_turn(
                "Target first line.\nTarget second line.\nTarget third line.\nTarget fourth line.",
            );
            let _ = v.model.apply_acp_notification(SessionNotification::new(
                v.model.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Trailing agent paragraph below."),
                ))),
            ));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v.scroll_to_end();
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.scroll.is_top_aligned, "chat must overflow viewport");
        assert!(v.is_at_bottom(), "chat must start pinned at bottom");
        assert!(
            v.list_state.logical_scroll_top().item_ix > v.model.items.len(),
            "list_state must start bottom-pinned (scroll_anchor == None)"
        );
    });

    let (target_id, sel_start, sel_end, initial_top_y, initial_row_top_y) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("Target first line."))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain");
        let s = plain.find("first line").expect("first line");
        let e = s + "first line".len();
        let top_y = v
            .selection_state
            .rendered_texts
            .borrow()
            .iter()
            .find(|b| b.item_id == id)
            .expect("rendered text")
            .bounds
            .top();
        let row_top_y = v.row_bounds(ix).expect("row bounds").top();
        (id, s, e, top_y, row_top_y)
    });

    // Opening inline quote while bottom-pinned must anchor the top and push trailing lines down.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    let tail_y_after_open = cx.update(|_, cx| {
        let v = view.read(cx);
        let segs: Vec<_> = v.selection_state.rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .cloned()
            .collect();
        assert_eq!(segs.len(), 2);
        assert!(
            (segs[0].bounds.top() - initial_top_y).abs() <= px(1.5),
            "top line must stay anchored when opening inline quote (before={initial_top_y:?}, after={:?})",
            segs[0].bounds.top()
        );
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.id == target_id)
            .expect("target ix");
        let after_row_top_y = v.row_bounds(ix).expect("row bounds").top();
        assert!(
            (after_row_top_y - initial_row_top_y).abs() <= px(1.5),
            "target row top must stay anchored (before={initial_row_top_y:?}, after={after_row_top_y:?})"
        );
        segs[1].bounds.top()
    });

    // Adding multiple newlines in the inline quote must NOT scroll upward; top stays pinned, tail shifts down.
    cx.simulate_keystrokes("shift-enter a shift-enter b shift-enter c");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "\na\nb\nc");

        let segs: Vec<_> = v.selection_state.rendered_texts
            .borrow()
            .iter()
            .filter(|b| b.item_id == target_id)
            .cloned()
            .collect();
        assert_eq!(segs.len(), 2);
        assert!(
            (segs[0].bounds.top() - initial_top_y).abs() <= px(1.5),
            "adding newlines in inline quote must anchor top line instead of scrolling up (initial={initial_top_y:?}, now={:?})",
            segs[0].bounds.top()
        );
        assert!(
            segs[1].bounds.top() > tail_y_after_open + px(30.),
            "trailing lines below inline quote must shift downward (after_open={tail_y_after_open:?}, now={:?})",
            segs[1].bounds.top()
        );

        let vp = v.list_state.viewport_bounds();
        let card = v
            .inline_quote_bounds(draft.id)
            .expect("inline quote card bounds");
        assert!(
            card.bottom() <= vp.bottom() + px(1.5),
            "inline quote card must remain within viewport bottom (card={:?}, vp={:?})",
            card.bottom(),
            vp.bottom()
        );

        // Scroll down to the bottom composer (like a user clicking it), focus composer_input, and draw.
        let focus = draft.composer_input.focus_handle(cx);
        view.update(cx, |v, _| {
            v.scroll_to_end();
        });
        window.draw(cx).clear(cx);
        window.focus(&focus, cx);
    });

    cx.simulate_keystrokes("shift-enter d shift-enter e");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let d = &v.queue.inline_quote_drafts[0];
        assert_eq!(d.composer_input.read(cx).value(), "\na\nb\nc\nd\ne");
        let composer = v
            .row_bounds(v.model.items.len())
            .expect("composer row bounds");
        assert!(
            composer.bottom() <= vp.bottom() + px(1.5),
            "editing mirrored composer_input must keep composer row visible (composer={:?}, vp={:?})",
            composer.bottom(),
            vp.bottom()
        );
    });
}

#[gpui::test]
fn test_type_to_quote_from_chat_selection_preserves_copy_search_and_navigation(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let _ = v
            .model
            .begin_user_and_agent_turn("Alpha line with target phrase inside.\nSecond line below.");
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (target_ix, target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("target phrase"))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        let e = s + "target phrase".len();
        (ix, id, s, e)
    });

    // Focus chat-viewport with an active selection.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            window.focus(&v.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("floating-quote-pill").is_none(),
        "floating Quote icon/pill must not be rendered for selection"
    );

    // Leading space must NOT start inline quoting or disturb the active selection.
    cx.simulate_keystrokes("space");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert!(v.selection_state.selection.is_some());
    });

    // Cmd+C must still copy the selected chat text without opening a quote.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert!(v.selection_state.selection.is_some());
        let copied = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text())
            .expect("clipboard text from Cmd+C");
        assert_eq!(copied, "target phrase");
    });

    // Cmd+F must open search and accept typing into search.input without starting a quote.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f q u e r y"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.search.open);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert_eq!(v.search.input.read(cx).value(), "query");
        assert!(v.search.input.focus_handle(cx).is_focused(window));
    });

    // Escape closes search and returns focus to chat-viewport.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.search.open);
        assert!(v.focus_handle.is_focused(window));
        assert!(v.selection_state.selection.is_some());
        assert!(v.queue.inline_quote_drafts.is_empty());
    });

    // Typing regular text while chat text is selected must immediately start inline quoting
    // and capture the very first keystroke plus subsequent keystrokes without dropping/duplicating.
    cx.simulate_keystrokes("shift-n");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection_state.selection.is_none());
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.selected_text, "target phrase");
        assert!(draft.input.focus_handle(cx).is_focused(window));
        assert_eq!(draft.input.read(cx).value(), "N");
        assert_eq!(draft.composer_input.read(cx).value(), "N");
    });

    cx.simulate_keystrokes("o t e space 1 enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Alpha line with target phrase inside.\n> (Focused on: \"target phrase\")\n\nNote 1"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }

    // If selection exists but focus is inside the bottom input_state (or Escape clears selection),
    // typing goes to input_state / does not trigger quoting.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            let focus = v.input_state.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("a b c");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert_eq!(v.input_state.read(cx).value(), "abc");
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.selection_state.selection.is_none());
        assert!(v.queue.inline_quote_drafts.is_empty());
    });
}

#[gpui::test]
fn test_short_streaming_chat_inline_quote_overflow_does_not_yank_scroll(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut model = crate::model::ChatSessionModel::default();
        let sid = model.session_id.clone();
        model.begin_user_and_agent_turn("Top target phrase in short streaming chat.");
        // Fill enough short blocks so the chat still fits inside the viewport (`is_top_aligned`)
        // but overflows once an inline quote card expands near the top.
        let filler = (0..24)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(filler),
            ))),
        ));
        assert!(model.is_streaming);

        let mut view = ChatView::new(window, cx);
        view.model = model;
        let total = view.model.items.len() + 1;
        view.list_state =
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(400.))
                .with_uniform_item_height(px(48.));
        view.scroll.is_top_aligned = true;
        view
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.scroll.is_top_aligned,
            "chat must start top-aligned without overflow"
        );
        assert!(v.model.is_streaming, "chat must be actively streaming");
    });

    let (target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let item = &v.model.items[0];
        let plain = plain_text_for_item(item).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        (item.id, s, s + "target phrase".len())
    });

    // Open an inline quote on the top message and grow it with newlines so total content overflows.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes(
        "a shift-enter b shift-enter c shift-enter d shift-enter e shift-enter f shift-enter g shift-enter h shift-enter i shift-enter j shift-enter k shift-enter l",
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.scroll.is_top_aligned,
            "inline quote expansion should overflow short chat into bottom-aligned list"
        );
        let vp = v.list_state.viewport_bounds();
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(
            v.current_scroll_y(),
            px(0.),
            "growing top inline quote in short streaming chat must not yank scroll downward (scroll_y={:?}, vp={vp:?})",
            v.current_scroll_y()
        );
        let card = v
            .inline_quote_bounds(draft.id)
            .expect("active inline quote card must stay rendered inside viewport");
        assert!(
            card.top() >= vp.top() - px(1.) && card.bottom() <= vp.bottom() + px(1.),
            "active inline quote card must remain visible instead of yanking scroll to bottom (card={card:?}, vp={vp:?})"
        );
    });
}

#[gpui::test]
fn test_inline_quote_escape_restores_tail_follow_when_started_at_bottom(cx: &mut TestAppContext) {
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        for i in 0..8 {
            let _ = v
                .model
                .begin_user_and_agent_turn(&format!("Filler turn {i}"));
            let _ = v.model.finish_acp_turn("end_turn");
        }
        let _ = v
            .model
            .begin_user_and_agent_turn("Streaming target phrase near bottom.");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v.scroll_to_end();
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.scroll.is_top_aligned);
        assert!(v.is_at_bottom());
        assert!(v.model.is_streaming);
        assert!(v.list_state.logical_scroll_top().item_ix > v.model.items.len());
    });

    let (target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let item = v
            .model
            .items
            .iter()
            .rfind(|b| b.raw_text().contains("Streaming target phrase"))
            .expect("target item");
        let plain = plain_text_for_item(item).expect("plain");
        let s = plain.find("target phrase").expect("target phrase");
        (item.id, s, s + "target phrase".len())
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.inline_quote_drafts.len(), 1);
    });

    // Dismissing the inline quote with Escape must restore bottom tail-follow.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert!(
            v.list_state.logical_scroll_top().item_ix > v.model.items.len(),
            "dismissing inline quote opened from bottom must restore tail-following"
        );
    });

    // Further streamed chunks must keep the chat pinned at the bottom.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            let extra = (0..10)
                .map(|i| format!("Streamed line {i}"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(extra),
                ))),
            ));
            v.apply_ops(ops);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.is_at_bottom(),
            "chat must keep auto-scrolling to bottom after Escape from inline quote"
        );
    });
}

#[gpui::test]
fn test_inline_quotes_and_input_survive_acp_connected_history_replay(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::model::{
        AuthorRole, ChatBlockItem, TextKind, ToolBadge, ToolCallBlock, ToolDiff, ToolStatus,
    };
    use crate::selection::plain_text_for_item;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallStatus, ToolKind,
    };
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (chat_view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.is_acp = true;
        v.acp.is_connecting = true;
        v.acp.pending_replay_clear = true;
        v.model.session_id = SessionId::new("resumed-1");
        v.model.items.clear();
        v.model.items.push(
            ChatBlockItem::text(
                5001,
                1,
                AuthorRole::User,
                TextKind::Paragraph,
                "check file",
                None,
            )
            .with_turn_bounds(true, true),
        );
        v.model.items.push(
            ChatBlockItem::tool_group(5000, 2, 1, "worked (1 edit)")
                .with_turn_bounds(true, false)
                .with_expanded(true),
        );
        v.model.items.push(
            ChatBlockItem::tool_call(
                5002,
                2,
                ToolCallBlock {
                    tool_id: "tool-edit-1".into(),
                    badge: ToolBadge::Edit,
                    status: ToolStatus::Completed,
                    title: "Edit src/lib.rs".into(),
                    file_path: None,
                    detail: String::new(),
                    diffs: vec![ToolDiff::new(
                        "src/lib.rs",
                        None,
                        "pub fn demo() {\n    let x = 1;\n}".to_string(),
                    )],
                    body_blob: None,
                    content_revision: 0,
                },
            )
            .with_group_id(1)
            .with_turn_bounds(false, false)
            .with_expanded(true),
        );
        v.model.items.push(
            ChatBlockItem::text(
                5003,
                2,
                AuthorRole::Agent,
                TextKind::Paragraph,
                "Let me inspect that code carefully.",
                None,
            )
            .with_turn_bounds(false, true),
        );
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Standalone MultiBufferView (like the Editor panel).
    let mut standalone_mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/editor.rs",
        vec!["fn main() {}".into(), "    println!(\"ok\");".into()],
        1,
        0,
        0,
    );
    let buf_id = standalone_mb.add_buffer(buf);
    standalone_mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/editor.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let standalone_dm = Arc::new(DisplayMap::new(standalone_mb));
    let standalone_theme = Arc::new(MultiBufferTheme::default());
    let (standalone_view, mut cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(standalone_dm, standalone_theme, cx).with_inline_quote_enabled(true)
    });
    let cx2 = &mut cx2;
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(
            &standalone_view,
            move |mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        let _ =
                            chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                    });
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        for &id in ids {
                            chat.detach_or_dismiss_inline_quote(id, cx);
                        }
                    });
                }
                _ => {}
            },
        )
        .detach();
        standalone_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 9),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx2.simulate_keystrokes("e d i t o r");
    cx.run_until_parked_with_frame();
    cx.update(|_, cx| {
        assert_eq!(
            chat_view.read(cx).queue.inline_quote_drafts.len(),
            1,
            "step 1 standalone"
        );
    });

    // Tool MultiBufferView quote on item 5002.
    let old_tool_mb = cx.update(|_, cx| {
        chat_view
            .read(cx)
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&5002)
            .expect("cached tool mb")
            .1
            .clone()
    });
    cx.update(|window, cx| {
        old_tool_mb.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 13),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("t o o l");
    cx.update(|_, cx| {
        assert_eq!(
            chat_view.read(cx).queue.inline_quote_drafts.len(),
            2,
            "step 2 tool"
        );
    });

    // Chat text block quote on item 5003 + main composer input text.
    cx.update(|window, cx| {
        let len = plain_text_for_item(&chat_view.read(cx).model.items[3])
            .expect("plain text")
            .len();
        chat_view.update(cx, |v, cx| {
            v.selection_state.selection = Some(crate::selection::ChatSelection {
                anchor: crate::selection::TextAnchor {
                    item_id: 5003,
                    offset: 0,
                },
                focus: crate::selection::TextAnchor {
                    item_id: 5003,
                    offset: len,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            v.input_state
                .update(cx, |inp, cx| inp.insert_text_at_cursor("main draft", cx));
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("c h a t");

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(chat_view.read(cx).queue.inline_quote_drafts.len(), 3);
    });

    // Simulate ACP replay + Connected arriving while agent was "Loading...".
    cx.update(|window, cx| {
        let sid = SessionId::new("resumed-1");
        let replay_notifs = vec![
            SessionNotification::new(
                sid.clone(),
                SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("check file"),
                ))),
            ),
            SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new("tool-edit-1", "Edit src/lib.rs")
                        .kind(ToolKind::Edit)
                        .status(ToolCallStatus::Completed),
                ),
            ),
            SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Let me inspect that code carefully."),
                ))),
            ),
        ];
        chat_view.update(cx, |v, cx| {
            for n in replay_notifs {
                v.handle_acp_event(AcpEvent::Notification(n), cx);
            }
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: sid,
                    agent_name: Some("Mock".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    cx.update(|_, cx| {
        let chat = chat_view.read(cx);
        assert!(!chat.acp.is_connecting);
        assert!(!chat.acp.pending_replay_clear);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 3);
        assert_eq!(chat.input_state.read(cx).value(), "main draft");

        let standalone_draft = chat
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.item_id == u64::MAX)
            .expect("standalone draft preserved");
        assert_eq!(standalone_draft.input.read(cx).value(), "editor");
        assert_eq!(standalone_view.read(cx).inline_quote_slots.len(), 1);

        let tool_item_id = chat
            .model
            .items
            .iter()
            .find(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "tool-edit-1")
            .expect("replayed tool item")
            .id;
        let tool_draft = chat
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| {
                d.multibuffer
                    .as_ref()
                    .is_some_and(|mb| mb.item_id == Some(tool_item_id))
            })
            .expect("tool draft remapped to new item id");
        assert_eq!(tool_draft.input.read(cx).value(), "tool");

        let new_tool_mb = chat
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&tool_item_id)
            .expect("new tool mb created on render")
            .1
            .clone();
        assert_eq!(new_tool_mb.read(cx).inline_quote_slots.len(), 1);
        assert_eq!(
            tool_draft
                .multibuffer
                .as_ref()
                .and_then(|mb| mb.mb_view.upgrade()),
            Some(new_tool_mb.clone())
        );

        let text_item_id = chat
            .model
            .items
            .iter()
            .find(|b| b.kind() == BlockKind::Text && b.author == AuthorRole::Agent)
            .expect("replayed agent text item")
            .id;
        let chat_draft = chat
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.multibuffer.is_none() && d.item_id == text_item_id)
            .expect("chat text draft remapped");
        assert_eq!(chat_draft.input.read(cx).value(), "chat");

        let composer_ix = chat.model.items.len();
        assert!(
            chat.row_bounds(composer_ix).is_some(),
            "composer row should remain visible after replay"
        );
    });

    // Verify dynamic mb_view sync still resizes the recreated tool MultiBufferView slot.
    cx.update(|_, cx| {
        let tool_item_id = chat_view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "tool-edit-1")
            .expect("replayed tool item")
            .id;
        let tool_input = chat_view
            .read(cx)
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.item_id == tool_item_id)
            .expect("tool draft")
            .input
            .clone();
        tool_input.update(cx, |inp, cx| inp.insert_text_at_cursor("\nline 2", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let tool_item_id = chat_view
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.kind() == BlockKind::ToolCall && b.tool_id() == "tool-edit-1")
            .expect("replayed tool item")
            .id;
        window.draw(cx).clear(cx);
        let new_tool_mb = chat_view
            .read(cx)
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&tool_item_id)
            .expect("new tool mb")
            .1
            .clone();
        assert_eq!(
            new_tool_mb.read(cx).inline_quote_slots[0]
                .block
                .height_in_lines,
            2
        );
    });
}

#[gpui::test]
fn test_multiline_inline_quote_reply_preserves_newlines_after_submit(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::model::AuthorRole;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let _ = v
            .model
            .begin_user_and_agent_turn("Message with target phrase inside.");
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (target_ix, target_id, sel_start, sel_end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("target phrase"))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain text");
        let s = plain.find("target phrase").expect("target phrase");
        (ix, id, s, s + "target phrase".len())
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: target_id,
                    offset: sel_start,
                },
                focus: TextAnchor {
                    item_id: target_id,
                    offset: sel_end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("f i r s t space l i n e shift-enter s e c o n d space l i n e enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());

        let user_turn_id = v.model.last_user_turn_id().expect("user turn id");
        let reply_item = v
            .model
            .items
            .iter()
            .find(|b| {
                b.turn_id == user_turn_id
                    && b.author == AuthorRole::User
                    && b.kind() == BlockKind::Text
            })
            .expect("user reply text block");
        assert_eq!(reply_item.raw_text(), "first line\nsecond line");
        assert_eq!(reply_item.markdown(), "first line\nsecond line");

        let rendered = v
            .selection_state
            .rendered_texts
            .borrow()
            .iter()
            .find(|b| b.item_id == reply_item.id)
            .cloned()
            .expect("rendered reply block");
        assert_eq!(rendered.plain.as_ref(), "first line\nsecond line");
        assert!(
            rendered.bounds.size.height > px(30.),
            "two-line reply must render taller than single line (height={:?})",
            rendered.bounds.size.height
        );
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Message with target phrase inside.\n> (Focused on: \"target phrase\")\n\nfirst line\nsecond line"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_keeps_separate_main_input_visible_in_composer(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let _ = v
            .model
            .begin_user_and_agent_turn("Message with DataMatrix token.");
        let _ = v.model.finish_acp_turn("end_turn");
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (target_ix, item_id, start, end) = cx.update(|_, cx| {
        let v = view.read(cx);
        let ix = v
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("DataMatrix"))
            .expect("target block");
        let id = v.model.items[ix].id;
        let plain = plain_text_for_item(&v.model.items[ix]).expect("plain text");
        let s = plain.find("DataMatrix").expect("DataMatrix");
        (ix, id, s, s + "DataMatrix".len())
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to_reveal_item(target_ix);
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id,
                    offset: start,
                },
                focus: TextAnchor {
                    item_id,
                    offset: end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            v.scroll_to_end();
        });
        window.draw(cx).clear(cx);
    });

    let draft_id = cx.update(|_, cx| {
        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        assert_eq!(v.input_state.read(cx).value(), "");
        v.queue.inline_quote_drafts[0].id
    });

    // Main input stays visible in composer_row strictly below the last quote draft input.
    let quote_selector: &'static str =
        Box::leak(format!("composer-iq-input-{draft_id}").into_boxed_str());
    let quote_bounds = cx
        .debug_bounds(quote_selector)
        .expect("composer quote input bounds");
    let main_bounds = cx
        .debug_bounds("composer-main-input")
        .expect("composer main input must stay visible when inline quote drafts exist");
    assert!(
        main_bounds.top() > quote_bounds.bottom(),
        "main input ({main_bounds:?}) must sit below quote input ({quote_bounds:?})"
    );

    // Comment on the quote and type a separate overall message in main input.
    cx.simulate_keystrokes("w h a t");
    cx.update(|window, cx| {
        let main_focus = view.read(cx).input_state.focus_handle(cx);
        window.focus(&main_focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("o k");

    cx.update(|window, cx| {
        let v = view.read(cx);
        let d = &v.queue.inline_quote_drafts[0];
        assert_eq!(d.input.read(cx).value(), "what");
        assert_eq!(d.composer_input.read(cx).value(), "what");
        assert_eq!(v.input_state.read(cx).value(), "ok");
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        assert_eq!(v.input_state.read(cx).value(), "");
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t))
                    if t.text == "> Message with DataMatrix token.\n> (Focused on: \"DataMatrix\")\n\nwhat\n\nok"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_inline_quote_jump_between_origin_and_composer(cx: &mut TestAppContext) {
    use std::fmt::Write as _;

    use crate::acp_client::AcpEvent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v
    });
    let cx = &mut cx;

    let (draft_id, origin_item_id) = cx.update(|window, cx| {
        use crate::selection::{ChatSelection, TextAnchor};
        use gpui::ListOffset;
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |inp, cx| inp.set_value("go", cx));
            v.submit_input(cx);

            let mut long_reply = String::from("Anchor target phrase at the top of the reply.");
            for i in 1..=60 {
                let _ = write!(
                    long_reply,
                    "\n\nSpacer paragraph {i} to push the composer far below."
                );
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(long_reply),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        // Scroll to top so the first agent paragraph is visible, then open an inline quote on it.
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let origin_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("Anchor target phrase"))
            .expect("origin paragraph");
        let origin_item_id = view.read(cx).model.items[origin_ix].id;

        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: origin_item_id,
                    offset: 7,
                },
                focus: TextAnchor {
                    item_id: origin_item_id,
                    offset: 20,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
            assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        });
        window.draw(cx).clear(cx);
        let draft_id = view.read(cx).queue.inline_quote_drafts[0].id;
        (draft_id, origin_item_id)
    });

    // 1. Scroll down to the bottom composer and focus the composer quote input.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_end();
            let focus = v.queue.inline_quote_drafts[0]
                .composer_input
                .focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(
            v.is_at_bottom(),
            "expected to be scrolled to bottom composer"
        );
        let draft = &v.queue.inline_quote_drafts[0];
        assert!(
            draft.composer_input.focus_handle(cx).is_focused(window),
            "expected composer_input to be focused"
        );
        assert!(
            v.can_jump_to_inline_quote_origin(draft),
            "attached chat quote must allow jumping back to origin"
        );
    });

    // 2. Jump UP from composer quote card back to the original message & inline card.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.jump_to_inline_quote_origin(draft_id, window, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(
            !v.is_at_bottom(),
            "jumping to origin at top of long reply must scroll up from bottom"
        );
        let draft = &v.queue.inline_quote_drafts[0];
        assert!(
            draft.input.focus_handle(cx).is_focused(window),
            "jumping to origin must focus the inline quote input"
        );
        let origin_ix = v
            .model
            .items
            .iter()
            .position(|b| b.id == origin_item_id)
            .expect("origin item");
        let vp = v.list_state.viewport_bounds();
        let card = v
            .inline_quote_bounds(draft_id)
            .or_else(|| v.row_bounds(origin_ix))
            .expect("origin inline quote must be rendered in viewport");
        assert!(
            card.top() >= vp.top() - px(1.) && card.bottom() <= vp.bottom() + px(1.),
            "origin inline quote ({card:?}) must be scrolled into viewport ({vp:?})"
        );
    });
}

#[gpui::test]
fn test_jump_to_visible_inline_quote_at_bottom_does_not_teleport_sticky_avatar(
    cx: &mut TestAppContext,
) {
    use std::fmt::Write as _;

    use crate::acp_client::AcpEvent;
    use crate::selection::{ChatSelection, TextAnchor};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v.set_avatar_size(64.0, cx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();

            // Previous long turn to make the chat overflow and stay bottom-pinned.
            v.input_state.update(cx, |inp, cx| inp.set_value("turn 1", cx));
            v.submit_input(cx);
            let mut filler = String::new();
            for i in 1..=35 {
                if !filler.is_empty() {
                    filler.push_str("\n\n");
                }
                let _ = write!(filler, "Filler paragraph {i} above the final turn.");
            }
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(filler),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );

            // Final user + multi-paragraph agent turn completely visible at the bottom.
            v.input_state
                .update(cx, |inp, cx| inp.set_value("по моему обратно не надо вообще", cx));
            v.submit_input(cx);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(
                            "Первый абзац ответа.\n\nВторой абзац со словом только внутри.\n\nТретий абзац.",
                        ),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        assert!(view.read(cx).is_at_bottom());

        let quote_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.raw_text().contains("только"))
            .expect("second paragraph of final agent turn");
        let quote_item_id = view.read(cx).model.items[quote_ix].id;
        let final_agent_turn_id = view.read(cx).model.items[quote_ix].turn_id;

        // Open inline quote on the visible middle paragraph while bottom-pinned.
        let text = view.read(cx).model.items[quote_ix].raw_text().to_string();
        let start = text.find("только").expect("word");
        let end = start + "только".len();
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: quote_item_id,
                    offset: start,
                },
                focus: TextAnchor {
                    item_id: quote_item_id,
                    offset: end,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        // Even on Frame 1 right after opening the quote while bottom-pinned, the final
        // agent turn's avatar must NOT teleport into a sticky overlay at the top!
        assert_ne!(
            view.read(cx).scroll.last_render_sticky.active_turn_id,
            Some(final_agent_turn_id),
            "opening inline quote on visible row at bottom must not teleport sticky avatar"
        );
        window.draw(cx).clear(cx);

        let draft_id = view.read(cx).queue.inline_quote_drafts[0].id;
        let sticky_before = view.read(cx).scroll.last_render_sticky.clone();

        // Now click the composer quote header to jump to the already-visible origin quote.
        view.update(cx, |v, cx| {
            v.jump_to_inline_quote_origin(draft_id, window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(
            v.scroll.last_render_sticky, sticky_before,
            "jumping to an already-visible inline quote at bottom must not alter sticky avatar on frame 1"
        );
        assert!(
            v.queue.inline_quote_drafts[0]
                .input
                .focus_handle(cx)
                .is_focused(window),
            "jumping to origin must focus the inline quote input"
        );
    });
}

#[gpui::test]
fn test_multi_item_inline_quote_highlights_all_selected_items_and_skips_empty_end(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::AcpEvent;
    use crate::selection::{ChatSelection, TextAnchor, plain_text_for_item};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        let op = v.model.clear_for_replay();
        v.apply_ops(vec![op]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state
                .update(cx, |inp, cx| inp.set_value("plan", cx));
            v.submit_input(cx);
            let md = "Since the file matches, I can:\n\
1. Remove temporary logs and timers.\n\
2. Apply this fix to the fallback path.\n\
3. Clean up the cache invalidation step.\n\
4. Optionally cap the refresh rate at 60.";
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(md),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    let (p_id, p_len, i1_id, i1_len, i2_id, i2_len, i3_id, i3_len, i4_id) = cx.update(|_, cx| {
        let v = view.read(cx);
        let find = |needle: &str| {
            let item = v
                .model
                .items
                .iter()
                .find(|b| b.raw_text().contains(needle))
                .unwrap_or_else(|| panic!("missing item containing {needle}"));
            let plain = plain_text_for_item(item).expect("plain text");
            (item.id, plain.len())
        };
        let (p_id, p_len) = find("Since the file");
        let (i1_id, i1_len) = find("Remove temporary logs");
        let (i2_id, i2_len) = find("Apply this fix");
        let (i3_id, i3_len) = find("Clean up the cache");
        let (i4_id, _) = find("refresh rate");
        (
            p_id, p_len, i1_id, i1_len, i2_id, i2_len, i3_id, i3_len, i4_id,
        )
    });

    // 1. Select from paragraph through item 3 -> paragraph, item 1, item 2, and item 3
    //    must all be highlighted, while item 4 must not.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: p_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: i3_id,
                    offset: i3_len,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.item_id, i3_id);
        assert_eq!(draft.selected_range, 0..i3_len);
        assert_eq!(
            draft.extra_highlights,
            vec![(p_id, 0..p_len), (i1_id, 0..i1_len), (i2_id, 0..i2_len)]
        );
        for id in [p_id, i1_id, i2_id, i3_id] {
            assert!(
                v.has_active_inline_quote_for_item(id, cx),
                "expected item {id} to be marked active for highlight & row cache bypass"
            );
        }
        assert!(!v.has_active_inline_quote_for_item(i4_id, cx));
    });

    // 2. Selecting only item 3 must NOT collide with the multi-item quote ending on item 3.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: i3_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: i3_id,
                    offset: i3_len,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.inline_quote_drafts.len(), 2);
    });

    // Dismiss both quotes and ensure active flags clear for every spanned item.
    cx.update(|window, cx| {
        let ids: Vec<u64> = view
            .read(cx)
            .queue
            .inline_quote_drafts
            .iter()
            .map(|d| d.id)
            .collect();
        view.update(cx, |v, cx| {
            for id in ids {
                v.dismiss_inline_quote(id, Some(window), cx);
            }
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.queue.inline_quote_drafts.is_empty());
        for id in [p_id, i1_id, i2_id, i3_id, i4_id] {
            assert!(!v.has_active_inline_quote_for_item(id, cx));
        }
    });

    // 3. Dragging from item 1 to offset 0 of item 4 must NOT include or highlight item 4.
    cx.update(|window, cx| {
        let i1_plain = plain_text_for_item(
            view.read(cx)
                .model
                .items
                .iter()
                .find(|b| b.id == i1_id)
                .expect("item 1"),
        )
        .expect("plain");
        let start_off = i1_plain.find("temporary").expect("mid-item word");
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: i1_id,
                    offset: start_off,
                },
                focus: TextAnchor {
                    item_id: i4_id,
                    offset: 0,
                },
            });
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.item_id, i3_id);
        assert_eq!(draft.selected_range, 0..i3_len);
        assert_eq!(
            draft.extra_highlights,
            vec![(i1_id, start_off..i1_len), (i2_id, 0..i2_len)]
        );
        assert!(!v.has_active_inline_quote_for_item(i4_id, cx));
        assert!(v.has_active_inline_quote_for_item(i1_id, cx));
        assert!(v.has_active_inline_quote_for_item(i2_id, cx));
        assert!(v.has_active_inline_quote_for_item(i3_id, cx));
    });
}
