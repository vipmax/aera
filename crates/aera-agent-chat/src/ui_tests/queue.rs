use gpui::{Focusable as _, TestAppContext, px};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::text_input;

#[gpui::test]
fn test_message_queue_layout_reorder_edit_and_clear(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let base_composer_ix = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).model.items.len()
    });
    let base_composer_h = cx.update(|_, cx| {
        view.read(cx)
            .row_bounds(base_composer_ix)
            .expect("base composer bounds")
            .size
            .height
    });

    // Start first streaming turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.update(|_, cx| view.read(cx).model.is_streaming));

    // Queue first follow-up (text + image) and second follow-up (text).
    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 199, 153, 255]));
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .expect("encode test png");

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("queued one", cx);
                input.insert_image_bytes(
                    png_bytes,
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("queued two", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.input_state.read(cx).parts().is_empty());
        assert_eq!(v.queue.queued_prompts.len(), 2);
        let composer_ix = v.model.items.len();
        let with_queue_h = v
            .row_bounds(composer_ix)
            .expect("composer bounds with queue")
            .size
            .height;
        assert!(
            with_queue_h > base_composer_h + px(50.),
            "queue card should expand inline row above composer: base={base_composer_h:?}, with_queue={with_queue_h:?}"
        );
    });

    // Reorder second queued item to top.
    let second_id = cx.update(|_, cx| view.read(cx).queue.queued_prompts[1].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.move_queued_prompt_up(second_id, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts[0].id, second_id);
        let first_parts = v.queue.queued_prompts[0].parts(cx);
        let second_parts = v.queue.queued_prompts[1].parts(cx);
        assert!(
            matches!(first_parts.as_slice(), [text_input::PromptPart::Text(t)] if t == "queued two")
        );
        assert!(matches!(
            second_parts.as_slice(),
            [text_input::PromptPart::Text(t), text_input::PromptPart::Image(_)] if t == "queued one"
        ));
    });

    // Direct in-place editing of queued item containing text + image without overwriting main composer draft.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("draft tail", cx);
            });
            let focus = v.queue.queued_prompts[1].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 2);
        assert!(
            v.queue.queued_prompts[1]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_eq!(v.input_state.read(cx).value(), "draft tail");
    });

    // Typing directly updates the queued item in place; Enter returns focus to main composer without duplicating.
    cx.simulate_keystrokes("space e d i t e d enter");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 2);
        let edited_parts = v.queue.queued_prompts[1].parts(cx);
        assert!(
            matches!(
                edited_parts.as_slice(),
                [
                    text_input::PromptPart::Text(t1),
                    text_input::PromptPart::Image(_),
                    text_input::PromptPart::Text(t2),
                ] if t1 == "queued one" && t2 == "edited"
            ),
            "unexpected edited_parts: {edited_parts:?}"
        );
        assert_eq!(v.input_state.read(cx).value(), "draft tail");
        assert!(v.input_state.focus_handle(cx).is_focused(window));
    });

    // Escape inside a focused queued message returns focus to main composer without cancelling streaming turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let focus = v.queue.queued_prompts[0].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).queue.queued_prompts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.model.is_streaming,
            "Escape in queued input must not cancel active streaming turn"
        );
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        let input_state = v.input_state.clone();
        input_state.update(cx, |input, cx| input.set_value("", cx));
        window.draw(cx).clear(cx);
    });

    cx.update(|window, cx| {
        view.update(cx, super::super::chat_view::ChatView::clear_queued_prompts);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        let restored_h = v
            .row_bounds(v.model.items.len())
            .expect("restored composer bounds")
            .size
            .height;
        assert_eq!(restored_h, base_composer_h);
    });
}

#[gpui::test]
fn test_message_queue_pause_on_cancel_and_auto_dispatch(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Submit initial turn over ACP channel.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    let first_cmd = cmd_rx.try_recv().expect("first command sent");
    assert!(matches!(first_cmd, AcpCommand::SendPrompt(_)));

    // Queue two follow-up prompts while streaming.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("follow up A", cx);
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("follow up B", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 2);
    });

    // Cancel turn -> queue must stay paused (not dropped and not auto-sent).
    cx.update(|window, cx| {
        view.update(cx, super::super::chat_view::ChatView::cancel_turn);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert_eq!(v.queue.queued_prompts.len(), 2);
    });
    assert!(matches!(cmd_rx.try_recv().ok(), Some(AcpCommand::Cancel)));
    assert!(
        cmd_rx.try_recv().is_err(),
        "paused queue must not auto-dispatch on cancel"
    );

    // Manually resume next queued item ("Send next").
    let first_queued_id = cx.update(|_, cx| view.read(cx).queue.queued_prompts[0].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.send_queued_prompt_now(first_queued_id, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        assert_eq!(v.queue.queued_prompts.len(), 1);
    });
    match cmd_rx
        .try_recv()
        .expect("manual send_queued_prompt_now command")
    {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "follow up A"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }

    // Natural turn completion must auto-dispatch the remaining queued item.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        assert!(v.model.is_streaming);
    });
    match cmd_rx.try_recv().expect("auto-dispatched queued prompt") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "follow up B"
            ));
        }
        other => panic!("unexpected ACP command: {other:?}"),
    }
}

