use gpui::{Focusable as _, TestAppContext};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::text_input;

#[gpui::test]
fn test_multibuffer_tool_inline_quote_multiline_and_composer_sync(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::model::{ChatBlockItem, ToolBadge, ToolCallBlock, ToolDiff, ToolStatus};
    use aera_multibuffer::{DisplayPoint, Selection};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.items.clear();
        v.model.items.push(
            ChatBlockItem::tool_call(
                9001,
                1,
                ToolCallBlock {
                    tool_id: "tool-1".into(),
                    badge: ToolBadge::Edit,
                    status: ToolStatus::Completed,
                    title: "Edit src/demo.rs".into(),
                    file_path: None,
                    detail: String::new(),
                    diffs: vec![ToolDiff::new(
                        "src/demo.rs",
                        Some("fn demo() {\n    let a = 1;\n    let b = 2;\n}".to_string()),
                        "fn demo() {\n    let a = 10;\n    let b = 20;\n}".to_string(),
                    )],
                    body_blob: None,
                    content_revision: 0,
                },
            )
            .with_turn_bounds(true, true)
            .with_expanded(true),
        );
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let mb_view = cx.update(|_, cx| {
        let v = view.read(cx);
        let (_, mb) = v
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&9001)
            .expect("tool multibuffer must be cached after render")
            .clone();
        assert!(mb.read(cx).inline_quote_enabled);
        mb
    });

    // Select two lines inside the tool multibuffer (`let a = 10;` .. `let b = 20;`).
    cx.update(|window, cx| {
        mb_view.update(cx, |mb, cx| {
            let line2_row = (0..mb.display_map.total_display_lines())
                .find(|&r| {
                    mb.code_line_text(r)
                        .is_some_and(|t| t.contains("let a = 10"))
                })
                .expect("line 2 row");
            let line3_row = (line2_row + 1..mb.display_map.total_display_lines())
                .find(|&r| {
                    mb.code_line_text(r)
                        .is_some_and(|t| t.contains("let b = 20"))
                })
                .expect("line 3 row");
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(line2_row, 4),
                head: DisplayPoint::new(line3_row, 14),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Type 'w' while selected -> opens 1-line inline quote slot below last selected line.
    cx.simulate_keystrokes("w");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.inline_quote_drafts.len(), 1);
        let draft = &v.queue.inline_quote_drafts[0];
        assert!(draft.source_label.contains("src/demo.rs:"));
        assert_eq!(draft.input.read(cx).value(), "w");
        assert_eq!(draft.composer_input.read(cx).value(), "w");
        assert!(draft.input.focus_handle(cx).is_focused(window));

        let mb = mb_view.read(cx);
        assert_eq!(mb.inline_quote_slots.len(), 1);
        assert_eq!(mb.inline_quote_slots[0].block.height_in_lines, 1);
    });

    // Continue typing and press Shift+Enter twice -> height grows from 1 -> 2 -> 3 lines
    // and mirrors to composer_input.
    cx.simulate_keystrokes("h y shift-enter l i n e 2 shift-enter l i n e 3");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "why\nline2\nline3");
        assert_eq!(draft.composer_input.read(cx).value(), "why\nline2\nline3");
        assert_eq!(
            mb_view.read(cx).inline_quote_slots[0].block.height_in_lines,
            3
        );
    });

    // Editing in the bottom composer mirrors back into the multibuffer inline quote & shrinks height.
    cx.update(|window, cx| {
        let comp = view.read(cx).queue.inline_quote_drafts[0]
            .composer_input
            .clone();
        comp.update(cx, |inp, cx| {
            inp.set_value("single", cx);
        });
        window.focus(&comp.focus_handle(cx), cx);
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let draft = &v.queue.inline_quote_drafts[0];
        assert_eq!(draft.input.read(cx).value(), "single");
        assert_eq!(
            mb_view.read(cx).inline_quote_slots[0].block.height_in_lines,
            1
        );
    });

    // Enter submits the code quote with file:lines context and clears the multibuffer slot.
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.inline_quote_drafts.is_empty());
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(t.text.contains("> `src/demo.rs:"));
            assert!(t.text.contains("let a = 10;"));
            assert!(t.text.ends_with("\n\nsingle"));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_multibuffer_inline_quote_escape_dismisses_and_restores_focus(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::model::{ChatBlockItem, ToolBadge, ToolCallBlock, ToolDiff, ToolStatus};
    use aera_multibuffer::{DisplayPoint, Selection};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.items.clear();
        v.model.items.push(
            ChatBlockItem::tool_call(
                9002,
                1,
                ToolCallBlock {
                    tool_id: "tool-2".into(),
                    badge: ToolBadge::Edit,
                    status: ToolStatus::Completed,
                    title: "Edit src/lib.rs".into(),
                    file_path: None,
                    detail: String::new(),
                    diffs: vec![ToolDiff::new(
                        "src/lib.rs",
                        None,
                        "pub fn hello() {\n    println!(\"hi\");\n}".to_string(),
                    )],
                    body_blob: None,
                    content_revision: 0,
                },
            )
            .with_turn_bounds(true, true)
            .with_expanded(true),
        );
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| window.draw(cx).clear(cx));

    let mb_view = cx.update(|_, cx| {
        view.read(cx)
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&9002)
            .expect("cached mb")
            .1
            .clone()
    });

    cx.update(|window, cx| {
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("x");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.inline_quote_drafts.len(), 1);
        assert_eq!(mb_view.read(cx).inline_quote_slots.len(), 1);
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.inline_quote_drafts.is_empty());
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        assert!(mb_view.read(cx).focus_handle.is_focused(window));
    });
}

