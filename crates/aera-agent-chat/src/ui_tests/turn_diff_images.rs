use gpui::{Focusable as _, TestAppContext, TestBackgroundExecutorExt as _, px};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::text_input;

#[gpui::test]
fn test_edited_files_card_is_optional_and_uses_turn_diff_backend(cx: &mut TestAppContext) {
    use crate::chat_view::{ReviewDiffsRequested, WorkingTreeChanged};
    use crate::model::BlockKind;
    use crate::text_input::PromptPart;
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallContent, ToolCallId,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct MockTurnDiffBackend {
        reverted_calls: Mutex<usize>,
        restored_calls: Mutex<usize>,
    }

    impl TurnDiffBackend for MockTurnDiffBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(1u64))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            Some(EditedFilesSummary {
                files: vec![
                    EditedFileItem {
                        path: "src/main.rs".to_string(),
                        additions: 1,
                        deletions: 1,
                    },
                    EditedFileItem {
                        path: "src/helper.rs".to_string(),
                        additions: 1,
                        deletions: 0,
                    },
                ],
                raw_diff: Some(
                    "diff --git a/src/helper.rs b/src/helper.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/helper.rs\n@@ -0,0 +1,1 @@\n+pub fn help() -> i32 { 42 }\n"
                        .to_string(),
                ),
                can_revert: true,
                ..Default::default()
            })
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            summary: &mut EditedFilesSummary,
        ) -> bool {
            *self.reverted_calls.lock().expect("lock") += 1;
            summary.is_reverted = true;
            true
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            summary: &mut EditedFilesSummary,
        ) -> bool {
            *self.restored_calls.lock().expect("lock") += 1;
            summary.is_reverted = false;
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    // 1. Without a TurnDiffBackend, finishing a turn with tool calls/diffs skips EditedFiles completely.
    let (plain_view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    cx.update(|window, cx| {
        plain_view.update(cx, |v, cx| {
            let (_, mut ops) = v
                .model
                .begin_user_parts_and_agent_turn(&[PromptPart::Text("edit".to_string())]);
            let prev_turn = v.model.active_streaming_turn_id();
            let sid = SessionId::new("s-no-backend");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::ToolCall(
                    ToolCall::new(ToolCallId::new("tc-1"), "Write src/main.rs").content(vec![
                        ToolCallContent::Diff(agent_client_protocol::v1::schema::Diff::new(
                            "src/main.rs",
                            "new",
                        )),
                    ]),
                ),
            )));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.finalize_turn_diff(prev_turn, false, cx);
            assert!(
                !v.model
                    .items
                    .iter()
                    .any(|b| b.kind() == BlockKind::EditedFiles),
                "EditedFiles card must not be created when turn_diff_backend is None"
            );
        });
        window.draw(cx).clear(cx);
    });

    // 2. With a TurnDiffBackend configured, cards render and delegate Review/Undo/Redo cleanly.
    let backend = Arc::new(MockTurnDiffBackend {
        reverted_calls: Mutex::new(0),
        restored_calls: Mutex::new(0),
    });
    let summary = backend
        .compute_summary(Path::new("/tmp"), &TurnDiffSnapshot::new(1u64))
        .expect("summary");

    let backend_dyn: Arc<dyn TurnDiffBackend> = backend.clone();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        ChatView::new(window, cx).with_turn_diff_backend(Some(backend_dyn))
    });
    let cx = &mut cx;

    let review_events: Arc<Mutex<Vec<ReviewDiffsRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let wt_changes: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let review_events_sub = review_events.clone();
    let wt_changes_sub = wt_changes.clone();

    let card_id = cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            review_events_sub.lock().expect("lock").push(ev.clone());
        })
        .detach();
        cx.subscribe(&view, move |_, _: &WorkingTreeChanged, _| {
            *wt_changes_sub.lock().expect("lock") += 1;
        })
        .detach();

        let id = view.update(cx, |v, cx| {
            let (_, mut ops) = v
                .model
                .begin_user_parts_and_agent_turn(&[PromptPart::Text("edit".to_string())]);
            let turn_id = v.model.active_streaming_turn_id().expect("turn");
            let sid = SessionId::new("s-ui-ef");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Done editing."),
                ))),
            )));
            ops.extend(v.model.upsert_edited_files_for_turn(turn_id, summary));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            cx.notify();
            v.model
                .items
                .iter()
                .find(|b| b.kind() == BlockKind::EditedFiles)
                .expect("edited files block")
                .id
        });
        window.draw(cx).clear(cx);
        id
    });

    cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.review_edited_files(card_id, Some("src/helper.rs".to_string()), cx);
        });
    });
    let events = review_events.lock().expect("lock");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].focus_path.as_deref(), Some("src/helper.rs"));
    assert_eq!(events[0].turn_label.as_deref(), Some("edit"));
    assert!(events[0].turn_key.is_some());
    assert!(!events[0].is_live_update);
    assert!(
        events[0]
            .raw_patch
            .as_deref()
            .is_some_and(|p| p.contains("src/helper.rs"))
    );
    drop(events);

    let rev_before = cx.update(|_, cx| view.read(cx).model.metadata_revision);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.toggle_revert_edited_files(card_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let card = v
            .model
            .items
            .iter()
            .find(|b| b.id == card_id)
            .expect("card");
        assert!(card.as_edited_files().expect("summary").is_reverted);
        assert!(v.model.metadata_revision > rev_before);
    });
    assert_eq!(*wt_changes.lock().expect("lock"), 1);
    assert_eq!(*backend.reverted_calls.lock().expect("lock"), 1);

    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.toggle_revert_edited_files(card_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let card = v
            .model
            .items
            .iter()
            .find(|b| b.id == card_id)
            .expect("card");
        assert!(!card.as_edited_files().expect("summary").is_reverted);
    });
    assert_eq!(*wt_changes.lock().expect("lock"), 2);
    assert_eq!(*backend.restored_calls.lock().expect("lock"), 1);
}

#[gpui::test]
fn test_live_turn_diff_emits_review_update_and_turn_label(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::chat_view::ReviewDiffsRequested;
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallId,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct LiveBackend {
        step: Mutex<usize>,
    }

    impl TurnDiffBackend for LiveBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(1u64))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            let step = *self.step.lock().expect("lock");
            let mut files = vec![EditedFileItem {
                path: "src/a.rs".to_string(),
                additions: 1,
                deletions: 0,
            }];
            let mut raw = String::from(
                "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,2 @@\n a\n+b\n",
            );
            if step >= 1 {
                files.push(EditedFileItem {
                    path: "src/b.rs".to_string(),
                    additions: 2,
                    deletions: 0,
                });
                raw.push_str(
                    "diff --git a/src/b.rs b/src/b.rs\n--- a/src/b.rs\n+++ b/src/b.rs\n@@ -1,1 +1,3 @@\n x\n+y\n+z\n",
                );
            }
            Some(EditedFilesSummary {
                files,
                raw_diff: Some(raw),
                can_revert: true,
                ..Default::default()
            })
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let temp_dir =
        std::env::temp_dir().join(format!("aera-live-review-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let backend = Arc::new(LiveBackend {
        step: Mutex::new(0),
    });
    let backend_dyn: Arc<dyn TurnDiffBackend> = backend.clone();
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let review_events: Arc<Mutex<Vec<ReviewDiffsRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let review_events_sub = review_events.clone();

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_working_dir(Some(temp_dir.clone()))
            .with_turn_diff_backend(Some(backend_dyn));
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            review_events_sub.lock().expect("lock").push(ev.clone());
        })
        .detach();
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("fix bug\nplease", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    // Simulate a tool call during streaming -> triggers live diff & ReviewDiffsRequested { is_live_update: true }
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-live");
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::ToolCall(ToolCall::new(ToolCallId::new("t1"), "Edit src/a.rs")),
            ));
            v.apply_ops(ops);
            v.schedule_live_turn_diff(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    // Second edit during streaming -> updates card and emits a second live Review update
    *backend.step.lock().expect("lock") = 1;
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-live");
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::ToolCall(ToolCall::new(ToolCallId::new("t2"), "Edit src/b.rs")),
            ));
            v.apply_ops(ops);
            v.schedule_live_turn_diff(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    let events = review_events.lock().expect("lock");
    assert_eq!(events.len(), 2);
    assert!(events[0].is_live_update);
    assert_eq!(events[0].turn_label.as_deref(), Some("fix bug please"));
    assert!(
        events[0]
            .raw_patch
            .as_deref()
            .is_some_and(|p| p.contains("src/a.rs"))
    );
    assert!(events[1].is_live_update);
    assert_eq!(events[1].turn_key, events[0].turn_key);
    assert!(
        events[1]
            .raw_patch
            .as_deref()
            .is_some_and(|p| p.contains("src/b.rs"))
    );
    drop(events);

    // Finish turn without new edits -> summary unchanged, no duplicate live update emitted
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-live");
            let prev_turn = v.model.active_streaming_turn_id();
            let mut ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Done."),
                ))),
            ));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.finalize_turn_diff(prev_turn, true, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert_eq!(review_events.lock().expect("lock").len(), 2);

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_inline_images_match_size_and_position_between_input_and_chat(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_pixel(320, 180, image::Rgba([90, 160, 230, 255]));
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .expect("encode test png");
    let (expected_w, expected_h) = crate::inline_image::fit_inline_image_size(320, 180);

    // 1. Measure inline image bounds while sitting in the composer input.
    let composer_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.set_value("look at this:", cx);
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1, "expected 1 inline image in composer");
        bounds[0]
    });

    assert!((f32::from(composer_bounds.size.width) - expected_w).abs() <= 1.0);
    assert!((f32::from(composer_bounds.size.height) - expected_h).abs() <= 1.0);

    // 2. Submit message and measure inline image bounds rendered in chat history.
    let chat_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.submit_input(cx);
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1, "expected 1 inline image in chat");
        bounds[0]
    });

    assert!(
        (f32::from(chat_bounds.size.width) - f32::from(composer_bounds.size.width)).abs() <= 1.0,
        "width mismatch: composer={:?}, chat={:?}",
        composer_bounds.size,
        chat_bounds.size
    );
    assert!(
        (f32::from(chat_bounds.size.height) - f32::from(composer_bounds.size.height)).abs() <= 1.0,
        "height mismatch: composer={:?}, chat={:?}",
        composer_bounds.size,
        chat_bounds.size
    );
    assert!(
        (f32::from(chat_bounds.origin.x) - f32::from(composer_bounds.origin.x)).abs() <= 1.0,
        "horizontal alignment mismatch: composer_x={:?}, chat_x={:?}",
        composer_bounds.origin.x,
        chat_bounds.origin.x
    );
}

