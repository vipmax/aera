use gpui::{Focusable as _, TestAppContext, px};

use crate::chat_view::ChatView;

#[gpui::test]
fn test_elicitation_form_validation_submit_and_queue_gating(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::chat_view::{AgentAttentionReason, AgentAttentionRequested};
    use crate::elicitation::{
        ElicitationChoice, ElicitationDecision, ElicitationField, ElicitationFieldKind,
        ElicitationRequestData, ElicitationValue,
    };

    cx.update(crate::init);

    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let attention: Rc<RefCell<Vec<AgentAttentionReason>>> = Rc::new(RefCell::new(Vec::new()));
    let attention_sub = attention.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &AgentAttentionRequested, _| {
            attention_sub.borrow_mut().push(ev.reason);
        })
        .detach();
    });

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "Pick your setup".into(),
        title: Some("Role Config".into()),
        description: Some("Select options below".into()),
        fields: vec![
            ElicitationField {
                key: "scope".into(),
                title: "Scope".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![
                        ElicitationChoice {
                            value: "local".into(),
                            title: "Local".into(),
                            description: Some("Project only".into()),
                        },
                        ElicitationChoice {
                            value: "global".into(),
                            title: "Global".into(),
                            description: None,
                        },
                    ],
                    default: None,
                },
            },
            ElicitationField {
                key: "features".into(),
                title: "Features".into(),
                description: None,
                required: false,
                kind: ElicitationFieldKind::MultiSelect {
                    choices: vec![
                        ElicitationChoice {
                            value: "avatar".into(),
                            title: "Avatar".into(),
                            description: None,
                        },
                        ElicitationChoice {
                            value: "prompt".into(),
                            title: "System Prompt".into(),
                            description: None,
                        },
                    ],
                    min_items: None,
                    max_items: None,
                    default: vec!["prompt".into()],
                },
            },
            ElicitationField {
                key: "enabled".into(),
                title: "Enable immediately".into(),
                description: None,
                required: false,
                kind: ElicitationFieldKind::Boolean { default: false },
            },
            ElicitationField {
                key: "name".into(),
                title: "Role Name".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::Text {
                    format_hint: None,
                    min_length: Some(2),
                    max_length: None,
                    default: None,
                },
            },
        ],
    };

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).has_pending_elicitation());
        assert!(view.read(cx).has_pending_permission());
    });
    assert_eq!(
        *attention.borrow(),
        vec![AgentAttentionReason::PermissionRequested]
    );

    // Submitting a chat prompt while elicitation is open queues it instead of dispatching.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |input, cx| input.set_value("queued follow-up", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.queued_prompts.len(), 1);
    });
    assert!(cmd_rx.try_recv().is_err());

    // Submitting form before filling required fields shows validation error and keeps card open.
    cx.update(|window, cx| {
        view.update(cx, ChatView::submit_elicitation);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.has_pending_elicitation());
        assert!(
            v.queue
                .pending_elicitation
                .as_ref()
                .and_then(|e| e.validation_error.as_ref())
                .is_some()
        );
    });
    assert!(reply_rx.try_recv().is_err());

    // Fill fields and submit.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.select_elicitation_single("scope".into(), "local".into(), cx);
            v.toggle_elicitation_multi("features".into(), "avatar".into(), cx);
            v.set_elicitation_bool("enabled".into(), true, cx);
            if let Some(input) = v
                .queue
                .pending_elicitation
                .as_ref()
                .and_then(|e| e.text_inputs.get("name"))
                .cloned()
            {
                input.update(cx, |ti, cx| ti.set_value("Reviewer", cx));
            }
            v.submit_elicitation(cx);
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
        assert!(view.read(cx).queue.queued_prompts.is_empty());
    });

    match reply_rx.try_recv().expect("elicitation reply") {
        ElicitationDecision::Accept(map) => {
            assert_eq!(
                map.get("scope"),
                Some(&ElicitationValue::String("local".into()))
            );
            assert_eq!(
                map.get("features"),
                Some(&ElicitationValue::StringArray(vec![
                    "avatar".into(),
                    "prompt".into()
                ]))
            );
            assert_eq!(map.get("enabled"), Some(&ElicitationValue::Boolean(true)));
            assert_eq!(
                map.get("name"),
                Some(&ElicitationValue::String("Reviewer".into()))
            );
        }
        other => panic!("expected Accept, got {other:?}"),
    }
    // Queued prompt drained automatically once elicitation resolved.
    assert!(matches!(cmd_rx.try_recv(), Ok(AcpCommand::SendPrompt(_))));
}