#[gpui::test]
fn test_standalone_multibuffer_inline_quote_routes_to_active_chat(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/editor.rs",
        vec!["let x = 1;".into(), "let y = 2;".into()],
        1,
        0,
        0,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/editor.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (mb_view, mut cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx2 = &mut cx2;
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(2, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("n o t e shift-enter m o r e");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mb = mb_view.read(cx);
        assert_eq!(mb.inline_quote_slots.len(), 1);
        assert_eq!(mb.inline_quote_slots[0].block.height_in_lines, 2);
        let chat = chat_view.read(cx);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 1);
        assert_eq!(
            chat.queue.inline_quote_drafts[0]
                .composer_input
                .read(cx)
                .value(),
            "note\nmore"
        );
    });

    cx2.simulate_keystrokes("enter");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());
    });

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(t.text.contains("> `src/editor.rs:1-2`"));
            assert!(t.text.ends_with("\n\nnote\nmore"));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_multibuffer_multiple_inline_quotes_preserve_top_to_bottom_order(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new(
        "src/order.rs",
        vec![
            "    let upper = 1;".into(),
            "    let mid = 2;".into(),
            "let lower = 3;".into(),
        ],
        1,
        0,
        0,
    );
    let buf_id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        buf_id,
        "src/order.rs",
        FileDiffStatus::Modified,
        0..3,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());

    let (mb_view, mut cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx2 = &mut cx2;
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        // Create the LOWER quote first with start_col = 0 (smaller column than upper quote!).
        // Display line 0 is header, lines 1..=3 are code lines 1..=3.
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(3, 0),
                head: DisplayPoint::new(3, 14),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("s e c o n d");

    cx2.update(|window, cx| {
        // Now create the UPPER quote on line 1 with start_col = 4 (> 0).
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 4),
                head: DisplayPoint::new(1, 18),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("f i r s t");

    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let mb = mb_view.read(cx);
        assert_eq!(mb.inline_quote_slots.len(), 2);
        let chat = chat_view.read(cx);
        let ordered = chat.ordered_inline_quote_drafts();
        assert_eq!(ordered.len(), 2);
        assert_eq!(ordered[0].source_label.as_ref(), "src/order.rs:1");
        assert_eq!(ordered[0].input.read(cx).value(), "first");
        assert_eq!(ordered[1].source_label.as_ref(), "src/order.rs:3");
        assert_eq!(ordered[1].input.read(cx).value(), "second");
    });

    cx2.simulate_keystrokes("enter");
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            let pos_first = t.text.find("src/order.rs:1").expect("upper quote");
            let pos_second = t.text.find("src/order.rs:3").expect("lower quote");
            assert!(
                pos_first < pos_second,
                "expected upper quote before lower quote, got:\n{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_multibuffer_set_display_map_preserves_and_prunes_chat_drafts(cx: &mut TestAppContext) {
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (chat_view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let mut mb1 = MultiBuffer::new();
    let buf1 = Buffer::new("src/keep.rs", vec!["let keep = 1;".into()], 1, 0, 0);
    let id1 = mb1.add_buffer(buf1);
    mb1.add_excerpt(Excerpt::new(
        id1,
        "src/keep.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm1 = Arc::new(DisplayMap::new(mb1));
    let theme = Arc::new(MultiBufferTheme::default());
    let (mb_view, mut cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm1, theme, cx).with_inline_quote_enabled(true)
    });
    let cx2 = &mut cx2;
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(
            &mb_view,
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
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    let _ = chat_weak.update(cx, |chat, cx| {
                        chat.remap_inline_quotes(remapped, cx);
                    });
                }
                _ => {}
            },
        )
        .detach();
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 13),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx2.simulate_keystrokes("k e e p");

    // Refresh DisplayMap with src/keep.rs still present -> draft & input survive.
    let mut mb2 = MultiBuffer::new();
    let buf2 = Buffer::new(
        "src/keep.rs",
        vec!["// header".into(), "let keep = 1;".into()],
        1,
        0,
        0,
    );
    let id2 = mb2.add_buffer(buf2);
    mb2.add_excerpt(Excerpt::new(
        id2,
        "src/keep.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let dm2 = Arc::new(DisplayMap::new(mb2));
    cx2.update(|window, cx| {
        mb_view.update(cx, |v, cx| v.set_display_map(dm2, cx));
        window.draw(cx).clear(cx);
    });
    cx2.run_until_parked();
    cx2.update(|_, cx| {
        assert_eq!(mb_view.read(cx).inline_quote_slots.len(), 1);
        assert_eq!(chat_view.read(cx).queue.inline_quote_drafts.len(), 1);
        let chat = chat_view.read(cx);
        assert_eq!(
            chat.queue.inline_quote_drafts[0].input.read(cx).value(),
            "keep"
        );
        assert_eq!(
            chat.queue.inline_quote_drafts[0].source_label.as_ref(),
            "src/keep.rs:2"
        );
        let mb_target = chat.queue.inline_quote_drafts[0]
            .multibuffer
            .as_ref()
            .expect("multibuffer target");
        assert_eq!(mb_target.start_code_offset, 1);
        assert_eq!(mb_target.start_lineno, Some(2));
    });

    // Refresh DisplayMap with src/keep.rs removed -> slot removed, non-empty draft stays detached in composer!
    let mut mb3 = MultiBuffer::new();
    let buf3 = Buffer::new("src/other.rs", vec!["// gone".into()], 1, 0, 0);
    let id3 = mb3.add_buffer(buf3);
    mb3.add_excerpt(Excerpt::new(
        id3,
        "src/other.rs",
        FileDiffStatus::Added,
        0..1,
        None,
        true,
    ));
    let dm3 = Arc::new(DisplayMap::new(mb3));
    cx2.update(|_, cx| {
        mb_view.update(cx, |v, cx| v.set_display_map(dm3, cx));
    });
    cx2.run_until_parked();
    cx2.update(|_, cx| {
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        let chat = chat_view.read(cx);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 1);
        assert_eq!(
            chat.queue.inline_quote_drafts[0]
                .composer_input
                .read(cx)
                .value(),
            "keep"
        );
        assert!(
            chat.queue.inline_quote_drafts[0]
                .multibuffer
                .as_ref()
                .is_some_and(|m| m.detached)
        );
    });

    // Dismiss the detached draft, then create an empty draft on src/other.rs and remove src/other.rs -> empty draft is dismissed.
    cx2.update(|window, cx| {
        let draft_id = chat_view.read(cx).queue.inline_quote_drafts[0].id;
        chat_view.update(cx, |c, cx| c.dismiss_inline_quote(draft_id, None, cx));
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());

        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(1, 0),
                head: DisplayPoint::new(1, 7),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx2.simulate_keystrokes("x backspace");
    cx2.run_until_parked();
    let dm4 = Arc::new(DisplayMap::new(MultiBuffer::new()));
    cx2.update(|_, cx| {
        mb_view.update(cx, |v, cx| v.set_display_map(dm4, cx));
    });
    cx2.run_until_parked();
    cx2.update(|_, cx| {
        assert!(mb_view.read(cx).inline_quote_slots.is_empty());
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());
    });
}