#[gpui::test]
fn test_user_message_checkpoint_restore_and_undo_restore(cx: &mut TestAppContext) {
    use crate::acp_client::AcpCommand;
    use crate::chat_view::WorkingTreeChanged;
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct MockCheckpointBackend {
        current_state: Mutex<String>,
        restore_calls: Mutex<Vec<String>>,
    }

    impl TurnDiffBackend for MockCheckpointBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            let state = self.current_state.lock().expect("lock").clone();
            Some(TurnDiffSnapshot::new(state))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            None
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn snapshot_to_checkpoint(&self, snapshot: &TurnDiffSnapshot) -> Option<serde_json::Value> {
            let state = snapshot.downcast_ref::<String>()?;
            Some(serde_json::json!({ "state": state }))
        }

        fn restore_checkpoint(&self, _working_dir: &Path, checkpoint: &serde_json::Value) -> bool {
            let Some(state) = checkpoint.get("state").and_then(|v| v.as_str()) else {
                return false;
            };
            *self.current_state.lock().expect("lock") = state.to_string();
            self.restore_calls
                .lock()
                .expect("lock")
                .push(state.to_string());
            true
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let temp_dir = std::env::temp_dir().join(format!("aera-cp-ui-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);

    let backend = Arc::new(MockCheckpointBackend {
        current_state: Mutex::new("initial".to_string()),
        restore_calls: Mutex::new(Vec::new()),
    });
    let backend_dyn: Arc<dyn TurnDiffBackend> = backend.clone();
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let wt_changes: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let wt_changes_sub = wt_changes.clone();

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_working_dir(Some(temp_dir.clone()))
            .with_turn_diff_backend(Some(backend_dyn));
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, _: &WorkingTreeChanged, _| {
            *wt_changes_sub.lock().expect("lock") += 1;
        })
        .detach();
    });

    // Submit prompt 1 while working tree is "initial".
    let turn1_id = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("first prompt", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        view.read(cx)
            .model
            .last_user_turn_id()
            .expect("user turn 1")
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    // Attach an EditedFiles summary for agent turn 1 and finish ACP turn 1.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let agent_turn = v.model.active_streaming_turn_id().expect("agent turn");
            let ef_ops = v.model.upsert_edited_files_for_turn(
                agent_turn,
                EditedFilesSummary {
                    files: vec![crate::turn_diff::EditedFileItem {
                        path: "src/lib.rs".to_string(),
                        additions: 3,
                        deletions: 1,
                    }],
                    can_revert: true,
                    ..Default::default()
                },
            );
            v.apply_ops(ef_ops);
            let ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(ops);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let cp = view
            .read(cx)
            .model
            .checkpoint_for_turn(turn1_id)
            .expect("checkpoint should be attached to user turn 1");
        assert_eq!(cp.snapshot, serde_json::json!({ "state": "initial" }));
        assert!(cp.undo_restore_snapshot.is_none());
    });
    *backend.current_state.lock().expect("lock") = "after_turn_1".to_string();

    // Open checkpoint menu via open_checkpoint_menu, then dismiss with Esc.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            window.focus(&v.input_state.focus_handle(cx), cx);
            v.open_checkpoint_menu(turn1_id, gpui::point(px(40.), px(40.)), cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.checkpoint_menu.is_some());
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).overlays.checkpoint_menu.is_none());
    });

    // Restore checkpoint for turn 1 -> moves backend state back to "initial" and stores "after_turn_1" for Undo Restore.
    let rev_before = cx.update(|_, cx| view.read(cx).model.metadata_revision);
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.restore_checkpoint_for_turn(turn1_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cp = v.model.checkpoint_for_turn(turn1_id).expect("checkpoint");
        assert_eq!(cp.snapshot, serde_json::json!({ "state": "initial" }));
        assert_eq!(
            cp.undo_restore_snapshot,
            Some(serde_json::json!({ "state": "after_turn_1" }))
        );
        assert!(v.model.metadata_revision > rev_before);
        assert_eq!(v.model.user_checkpoints_snapshot().len(), 1);
        let ef = v
            .model
            .items
            .iter()
            .find(|b| b.kind() == crate::model::BlockKind::EditedFiles)
            .and_then(crate::model::ChatBlockItem::as_edited_files)
            .expect("edited files block");
        assert!(ef.checkpoint_reverted);
        assert_eq!(ef.display_title(), "1 file (Reverted)");
        assert!(!ef.can_undo_or_redo());
    });
    assert_eq!(
        backend.current_state.lock().expect("lock").as_str(),
        "initial"
    );
    assert_eq!(*wt_changes.lock().expect("lock"), 1);

    // Undo Restore -> brings backend state back to "after_turn_1" and clears undo_restore_snapshot.
    cx.update(|_, cx| {
        view.update(cx, |v, cx| v.undo_restore_checkpoint_for_turn(turn1_id, cx));
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cp = v.model.checkpoint_for_turn(turn1_id).expect("checkpoint");
        assert!(cp.undo_restore_snapshot.is_none());
        let ef = v
            .model
            .items
            .iter()
            .find(|b| b.kind() == crate::model::BlockKind::EditedFiles)
            .and_then(crate::model::ChatBlockItem::as_edited_files)
            .expect("edited files block");
        assert!(!ef.checkpoint_reverted);
        assert_eq!(ef.display_title(), "Edited 1 file");
        assert!(ef.can_undo_or_redo());
    });
    assert_eq!(
        backend.current_state.lock().expect("lock").as_str(),
        "after_turn_1"
    );
    assert_eq!(*wt_changes.lock().expect("lock"), 2);
    assert_eq!(
        *backend.restore_calls.lock().expect("lock"),
        vec!["initial".to_string(), "after_turn_1".to_string()]
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_custom_layout_widths_cap_text_and_tool_blocks_independently(cx: &mut TestAppContext) {
    use crate::chat_view::{ChatLayoutWidths, MAX_CHAT_CONTENT_WIDTH, MIN_CHAT_CONTENT_WIDTH};
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let long_text = "word ".repeat(60);
        let long_code = "let value_with_long_name = compute_something_interesting_across_width(arg1, arg2, arg3, arg4, arg5);".to_string();
        v.model.items.push(
            ChatBlockItem::text(
                5001,
                1,
                AuthorRole::Agent,
                TextKind::Paragraph,
                long_text,
                None,
            )
            .with_turn_bounds(true, false),
        );
        v.model.items.push(
            ChatBlockItem::code(5002, 1, AuthorRole::Agent, "rust", long_code)
                .with_turn_bounds(false, true),
        );
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let vp = view.read(cx).list_state.viewport_bounds();
        assert!(
            vp.size.width > px(700.),
            "expected wide test viewport, got {:?}",
            vp.size.width
        );

        // Out-of-range / non-finite values are clamped cleanly.
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(120.0),
                    tool_max_width: Some(f32::NAN),
                },
                cx,
            );
        });
        assert_eq!(
            view.read(cx).layout_widths,
            ChatLayoutWidths {
                text_max_width: Some(MIN_CHAT_CONTENT_WIDTH),
                tool_max_width: None,
            }
        );

        // Apply distinct text vs tool/code caps.
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(380.0),
                    tool_max_width: Some(620.0),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);

        let av = view.read(cx).avatars.size;
        let expected_left = vp.left() + px(18.0 + av + 14.0);
        let blocks = view.read(cx).selection_state.rendered_texts.borrow();
        let text_bounds = blocks
            .iter()
            .find(|b| b.item_id == 5001)
            .expect("rendered text bounds")
            .bounds;
        let code_bounds = blocks
            .iter()
            .find(|b| b.item_id == 5002)
            .expect("rendered code bounds")
            .bounds;

        assert!(
            (text_bounds.left() - expected_left).abs() <= px(1.0),
            "expected left-aligned text {:?}, got {:?}",
            expected_left,
            text_bounds.left()
        );
        assert!(
            text_bounds.size.width <= px(380.0),
            "text width {:?} exceeded 380px cap",
            text_bounds.size.width
        );
        assert!(
            code_bounds.size.width > px(400.0) && code_bounds.size.width <= px(620.0),
            "expected code block width in (400, 620], got {:?}",
            code_bounds.size.width
        );
        drop(blocks);

        // Reset back to Full width -> text expands past 500px.
        view.update(cx, |v, cx| {
            v.set_layout_widths(ChatLayoutWidths::default(), cx);
        });
        window.draw(cx).clear(cx);
        let full_text_bounds = view
            .read(cx)
            .selection_state
            .rendered_texts
            .borrow()
            .iter()
            .find(|b| b.item_id == 5001)
            .expect("full text bounds")
            .bounds;
        assert!(
            full_text_bounds.size.width > px(500.0),
            "expected full-width text > 500px, got {:?}",
            full_text_bounds.size.width
        );

        // Upper bound clamping check.
        view.update(cx, |v, cx| {
            v.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(5000.0),
                    tool_max_width: Some(5000.0),
                },
                cx,
            );
        });
        assert_eq!(
            view.read(cx).layout_widths,
            ChatLayoutWidths {
                text_max_width: Some(MAX_CHAT_CONTENT_WIDTH),
                tool_max_width: Some(MAX_CHAT_CONTENT_WIDTH),
            }
        );
    });
}