#[gpui::test]
fn test_elicitation_url_auto_completes_and_cancel_clears(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{ElicitationDecision, ElicitationRequestData};

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: ElicitationRequestData::Url {
                        elicitation_id: "elic-url-9".into(),
                        message: "Complete OAuth in browser".into(),
                        url: "https://example.com/auth".into(),
                    },
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).has_pending_elicitation());
    });

    // Server sends ElicitationCompleted notification -> auto-accepts and dismisses card.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationCompleted {
                    elicitation_id: "elic-url-9".into(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
    });
    assert!(matches!(
        reply_rx.try_recv(),
        Ok(ElicitationDecision::Accept(_))
    ));

    // Disconnecting while an elicitation is pending cancels it cleanly.
    let (reply_tx2, reply_rx2) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: ElicitationRequestData::Url {
                        elicitation_id: "elic-url-10".into(),
                        message: "Sign in".into(),
                        url: "https://example.com/auth2".into(),
                    },
                    reply: reply_tx2,
                },
                cx,
            );
            v.handle_acp_event(AcpEvent::Disconnected, cx);
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
    });
    assert_eq!(reply_rx2.try_recv().ok(), Some(ElicitationDecision::Cancel));
}

#[gpui::test]
fn test_elicitation_wizard_steps_other_option_and_validation_jump(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{
        ElicitationChoice, ElicitationDecision, ElicitationField, ElicitationFieldKind,
        ElicitationRequestData, ElicitationValue,
    };

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let (reply_tx, reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "The agent has 2 questions.".into(),
        title: None,
        description: None,
        fields: vec![
            ElicitationField {
                key: "q1".into(),
                title: "First question?".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![
                        ElicitationChoice {
                            value: "a".into(),
                            title: "(Recommended) Option A".into(),
                            description: None,
                        },
                        ElicitationChoice {
                            value: "b".into(),
                            title: "Option B".into(),
                            description: None,
                        },
                    ],
                    default: None,
                },
            },
            ElicitationField {
                key: "q1_other".into(),
                title: "Other".into(),
                description: Some("Optional free-form answer to: First question?".into()),
                required: false,
                kind: ElicitationFieldKind::Text {
                    format_hint: None,
                    min_length: None,
                    max_length: None,
                    default: None,
                },
            },
            ElicitationField {
                key: "q2".into(),
                title: "Second question?".into(),
                description: None,
                required: false,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![ElicitationChoice {
                        value: "x".into(),
                        title: "Option X".into(),
                        description: None,
                    }],
                    default: None,
                },
            },
            ElicitationField {
                key: "q2_other".into(),
                title: "Other".into(),
                description: Some("Optional free-form answer to: Second question?".into()),
                required: false,
                kind: ElicitationFieldKind::Text {
                    format_hint: None,
                    min_length: None,
                    max_length: None,
                    default: None,
                },
            },
        ],
    };

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let elicit = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .expect("pending");
        assert!(elicit.paginated);
        assert_eq!(elicit.groups().len(), 2);
        assert_eq!(elicit.current_step, 0);
    });

    // Advance to step 2 without answering required step 1, then hit Submit -> jumps back to step 0!
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.next_elicitation_step(cx);
            assert_eq!(
                v.queue.pending_elicitation.as_ref().map(|e| e.current_step),
                Some(1)
            );
            v.submit_elicitation(cx);
        });
        window.draw(cx).clear(cx);
        let elicit = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .expect("still pending");
        assert_eq!(elicit.current_step, 0);
        assert!(elicit.validation_error.is_some());
    });

    // Choose Other on step 0, type custom text, go to step 1, pick Option X, submit.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.activate_elicitation_other("q1".into(), "q1_other", false, Some(window), cx);
            if let Some(input) = v
                .queue
                .pending_elicitation
                .as_ref()
                .and_then(|e| e.text_inputs.get("q1_other"))
                .cloned()
            {
                input.update(cx, |ti, cx| ti.set_value("My custom choice", cx));
            }
            v.next_elicitation_step(cx);
            v.select_elicitation_single("q2".into(), "x".into(), cx);
            v.submit_elicitation(cx);
        });
        window.draw(cx).clear(cx);
        assert!(!view.read(cx).has_pending_elicitation());
    });

    match reply_rx.try_recv().expect("reply") {
        ElicitationDecision::Accept(map) => {
            assert!(!map.contains_key("q1"));
            assert_eq!(
                map.get("q1_other"),
                Some(&ElicitationValue::String("My custom choice".into()))
            );
            assert_eq!(map.get("q2"), Some(&ElicitationValue::String("x".into())));
            assert!(!map.contains_key("q2_other"));
        }
        other => panic!("expected Accept, got {other:?}"),
    }
}