#[gpui::test]
fn test_multibuffer_inline_quote_wrapped_line_does_not_flicker_height(cx: &mut TestAppContext) {
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (chat_view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let mut mb = MultiBuffer::new();
    let buf = Buffer::new("src/wrap.rs", vec!["let wrapped = 1;".into()], 1, 0, 0);
    let id = mb.add_buffer(buf);
    mb.add_excerpt(Excerpt::new(
        id,
        "src/wrap.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (mb_view, mut cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx2 = &mut cx2;
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("a");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let input = chat_view.read(cx).queue.inline_quote_drafts[0]
            .input
            .clone();
        let long = "word ".repeat(60);
        input.update(cx, |inp, cx| inp.set_value(long, cx));
        window.draw(cx).clear(cx);
    });
    cx2.run_until_parked();
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let h = mb_view.read(cx).inline_quote_slots[0].block.height_in_lines;
        assert!(h >= 2, "expected wrapped line to grow slot height, got {h}");
    });

    // Typing another character on the wrapped line must NOT drop height back to 1 before paint.
    cx2.simulate_keystrokes("z");
    cx2.update(|_, cx| {
        let h = mb_view.read(cx).inline_quote_slots[0].block.height_in_lines;
        assert!(
            h >= 2,
            "typing on a wrapped single-newline comment must not reset height to 1 (got {h})"
        );
    });
}