#[gpui::test]
fn test_markdown_table_layout_tool_width_and_2d_selection(cx: &mut TestAppContext) {
    use crate::chat_view::ChatLayoutWidths;
    use crate::model::{AuthorRole, ChatBlockItem, TextKind};
    use crate::selection::hit_test_blocks;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        // Narrow table: should shrink-wrap cleanly instead of stretching across tool_max_width.
        v.model.items.push(
            ChatBlockItem::text(
                6001,
                1,
                AuthorRole::Agent,
                TextKind::Table,
                "| Key | Val |\n| :--- | ---: |\n| alpha | 10 |\n| beta | 200 |",
                None,
            )
            .with_turn_bounds(true, false),
        );
        // Wide 10-col table: should use tool_max_width (620px) and scroll horizontally without
        // crushing columns into tiny slivers.
        v.model.items.push(
            ChatBlockItem::text(
                6002,
                1,
                AuthorRole::Agent,
                TextKind::Table,
                "| C1 | C2 | C3 | C4 | C5 | C6 | C7 | C8 | C9 | C10 |\n|---|---|---|---|---|---|---|---|---|---|\n| alpha_one | beta_two | gamma_three | delta_four | epsilon_five | zeta_six | eta_seven | theta_eight | iota_nine | kappa_ten |",
                None,
            )
            .with_turn_bounds(false, false),
        );
        // Long-description table: prose cells wrap cleanly around max_w(420px) without forcing scroll.
        v.model.items.push(
            ChatBlockItem::text(
                6003,
                1,
                AuthorRole::Agent,
                TextKind::Table,
                format!(
                    "| Setting | Description |\n|---|---|\n| `tool_width` | {} |",
                    "Controls max width for tables and code blocks ".repeat(4).trim()
                ),
                None,
            )
            .with_turn_bounds(false, true),
        );
        v.layout_widths = ChatLayoutWidths {
            text_max_width: Some(380.0),
            tool_max_width: Some(620.0),
        }
        .clamped();
        v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    let (wide_c1_center, wide_c10_left_before) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);

        let blocks = view
            .read(cx)
            .selection_state
            .rendered_texts
            .borrow()
            .clone();
        let narrow_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6001).collect();
        assert_eq!(narrow_cells.len(), 6);

        let narrow_min_x = narrow_cells
            .iter()
            .map(|b| b.bounds.left())
            .min()
            .expect("min x");
        let narrow_max_x = narrow_cells
            .iter()
            .map(|b| b.bounds.right())
            .max()
            .expect("max x");
        assert!(
            narrow_max_x - narrow_min_x < px(240.0),
            "narrow table should shrink-wrap, got span {:?}",
            narrow_max_x - narrow_min_x
        );
        assert!(narrow_cells[1].bounds.left() > narrow_cells[0].bounds.right());
        assert!(narrow_cells[3].bounds.left() > narrow_cells[2].bounds.right());
        assert!(
            (narrow_cells[1].bounds.right() - narrow_cells[5].bounds.right()).abs() <= px(2.0),
            "right-aligned cells should share right edge: {:?} vs {:?}",
            narrow_cells[1].bounds,
            narrow_cells[5].bounds
        );

        // 2D hit-testing: clicking inside col 1 ("10") selects col 1, NOT col 0 ("alpha")!
        let col1_center = narrow_cells[3].bounds.center();
        let hit = hit_test_blocks(&blocks, col1_center).expect("hit col 1");
        assert_eq!(hit.item_id, 6001);
        assert!(
            hit.offset >= narrow_cells[3].base_offset
                && hit.offset <= narrow_cells[3].base_offset + narrow_cells[3].plain.len(),
            "hit should land in cell 3 ('10'), got offset {}",
            hit.offset
        );

        // Wide 10-col table preserves readable single-line cell widths (> 620px total) inside scroll viewport.
        let wide_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6002).collect();
        assert_eq!(wide_cells.len(), 20);
        let wide_span = wide_cells
            .iter()
            .map(|b| b.bounds.right())
            .max()
            .expect("max")
            - wide_cells
                .iter()
                .map(|b| b.bounds.left())
                .min()
                .expect("min");
        assert!(
            wide_span > px(700.0),
            "10-col table grid should keep natural column widths and scroll, got span {wide_span:?}"
        );
        assert!(
            wide_cells[10].bounds.size.height < px(24.0),
            "wide table cell should not crush-wrap, got height {:?}",
            wide_cells[10].bounds.size.height
        );

        // Long prose cell wraps cleanly around max_w(420px).
        let wrapped_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6003).collect();
        assert_eq!(wrapped_cells.len(), 4);
        assert!(
            wrapped_cells[3].bounds.size.width <= px(421.0),
            "long prose cell should wrap within 420px, got {:?}",
            wrapped_cells[3].bounds.size.width
        );
        assert!(
            wrapped_cells[3].bounds.size.height > px(30.0),
            "long prose cell should wrap across multiple lines, got {:?}",
            wrapped_cells[3].bounds.size.height
        );

        // Search finds matches across table cells.
        view.update(cx, |v, cx| {
            v.search.open = true;
            v.search
                .input
                .update(cx, |inp, cx| inp.set_value("beta", cx));
        });

        (wide_cells[0].bounds.center(), wide_cells[9].bounds.left())
    });

    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let search_res = v.search.results.as_ref().expect("table search results");
        assert_eq!(search_res.matches.len(), 2);
        assert_eq!(search_res.matches[0].item_idx, 0);
        assert_eq!(search_res.matches[1].item_idx, 1);
    });

    // Horizontal wheel event over the 10-col table scrolls it horizontally (proving the frame is
    // narrower than the grid content due to tool_max_width clamping).
    cx.simulate_event(gpui::ScrollEvent {
        position: wide_c1_center,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let blocks = view.read(cx).selection_state.rendered_texts.borrow();
        let wide_c10_left_after = blocks
            .iter()
            .filter(|b| b.item_id == 6002)
            .nth(9)
            .expect("C10")
            .bounds
            .left();
        assert!(
            wide_c10_left_after < wide_c10_left_before - px(50.),
            "horizontal scroll should shift wide table cells left: before={wide_c10_left_before:?}, after={wide_c10_left_after:?}"
        );
    });

    // Mouse selection across columns + Copy produces clean TSV.
    let (start_pt, end_pt) = view.read_with(cx, |v, _| {
        let blocks = v.selection_state.rendered_texts.borrow();
        let narrow_cells: Vec<_> = blocks.iter().filter(|b| b.item_id == 6001).collect();
        let p0 = gpui::Point::new(
            narrow_cells[2].bounds.left() + px(1.),
            narrow_cells[2].bounds.center().y,
        );
        let p1 = gpui::Point::new(
            narrow_cells[5].bounds.right() + px(2.),
            narrow_cells[5].bounds.center().y,
        );
        (p0, p1)
    });
    cx.simulate_mouse_down(
        start_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(end_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(end_pt, gpui::MouseButton::Left, gpui::Modifiers::default());

    let selected_tsv = view.read_with(cx, |v, _| {
        v.selection_state
            .selection
            .map_or_default(|s| s.extract_text(&v.model.items))
    });
    assert_eq!(selected_tsv, "alpha\t10\nbeta\t200");

    // Inline quote draft can be opened from table selection and renders below the table card.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_inline_quote_from_selection(window, cx);
        });
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).queue.inline_quote_drafts.len(), 1);
        assert_eq!(
            view.read(cx).queue.inline_quote_drafts[0].selected_text,
            "alpha\t10\nbeta\t200"
        );
    });
}

#[gpui::test]
fn test_image_viewer_modal_from_prompt_input_zoom_pan_copy_and_remove_button(
    cx: &mut TestAppContext,
) {
    use crate::image_viewer::ZoomMode;
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img = image::RgbaImage::from_pixel(2400, 1800, image::Rgba([45, 130, 210, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // 1. Insert into PromptInput and verify clicking "x" removes without opening viewer.
    let first_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()[0]
    });

    let rm_pt = gpui::point(first_bounds.right() - px(10.), first_bounds.top() + px(10.));
    cx.simulate_click(rm_pt, gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "clicking remove must not open viewer"
        );
        assert!(
            v.input_state.read(cx).images().is_empty(),
            "image should be removed"
        );
    });

    // 2. Re-insert and click the thumbnail body to open the viewer.
    let thumb_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()[0]
    });

    cx.simulate_click(thumb_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let viewer = view.read_with(cx, |v, _| {
        v.overlays
            .image_viewer
            .clone()
            .expect("viewer should be open")
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.natural_size(), (1568, 1176));
        assert_eq!(m.zoom_mode(), ZoomMode::Fit);
        assert!(m.current_scale() < 1.0);
    });
    let toolbar_width_fit = cx
        .debug_bounds("image-viewer-toolbar-pill")
        .expect("toolbar pill bounds")
        .size
        .width;

    // 3. Keyboard zoom: +, -, 1 (1:1), 0 (Fit), and Cmd+C copy.
    cx.simulate_keystrokes("=");
    viewer.read_with(cx, |m, _| {
        assert!(matches!(m.zoom_mode(), ZoomMode::Custom(_)));
    });
    cx.simulate_keystrokes("1");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.zoom_mode(), ZoomMode::Custom(1.0));
    });
    let toolbar_width_1to1 = cx
        .debug_bounds("image-viewer-toolbar-pill")
        .expect("toolbar pill bounds at 1:1")
        .size
        .width;
    assert!(
        (f32::from(toolbar_width_1to1) - f32::from(toolbar_width_fit)).abs() < 0.5,
        "toolbar width must stay constant between Fit ({toolbar_width_fit:?}) and 1:1 ({toolbar_width_1to1:?})"
    );

    // Drag to pan while at 1:1 (1200x900 > default test window stage).
    let drag_start = gpui::point(px(300.), px(300.));
    let drag_end = gpui::point(px(360.), px(330.));
    cx.simulate_mouse_down(
        drag_start,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        drag_end,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        drag_end,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    viewer.read_with(cx, |m, _| {
        assert!(
            m.pan().x.abs() > 1.0 || m.pan().y.abs() > 1.0,
            "drag should pan zoomed image"
        );
    });

    // Two-finger trackpad scroll (pixel deltas) pans the zoomed image without changing zoom.
    let before_pan_scale = viewer.read_with(cx, |m, _| m.current_scale());
    let before_pan = viewer.read_with(cx, |m, _| m.pan());
    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(380.), px(320.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-24.0), px(-18.0))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    viewer.read_with(cx, |m, _| {
        assert!(
            (m.current_scale() - before_pan_scale).abs() < 0.0001,
            "two-finger trackpad scroll must pan instead of zooming"
        );
        assert!(
            m.pan().x < before_pan.x - 1.0 || m.pan().y < before_pan.y - 1.0,
            "two-finger trackpad scroll should pan zoomed image"
        );
    });

    // Cmd/Ctrl + pixel scroll still zooms around cursor.
    let before_mod_scroll_scale = viewer.read_with(cx, |m, _| m.current_scale());
    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(380.), px(320.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(40.0))),
        modifiers: gpui::Modifiers {
            platform: true,
            ..Default::default()
        },
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    viewer.read_with(cx, |m, _| {
        assert!(
            m.current_scale() > before_mod_scroll_scale,
            "primary-modifier trackpad scroll should zoom in"
        );
    });

    // Scroll wheel zooms around cursor.
    let before_scroll_scale = viewer.read_with(cx, |m, _| m.current_scale());
    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(380.), px(320.)),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 2.0)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    viewer.read_with(cx, |m, _| {
        assert!(
            m.current_scale() > before_scroll_scale,
            "scroll up should zoom in"
        );
    });

    // Copy image to clipboard.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    viewer.read_with(cx, |m, _| {
        assert!(m.is_copied());
    });
    let toolbar_width_copied = cx
        .debug_bounds("image-viewer-toolbar-pill")
        .expect("toolbar pill bounds while Copied")
        .size
        .width;
    assert!(
        (f32::from(toolbar_width_copied) - f32::from(toolbar_width_fit)).abs() < 0.5,
        "toolbar width must stay constant when Copy changes to Copied ({toolbar_width_fit:?} vs {toolbar_width_copied:?})"
    );
    let clip = cx
        .update(|_, cx| cx.read_clipboard(gpui::ClipboardKind::Standard))
        .expect("clipboard item");
    assert!(matches!(
        clip.entries().first(),
        Some(gpui::ClipboardEntry::Image(_))
    ));

    // Reset to Fit with "0" then close with Escape.
    cx.simulate_keystrokes("0");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.zoom_mode(), ZoomMode::Fit);
        assert_eq!(m.pan(), gpui::Point::default());
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "Escape should close image viewer"
        );
    });
}

#[gpui::test]
fn test_image_viewer_modal_from_chat_message_and_external_mode(cx: &mut TestAppContext) {
    use crate::image_viewer::OpenImageViewerRequested;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let img = image::RgbaImage::from_pixel(800, 600, image::Rgba([210, 90, 60, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let chat_img_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1);
        bounds[0]
    });

    // Click submitted chat image -> opens fallback modal.
    cx.simulate_click(chat_img_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, cx| {
        let viewer = v
            .overlays
            .image_viewer
            .as_ref()
            .expect("chat image should open viewer");
        assert_eq!(viewer.read(cx).natural_size(), (800, 600));
    });

    // Clicking backdrop outside the image frame closes the modal.
    cx.simulate_click(gpui::point(px(16.), px(120.)), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "clicking backdrop should close viewer"
        );
    });

    // External mode emits OpenImageViewerRequested instead of opening local viewer.
    let captured: Arc<Mutex<Vec<OpenImageViewerRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = captured.clone();
    let _sub = cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_external_image_viewer(true, cx);
        });
        cx.subscribe(&view, move |_, ev: &OpenImageViewerRequested, _| {
            captured_ref.lock().expect("lock").push(ev.clone());
        })
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_click(chat_img_bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "external mode must not open local modal"
        );
    });
    let events = captured.lock().expect("lock");
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].width, events[0].height), (800, 600));
}