#[gpui::test]
fn test_message_queue_auto_dispatch_focus_restore(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Start turn 1 and queue two prompts.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("turn one", cx);
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("queued focused", cx);
            });
            v.submit_input(cx);

            v.input_state.update(cx, |input, cx| {
                input.set_value("queued unfocused", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 2);
    });

    // Focus the first queued item while streaming, then finish the active turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let focus = v.queue.queued_prompts[0].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).queue.queued_prompts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );

        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 1);
        assert!(
            v.input_state.focus_handle(cx).is_focused(window),
            "auto-dispatching a focused queued item must restore focus to main composer"
        );
    });

    // Now focus the chat viewport (simulating focus elsewhere, e.g. search/other panel) and finish the turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).focus_handle.is_focused(window));

        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        assert!(
            v.focus_handle.is_focused(window),
            "auto-dispatching an unfocused queued item must not steal focus"
        );
        assert!(!v.input_state.focus_handle(cx).is_focused(window));
    });
}

#[gpui::test]
fn test_queued_prompt_renders_quote_cards_when_unfocused_and_edits_on_focus(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::chat_view::queue::QueuedPreviewBlock;
    use crate::model::{AuthorRole, BlockKind};
    use agent_client_protocol::v1::schema::ContentBlock;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Start active streaming turn.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value("turn one", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));

    // Enqueue a prompt containing a quoted list item and a focused inline quote marker.
    let quoted_body = concat!(
        "> - Когда в хвосте инерции скорость падает меньше 1 px на кадр, при округлении до целых пикселей появляются заметные «ступеньки» (1px, 0, 1px, 0, 0, 1px).\n",
        "> (Focused on: \"появляются заметные «ступеньки»\")\n",
        "\n",
        "а вот эта штука у нас есть???"
    );
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value(quoted_body, cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 1);
        let q = &v.queue.queued_prompts[0];
        assert!(q.has_quotes(cx));
        assert!(
            !q.input.focus_handle(cx).is_focused(window),
            "queued prompt starts unfocused"
        );
        assert!(
            q.input.read(cx).segment_layouts.is_empty(),
            "unfocused queued quote must render formatted preview rather than raw PromptInput"
        );
        let cache = q.preview_cache.borrow();
        let cache = cache.as_ref().expect("preview cache populated");
        assert_eq!(cache.blocks.len(), 2);
        match &cache.blocks[0] {
            QueuedPreviewBlock::Quote { plain, highlights } => {
                assert!(!plain.contains('>'));
                assert!(!plain.contains("(Focused on:"));
                assert!(plain.starts_with("- Когда в хвосте инерции"));
                assert!(
                    highlights.len() >= 2,
                    "focused phrase should produce distinct highlight runs"
                );
            }
            other => panic!("expected Quote preview block, got {other:?}"),
        }
        match &cache.blocks[1] {
            QueuedPreviewBlock::Paragraph { plain, .. } => {
                assert_eq!(plain.as_ref(), "а вот эта штука у нас есть???");
            }
            other => panic!("expected Paragraph preview block, got {other:?}"),
        }
    });

    // Focusing the queued item switches to PromptInput for in-place editing; Escape returns to preview.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let focus = v.queue.queued_prompts[0].input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let q = &v.queue.queued_prompts[0];
        assert!(q.input.focus_handle(cx).is_focused(window));
        assert!(
            !q.input.read(cx).segment_layouts.is_empty(),
            "focused queued quote must render editable PromptInput"
        );
    });

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.input_state.focus_handle(cx).is_focused(window));
        assert!(
            !v.queue.queued_prompts[0]
                .input
                .focus_handle(cx)
                .is_focused(window)
        );
    });

    // Finishing the active turn dispatches raw markdown intact into model items.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        let user_blocks: Vec<_> = v
            .model
            .items
            .iter()
            .filter(|b| b.author == AuthorRole::User)
            .collect();
        let last_two = &user_blocks[user_blocks.len() - 2..];
        assert_eq!(last_two[0].kind(), BlockKind::Quote);
        assert_eq!(last_two[1].kind(), BlockKind::Text);
        assert_eq!(last_two[1].raw_text(), "а вот эта штука у нас есть???");
    });

    match cmd_rx.try_recv() {
        Ok(AcpCommand::SendPrompt(blocks)) => match &blocks[0] {
            ContentBlock::Text(t) => assert_eq!(t.text, quoted_body),
            other => panic!("expected text content block, got {other:?}"),
        },
        other => panic!("expected dispatched SendPrompt, got {other:?}"),
    }
}