#[gpui::test]
fn test_elicitation_text_input_blink_does_not_rerender_chat_view(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{ElicitationField, ElicitationFieldKind, ElicitationRequestData};

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let (reply_tx, _reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "Enter note".into(),
        title: None,
        description: None,
        fields: vec![ElicitationField {
            key: "note".into(),
            title: "Note".into(),
            description: None,
            required: false,
            kind: ElicitationFieldKind::Text {
                format_hint: None,
                min_length: None,
                max_length: None,
                default: Some("initial".into()),
            },
        }],
    };

    let input = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        let inp = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .and_then(|e| e.text_inputs.get("note"))
            .cloned()
            .expect("note input");
        let focus = inp.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
        inp
    });

    // Simulate a TextInput caret-blink notify (no text mutation) -> must not notify ChatView.
    let chat_notifies = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let chat_notifies_sub = std::rc::Rc::clone(&chat_notifies);
    let _sub = cx.update(|_, cx| {
        cx.observe(&view, move |_, _| {
            chat_notifies_sub.set(chat_notifies_sub.get() + 1);
        })
    });

    cx.update(|_, cx| {
        input.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    assert_eq!(
        chat_notifies.get(),
        0,
        "caret blink in elicitation TextInput must not trigger ChatView notify"
    );

    // Real text change updates the draft and notifies ChatView once observers flush.
    cx.update(|_, cx| {
        input.update(cx, |ti, cx| ti.set_value("updated", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let val = view
            .read(cx)
            .queue
            .pending_elicitation
            .as_ref()
            .and_then(|e| e.draft.text_values.get("note"))
            .cloned();
        assert_eq!(val.as_deref(), Some("updated"));
    });
    assert!(chat_notifies.get() >= 1);
}

#[gpui::test]
fn test_elicitation_long_question_title_wraps_within_card(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::elicitation::{
        ElicitationChoice, ElicitationField, ElicitationFieldKind, ElicitationRequestData,
    };

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(640.), px(800.)));

    let (reply_tx, _reply_rx) = async_channel::bounded(1);
    let req = ElicitationRequestData::Form {
        message: "The agent has a question.".into(),
        title: None,
        description: None,
        fields: vec![ElicitationField {
            key: "q1".into(),
            title: "На ветке main уже было много незакоммиченных правок (всего 36 изменённых файлов, включая storage, inline_image, scroll, удаление docs/plans/* и переименование модулей). Как поступить?".into(),
            description: Some("Длинное описание вопроса, которое тоже должно корректно переноситься внутри карточки и не выходить за её правую границу.".into()),
            required: true,
            kind: ElicitationFieldKind::SingleSelect {
                choices: vec![
                    ElicitationChoice {
                        value: "branch".into(),
                        title: "(Recommended) Закоммитить все текущие изменения в отдельную ветку и запушить её".into(),
                        description: None,
                    },
                    ElicitationChoice {
                        value: "main".into(),
                        title: "Закоммитить все текущие изменения прямо в main и запушить в origin/main".into(),
                        description: None,
                    },
                ],
                default: None,
            },
        }],
    };

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: req,
                    reply: reply_tx,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    let card_bounds = cx
        .debug_bounds("elicitation-card")
        .expect("elicitation card bounds");
    let title_bounds = cx
        .debug_bounds("elicit-group-title-0")
        .expect("elicitation group title bounds");
    let desc_bounds = cx
        .debug_bounds("elicit-group-desc-0")
        .expect("elicitation group description bounds");

    assert!(
        title_bounds.right() <= card_bounds.right() && title_bounds.size.height > px(24.),
        "elicitation group title overflowed or failed to wrap: title={title_bounds:?}, card={card_bounds:?}"
    );
    assert!(
        desc_bounds.right() <= card_bounds.right() && desc_bounds.size.height > px(20.),
        "elicitation group description overflowed or failed to wrap: desc={desc_bounds:?}, card={card_bounds:?}"
    );

    // Short required title must stay sized to its text rather than stretching across the card.
    let (reply_tx2, _reply_rx2) = async_channel::bounded(1);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::ElicitationPrompt {
                    session_id: None,
                    request: ElicitationRequestData::Form {
                        message: "Question".into(),
                        title: None,
                        description: None,
                        fields: vec![ElicitationField {
                            key: "short".into(),
                            title: "Name?".into(),
                            description: None,
                            required: true,
                            kind: ElicitationFieldKind::Text {
                                format_hint: None,
                                min_length: None,
                                max_length: None,
                                default: None,
                            },
                        }],
                    },
                    reply: reply_tx2,
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    let short_card = cx
        .debug_bounds("elicitation-card")
        .expect("short elicitation card bounds");
    let short_title = cx
        .debug_bounds("elicit-group-title-0")
        .expect("short elicitation title bounds");
    assert!(
        short_title.size.width < short_card.size.width * 0.5,
        "short required title should hug its text: title={short_title:?}, card={short_card:?}"
    );
}