#[gpui::test]
fn test_double_clicking_inline_image_keeps_viewer_open(cx: &mut TestAppContext) {
    use crate::image_viewer::ZoomMode;
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let img = image::RgbaImage::from_pixel(1600, 1200, image::Rgba([80, 150, 220, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let (chat_img_bounds, stage_center) = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 1);
        let vp = window.viewport_size();
        (bounds[0], gpui::point(vp.width * 0.5, vp.height * 0.5))
    });

    // 1. Click 1 opens the viewer; Click 2 (click_count: 2) arrives over the newly mounted modal.
    // Even if Click 2 hits the backdrop (e.g. thumbnail outside centered image) or the image itself,
    // the modal must stay open at Fit zoom.
    cx.simulate_click(chat_img_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: gpui::point(px(16.), px(120.)),
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: gpui::point(px(16.), px(120.)),
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: stage_center,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: stage_center,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    cx.run_until_parked();

    let viewer = view.read_with(cx, |v, cx| {
        let modal = v
            .overlays
            .image_viewer
            .as_ref()
            .expect("double-clicking thumbnail must keep viewer open")
            .clone();
        assert_eq!(
            modal.read(cx).zoom_mode(),
            ZoomMode::Fit,
            "opening double-click must not toggle zoom on newly opened modal"
        );
        modal
    });

    // 2. An intentional double-click inside the open viewer (1st click + 2nd click) toggles 1:1/Fit zoom.
    cx.simulate_click(stage_center, gpui::Modifiers::default());
    cx.simulate_event(gpui::MouseDownEvent {
        position: stage_center,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: stage_center,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
    });
    viewer.read_with(cx, |m, _| {
        assert!(
            matches!(m.zoom_mode(), ZoomMode::Custom(_)),
            "intentional double-click on modal image should zoom"
        );
    });

    // 3. Single-click on backdrop still closes the viewer.
    cx.simulate_click(gpui::point(px(16.), px(120.)), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "single-click on backdrop should still close viewer"
        );
    });
}

#[gpui::test]
fn test_image_viewer_gallery_arrow_keys_and_buttons_in_chat(cx: &mut TestAppContext) {
    use crate::image_viewer::{OpenImageViewerRequested, ZoomMode};
    use crate::model::{AuthorRole, ChatBlockItem, ImageBlock, ListOp};
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    let make_png = |w: u32, h: u32, rgba: [u8; 4]| -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    };

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        let specs = [
            (
                101_u64,
                1,
                AuthorRole::User,
                640_u32,
                480_u32,
                [220, 60, 60, 255],
            ),
            (
                102_u64,
                2,
                AuthorRole::Agent,
                900_u32,
                500_u32,
                [60, 180, 90, 255],
            ),
            (
                103_u64,
                3,
                AuthorRole::User,
                1200_u32,
                800_u32,
                [60, 120, 220, 255],
            ),
        ];
        for (id, turn_id, author, w, h, color) in specs {
            let png = make_png(w, h, color);
            let image = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png));
            v.model.items.push(ChatBlockItem::image(
                id,
                turn_id,
                author,
                ImageBlock {
                    image: Some(image),
                    size: Some((w, h)),
                    ..Default::default()
                },
            ));
        }
        v.apply_ops(vec![ListOp::Reset(v.model.items.len())]);
        v
    });
    let cx = &mut cx;

    // Open the middle image (index 1) from the chat history.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_chat_image_viewer(102, Some(window), cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let viewer = view.read_with(cx, |v, _| {
        v.overlays
            .image_viewer
            .clone()
            .expect("viewer should be open")
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.image_count(), 3);
        assert_eq!(m.current_index(), 1);
        assert_eq!(m.natural_size(), (900, 500));
        assert_eq!(m.current_title(), Some("Agent image"));
        assert!(m.has_prev());
        assert!(m.has_next());
    });

    // Zoom in, pan, and copy before switching so we verify switching resets transient state.
    cx.simulate_keystrokes("=");
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    viewer.read_with(cx, |m, _| {
        assert!(matches!(m.zoom_mode(), ZoomMode::Custom(_)));
        assert!(m.is_copied());
    });

    // Right arrow -> next image (index 2), resetting zoom/pan/copied state.
    cx.simulate_keystrokes("right");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 2);
        assert_eq!(m.natural_size(), (1200, 800));
        assert_eq!(m.current_title(), Some("User image"));
        assert_eq!(m.zoom_mode(), ZoomMode::Fit);
        assert_eq!(m.pan(), gpui::Point::default());
        assert!(!m.is_copied());
        assert!(m.has_prev());
        assert!(!m.has_next());
    });

    // Pressing Right again at the end clamps cleanly on the last image.
    cx.simulate_keystrokes("right");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 2);
    });

    // Clicking disabled Next button must keep modal open on the last image.
    let next_bounds = cx
        .debug_bounds("image-viewer-next")
        .expect("next nav button bounds");
    cx.simulate_click(next_bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let modal = v
            .overlays
            .image_viewer
            .as_ref()
            .expect("clicking disabled next button must not close viewer");
        assert_eq!(modal.read(cx).current_index(), 2);
    });

    // Left arrow twice -> index 1 -> index 0.
    cx.simulate_keystrokes("left");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 1);
        assert_eq!(m.natural_size(), (900, 500));
    });
    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 0);
        assert_eq!(m.natural_size(), (640, 480));
        assert!(!m.has_prev());
        assert!(m.has_next());
    });

    // Clicking disabled Prev button must keep modal open on the first image.
    let prev_bounds = cx
        .debug_bounds("image-viewer-prev")
        .expect("prev nav button bounds");
    cx.simulate_click(prev_bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let modal = v
            .overlays
            .image_viewer
            .as_ref()
            .expect("clicking disabled prev button must not close viewer");
        assert_eq!(modal.read(cx).current_index(), 0);
    });

    // Clicking enabled Next button moves 0 -> 1, and enabled Prev moves 1 -> 0.
    let next_bounds = cx
        .debug_bounds("image-viewer-next")
        .expect("enabled next button bounds");
    cx.simulate_click(next_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 1);
    });

    let prev_bounds = cx
        .debug_bounds("image-viewer-prev")
        .expect("enabled prev button bounds");
    cx.simulate_click(prev_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 0);
    });

    // Escape closes the modal.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.overlays.image_viewer.is_none());
    });

    // External viewer mode forwards the full gallery and clicked index.
    let captured: Arc<Mutex<Vec<OpenImageViewerRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = captured.clone();
    let _sub = cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_external_image_viewer(true, cx);
        });
        cx.subscribe(&view, move |_, ev: &OpenImageViewerRequested, _| {
            captured_ref.lock().expect("lock").push(ev.clone());
        })
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_chat_image_viewer(103, Some(window), cx);
        });
    });
    cx.run_until_parked();
    let events = captured.lock().expect("lock");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].items.len(), 3);
    assert_eq!(events[0].current_index, 2);
    assert_eq!((events[0].width, events[0].height), (1200, 800));
}

#[gpui::test]
fn test_image_viewer_gallery_from_prompt_input_attachments(cx: &mut TestAppContext) {
    use std::io::Cursor;

    let make_png = |w: u32, h: u32, rgba: [u8; 4]| -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    };

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let png_first = make_png(400, 300, [200, 80, 70, 255]);
    let png_second = make_png(700, 500, [70, 140, 220, 255]);

    let first_bounds = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_first.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.insert_image_bytes(
                    png_second.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 2);
        bounds[0]
    });

    cx.simulate_click(first_bounds.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let viewer = view.read_with(cx, |v, _| {
        v.overlays
            .image_viewer
            .clone()
            .expect("viewer should open from prompt attachment")
    });
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.image_count(), 2);
        assert_eq!(m.current_index(), 0);
        assert_eq!(m.natural_size(), (400, 300));
    });

    cx.simulate_keystrokes("right");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 1);
        assert_eq!(m.natural_size(), (700, 500));
    });

    cx.simulate_keystrokes("left");
    viewer.read_with(cx, |m, _| {
        assert_eq!(m.current_index(), 0);
        assert_eq!(m.natural_size(), (400, 300));
    });
}