#[gpui::test]
fn test_queued_status_and_remove_button_alignment(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("active turn", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("queued follow-up", cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });

    let status_bounds = cx
        .debug_bounds("queued-status-0")
        .expect("queued-status-0 bounds");
    let remove_bounds = cx
        .debug_bounds("queued-remove-0")
        .expect("queued-remove-0 bounds");

    let status_center_y = f32::from(status_bounds.center().y);
    let remove_center_y = f32::from(remove_bounds.center().y);
    assert!(
        (status_center_y - remove_center_y).abs() <= 0.5,
        "queued status and remove button must share vertical center: status={status_bounds:?}, remove={remove_bounds:?}"
    );
    assert!(
        (f32::from(status_bounds.size.height) - f32::from(remove_bounds.size.height)).abs() <= 0.5,
        "queued status and remove button must match height: status={status_bounds:?}, remove={remove_bounds:?}"
    );
    assert!(
        remove_bounds.left() > status_bounds.right(),
        "remove button must sit cleanly to the right of status: status={status_bounds:?}, remove={remove_bounds:?}"
    );

    cx.simulate_mouse_down(
        remove_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        remove_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).queue.queued_prompts.is_empty());
    });
}

#[gpui::test]
fn test_queued_prompt_send_now_while_streaming_dispatches_and_handles_busy_rejection(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::model::AuthorRole;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Start turn 1 and stream an agent response while the prompt stays open (background task wait).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value("watch ci", cx));
            v.submit_input(cx);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("sess-1"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("Started background watch."),
                    ))),
                )),
                cx,
            );
            v.input_state
                .update(cx, |input, cx| input.set_value("как дела?", cx));
            v.submit_input(cx);
            v.input_state
                .update(cx, |input, cx| input.set_value("второй вопрос", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        assert_eq!(v.queue.queued_prompts.len(), 2);
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));

    // The `Send` button must be visible while streaming and clicking it dispatches immediately
    // without sending `Cancel`.
    let send_bounds = cx
        .debug_bounds("queued-send-0")
        .expect("queued-send-0 must be rendered while streaming");
    cx.simulate_mouse_down(
        send_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        send_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.model.is_streaming);
        assert_eq!(v.queue.queued_prompts.len(), 1);
    });
    match cmd_rx.try_recv().expect("concurrent SendPrompt dispatched") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "как дела?"
            ));
        }
        other => panic!("expected SendPrompt without Cancel, got {other:?}"),
    }

    // Even if Turn 1 streams an extra chunk before ConcurrentPromptRejected arrives,
    // rejection must still roll back the optimistic user turn, re-parent the streamed chunk
    // back onto Turn 1, and return the rejected prompt to the FRONT of the queue ahead of
    // "второй вопрос".
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("sess-1"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(" Still watching."),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::ConcurrentPromptRejected {
                    message: "Prompt already in progress".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.model.is_streaming,
            "rejection must preserve active turn streaming"
        );
        assert_eq!(v.queue.queued_prompts.len(), 2);
        let first_restored = v.queue.queued_prompts[0].parts(cx);
        assert!(matches!(
            first_restored.as_slice(),
            [text_input::PromptPart::Text(t)] if t == "как дела?"
        ));
        let second_queued = v.queue.queued_prompts[1].parts(cx);
        assert!(matches!(
            second_queued.as_slice(),
            [text_input::PromptPart::Text(t)] if t == "второй вопрос"
        ));
        let user_texts: Vec<&str> = v
            .model
            .items
            .iter()
            .filter(|b| b.author == AuthorRole::User)
            .map(crate::model::ChatBlockItem::raw_text)
            .collect();
        assert_eq!(user_texts.last().copied(), Some("watch ci"));
        assert!(!user_texts.contains(&"как дела?"));
        let agent_texts: Vec<&str> = v
            .model
            .items
            .iter()
            .filter(|b| b.author == AuthorRole::Agent)
            .map(crate::model::ChatBlockItem::raw_text)
            .collect();
        assert!(
            agent_texts
                .iter()
                .any(|t| t.contains("Started background watch."))
                && agent_texts.iter().any(|t| t.contains("Still watching.")),
            "Turn 1 streamed text must be preserved after rollback: {agent_texts:?}"
        );
    });

    // When turn 1 finishes, the restored front prompt auto-dispatches cleanly ahead of #2.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(v.queue.queued_prompts.len(), 1);
        assert!(v.model.is_streaming);
    });
    match cmd_rx
        .try_recv()
        .expect("restored queued prompt auto-dispatched")
    {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "как дела?"
            ));
        }
        other => panic!("expected auto-dispatched SendPrompt, got {other:?}"),
    }
}