#[gpui::test]
fn test_multibuffer_cross_file_inline_quote_formats_both_files(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use aera_multibuffer::{
        Buffer, DisplayMap, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferEvent,
        MultiBufferTheme, MultiBufferView, Selection,
    };
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let mut mb = MultiBuffer::new();
    let b1 = Buffer::new(
        "src/first.rs",
        vec!["fn one() {}".into(), "let a = 1;".into()],
        1,
        0,
        0,
    );
    let id1 = mb.add_buffer(b1);
    mb.add_excerpt(Excerpt::new(
        id1,
        "src/first.rs",
        FileDiffStatus::Modified,
        0..2,
        None,
        true,
    ));
    let b2 = Buffer::new("src/second.rs", vec!["let b = 2;".into()], 1, 0, 0);
    let id2 = mb.add_buffer(b2);
    mb.add_excerpt(Excerpt::new(
        id2,
        "src/second.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let dm = Arc::new(DisplayMap::new(mb));
    let theme = Arc::new(MultiBufferTheme::default());
    let (mb_view, mut cx2) = cx.add_window_view(|_, cx| {
        MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
    });
    let cx2 = &mut cx2;
    let chat_weak = chat_view.downgrade();
    cx2.update(|window, cx| {
        cx.subscribe(&mb_view, move |mb_ent, ev: &MultiBufferEvent, cx| {
            if matches!(ev, MultiBufferEvent::InlineQuoteRequested { .. }) {
                let _ = chat_weak.update(cx, |chat, cx| {
                    let _ = chat.open_inline_quote_from_multibuffer_event(&mb_ent, None, ev, cx);
                });
            }
        })
        .detach();
        // Display lines: 0=hdr(first), 1="fn one()", 2="let a = 1;", 3=hdr(second), 4="let b = 2;"
        mb_view.update(cx, |mb, cx| {
            mb.selection = Some(Selection {
                anchor: DisplayPoint::new(2, 0),
                head: DisplayPoint::new(4, 10),
            });
            window.focus(&mb.focus_handle, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    cx2.simulate_keystrokes("c h e c k");
    cx2.update(|window, cx| {
        window.draw(cx).clear(cx);
        let chat = chat_view.read(cx);
        assert_eq!(
            chat.queue.inline_quote_drafts[0].source_label.as_ref(),
            "src/first.rs:2 – src/second.rs:1"
        );
    });

    cx2.simulate_keystrokes("enter");
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(
                t.text.contains("> `src/first.rs:2 – src/second.rs:1`"),
                "unexpected quote header:
{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_terminal_inline_quote_sync_detach_escape_and_submit(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::quote::{TerminalInlineQuoteRequest, TerminalQuoteCallbacks};
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let height_updates = Arc::new(Mutex::new(Vec::<(u64, usize)>::new()));
    let removed_slots = Arc::new(Mutex::new(Vec::<u64>::new()));
    let focus_calls = Arc::new(AtomicUsize::new(0));

    let make_callbacks = || {
        let h = height_updates.clone();
        let r = removed_slots.clone();
        let f = focus_calls.clone();
        TerminalQuoteCallbacks {
            set_height: Arc::new(move |id, lines, _| h.lock().expect("lock").push((id, lines))),
            remove_slot: Arc::new(move |id, _| r.lock().expect("lock").push(id)),
            focus_source: Arc::new(move |_, _| {
                f.fetch_add(1, Ordering::Relaxed);
            }),
        }
    };

    let make_req = |cmd: &str, initial_char: &str| TerminalInlineQuoteRequest {
        tab_id: 1,
        start_block_id: 10,
        start_line_idx: 2,
        start_col: 14,
        end_block_id: 10,
        end_line_idx: 2,
        end_col: 30,
        command: cmd.to_string(),
        working_directory: "/repo".to_string(),
        selected_text: "mismatched types".to_string(),
        context_text: "error[E0308]: mismatched types".to_string(),
        initial_char: initial_char.to_string(),
        line_height: 17.0,
    };

    // 1. Open terminal quote -> syncs composer, invokes set_height on newline, preserves on detach.
    let opened1 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(make_req("cargo check", "w"), cb, cx)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let chat = chat_view.read(cx);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 1);
        let d = &chat.queue.inline_quote_drafts[0];
        assert_eq!(d.source_label.as_ref(), "Terminal • $ cargo check");
        assert_eq!(d.input.read(cx).value(), "w");
        assert_eq!(d.composer_input.read(cx).value(), "w");

        d.input
            .clone()
            .update(cx, |inp, cx| inp.insert_text_at_cursor("\nline2", cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let d = &chat_view.read(cx).queue.inline_quote_drafts[0];
        assert_eq!(d.composer_input.read(cx).value(), "w\nline2");
        assert_eq!(
            *height_updates.lock().expect("lock"),
            vec![(opened1.slot_id, 2)]
        );

        d.composer_input
            .clone()
            .update(cx, |inp, cx| inp.insert_text_at_cursor("!", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let d = &chat_view.read(cx).queue.inline_quote_drafts[0];
        assert_eq!(d.input.read(cx).value(), "w\nline2!");

        // Detach (simulating Cmd+K / closing terminal tab) keeps non-empty comment in composer.
        chat_view.update(cx, |c, cx| {
            c.detach_or_dismiss_inline_quote(opened1.slot_id, cx);
        });
        let chat = chat_view.read(cx);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 1);
        assert!(
            chat.queue.inline_quote_drafts[0]
                .terminal
                .as_ref()
                .is_some_and(|t| t.detached)
        );
        assert_eq!(
            chat.queue.inline_quote_drafts[0]
                .composer_input
                .read(cx)
                .value(),
            "w\nline2!"
        );

        // Detached slot is ignored by focus_inline_quote_slot and does not invoke callbacks on dismiss.
        assert!(
            chat_view
                .update(cx, |c, cx| c.focus_inline_quote_slot(
                    opened1.slot_id,
                    "x",
                    cx
                ))
                .is_none()
        );
        chat_view.update(cx, |c, cx| {
            c.dismiss_inline_quote(opened1.slot_id, Some(window), cx);
        });
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());
    });
    assert!(removed_slots.lock().expect("lock").is_empty());
    assert_eq!(focus_calls.load(Ordering::Relaxed), 0);

    // 2. Dismissing active terminal slot invokes remove_slot + focus_source.
    let opened2 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(make_req("cargo build", "a"), cb, cx)
        })
    });
    cx.update(|window, cx| {
        chat_view.update(cx, |c, cx| {
            c.dismiss_inline_quote(opened2.slot_id, Some(window), cx);
        });
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());
    });
    assert_eq!(*removed_slots.lock().expect("lock"), vec![opened2.slot_id]);
    assert_eq!(focus_calls.load(Ordering::Relaxed), 1);

    // 3. Re-focusing active slot appends typed text and submitting formats terminal blockquote + clears slot.
    let opened3 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(make_req("cargo test", "w"), cb, cx)
        })
    });
    cx.update(|_, cx| {
        let focus = chat_view.update(cx, |c, cx| {
            c.focus_inline_quote_slot(opened3.slot_id, "hy?", cx)
        });
        assert!(focus.is_some());
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert_eq!(
            chat_view.read(cx).queue.inline_quote_drafts[0]
                .composer_input
                .read(cx)
                .value(),
            "why?"
        );
        chat_view.update(cx, super::super::chat_view::ChatView::submit_inline_quotes);
    });
    assert_eq!(
        *removed_slots.lock().expect("lock"),
        vec![opened2.slot_id, opened3.slot_id]
    );
    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            assert!(
                t.text.contains("> Terminal (`/repo`): `$ cargo test`\n> error[E0308]: mismatched types\n> (Focused on: \"mismatched types\")\n\nwhy?"),
                "unexpected terminal prompt:\n{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn markdown_inline_quote_sync_detach_dismiss_and_submit(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::quote::{MarkdownInlineQuoteRequest, MarkdownQuoteCallbacks};
    use agent_client_protocol::v1::schema::ContentBlock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let (chat_view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let removed_slots: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let focus_calls = Arc::new(AtomicUsize::new(0));

    let make_callbacks = || {
        let r = removed_slots.clone();
        let f = focus_calls.clone();
        MarkdownQuoteCallbacks {
            remove_slot: Arc::new(move |id, _| r.lock().expect("lock").push(id)),
            focus_source: Arc::new(move |_, _| {
                f.fetch_add(1, Ordering::Relaxed);
            }),
        }
    };

    let make_req = |block_id: usize, line: usize, selected: &str, context: &str, init: &str| {
        MarkdownInlineQuoteRequest {
            file_path: "docs/spec.md".to_string(),
            start_block_id: block_id,
            start_offset: 6,
            end_block_id: block_id,
            end_offset: 6 + selected.len(),
            start_lineno: Some(line),
            end_lineno: Some(line),
            selected_text: selected.to_string(),
            context_text: context.to_string(),
            initial_char: init.to_string(),
        }
    };

    // 1. Open markdown quote -> syncs composer, preserves non-empty comment on detach.
    let opened1 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_markdown(
                make_req(2, 12, "target phrase", "Alpha target phrase beta.", "w"),
                cb,
                cx,
            )
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let chat = chat_view.read(cx);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 1);
        let d = &chat.queue.inline_quote_drafts[0];
        assert_eq!(d.source_label.as_ref(), "docs/spec.md:12");
        assert_eq!(d.input.read(cx).value(), "w");
        assert_eq!(d.composer_input.read(cx).value(), "w");

        d.input
            .clone()
            .update(cx, |inp, cx| inp.insert_text_at_cursor("hy?", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let d = &chat_view.read(cx).queue.inline_quote_drafts[0];
        assert_eq!(d.composer_input.read(cx).value(), "why?");

        chat_view.update(cx, |c, cx| {
            c.detach_or_dismiss_inline_quote(opened1.slot_id, cx);
        });
        let chat = chat_view.read(cx);
        assert_eq!(chat.queue.inline_quote_drafts.len(), 1);
        assert!(
            chat.queue.inline_quote_drafts[0]
                .markdown
                .as_ref()
                .is_some_and(|m| m.detached)
        );
        assert!(
            chat_view
                .update(cx, |c, cx| c.focus_inline_quote_slot(
                    opened1.slot_id,
                    "x",
                    cx
                ))
                .is_none()
        );
        chat_view.update(cx, |c, cx| {
            c.dismiss_inline_quote(opened1.slot_id, Some(window), cx);
        });
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());
    });
    assert!(removed_slots.lock().expect("lock").is_empty());
    assert_eq!(focus_calls.load(Ordering::Relaxed), 0);

    // 2. Dismissing active markdown slot invokes remove_slot + focus_source.
    let opened2 = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_markdown(
                make_req(1, 5, "heading", "Section heading", "a"),
                cb,
                cx,
            )
        })
    });
    cx.update(|window, cx| {
        chat_view.update(cx, |c, cx| {
            c.dismiss_inline_quote(opened2.slot_id, Some(window), cx);
        });
        assert!(chat_view.read(cx).queue.inline_quote_drafts.is_empty());
    });
    assert_eq!(*removed_slots.lock().expect("lock"), vec![opened2.slot_id]);
    assert_eq!(focus_calls.load(Ordering::Relaxed), 1);

    // 3. Multiple markdown quotes order by block_id and format cleanly on submit.
    let opened_later = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_markdown(
                make_req(5, 30, "second", "The second point.", "Fix second"),
                cb,
                cx,
            )
        })
    });
    let opened_earlier = cx.update(|_, cx| {
        let cb = make_callbacks();
        chat_view.update(cx, |c, cx| {
            c.open_inline_quote_from_markdown(
                make_req(1, 4, "first", "The first point.", "Fix"),
                cb,
                cx,
            )
        })
    });
    cx.update(|_, cx| {
        let focus = chat_view.update(cx, |c, cx| {
            c.focus_inline_quote_slot(opened_earlier.slot_id, " first", cx)
        });
        assert!(focus.is_some());
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        chat_view.update(cx, super::super::chat_view::ChatView::submit_inline_quotes);
    });
    let removed = removed_slots.lock().expect("lock").clone();
    assert!(removed.contains(&opened_later.slot_id));
    assert!(removed.contains(&opened_earlier.slot_id));

    match cmd_rx.try_recv().expect("ACP SendPrompt sent") {
        AcpCommand::SendPrompt(blocks) => {
            let Some(ContentBlock::Text(t)) = blocks.first() else {
                panic!("expected text block");
            };
            let first_pos = t
                .text
                .find("> `docs/spec.md:4`\n> The first point.\n> (Focused on: \"first\")\n\nFix first")
                .expect("first quote formatted");
            let second_pos = t
                .text
                .find("> `docs/spec.md:30`\n> The second point.\n> (Focused on: \"second\")\n\nFix second")
                .expect("second quote formatted");
            assert!(
                first_pos < second_pos,
                "quotes must be ordered by document block:\n{}",
                t.text
            );
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}