#[gpui::test]
fn test_inline_chat_image_zoom_gestures_and_pill_remeasure_chat_flow(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let img = image::RgbaImage::from_pixel(640, 480, image::Rgba([60, 140, 220, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // Seed several earlier messages so list is scrollable, plus an image and a following reply.
    let (img_item_id, follow_ix) = cx.update(|window, cx| {
        let res = view.update(cx, |v, cx| {
            let sid = SessionId::new("s-inline-zoom");
            for i in 0..8 {
                let (_, mut ops) =
                    v.model
                        .begin_user_parts_and_agent_turn(&[text_input::PromptPart::Text(format!(
                            "Earlier message #{i} with enough lines\nline 2\nline 3"
                        ))]);
                ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(format!("Earlier reply #{i}\nmore text\nthird line")),
                    ))),
                )));
                ops.extend(v.model.finish_acp_turn("end_turn"));
                v.apply_ops(ops);
            }

            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                sid,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Message below the image"),
                ))),
            ));
            v.apply_ops(ops);
            let finish_ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(finish_ops);
            let img_id = v
                .model
                .items
                .iter()
                .rev()
                .find(|b| b.kind() == crate::model::BlockKind::Image)
                .expect("image item")
                .id;
            let follow_ix = v.model.items.len() - 1;
            (img_id, follow_ix)
        });
        window.draw(cx).clear(cx);
        res
    });

    let (base_bounds, _follow_row_before) = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.refresh();
        window.draw(cx).clear(cx);
        let img_b = crate::inline_image::take_recorded_image_bounds()
            .pop()
            .expect("image bounds");
        let row_b = view
            .read(cx)
            .row_bounds(follow_ix)
            .expect("follow row bounds");
        (img_b, row_b)
    });

    // 1. Plain ScrollEvent over the image scrolls the chat list and does NOT zoom the image.
    let scroll_top_before = view.read_with(cx, |v, _| v.list_state.logical_scroll_top());
    crate::inline_image::clear_recorded_image_bounds();
    cx.simulate_event(gpui::ScrollEvent {
        position: base_bounds.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 2.0)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let after_plain_scroll = crate::inline_image::take_recorded_image_bounds()
            .pop()
            .expect("image bounds after plain scroll");
        assert!(
            (f32::from(after_plain_scroll.size.width) - f32::from(base_bounds.size.width)).abs()
                <= 1.0,
            "plain scroll must not zoom inline image"
        );
        let v = view.read(cx);
        assert!(
            (v.inline_image_zoom(img_item_id) - 1.0).abs() < 0.001,
            "plain scroll must keep zoom at 1.0"
        );
        assert_ne!(
            v.list_state.logical_scroll_top(),
            scroll_top_before,
            "plain scroll over image must scroll chat list"
        );
        // Scroll back to bottom so the image and following row are both in view.
        view.update(cx, |v, _| v.scroll_to_end());
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
    });

    let (img_before_zoom, follow_before_zoom) = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.refresh();
        window.draw(cx).clear(cx);
        (
            crate::inline_image::take_recorded_image_bounds()
                .pop()
                .expect("img bounds"),
            view.read(cx).row_bounds(follow_ix).expect("follow row"),
        )
    });

    // 2. Cmd+Scroll over the image zooms it in place and pushes the following message row down.
    crate::inline_image::clear_recorded_image_bounds();
    cx.simulate_event(gpui::ScrollEvent {
        position: img_before_zoom.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
        modifiers: gpui::Modifiers {
            platform: true,
            ..gpui::Modifiers::default()
        },
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    let (img_after_cmd_scroll, follow_after_cmd_scroll) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        (
            crate::inline_image::take_recorded_image_bounds()
                .pop()
                .expect("zoomed img bounds"),
            view.read(cx)
                .row_bounds(follow_ix)
                .expect("follow row after zoom"),
        )
    });

    assert!(
        img_after_cmd_scroll.size.width > img_before_zoom.size.width + px(20.),
        "Cmd+Scroll should widen inline image: before={:?}, after={:?}",
        img_before_zoom.size,
        img_after_cmd_scroll.size
    );
    assert!(
        img_after_cmd_scroll.size.height > img_before_zoom.size.height + px(15.),
        "Cmd+Scroll should heighten inline image: before={:?}, after={:?}",
        img_before_zoom.size,
        img_after_cmd_scroll.size
    );
    assert!(
        follow_after_cmd_scroll.origin.y > follow_before_zoom.origin.y + px(10.)
            || img_after_cmd_scroll.origin.y < img_before_zoom.origin.y - px(10.),
        "growing inline image should remeasure chat list layout cleanly"
    );

    // 3. Trackpad PinchEvent zooms further.
    let zoom_before_pinch = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    crate::inline_image::clear_recorded_image_bounds();
    cx.simulate_event(gpui::PinchEvent {
        position: img_after_cmd_scroll.center(),
        delta: 0.25,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    let img_after_pinch = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()
            .pop()
            .expect("pinched img bounds")
    });
    let zoom_after_pinch = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    assert!(zoom_after_pinch > zoom_before_pinch);

    // 4. Clicking the {pct}% reset pill restores 100% size without opening ImageViewerModal.
    let reset_pt = gpui::point(
        img_after_pinch.right() - px(44.),
        img_after_pinch.bottom() - px(17.),
    );
    crate::inline_image::clear_recorded_image_bounds();
    cx.simulate_click(reset_pt, gpui::Modifiers::default());
    cx.run_until_parked();
    let (img_after_reset, follow_row_after_reset) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        (
            crate::inline_image::take_recorded_image_bounds()
                .pop()
                .expect("reset img bounds"),
            view.read(cx)
                .row_bounds(follow_ix)
                .expect("follow row after reset"),
        )
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "zoom pill click must not open modal"
        );
        assert!(
            (v.inline_image_zoom(img_item_id) - 1.0).abs() < 0.001,
            "reset pill should restore zoom to 1.0"
        );
    });
    assert!(
        (f32::from(img_after_reset.size.width) - f32::from(base_bounds.size.width)).abs() <= 1.0,
        "reset should restore base image width: base={:?}, reset={:?}",
        base_bounds.size,
        img_after_reset.size
    );
    assert!(
        (f32::from(follow_row_after_reset.origin.y) - f32::from(follow_before_zoom.origin.y)).abs()
            <= 2.0,
        "reset should restore following row y: before={:?}, after={:?}",
        follow_before_zoom.origin.y,
        follow_row_after_reset.origin.y
    );

    // 4b. Hovering reveals pill and clicking + then - zooms in and snaps back to 1.0.
    let plus_pt = gpui::point(
        img_after_reset.right() - px(17.),
        img_after_reset.bottom() - px(17.),
    );
    cx.simulate_mouse_move(plus_pt, None, gpui::Modifiers::default());
    crate::inline_image::clear_recorded_image_bounds();
    cx.simulate_click(plus_pt, gpui::Modifiers::default());
    let img_after_plus = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()
            .pop()
            .expect("img bounds after +")
    });
    let zoom_after_plus = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    assert!(
        (zoom_after_plus - 1.25).abs() < 0.02,
        "+ pill click should step zoom to ~1.25, got {zoom_after_plus}"
    );
    assert!(img_after_plus.size.width > img_after_reset.size.width + px(20.));

    let minus_pt = gpui::point(
        img_after_plus.right() - px(74.),
        img_after_plus.bottom() - px(17.),
    );
    cx.simulate_mouse_move(minus_pt, None, gpui::Modifiers::default());
    crate::inline_image::clear_recorded_image_bounds();
    cx.simulate_click(minus_pt, gpui::Modifiers::default());
    let img_after_minus = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()
            .pop()
            .expect("img bounds after -")
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_none(),
            "pill buttons must not open modal"
        );
        assert!(
            (v.inline_image_zoom(img_item_id) - 1.0).abs() < 0.001,
            "- pill click from 1.25 should snap back to 1.0"
        );
    });
    let _ = img_after_minus;

    // 5. Clicking the image body still opens ImageViewerModal.
    cx.simulate_click(img_after_reset.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, cx| {
        let viewer = v
            .overlays
            .image_viewer
            .as_ref()
            .expect("image body click opens modal");
        assert_eq!(viewer.read(cx).natural_size(), (640, 480));
    });
}

#[gpui::test]
fn test_prompt_input_inline_image_zoom_grows_composer_without_opening_modal(
    cx: &mut TestAppContext,
) {
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let img = image::RgbaImage::from_pixel(400, 300, image::Rgba([90, 180, 120, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let (thumb_before, composer_h_before, img_id) = cx.update(|window, cx| {
        let img_id = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.images()[0].id
            })
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds()[0];
        let comp_h = view
            .read(cx)
            .row_bounds(0)
            .expect("composer row bounds")
            .size
            .height;
        (bounds, comp_h, img_id)
    });

    // 1. Pinch-to-zoom inside PromptInput enlarges the thumbnail and composer row without opening modal.
    cx.simulate_event(gpui::PinchEvent {
        position: thumb_before.center(),
        delta: 0.4,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    let (thumb_after_pinch, composer_h_after) = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds()[0];
        let comp_h = view
            .read(cx)
            .row_bounds(0)
            .expect("composer row bounds")
            .size
            .height;
        (bounds, comp_h)
    });

    assert!(
        thumb_after_pinch.size.width > thumb_before.size.width + px(30.),
        "pinch should grow prompt thumbnail: before={:?}, after={:?}",
        thumb_before.size,
        thumb_after_pinch.size
    );
    assert!(
        composer_h_after > composer_h_before + px(20.),
        "composer row should remeasure taller: before={composer_h_before:?}, after={composer_h_after:?}"
    );
    view.read_with(cx, |v, cx| {
        assert!(v.overlays.image_viewer.is_none());
        assert!(v.input_state.read(cx).image_zoom(img_id) > 1.2);
    });

    // 2. Clicking reset pill on prompt thumbnail restores 100% without opening modal.
    let reset_pt = gpui::point(
        thumb_after_pinch.right() - px(44.),
        thumb_after_pinch.bottom() - px(17.),
    );
    cx.simulate_click(reset_pt, gpui::Modifiers::default());
    cx.run_until_parked();
    let thumb_after_reset = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()[0]
    });
    view.read_with(cx, |v, cx| {
        assert!(v.overlays.image_viewer.is_none());
        assert!((v.input_state.read(cx).image_zoom(img_id) - 1.0).abs() < 0.001);
    });
    assert!(
        (f32::from(thumb_after_reset.size.width) - f32::from(thumb_before.size.width)).abs() <= 1.0
    );

    // 3. Clicking the thumbnail body still opens ImageViewerModal.
    cx.simulate_click(thumb_after_reset.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(v.overlays.image_viewer.is_some());
    });
}