#[gpui::test]
fn test_queued_prompt_send_now_while_streaming_succeeds_on_handoff(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::model::AuthorRole;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value("watch ci", cx));
            v.submit_input(cx);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("sess-1"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("Background task running."),
                    ))),
                )),
                cx,
            );
            v.input_state
                .update(cx, |input, cx| input.set_value("2+2?", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));

    let queued_id = cx.update(|_, cx| view.read(cx).queue.queued_prompts[0].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.send_queued_prompt_now(queued_id, cx));
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("sess-1"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("4"),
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
        let v = view.read(cx);
        assert!(!v.model.is_streaming);
        assert!(v.queue.queued_prompts.is_empty());
        let timeline: Vec<(AuthorRole, &str)> = v
            .model
            .items
            .iter()
            .map(|b| (b.author, b.raw_text()))
            .collect();
        assert_eq!(
            &timeline[timeline.len() - 3..],
            &[
                (AuthorRole::Agent, "Background task running."),
                (AuthorRole::User, "2+2?"),
                (AuthorRole::Agent, "4"),
            ]
        );
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));
}

#[gpui::test]
fn test_queued_prompt_stays_paused_after_quota_error_and_reconnect(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpCommand, AcpEvent, AcpLaunchConfig, AcpTransport};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::collections::BTreeMap;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.is_acp = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.launch_config = Some(AcpLaunchConfig {
            agent_id: None,
            agent_version: None,
            command: "nonexistent-aera-test-agent".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: std::path::PathBuf::from("/tmp"),
            remote_cwd: None,
            resume_session_id: Some("quota-reconnect-sess".to_string()),
            attach_session_id: None,
            system_prompt: None,
            transport: AcpTransport::Local,
        });
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("quota-reconnect-sess"),
                    agent_name: Some("Test Agent".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            v.input_state
                .update(cx, |input, cx| input.set_value("long task", cx));
            v.submit_input(cx);
            assert!(v.model.is_streaming);

            v.input_state
                .update(cx, |input, cx| input.set_value("queued before quota", cx));
            v.submit_input(cx);
            assert_eq!(v.queue.queued_prompts.len(), 1);

            v.handle_acp_event(AcpEvent::Error("Quota exceeded".to_string()), cx);
            v.handle_acp_event(AcpEvent::Disconnected, cx);
            assert!(!v.model.is_streaming);
            assert_eq!(v.queue.queued_prompts.len(), 1);
        });
        window.draw(cx).clear(cx);
    });
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));
    assert!(cx.debug_bounds("acp-disconnected-top-banner").is_some());

    let (cmd_tx2, cmd_rx2) = async_channel::unbounded();
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.retry_connection(cx);
            v.acp.tasks.clear();
            v.acp.cmd_tx = Some(cmd_tx2);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("quota-reconnect-sess"),
                    SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("long task"),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("quota-reconnect-sess"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("Partial response"),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("quota-reconnect-sess"),
                    agent_name: Some("Test Agent".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(!v.acp.is_connecting);
        assert!(!v.acp.is_disconnected());
        assert_eq!(v.queue.queued_prompts.len(), 1);
    });
    assert!(
        cmd_rx2.try_recv().is_err(),
        "queued prompt paused by quota error must not auto-dispatch on reconnect"
    );

    let send_bounds = cx
        .debug_bounds("queued-send-0")
        .expect("queued-send-0 must be rendered after reconnect");
    cx.simulate_mouse_down(
        send_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        send_bounds.center(),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.queue.queued_prompts.is_empty());
        assert!(v.model.is_streaming);
    });
    match cmd_rx2.try_recv().expect("manual Send dispatches prompt") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "queued before quota"
            ));
        }
        other => panic!("expected SendPrompt, got {other:?}"),
    }
}