#[gpui::test]
fn test_inline_image_zoom_pill_auto_hides_after_one_second(cx: &mut TestAppContext) {
    use std::io::Cursor;
    use std::time::Duration;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let img = image::RgbaImage::from_pixel(640, 480, image::Rgba([60, 140, 220, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // Seed one submitted chat image and one prompt-input image.
    let (chat_img_id, prompt_img_id) = cx.update(|window, cx| {
        let res = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
            });
            v.submit_input(cx);
            let chat_img_id = v
                .model
                .items
                .iter()
                .rev()
                .find(|b| b.kind() == crate::model::BlockKind::Image)
                .expect("chat image item")
                .id;
            let prompt_img_id = v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.images()[0].id
            });
            (chat_img_id, prompt_img_id)
        });
        window.draw(cx).clear(cx);
        res
    });

    let (chat_bounds, prompt_bounds) = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.refresh();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(
            bounds.len(),
            2,
            "expected chat image and prompt image bounds"
        );
        (bounds[0], bounds[1])
    });

    view.read_with(cx, |v, cx| {
        assert!(!v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(
            !v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 1. Pinch-to-zoom shows the pill immediately on both images.
    cx.simulate_event(gpui::PinchEvent {
        position: chat_bounds.center(),
        delta: 0.12,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.simulate_event(gpui::PinchEvent {
        position: prompt_bounds.center(),
        delta: 0.12,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    let (chat_bounds_after, prompt_bounds_after) = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 2);
        (bounds[0], bounds[1])
    });
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom(chat_img_id) > 1.1);
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(v.input_state.read(cx).image_zoom(prompt_img_id) > 1.1);
        assert!(
            v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 2. Before 1 second elapses (800ms), both pills remain visible.
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(
            v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 3. Another zoom resets the 1-second timer: 500ms later (1300ms after first zoom) still visible.
    cx.simulate_event(gpui::PinchEvent {
        position: chat_bounds_after.center(),
        delta: 0.1,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.simulate_event(gpui::PinchEvent {
        position: prompt_bounds_after.center(),
        delta: 0.1,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(
            v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 4. After 1 second without further zooming (+600ms => 1100ms since last zoom), pills hide while zoom stays applied.
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.inline_image_zoom(chat_img_id) > 1.18);
        assert!(!v.inline_image_zoom_pill_visible(chat_img_id));
        assert!(v.input_state.read(cx).image_zoom(prompt_img_id) > 1.18);
        assert!(
            !v.input_state
                .read(cx)
                .image_zoom_pill_visible(prompt_img_id)
        );
    });

    // 5. Explicit reset clears zoom and hides pill immediately.
    view.update(cx, |v, cx| {
        v.zoom_inline_image_by(chat_img_id, 1.1, 0.0, cx);
        assert!(v.inline_image_zoom_pill_visible(chat_img_id));
        v.reset_inline_image_zoom(chat_img_id, cx);
        assert!(!v.inline_image_zoom_pill_visible(chat_img_id));
        assert!((v.inline_image_zoom(chat_img_id) - 1.0).abs() < 0.001);

        v.input_state.update(cx, |input, cx| {
            input.zoom_image_by(prompt_img_id, 1.1, 0.0, cx);
            assert!(input.image_zoom_pill_visible(prompt_img_id));
            input.reset_image_zoom(prompt_img_id, cx);
            assert!(!input.image_zoom_pill_visible(prompt_img_id));
            assert!((input.image_zoom(prompt_img_id) - 1.0).abs() < 0.001);
        });
    });
}

#[gpui::test]
fn test_avatar_popover_constant_size_and_escape_handling(cx: &mut TestAppContext) {
    use crate::avatar_settings::{AvatarPopoverTab, MAX_AVATAR_SIZE, MIN_AVATAR_SIZE};

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    // 1. Focus the composer input first, populate agent profiles, and open the avatar popover.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let input_fh = v.input_state.read(cx).focus_handle(cx);
            window.focus(&input_fh, cx);
            v.avatars.available_profiles = vec![
                ("codex".to_string(), "Codex".to_string()),
                ("claude".to_string(), "Claude".to_string()),
            ];
            v.avatars.agent_id = "codex".to_string();
            v.open_avatar_popover_in_window(
                AvatarPopoverTab::UserAvatar,
                gpui::point(px(60.), px(60.)),
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    let user_bounds = cx
        .debug_bounds("avatar-settings-popover")
        .expect("avatar popover bounds on UserAvatar");
    let user_crop_bounds = cx
        .debug_bounds("avatar-crop-box")
        .expect("crop box bounds on UserAvatar");
    let user_choose_bounds = cx
        .debug_bounds("choose-image-btn")
        .expect("choose image bounds on UserAvatar");
    cx.update(|window, cx| {
        let v = view.read(cx);
        let pop = v.avatars.popover.as_ref().expect("popover open");
        assert!(pop.focus_handle.is_focused(window));
    });

    // 2. Switching to AgentAvatar keeps exact same popover size and crop/button Y positions,
    //    with the Agent Profile row placed below Choose Image.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let pop = v.avatars.popover.as_mut().expect("popover");
            pop.active_tab = AvatarPopoverTab::AgentAvatar;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let agent_bounds = cx
        .debug_bounds("avatar-settings-popover")
        .expect("avatar popover bounds on AgentAvatar");
    let agent_crop_bounds = cx
        .debug_bounds("avatar-crop-box")
        .expect("crop box bounds on AgentAvatar");
    let agent_choose_bounds = cx
        .debug_bounds("choose-image-btn")
        .expect("choose image bounds on AgentAvatar");
    let profile_bounds = cx
        .debug_bounds("avatar-profile-dropdown")
        .expect("profile dropdown bounds on AgentAvatar");
    assert_eq!(agent_bounds.size, user_bounds.size);
    assert_eq!(agent_crop_bounds, user_crop_bounds);
    assert_eq!(agent_choose_bounds.origin.y, user_choose_bounds.origin.y);
    assert!(
        profile_bounds.top() >= agent_choose_bounds.bottom(),
        "Agent Profile row must sit below Choose Image: profile={profile_bounds:?}, choose={agent_choose_bounds:?}"
    );
    assert!(
        profile_bounds.bottom() <= agent_bounds.bottom(),
        "Agent Profile row must stay inside popover: profile={profile_bounds:?}, popover={agent_bounds:?}"
    );

    // 3. Switching to ChatSizes at MIN and MAX avatar sizes keeps exact same size.
    for test_size in [MIN_AVATAR_SIZE, MAX_AVATAR_SIZE] {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                let pop = v.avatars.popover.as_mut().expect("popover");
                pop.active_tab = AvatarPopoverTab::ChatSizes;
                pop.avatar_size = test_size;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        let sizes_bounds = cx
            .debug_bounds("avatar-settings-popover")
            .expect("avatar popover bounds on ChatSizes");
        assert_eq!(sizes_bounds.size, user_bounds.size);
    }

    // 4. First Escape closes open profile dropdown menu without closing the popover.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.model.is_streaming = true;
            let pop = v.avatars.popover.as_mut().expect("popover");
            pop.active_tab = AvatarPopoverTab::AgentAvatar;
            pop.show_profile_menu = true;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let menu_bounds = cx
        .debug_bounds("avatar-profile-menu")
        .expect("profile menu bounds");
    assert!(
        menu_bounds.bottom() <= profile_bounds.top(),
        "profile menu should open upward above bottom profile row: menu={menu_bounds:?}, profile={profile_bounds:?}"
    );

    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("avatar-profile-menu").is_none());
    assert!(cx.debug_bounds("avatar-settings-popover").is_some());
    view.read_with(cx, |v, _| {
        let pop = v.avatars.popover.as_ref().expect("popover still open");
        assert!(!pop.show_profile_menu);
        assert!(v.model.is_streaming);
    });

    // 5. Second Escape closes the popover and restores previous focus without cancelling streaming.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("avatar-settings-popover").is_none());
    cx.update(|window, cx| {
        let v = view.read(cx);
        assert!(v.avatars.popover.is_none());
        assert!(v.model.is_streaming);
        assert!(v.input_state.read(cx).focus_handle(cx).is_focused(window));
    });
}

#[gpui::test]
fn test_prompt_input_zoom_persists_across_submit_and_queue(cx: &mut TestAppContext) {
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let img = image::RgbaImage::from_pixel(400, 300, image::Rgba([90, 180, 120, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    // 1. Insert two images in composer with distinct zooms (1.5x and 0.65x), then submit ->
    //    both chat images preserve their individual zooms and rendered widths.
    let (composer_bounds, zoom_1, zoom_2) = cx.update(|window, cx| {
        let (z1, z2) = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                let id1 = input.images()[0].id;
                let id2 = input.images()[1].id;
                input.zoom_image_by(id1, 1.5, 0.0, cx);
                input.zoom_image_by(id2, 0.65, 0.0, cx);
                (input.image_zoom(id1), input.image_zoom(id2))
            })
        });
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 2, "expected 2 composer image bounds");
        (bounds, z1, z2)
    });
    assert!((zoom_1 - 1.5).abs() < 0.01);
    assert!((zoom_2 - 0.65).abs() < 0.01);
    assert!(
        composer_bounds[0].size.width > px(550.),
        "first composer image should render zoomed (~600px): {:?}",
        composer_bounds[0].size
    );
    assert!(
        composer_bounds[1].size.width < px(280.),
        "second composer image should render zoomed out (~260px): {:?}",
        composer_bounds[1].size
    );

    let (chat_img_ids, chat_img_bounds) = cx.update(|window, cx| {
        let ids: Vec<u64> = view.update(cx, |v, cx| {
            v.submit_input(cx);
            v.model
                .items
                .iter()
                .filter(|b| b.kind() == crate::model::BlockKind::Image)
                .map(|b| b.id)
                .collect()
        });
        assert_eq!(ids.len(), 2, "expected 2 submitted chat image blocks");
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let bounds = crate::inline_image::take_recorded_image_bounds();
        assert_eq!(bounds.len(), 2, "expected 2 submitted chat image bounds");
        (ids, bounds)
    });
    view.read_with(cx, |v, _| {
        assert!(
            (v.inline_image_zoom(chat_img_ids[0]) - zoom_1).abs() < 0.01,
            "first chat image zoom must match ({zoom_1}), got {}",
            v.inline_image_zoom(chat_img_ids[0])
        );
        assert!(
            (v.inline_image_zoom(chat_img_ids[1]) - zoom_2).abs() < 0.01,
            "second chat image zoom must match ({zoom_2}), got {}",
            v.inline_image_zoom(chat_img_ids[1])
        );
    });
    assert!(
        (f32::from(chat_img_bounds[0].size.width) - f32::from(composer_bounds[0].size.width)).abs()
            <= 1.0,
        "first chat image width must match composer: composer={:?}, chat={:?}",
        composer_bounds[0].size,
        chat_img_bounds[0].size
    );
    assert!(
        (f32::from(chat_img_bounds[1].size.width) - f32::from(composer_bounds[1].size.width)).abs()
            <= 1.0,
        "second chat image width must match composer: composer={:?}, chat={:?}",
        composer_bounds[1].size,
        chat_img_bounds[1].size
    );

    // 2. While streaming, zoom another image in composer -> enqueue -> queued card & dispatched message keep zoom.
    let queued_zoom = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let z = v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                let img_id = input.images()[0].id;
                input.zoom_image_by(img_id, 1.35, 0.0, cx);
                input.image_zoom(img_id)
            });
            v.submit_input(cx);
            z
        })
    });
    assert!((queued_zoom - 1.35).abs() < 0.01);

    let dispatched_img_id = cx.update(|window, cx| {
        let queued_prompt_zoom = view.read_with(cx, |v, cx| {
            assert_eq!(v.queue.queued_prompts.len(), 1);
            let q_inp = v.queue.queued_prompts[0].input.read(cx);
            let q_id = q_inp.images()[0].id;
            q_inp.image_zoom(q_id)
        });
        assert!(
            (queued_prompt_zoom - queued_zoom).abs() < 0.01,
            "queued prompt image must keep zoom"
        );

        let img_id = view.update(cx, |v, cx| {
            let ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(ops);
            assert!(v.dispatch_next_queued_if_ready(cx));
            v.model
                .items
                .iter()
                .rev()
                .find(|b| b.kind() == crate::model::BlockKind::Image)
                .expect("dispatched queued chat image block")
                .id
        });
        window.draw(cx).clear(cx);
        img_id
    });
    view.read_with(cx, |v, _| {
        assert!(
            (v.inline_image_zoom(dispatched_img_id) - queued_zoom).abs() < 0.01,
            "dispatched queued chat image must preserve zoom ({queued_zoom}), got {}",
            v.inline_image_zoom(dispatched_img_id)
        );
    });
}

#[gpui::test]
fn test_no_false_edited_card_when_backend_reports_no_changes_after_git_diff_tool(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::chat_view::ReviewDiffsRequested;
    use crate::model::BlockKind;
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
        ToolCall, ToolCallContent, ToolCallId, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
        ToolCallUpdateFields, ToolKind,
    };
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct CleanGitTurnBackend;

    impl TurnDiffBackend for CleanGitTurnBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(1u64))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            None
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let temp_dir = std::env::temp_dir().join(format!(
        "aera-no-false-card-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::create_dir_all(&temp_dir);

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let backend: Arc<dyn TurnDiffBackend> = Arc::new(CleanGitTurnBackend);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_turn_diff_backend(Some(backend))
            .with_working_dir(Some(temp_dir.clone()));
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let review_events: Arc<Mutex<Vec<ReviewDiffsRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let review_sub = review_events.clone();

    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &ReviewDiffsRequested, _| {
            review_sub.lock().expect("lock").push(ev.clone());
        })
        .detach();

        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("check what changed", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    let git_diff_stdout = "\
diff --git a/src/remote_acp.rs b/src/remote_acp.rs
--- a/src/remote_acp.rs
+++ b/src/remote_acp.rs
@@ -1,2 +1,2 @@
-use crate::old_url;
+use crate::default_release_base_url;
-release_base_url: None,
+release_base_url: Some(default_release_base_url()),
";

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-no-false-card");
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new(ToolCallId::new("tc-diff"), "git diff")
                            .kind(ToolKind::Execute)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        ToolCallId::new("tc-diff"),
                        ToolCallUpdateFields::new()
                            .status(ToolCallStatus::Completed)
                            .raw_output(serde_json::json!({ "output": git_diff_stdout }))
                            .content(vec![ToolCallContent::Content(
                                agent_client_protocol::v1::schema::Content::new(
                                    ContentBlock::Text(TextContent::new(git_diff_stdout)),
                                ),
                            )]),
                    )),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new(ToolCallId::new("tc-read"), "Read src/remote_acp.rs")
                            .kind(ToolKind::Read)
                            .status(ToolCallStatus::Completed)
                            .locations(vec![ToolCallLocation::new("src/remote_acp.rs")])
                            .raw_output(serde_json::json!({
                                "path": "src/remote_acp.rs",
                                "content": "pub fn connect() {}\n"
                            })),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("No edits made."),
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
    cx.run_until_parked();

    view.read_with(cx, |v, _| {
        assert!(
            !v.model
                .items
                .iter()
                .any(|b| b.kind() == BlockKind::EditedFiles),
            "false EditedFiles card must not appear when backend found 0 changes"
        );
    });
    assert!(
        review_events.lock().expect("lock").is_empty(),
        "no ReviewDiffsRequested should be emitted for read/git-diff-only turn"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_read_only_tools_skip_compute_summary_and_external_watcher_drives_live_diff(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        SessionId, SessionNotification, SessionUpdate, ToolCall, ToolCallId, ToolCallStatus,
        ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingBackend {
        compute_calls: Arc<AtomicUsize>,
    }

    impl TurnDiffBackend for CountingBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(1u64))
        }

        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            self.compute_calls.fetch_add(1, Ordering::SeqCst);
            None
        }

        fn revert_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }

        fn restore_turn(
            &self,
            _working_dir: Option<&Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let temp_dir = std::env::temp_dir().join(format!(
        "aera-watcher-gate-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::create_dir_all(&temp_dir);

    let compute_calls = Arc::new(AtomicUsize::new(0));
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();
    let backend: Arc<dyn TurnDiffBackend> = Arc::new(CountingBackend {
        compute_calls: compute_calls.clone(),
    });

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx)
            .with_turn_diff_backend(Some(backend))
            .with_working_dir(Some(temp_dir.clone()))
            .with_watched_root(Some(temp_dir.clone()));
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    // Turn 1: Read + Search tools only -> 0 compute_summary calls even at TurnFinished.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("read files", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-watcher-gate");
            for (id, kind) in [("tc-r", ToolKind::Read), ("tc-s", ToolKind::Search)] {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::ToolCall(
                            ToolCall::new(ToolCallId::new(id), id)
                                .kind(kind)
                                .status(ToolCallStatus::Completed),
                        ),
                    )),
                    cx,
                );
            }
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        compute_calls.load(Ordering::SeqCst),
        0,
        "read/search-only turn must never invoke compute_summary"
    );

    // Turn 2: Mutating tools with external watcher active -> tool events don't trigger live diff;
    // watcher event triggers once, and TurnFinished triggers once.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state
                .update(cx, |inp, cx| inp.set_value("edit file", cx));
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(AcpCommand::SendPrompt(_))
    ));

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = SessionId::new("s-watcher-gate");
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new(ToolCallId::new("tc-exec"), "cargo fmt")
                            .kind(ToolKind::Execute)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        ToolCallId::new("tc-exec"),
                        ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
                    )),
                )),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        compute_calls.load(Ordering::SeqCst),
        0,
        "tool events must not spawn live compute_summary while external watcher is active"
    );

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.notify_working_tree_changed(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        compute_calls.load(Ordering::SeqCst),
        1,
        "watcher notification must trigger live compute_summary"
    );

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
    });
    cx.run_until_parked();
    assert_eq!(
        compute_calls.load(Ordering::SeqCst),
        2,
        "TurnFinished must run exactly one final compute_summary"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_avatar_left_click_opens_context_menu_with_timestamp_and_avatar_settings(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton};

    use crate::AuthorRole;
    use crate::avatar_settings::AvatarPopoverTab;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        let reset = v.model.clear_for_replay();
        v.apply_ops(vec![reset]);
        v
    });
    let cx = &mut cx;

    let (user_turn_id, agent_turn_id, user_avatar_center, agent_avatar_center) =
        cx.update(|window, cx| {
            let (user_tid, agent_tid, av) = view.update(cx, |v, cx| {
                let sid = agent_client_protocol::v1::schema::SessionId::new("s-avatar-ctx");
                let (_, mut ops) = v.model.begin_user_and_agent_turn("hello avatar menu");
                ops.extend(v.model.apply_acp_notification(
                    agent_client_protocol::v1::schema::SessionNotification::new(
                        sid,
                        agent_client_protocol::v1::schema::SessionUpdate::AgentMessageChunk(
                            agent_client_protocol::v1::schema::ContentChunk::new(
                                agent_client_protocol::v1::schema::ContentBlock::Text(
                                    agent_client_protocol::v1::schema::TextContent::new(
                                        "agent reply text",
                                    ),
                                ),
                            ),
                        ),
                    ),
                ));
                ops.extend(v.model.finish_acp_turn("Done"));
                v.apply_ops(ops);
                v.list_state.scroll_to_reveal_item(0);
                let user_tid = v
                    .model
                    .items
                    .iter()
                    .find(|b| b.author == AuthorRole::User)
                    .map(|b| b.turn_id)
                    .expect("user turn");
                let agent_tid = v
                    .model
                    .items
                    .iter()
                    .find(|b| b.author == AuthorRole::Agent)
                    .map(|b| b.turn_id)
                    .expect("agent turn");
                cx.notify();
                (user_tid, agent_tid, v.avatars.size)
            });
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            let (user_center, agent_center) = {
                let v = view.read(cx);
                let bounds = v.selection_state.rendered_row_bounds.borrow();
                let user_row = bounds
                    .iter()
                    .find(|(idx, _)| *idx == 0)
                    .map(|(_, b)| *b)
                    .expect("user row bounds");
                let agent_row = bounds
                    .iter()
                    .find(|(idx, _)| *idx == 1)
                    .map(|(_, b)| *b)
                    .expect("agent row bounds");
                (
                    gpui::point(
                        user_row.origin.x + px(18.0 + av * 0.5),
                        user_row.origin.y + px(14.0 + av * 0.5),
                    ),
                    gpui::point(
                        agent_row.origin.x + px(18.0 + av * 0.5),
                        agent_row.origin.y + px(av * 0.5),
                    ),
                )
            };
            (user_tid, agent_tid, user_center, agent_center)
        });

    assert_eq!(user_turn_id, 1);
    assert_eq!(agent_turn_id, 2);

    // 1. Left-clicking the user avatar opens the context menu (NOT the avatar popover directly),
    //    showing both Avatar Settings and the message timestamp row.
    cx.simulate_mouse_down(user_avatar_center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(user_avatar_center, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .checkpoint_menu
            .as_ref()
            .expect("avatar left-click should open context menu");
        assert_eq!(menu.turn_id, Some(user_turn_id));
        assert_eq!(menu.role, AuthorRole::User);
        assert!(
            v.avatars.popover.is_none(),
            "avatar left-click must not open avatar popover directly"
        );
    });
    assert!(
        cx.debug_bounds("checkpoint-menu-popover").is_some(),
        "context menu popover should render"
    );
    assert!(
        cx.debug_bounds("checkpoint-menu-timestamp").is_some(),
        "message timestamp row should render in context menu"
    );
    let avatar_settings_bounds = cx
        .debug_bounds("checkpoint-menu-avatar-settings")
        .expect("Avatar Settings item should render");

    // 2. Clicking Avatar Settings closes the context menu and opens the avatar popover on UserAvatar.
    let settings_center = avatar_settings_bounds.center();
    cx.simulate_mouse_down(settings_center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(settings_center, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
        let pop = v
            .avatars
            .popover
            .as_ref()
            .expect("Avatar Settings should open avatar popover");
        assert_eq!(pop.active_tab, AvatarPopoverTab::UserAvatar);
    });

    // Dismiss avatar popover with Escape.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(view.read(cx).avatars.popover.is_none());
    });

    // 3. Left-clicking the agent avatar opens the context menu for the agent turn,
    //    and Avatar Settings opens on AgentAvatar.
    cx.simulate_mouse_down(agent_avatar_center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(agent_avatar_center, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let menu = v
            .overlays
            .checkpoint_menu
            .as_ref()
            .expect("agent avatar click should open context menu");
        assert_eq!(menu.turn_id, Some(agent_turn_id));
        assert_eq!(menu.role, AuthorRole::Agent);
    });
    assert!(
        cx.debug_bounds("checkpoint-menu-timestamp").is_some(),
        "agent message timestamp row should render"
    );
    let agent_settings_center = cx
        .debug_bounds("checkpoint-menu-avatar-settings")
        .expect("Avatar Settings item on agent menu")
        .center();
    cx.simulate_mouse_down(
        agent_settings_center,
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        agent_settings_center,
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(v.overlays.checkpoint_menu.is_none());
        let pop = v
            .avatars
            .popover
            .as_ref()
            .expect("Avatar Settings should open avatar popover on AgentAvatar");
        assert_eq!(pop.active_tab, AvatarPopoverTab::AgentAvatar);
    });
}

#[gpui::test]
fn test_think_tool_call_and_thought_block_render_in_multibuffer(cx: &mut TestAppContext) {
    use crate::model::{
        AuthorRole, BlockPayload, ChatBlockItem, ChatSessionModel, ListOp, ThoughtBlock, ToolBadge,
        ToolCallBlock, ToolStatus,
    };

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;
    let (think_tool_id, legacy_thought_id) = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            let mut model = ChatSessionModel::default();
            let mut think_tool = ChatBlockItem::tool_call(
                1001,
                1,
                ToolCallBlock {
                    tool_id: "think-1".into(),
                    badge: ToolBadge::Think,
                    status: ToolStatus::Completed,
                    title: "Inspecting diff".into(),
                    file_path: None,
                    detail: "Line one of reasoning\nLine two of reasoning".to_string(),
                    diffs: Vec::new(),
                    body_blob: None,
                    content_revision: 1,
                },
            )
            .with_expanded(true);
            think_tool.is_first_in_turn = true;
            let legacy_thought = ChatBlockItem::new(
                1002,
                1,
                AuthorRole::Agent,
                BlockPayload::Thought(Box::new(ThoughtBlock {
                    title: "Legacy thought".into(),
                    detail: "Legacy thought body".into(),
                })),
            )
            .with_expanded(true);
            model.items = vec![think_tool, legacy_thought];
            let count = model.items.len();
            v.model = model;
            v.apply_ops(vec![ListOp::Reset(count)]);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        (1001u64, 1002u64)
    });

    cx.update(|_, cx| {
        let v = view.read(cx);
        let cache = v.render_cache.tool_multibuffers.borrow();

        let (_, think_mb) = cache
            .get(&think_tool_id)
            .expect("Think tool call should render inside MultiBufferView");
        let think_dm = &think_mb.read(cx).display_map;
        assert_eq!(think_dm.total_display_lines(), 2);
        let think_buf = think_dm
            .multi_buffer
            .buffer_for_path("thought.txt")
            .expect("thought.txt buffer for Think tool call");
        assert_eq!(think_buf.line(0), Some("Line one of reasoning"));
        assert_eq!(think_buf.line(1), Some("Line two of reasoning"));

        let (_, legacy_mb) = cache
            .get(&legacy_thought_id)
            .expect("Legacy Thought block should render inside MultiBufferView");
        let legacy_dm = &legacy_mb.read(cx).display_map;
        assert_eq!(legacy_dm.total_display_lines(), 1);
        let legacy_buf = legacy_dm
            .multi_buffer
            .buffer_for_path("thought.txt")
            .expect("thought.txt buffer for legacy Thought block");
        assert_eq!(legacy_buf.line(0), Some("Legacy thought body"));
    });
}

#[gpui::test]
fn test_markdown_local_jpeg_renders_and_opens_image_viewer(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);

    let dir = std::env::temp_dir().join(format!(
        "aera-md-img-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let img_path = dir.join("silhouette.jpg");
    let rgb = image::RgbImage::from_pixel(320, 200, image::Rgb([20, 40, 80]));
    let mut jpg_bytes = Vec::new();
    rgb.write_to(&mut Cursor::new(&mut jpg_bytes), image::ImageFormat::Jpeg)
        .expect("encode jpeg");
    std::fs::write(&img_path, &jpg_bytes).expect("write jpeg");

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let md = format!("Готово:\n\n![Силуэт в темноте]({})\n", img_path.display());
    view.update(cx, |v, _| {
        let sid = SessionId::new("s-md-img");
        let ops = v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(md),
            ))),
        ));
        v.apply_ops(ops);
        let finish_ops = v.model.finish_acp_turn("end_turn");
        v.apply_ops(finish_ops);
    });

    // First draw triggers background load; after run_until_parked, next draw paints the image.
    cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let bounds = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.refresh();
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()
    });

    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        bounds.len(),
        1,
        "markdown JPEG should paint as an inline image"
    );
    assert!(f32::from(bounds[0].size.width) > 100.0);
    assert!(f32::from(bounds[0].size.height) > 50.0);

    // Zooming the markdown image updates its rendered size, persists in ImageBlock.zoom,
    // participates in the chat image gallery, and resets cleanly back to 100%.
    let img_item_id = view.read_with(cx, |v, _| {
        let item = v
            .model
            .items
            .iter()
            .find(|it| it.kind() == crate::model::BlockKind::Image)
            .expect("markdown image item should be a first-class BlockKind::Image");
        let img = item.as_image().expect("image payload");
        assert!(
            img.image.is_some(),
            "loaded bitmap should hydrate ImageBlock"
        );
        assert_eq!(img.alt.as_deref(), Some("Силуэт в темноте"));
        item.id
    });
    view.update(cx, |v, cx| {
        v.zoom_inline_image_by(
            img_item_id,
            crate::inline_image::INLINE_ZOOM_STEP,
            crate::inline_image::INLINE_ZOOM_SNAP_CLICK,
            cx,
        );
    });
    let zoomed_bounds = cx.update(|window, cx| {
        crate::inline_image::clear_recorded_image_bounds();
        window.refresh();
        window.draw(cx).clear(cx);
        crate::inline_image::take_recorded_image_bounds()
    });
    assert_eq!(zoomed_bounds.len(), 1);
    assert!(
        f32::from(zoomed_bounds[0].size.width) > f32::from(bounds[0].size.width) + 1.0,
        "zoomed markdown image should grow ({:?} -> {:?})",
        bounds[0].size,
        zoomed_bounds[0].size
    );
    view.read_with(cx, |v, _| {
        let persisted_zoom = v
            .model
            .items
            .iter()
            .find(|it| it.id == img_item_id)
            .and_then(|it| it.as_image())
            .and_then(|img| img.zoom);
        assert!(
            persisted_zoom.is_some_and(|z| z > 1.05),
            "markdown image zoom should be stored on ImageBlock for persistence"
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_chat_image_viewer(img_item_id, Some(window), cx);
        });
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.overlays.image_viewer.is_some(),
            "markdown image should participate in chat gallery ImageViewerModal"
        );
    });
    view.update(cx, |v, cx| {
        v.reset_inline_image_zoom(img_item_id, cx);
    });
    let reset_zoom = view.read_with(cx, |v, _| v.inline_image_zoom(img_item_id));
    assert!((reset_zoom - 1.0).abs() < 0.001);
}

#[gpui::test]
fn test_inline_image_zoom_while_streaming_does_not_scroll_to_tail_or_jump_avatar(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    // Resize window so the initial 100% image + short streaming reply fits comfortably
    // (`is_top_aligned == true`), while zooming the image in overflows the viewport height.
    cx.simulate_resize(gpui::size(px(1000.), px(620.)));

    let img = image::RgbaImage::from_pixel(1200, 750, image::Rgba([60, 140, 220, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    let img_item_id = cx.update(|window, cx| {
        let img_id = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.insert_text_at_cursor("question below screenshot", cx);
            });
            v.submit_input(cx);
            // Keep the agent turn actively streaming (like "Working 10s...").
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                SessionId::new("s-zoom-stream"),
                SessionUpdate::AgentThoughtChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Thinking while user zooms image"),
                ))),
            ));
            v.apply_ops(ops);
            assert!(v.model.is_streaming);
            v.model
                .items
                .iter()
                .find(|b| b.kind() == crate::model::BlockKind::Image)
                .expect("image item")
                .id
        });
        window.draw(cx).clear(cx);
        img_id
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.scroll.is_top_aligned,
            "initial short streaming chat should fit in viewport (top-aligned)"
        );
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds");
        assert!((f32::from(row0.origin.y - vp.origin.y)).abs() < 1.0);
        assert!(!v.scroll.last_render_sticky.is_sticking);
    });

    // Zoom image IN so total content height overflows the viewport while agent is streaming.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.zoom_inline_image_by(img_item_id, 2.0, 0.0, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.list_state.max_offset_for_scrollbar().y > px(10.),
            "zoomed image should overflow viewport height"
        );
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds after overflow");
        assert!(
            (f32::from(row0.origin.y - vp.origin.y)).abs() < 1.0,
            "zooming an inline image while streaming must not yank row 0 upward to tail (row0={:?}, vp={:?})",
            row0.origin.y,
            vp.origin.y
        );
        assert!(
            !v.scroll.last_render_sticky.is_sticking,
            "avatar must remain inline at top instead of jumping into sticky mode"
        );
        assert_eq!(v.scroll.last_render_sticky, v.compute_sticky_avatar());
    });

    // Reset zoom back to 100%: row 0 and avatar must stay steady with zero jump.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.reset_inline_image_zoom(img_item_id, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds after reset");
        assert!((f32::from(row0.origin.y - vp.origin.y)).abs() < 1.0);
        assert!(!v.scroll.last_render_sticky.is_sticking);
        assert_eq!(v.scroll.last_render_sticky, v.compute_sticky_avatar());
    });
}

#[gpui::test]
fn test_sticky_avatar_updates_same_frame_on_inline_image_zoom_overflow_and_underflow(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![crate::model::ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    // Choose a viewport height where the conversation slightly overflows at 1.0x
    // (`max_offset ~ 1-4px`, so `inline_y = row0_y + 14px >= 8px`, not sticking yet),
    // and zooming the image in pushes row 0 above `sticky_top` (`inline_y < 8px`) in one frame.
    let img = image::RgbaImage::from_pixel(1200, 750, image::Rgba([80, 160, 200, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode png");

    cx.simulate_resize(gpui::size(px(1000.), px(520.)));

    let img_item_id = cx.update(|window, cx| {
        let img_id = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.insert_text_at_cursor("caption line 1\ncaption line 2", cx);
            });
            v.submit_input(cx);
            let ops = v.model.apply_acp_notification(SessionNotification::new(
                SessionId::new("s-sticky-sync"),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("Reply line 1\nReply line 2\nReply line 3\nReply line 4"),
                ))),
            ));
            v.apply_ops(ops);
            let finish_ops = v.model.finish_acp_turn("end_turn");
            v.apply_ops(finish_ops);
            v.model
                .items
                .iter()
                .find(|b| b.kind() == crate::model::BlockKind::Image)
                .expect("image item")
                .id
        });
        window.draw(cx).clear(cx);
        img_id
    });
    cx.run_until_parked();

    // Measure natural total height at 1.0x, then set viewport height to `total_h - 2px`
    // so the list is bottom-pinned (`alignment == Bottom`, `scroll_anchor == None`) with
    // row 0 at `y = -2px` -> `inline_y = 12px >= sticky_top (8px)` (non-sticky).
    let total_h = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let composer_b = v
            .row_bounds(v.model.items.len())
            .expect("composer row bounds");
        let row0_b = v.row_bounds(0).expect("row 0 bounds");
        let content_h = f32::from(composer_b.bottom() - row0_b.top());
        let chrome_h = f32::from(window.viewport_size().height - vp.size.height);
        content_h + chrome_h
    });
    cx.simulate_resize(gpui::size(px(1000.), px((total_h - 2.0).max(200.0))));
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.scroll_to_end();
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds before zoom");
        let inline_y = row0.origin.y - vp.origin.y + px(14.);
        assert!(
            !v.scroll.is_top_aligned && inline_y >= px(8.),
            "setup requires bottom-pinned list with inline_y >= 8px (is_top_aligned={}, inline_y={inline_y:?})",
            v.scroll.is_top_aligned
        );
        assert!(!v.scroll.last_render_sticky.is_sticking);
    });

    // Frame 1 of zoom IN (single draw, no follow-up notify):
    // ChatList shifts row 0 upward past sticky_top; sticky overlay + InlineAvatarSlot
    // must flip in lockstep on THIS exact frame (zero 1-frame avatar jump above 8px).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.zoom_inline_image_by(img_item_id, 1.5, 0.0, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds on zoom frame 1");
        let inline_y = row0.origin.y - vp.origin.y + px(14.);
        assert!(
            inline_y < px(8.),
            "zoomed image should push row 0 inline_y below sticky_top on frame 1 (got {inline_y:?})"
        );
        let post_sticky = v.compute_sticky_avatar();
        assert!(post_sticky.is_sticking);
        assert_eq!(
            v.scroll.last_render_sticky, post_sticky,
            "sticky avatar must engage on frame 1 with zero lag"
        );
        assert_eq!(
            *v.scroll.frame_sticky.borrow(),
            post_sticky,
            "InlineAvatarSlot must observe updated sticky state before paint on frame 1"
        );
    });

    // Frame 1 of zoom reset (single draw, no follow-up notify):
    // Row 0 drops back below sticky_top; sticky overlay must disengage and InlineAvatarSlot
    // must resume painting the inline avatar on THIS exact frame.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.reset_inline_image_zoom(img_item_id, cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let vp = v.list_state.viewport_bounds();
        let row0 = v.row_bounds(0).expect("row 0 bounds on reset frame 1");
        let inline_y = row0.origin.y - vp.origin.y + px(14.);
        assert!(
            inline_y >= px(8.),
            "resetting image zoom should restore inline_y >= sticky_top on frame 1 (got {inline_y:?})"
        );
        let post_sticky = v.compute_sticky_avatar();
        assert!(!post_sticky.is_sticking);
        assert_eq!(
            v.scroll.last_render_sticky, post_sticky,
            "sticky avatar must disengage on frame 1 with zero lag"
        );
        assert_eq!(
            *v.scroll.frame_sticky.borrow(),
            post_sticky,
            "InlineAvatarSlot must resume painting inline avatar on frame 1"
        );
    });
}
