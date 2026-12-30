use std::collections::BTreeMap;
use std::sync::Mutex;

use gpui::TestAppContext;

use super::*;

#[gpui::test]
fn two_panels_on_one_store_can_open_different_sessions(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (left_panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    let right_panel = window.update(|_, cx| cx.new(|cx| AgentPanel::new(store.clone(), cx)));

    window.update(|window, cx| {
        left_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        right_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
    });

    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(store.read(cx).sessions().len(), 2);
        let left_id = left_panel.read(cx).active_session_id();
        let right_id = right_panel.read(cx).active_session_id();
        assert!(left_id.is_some());
        assert!(right_id.is_some());
        assert_ne!(left_id, right_id);

        // Closing the left session resets only the left panel back to the picker.
        let id_to_close = left_id.expect("left session id");
        left_panel.update(cx, |panel, cx| panel.close_session(id_to_close, cx));
    });

    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(store.read(cx).sessions().len(), 1);
        assert!(!left_panel.read(cx).is_in_session());
        assert!(right_panel.read(cx).is_in_session());
    });
}

#[gpui::test]
fn header_controls_and_new_session_like_work(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
    });

    let first_id = window.update(|window, cx| {
        let id = {
            let p = panel.read(cx);
            let t = ChatTheme::vesper();
            assert!(p.render_header_selector(t.accent, t.dim, cx).is_some());
            p.active_session_id().expect("active session")
        };
        let session = store.read(cx).get(id).expect("session");
        let chat = session.chat.clone();
        assert_eq!(
            chat.read(cx).model.context_usage.map(|u| u.percentage()),
            Some(72)
        );
        assert!(!chat.read(cx).can_send(cx));

        chat.update(cx, |chat, cx| {
            chat.input_state.update(cx, |input, cx| {
                input.set_value("hello", cx);
            });
        });
        assert!(chat.read(cx).can_send(cx));

        chat.update(cx, super::super::chat_view::ChatView::submit_input);
        assert!(chat.read(cx).model.is_streaming);
        assert_eq!(
            chat.read(cx).model.context_usage.map(|u| u.percentage()),
            Some(76)
        );

        chat.update(cx, super::super::chat_view::ChatView::cancel_turn);
        assert!(!chat.read(cx).model.is_streaming);

        panel.update(cx, |panel, cx| panel.start_new_session_like(id, window, cx));
        id
    });
    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(store.read(cx).sessions().len(), 2);
        let second_id = panel.read(cx).active_session_id().expect("second session");
        assert_ne!(first_id, second_id);
    });
}

#[gpui::test]
fn restores_and_persists_profile_and_mock_config_settings(cx: &mut TestAppContext) {
    use std::sync::Arc;

    cx.update(crate::init);

    let saved_writes = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
    let writes_handle = Arc::clone(&saved_writes);

    let mut initial = BTreeMap::new();
    initial.insert(
        "profile:claude-acp".to_string(),
        "claude-acp--work".to_string(),
    );
    initial.insert(
        "config:mock:model".to_string(),
        "claude-sonnet-5.5".to_string(),
    );
    initial.insert(
        "config:mock:reasoning_effort".to_string(),
        "medium".to_string(),
    );

    let store = cx.new(|cx| {
        AgentSessionStore::new_with_settings(
            initial,
            move |key, value| {
                if let Ok(mut guard) = writes_handle.lock() {
                    guard.insert(key.to_string(), value.to_string());
                }
            },
            cx,
        )
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let session_id = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("mock session")
    });

    cx.update(|cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        let model_opt = chat
            .read(cx)
            .model
            .config_options
            .iter()
            .find(|opt| opt.id == "model")
            .expect("model option");
        assert_eq!(model_opt.current_value, "claude-sonnet-5.5");

        let effort_opt = chat
            .read(cx)
            .model
            .config_options
            .iter()
            .find(|opt| opt.id == "reasoning_effort")
            .expect("reasoning_effort option");
        assert_eq!(effort_opt.current_value, "medium");

        store.update(cx, |store, cx| {
            store.select_profile("codex-acp", "codex-acp--personal", cx);
        });
    });

    cx.run_until_parked();

    let writes = saved_writes.lock().expect("lock writes");
    assert_eq!(
        writes.get("profile:codex-acp").map(String::as_str),
        Some("codex-acp--personal")
    );
}

#[gpui::test]
fn running_sessions_list_scrolls_independently_of_empty_picker(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    window.simulate_resize(gpui::size(px(1024.), px(768.)));
    window.run_frame();

    window.update(|window, cx| {
        for _ in 0..5 {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        }
        panel.update(cx, |panel, cx| {
            panel.active_session = None;
            cx.notify();
        });
    });

    window.run_until_parked_with_frame();

    let max_y = panel.read_with(window, |panel, _| panel.empty_scroll.max_offset().y);
    window.update(|_, cx| {
        panel
            .read(cx)
            .empty_scroll
            .set_offset(gpui::point(px(0.), px(-40.)));
    });
    window.run_frame();
    let offset_y_after_scroll = panel.read_with(window, |panel, _| panel.empty_scroll.offset().y);

    assert!(
        max_y > px(0.),
        "expected running sessions list to overflow: {max_y:?}"
    );
    assert!(
        offset_y_after_scroll < px(0.),
        "expected running sessions scroll offset to persist: {offset_y_after_scroll:?}"
    );
}

#[gpui::test]
fn sessions_sorted_by_recent_activity(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let (first_id, second_id) = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let first_id = panel.read(cx).active_session_id().expect("first");
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let second_id = panel.read(cx).active_session_id().expect("second");
        (first_id, second_id)
    });

    cx.run_until_parked();

    cx.update(|cx| {
        let ordered: Vec<usize> = store
            .read(cx)
            .sessions_by_recent()
            .iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ordered, vec![second_id, first_id]);

        // Send a new message in the first (older) session; it should move to the top.
        let chat = store
            .read(cx)
            .get(first_id)
            .expect("first session")
            .chat
            .clone();
        chat.update(cx, |chat, cx| {
            chat.input_state.update(cx, |input, cx| {
                input.set_value("new prompt", cx);
            });
            chat.submit_input(cx);
        });
    });

    cx.run_until_parked();

    cx.update(|cx| {
        let ordered: Vec<usize> = store
            .read(cx)
            .sessions_by_recent()
            .iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ordered, vec![first_id, second_id]);
    });
}

#[gpui::test]
fn saved_session_close_and_delete_require_two_clicks(cx: &mut TestAppContext) {
    use std::sync::Arc;

    cx.update(crate::init);

    let saved_store = Arc::new(std::sync::Mutex::new(Vec::<SavedAgentSession>::new()));
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_search = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| {
                    saved_for_load
                        .lock()
                        .expect("load")
                        .iter()
                        .map(|rec| {
                            let mut meta = rec.clone();
                            meta.items_json = String::new();
                            meta
                        })
                        .collect()
                }),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(move |_, query| {
                    saved_for_search
                        .lock()
                        .expect("search_snippets")
                        .iter()
                        .filter_map(|x| {
                            crate::model::extract_search_snippet(&x.items_json, query)
                                .map(|snip| (x.id.clone(), snip))
                        })
                        .collect()
                }),
                save: Arc::new(move |payload| {
                    let rec = payload.into_saved_session();
                    let mut guard = saved_for_save.lock().expect("save");
                    guard.retain(|x| x.id != rec.id);
                    guard.insert(0, rec);
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    // Start a session and send a message so it is persisted as both running and saved.
    let (running_id, persistent_id) = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let running_id = panel.read(cx).active_session_id().expect("running id");
        let chat = store.read(cx).get(running_id).expect("sess").chat.clone();
        chat.update(cx, |chat, cx| {
            chat.input_state
                .update(cx, |input, cx| input.set_value("hello", cx));
            chat.submit_input(cx);
            chat.cancel_turn(cx);
        });
        let persistent_id = store
            .read(cx)
            .get(running_id)
            .and_then(|s| s.persistent_id.clone())
            .expect("persistent_id");
        panel.update(cx, |panel, cx| {
            panel.empty_tab = EmptyTab::Sessions;
            panel.go_back(cx);
        });
        (running_id, persistent_id)
    });
    window.run_until_parked();

    // First click on close (`x`) only arms CloseRunning, keeps running and saved sessions intact.
    window.update(|window, cx| {
        window.refresh();
        panel.update(cx, |panel, cx| {
            panel.handle_close_running_session_click(running_id, cx);
        });
        assert_eq!(
            panel.read(cx).armed_session_action,
            Some(ArmedSessionAction::CloseRunning(running_id))
        );
        assert_eq!(store.read(cx).sessions().len(), 1);
        assert_eq!(store.read(cx).saved_sessions().len(), 1);

        // Second click closes the running agent, while preserving the saved session.
        panel.update(cx, |panel, cx| {
            panel.handle_close_running_session_click(running_id, cx);
        });
        assert_eq!(panel.read(cx).armed_session_action, None);
        assert_eq!(store.read(cx).sessions().len(), 0);
        assert_eq!(store.read(cx).saved_sessions().len(), 1);

        // Re-open (restore) so it's running again, then test two-click trash deletion.
        let restored_id = store.update(cx, |store, cx| {
            let saved = store.saved_sessions()[0].clone();
            store.restore_saved_session(&saved, window, cx)
        });
        assert_eq!(store.read(cx).sessions().len(), 1);

        // First click on trash only arms DeleteSaved.
        panel.update(cx, |panel, cx| {
            panel.handle_delete_saved_session_click(&persistent_id, cx);
        });
        assert_eq!(
            panel.read(cx).armed_session_action,
            Some(ArmedSessionAction::DeleteSaved(persistent_id.clone()))
        );
        assert_eq!(store.read(cx).saved_sessions().len(), 1);

        // Clicking elsewhere clears armed state; clicking trash twice deletes both saved & running.
        panel.update(cx, super::AgentPanel::clear_armed_session_action);
        assert_eq!(panel.read(cx).armed_session_action, None);

        panel.update(cx, |panel, cx| {
            panel.handle_delete_saved_session_click(&persistent_id, cx);
        });
        assert_eq!(
            panel.read(cx).armed_session_action,
            Some(ArmedSessionAction::DeleteSaved(persistent_id.clone()))
        );
        panel.update(cx, |panel, cx| {
            panel.handle_delete_saved_session_click(&persistent_id, cx);
        });
        assert_eq!(panel.read(cx).armed_session_action, None);
        assert_eq!(store.read(cx).saved_sessions(), []);
        assert!(store.read(cx).get(restored_id).is_none());
    });
}

#[gpui::test]
fn sessions_search_closes_on_escape(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store, cx));
    let window = &mut window;

    window.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.empty_tab = EmptyTab::Sessions;
            panel.toggle_sessions_search(window, cx);
            panel
                .sessions_search
                .update(cx, |input, cx| input.set_value("hello", cx));
        });
        window.refresh();
        assert!(panel.read(cx).sessions_search_open);
    });

    window.simulate_keystrokes("escape");

    window.update(|_, cx| {
        assert!(!panel.read(cx).sessions_search_open);
        assert_eq!(panel.read(cx).sessions_search.read(cx).value(), "");
    });
}

#[gpui::test]
fn store_set_theme_propagates_to_open_sessions(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let session_id = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("mock session")
    });

    cx.update(|cx| {
        let mut light = ChatTheme::vesper();
        light.is_dark = false;
        light.bg = gpui::rgb(0xFFFFFF).into();
        light.fg = gpui::rgb(0x1F2328).into();
        light.accent = gpui::rgb(0x0969DA).into();

        ChatTheme::set_global(light.clone(), cx);
        store.update(cx, |store, cx| store.set_theme(light.clone(), cx));

        assert_eq!(store.read(cx).theme().bg, light.bg);
        assert!(!store.read(cx).theme().is_dark);

        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        assert_eq!(chat.read(cx).theme.bg, light.bg);
        assert_eq!(chat.read(cx).theme.accent, light.accent);
        assert!(!chat.read(cx).theme.is_dark);
    });
}

#[gpui::test]
fn restore_saved_acp_session_preserves_turn_diff_backend(cx: &mut TestAppContext) {
    use crate::acp_registry::InstalledAgent;
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use std::sync::Arc;

    struct NoopBackend;
    impl TurnDiffBackend for NoopBackend {
        fn capture_snapshot(&self, _working_dir: &std::path::Path) -> Option<TurnDiffSnapshot> {
            None
        }
        fn compute_summary(
            &self,
            _working_dir: &std::path::Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            None
        }
        fn revert_turn(
            &self,
            _working_dir: Option<&std::path::Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
        fn restore_turn(
            &self,
            _working_dir: Option<&std::path::Path>,
            _summary: &mut EditedFilesSummary,
        ) -> bool {
            false
        }
    }

    cx.update(crate::init);
    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_turn_diff_backend(Some(Arc::new(NoopBackend)), cx);
        s.push_installed_agent_for_test(InstalledAgent {
            id: "test-acp".to_string(),
            name: "Test ACP".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            provider: String::new(),
            command: "/nonexistent-acp-bin".to_string(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            is_npx: false,
            profile: None,
        });
        s
    });
    let (_, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let saved = SavedAgentSession {
        id: "acp-saved-1".to_string(),
        agent_id: "test-acp".to_string(),
        agent_name: "Test ACP".to_string(),
        profile: String::new(),
        cwd: "/tmp".to_string(),
        title: "Saved ACP".to_string(),
        created_at: 1,
        updated_at: 1,
        message_count: 1,
        prompt_count: 1,
        items_json: "[]".to_string(),
        remote_host_id: None,
        last_seq: 0,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    };

    window.update(|window, cx| {
        let sid = store.update(cx, |store, cx| {
            store.restore_saved_session(&saved, window, cx)
        });
        let chat = store
            .read(cx)
            .get(sid)
            .expect("restored session")
            .chat
            .clone();
        assert!(chat.read(cx).turn_diff.backend.is_some());
    });
}

#[gpui::test]
fn store_set_layout_widths_propagates_to_open_and_new_sessions(cx: &mut TestAppContext) {
    use crate::chat_view::{ChatLayoutWidths, MIN_CHAT_CONTENT_WIDTH};

    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let first_id = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("first session")
    });

    let expected = ChatLayoutWidths {
        text_max_width: Some(MIN_CHAT_CONTENT_WIDTH),
        tool_max_width: Some(900.0),
    };

    window.update(|window, cx| {
        store.update(cx, |store, cx| {
            store.set_layout_widths(
                ChatLayoutWidths {
                    text_max_width: Some(120.0),
                    tool_max_width: Some(900.0),
                },
                cx,
            );
        });
        assert_eq!(store.read(cx).layout_widths(), expected);
        let first_chat = store
            .read(cx)
            .get(first_id)
            .expect("first session")
            .chat
            .clone();
        assert_eq!(first_chat.read(cx).layout_widths, expected);

        let second_id = store.update(cx, |store, cx| store.launch_mock_agent(window, cx));
        let saved = SavedAgentSession {
            id: "mock-restored-width-1".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock Agent".to_string(),
            profile: "Default".to_string(),
            cwd: String::new(),
            title: "Restored".to_string(),
            created_at: 1,
            updated_at: 1,
            message_count: 1,
            prompt_count: 1,
            items_json: "[]".to_string(),
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let restored_id = store.update(cx, |store, cx| {
            store.restore_saved_session(&saved, window, cx)
        });

        let second_chat = store
            .read(cx)
            .get(second_id)
            .expect("second session")
            .chat
            .clone();
        let restored_chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored session")
            .chat
            .clone();
        assert_eq!(second_chat.read(cx).layout_widths, expected);
        assert_eq!(restored_chat.read(cx).layout_widths, expected);
    });
}

#[gpui::test]
fn store_set_smooth_scroll_propagates_to_open_new_and_restored_sessions(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let first_id = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("first session")
    });

    window.update(|window, cx| {
        assert!(store.read(cx).smooth_scroll_enabled());
        let first_chat = store
            .read(cx)
            .get(first_id)
            .expect("first session")
            .chat
            .clone();
        assert!(first_chat.read(cx).smooth_scroll_enabled);
        assert!(first_chat.read(cx).list_state.smooth_scroll_enabled());

        store.update(cx, |store, cx| {
            store.set_smooth_scroll_enabled(false, cx);
        });
        assert!(!store.read(cx).smooth_scroll_enabled());
        assert!(!first_chat.read(cx).smooth_scroll_enabled);
        assert!(!first_chat.read(cx).list_state.smooth_scroll_enabled());

        let second_id = store.update(cx, |store, cx| store.launch_mock_agent(window, cx));
        let saved = SavedAgentSession {
            id: "mock-restored-smooth-1".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock Agent".to_string(),
            profile: "Default".to_string(),
            cwd: String::new(),
            title: "Restored".to_string(),
            created_at: 1,
            updated_at: 1,
            message_count: 1,
            prompt_count: 1,
            items_json: r#"[{"author":"User","markdown":"hello"}]"#.to_string(),
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        };
        let restored_id = store.update(cx, |store, cx| {
            store.restore_saved_session(&saved, window, cx)
        });

        let second_chat = store
            .read(cx)
            .get(second_id)
            .expect("second session")
            .chat
            .clone();
        let restored_chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored session")
            .chat
            .clone();
        assert!(!second_chat.read(cx).smooth_scroll_enabled);
        assert!(!second_chat.read(cx).list_state.smooth_scroll_enabled());
        assert!(!restored_chat.read(cx).smooth_scroll_enabled);
        assert!(!restored_chat.read(cx).list_state.smooth_scroll_enabled());
    });
}

#[gpui::test]
fn store_external_image_viewer_propagates_and_forwards_requests(cx: &mut TestAppContext) {
    use crate::image_viewer::OpenImageViewerRequested;
    use std::sync::Arc;

    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let events: Arc<Mutex<Vec<OpenImageViewerRequested>>> = Arc::new(Mutex::new(Vec::new()));
    let events_ref = events.clone();
    let _sub = window.update(|_, cx| {
        cx.subscribe(&store, move |_, ev: &OpenImageViewerRequested, _| {
            events_ref.lock().expect("lock").push(ev.clone());
        })
    });

    let first_id = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        store.update(cx, |store, cx| store.set_external_image_viewer(true, cx));
        panel.read(cx).active_session_id().expect("first session")
    });

    window.update(|window, cx| {
        let chat = store.read(cx).get(first_id).expect("session").chat.clone();
        let img = Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::PNG,
            vec![1, 2, 3, 4],
        ));
        chat.update(cx, |view, cx| {
            view.open_image_viewer(
                OpenImageViewerRequested::single(
                    img,
                    640,
                    480,
                    Some(gpui::SharedString::new_static("Test")),
                ),
                Some(window),
                cx,
            );
            assert!(view.overlays.image_viewer.is_none());
        });
    });
    cx.run_until_parked();
    let captured = events.lock().expect("lock");
    assert_eq!(captured.len(), 1);
    assert_eq!((captured[0].width, captured[0].height), (640, 480));
}

#[gpui::test]
fn closing_unchanged_session_preserves_updated_at_and_list_order(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    cx.update(crate::init);

    let mut older_model = crate::model::ChatSessionModel::default();
    let _ = older_model.begin_user_and_agent_turn("older prompt");
    let _ = older_model.finish_acp_turn("end_turn");
    let older_json = older_model.serialize_items();
    let older_msg_count = older_model
        .items
        .iter()
        .filter(|item| !item.is_loading())
        .count();

    let mut newer_model = crate::model::ChatSessionModel::default();
    let _ = newer_model.begin_user_and_agent_turn("newer prompt");
    let _ = newer_model.finish_acp_turn("end_turn");
    let newer_json = newer_model.serialize_items();
    let newer_msg_count = newer_model
        .items
        .iter()
        .filter(|item| !item.is_loading())
        .count();

    let saved_store = Arc::new(Mutex::new(vec![
        SavedAgentSession {
            id: "newer-id".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock Agent".to_string(),
            profile: "Default".to_string(),
            cwd: String::new(),
            title: "newer prompt".to_string(),
            message_count: newer_msg_count,
            prompt_count: 1,
            items_json: newer_json,
            created_at: 2000,
            updated_at: 2000,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        },
        SavedAgentSession {
            id: "older-id".to_string(),
            agent_id: "mock".to_string(),
            agent_name: "Mock Agent".to_string(),
            profile: "Default".to_string(),
            cwd: String::new(),
            title: "older prompt".to_string(),
            message_count: older_msg_count,
            prompt_count: 1,
            items_json: older_json,
            created_at: 1000,
            updated_at: 1000,
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        },
    ]));
    let save_calls = Arc::new(AtomicUsize::new(0));
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_search = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let save_calls_ref = Arc::clone(&save_calls);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| {
                    saved_for_load
                        .lock()
                        .expect("load")
                        .iter()
                        .map(|rec| {
                            let mut meta = rec.clone();
                            meta.items_json = String::new();
                            meta
                        })
                        .collect()
                }),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(move |_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    let rec = payload.into_saved_session();
                    save_calls_ref.fetch_add(1, Ordering::Relaxed);
                    let mut guard = saved_for_save.lock().expect("save");
                    guard.retain(|x| x.id != rec.id);
                    guard.push(rec);
                    guard.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        let _ = &saved_for_search;
        s
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    window.update(|window, cx| {
        let older_saved = store.read(cx).saved_sessions()[1].clone();
        assert_eq!(older_saved.id, "older-id");
        let restored_id = store.update(cx, |store, cx| {
            store.restore_saved_session(&older_saved, window, cx)
        });

        // Direct persist_session_by_id on an unchanged restored session must also keep
        // `updated_at` and list ordering intact.
        store.update(cx, |store, cx| {
            store.persist_session_by_id(restored_id, cx);
        });
        let ids_after_noop_persist: Vec<&str> = store
            .read(cx)
            .saved_sessions()
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids_after_noop_persist, vec!["newer-id", "older-id"]);
        assert_eq!(store.read(cx).saved_sessions()[1].updated_at, 1000);

        let saves_before_close = save_calls.load(Ordering::Relaxed);
        panel.update(cx, |panel, cx| {
            panel.handle_close_running_session_click(restored_id, cx);
            panel.handle_close_running_session_click(restored_id, cx);
        });
        assert_eq!(
            save_calls.load(Ordering::Relaxed),
            saves_before_close,
            "closing an unchanged session must not re-persist or bump updated_at"
        );
        let ids_after_close: Vec<&str> = store
            .read(cx)
            .saved_sessions()
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids_after_close, vec!["newer-id", "older-id"]);
        assert_eq!(store.read(cx).saved_sessions()[1].updated_at, 1000);

        // When a restored older session actually gets new activity and closes, it DOES
        // persist and legitimately moves to the top.
        let older_saved = store.read(cx).saved_sessions()[1].clone();
        let active_id = store.update(cx, |store, cx| {
            store.restore_saved_session(&older_saved, window, cx)
        });
        let chat = store
            .read(cx)
            .get(active_id)
            .expect("restored")
            .chat
            .clone();
        chat.update(cx, |chat, cx| {
            chat.input_state
                .update(cx, |input, cx| input.set_value("new follow-up", cx));
            chat.submit_input(cx);
            chat.cancel_turn(cx);
        });
        panel.update(cx, |panel, cx| {
            panel.close_session(active_id, cx);
        });
        let ids_after_dirty_close: Vec<&str> = store
            .read(cx)
            .saved_sessions()
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids_after_dirty_close, vec!["older-id", "newer-id"]);
        assert!(store.read(cx).saved_sessions()[0].updated_at > 2000);
    });
}

#[gpui::test]
fn tool_calls_during_streaming_turn_do_not_bump_activity_or_reorder(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let store = cx.new(AgentSessionStore::new);
    let (panel, mut cx) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let cx = &mut cx;

    let (sess_a, chat_a) = cx.update(|window, cx| {
        let sess_a = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        let chat_a = store.read(cx).get(sess_a).expect("sess_a").chat.clone();
        chat_a.update(cx, |chat, cx| {
            let _ = chat.model.begin_user_and_agent_turn("first task");
            chat.model.is_streaming = true;
            cx.notify();
        });
        let _ = &panel;
        (sess_a, chat_a)
    });
    cx.run_until_parked();

    let sess_b = cx.update(|window, cx| store.update(cx, |s, cx| s.launch_mock_agent(window, cx)));
    cx.run_until_parked();

    let (seq_a_before, updated_a_before) = store.read_with(cx, |s, _| {
        let a = s.get(sess_a).expect("sess_a");
        let b = s.get(sess_b).expect("sess_b");
        assert!(
            b.activity_seq > a.activity_seq,
            "session B should be newer than session A"
        );
        (a.activity_seq, a.updated_at)
    });

    // Simulate agent making tool calls while still streaming (turn not finished).
    chat_a.update(cx, |chat, cx| {
        use agent_client_protocol::v1::schema::{SessionNotification, SessionUpdate, ToolCall};
        let sid = chat.model.session_id.clone();
        let _ = chat.model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(ToolCall::new("tc-1", "read_file")),
        ));
        let _ = chat.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::ToolCall(ToolCall::new("tc-2", "grep_search")),
        ));
        cx.notify();
    });
    cx.run_until_parked();

    store.read_with(cx, |s, _| {
        let a = s.get(sess_a).expect("sess_a");
        let b = s.get(sess_b).expect("sess_b");
        assert_eq!(
            a.activity_seq, seq_a_before,
            "tool calls during an active streaming turn must not bump activity_seq"
        );
        assert_eq!(
            a.updated_at, updated_a_before,
            "tool calls during an active streaming turn must not bump updated_at"
        );
        assert!(b.activity_seq > a.activity_seq);
    });

    // Once the turn finishes, activity_seq bumps and session A reflects completion.
    chat_a.update(cx, |chat, cx| {
        let _ = chat.model.finish_acp_turn("end_turn");
        cx.notify();
    });
    cx.run_until_parked();

    store.read_with(cx, |s, _| {
        let a = s.get(sess_a).expect("sess_a");
        let b = s.get(sess_b).expect("sess_b");
        assert!(
            a.activity_seq > b.activity_seq,
            "finishing the turn must bump activity_seq above session B"
        );
    });
}

#[gpui::test]
fn caret_blink_and_subsequent_typing_do_not_cascade_notifications(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    cx.update(crate::init);
    let store = cx.new(AgentSessionStore::new);
    let (panel, mut cx) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let cx = &mut cx;

    let chat = cx.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let id = panel.read(cx).active_session_id().expect("mock session");
        store.read(cx).get(id).expect("session").chat.clone()
    });

    let input = chat.read_with(cx, |chat, _| chat.input_state.clone());

    let input_notifies = Rc::new(Cell::new(0usize));
    let chat_notifies = Rc::new(Cell::new(0usize));
    let store_notifies = Rc::new(Cell::new(0usize));

    let in_c = Rc::clone(&input_notifies);
    let ch_c = Rc::clone(&chat_notifies);
    let st_c = Rc::clone(&store_notifies);

    let _subs = cx.update(|_, cx| {
        (
            cx.observe(&input, move |_, _| in_c.set(in_c.get() + 1)),
            cx.observe(&chat, move |_, _| ch_c.set(ch_c.get() + 1)),
            cx.observe(&store, move |_, _| st_c.set(st_c.get() + 1)),
        )
    });

    // Activate window and draw once with input focused so the blink timer is active.
    cx.update(|window, cx| {
        window.activate_window();
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    input_notifies.set(0);
    chat_notifies.set(0);
    store_notifies.set(0);

    // Advance past several 530ms caret blink intervals: input blinks, but ChatView and
    // AgentSessionStore must NOT receive any notifications.
    for _ in 0..3 {
        cx.background_executor()
            .advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }
    assert!(
        input_notifies.get() >= 1,
        "focused input should still blink its caret"
    );
    assert_eq!(
        chat_notifies.get(),
        0,
        "caret blink must not notify ChatView"
    );
    assert_eq!(
        store_notifies.get(),
        0,
        "caret blink must not notify AgentSessionStore"
    );

    // Typing the first character flips `can_send` false -> true, so store notifies once.
    store_notifies.set(0);
    input.update(cx, |inp, cx| inp.insert_text_at_cursor("a", cx));
    cx.run_until_parked();
    assert_eq!(store_notifies.get(), 1);

    // Subsequent characters leave `can_send` and header fields unchanged, so store stays silent.
    store_notifies.set(0);
    input.update(cx, |inp, cx| inp.insert_text_at_cursor("b", cx));
    input.update(cx, |inp, cx| inp.insert_text_at_cursor("c", cx));
    cx.run_until_parked();
    assert_eq!(
        store_notifies.get(),
        0,
        "typing characters after the first must not broadcast AgentSessionStore::notify"
    );

    // Blurring the input stops its caret-blink timer completely.
    cx.update(|window, cx| {
        window.blur(cx);
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    input_notifies.set(0);
    for _ in 0..3 {
        cx.background_executor()
            .advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
    }
    assert_eq!(
        input_notifies.get(),
        0,
        "unfocused input must not fire caret blink notifications"
    );
}

#[gpui::test]
fn inline_image_clone_shares_arc_bytes_and_has_sendable_content_matches_parts(
    cx: &mut TestAppContext,
) {
    use crate::inline_image::InlineImage;
    use crate::text_input::PromptPart;

    cx.update(crate::init);
    let input = cx.new(|cx| crate::text_input::PromptInput::new("Ask…", cx));

    // Empty and whitespace-only states.
    input.read_with(cx, |inp, _| {
        assert!(!inp.has_sendable_content());
        assert!(inp.parts().is_empty());
    });
    input.update(cx, |inp, cx| {
        inp.set_value("   \n\t  ", cx);
    });
    input.read_with(cx, |inp, _| {
        assert!(!inp.has_sendable_content());
        assert!(inp.parts().is_empty());
    });

    // Non-empty text.
    input.update(cx, |inp, cx| inp.set_value("hello", cx));
    input.read_with(cx, |inp, _| {
        assert!(inp.has_sendable_content());
        assert!(!inp.parts().is_empty());
    });

    // Image-only payload: cloning shares Arc<[u8]> without copying bytes.
    let raw: Arc<[u8]> = Arc::from(vec![1u8, 2, 3, 4]);
    let img = InlineImage {
        id: 7,
        bytes: Arc::clone(&raw),
        mime_type: "image/png".into(),
        width: 2,
        height: 2,
        gpui_image: Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::PNG,
            vec![1u8, 2, 3, 4],
        )),
        zoom: 1.0,
    };
    let cloned = img.clone();
    assert!(Arc::ptr_eq(&img.bytes, &cloned.bytes));

    input.update(cx, |inp, cx| {
        inp.set_parts(vec![PromptPart::Image(img)], cx);
    });
    input.read_with(cx, |inp, _| {
        assert!(inp.has_sendable_content());
        let parts = inp.parts();
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            PromptPart::Image(part_img) => assert!(Arc::ptr_eq(&part_img.bytes, &raw)),
            PromptPart::Text(_) | PromptPart::File(_) => panic!("expected image part"),
        }
    });
}

#[gpui::test]
fn per_chat_bell_defaults_off_and_toggles_independently_before_send_button(
    cx: &mut TestAppContext,
) {
    use gpui::{AppContext as _, IntoElement as _};

    cx.update(crate::init);
    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    window.update(|window, cx| {
        let id1 = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        let id2 = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        panel.update(cx, |p, cx| p.open_session(id1, window, cx));

        let chat1 = store.read(cx).get(id1).expect("chat1").chat.clone();
        let chat2 = store.read(cx).get(id2).expect("chat2").chat.clone();
        assert!(!chat1.read(cx).notifications_enabled);
        assert!(!chat2.read(cx).notifications_enabled);

        chat1.update(cx, crate::ChatView::toggle_notifications);
        assert!(chat1.read(cx).notifications_enabled);
        assert!(!chat2.read(cx).notifications_enabled);

        // Verify bell SVG renders cleanly in header selector alongside send button.
        let header_el = panel.read(cx).render_header_selector(
            store.read(cx).theme().accent,
            store.read(cx).theme().dim,
            cx,
        );
        assert!(header_el.is_some());
        if let Some(el) = header_el {
            let _ = el.into_any_element();
        }
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
fn store_does_not_overwrite_saved_session_on_mismatched_acp_session_id(cx: &mut TestAppContext) {
    use crate::acp_client::AcpEvent;
    use crate::acp_registry::InstalledAgent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    cx.update(crate::init);

    let mut orig_model = crate::model::ChatSessionModel::default();
    let _ = orig_model.begin_user_and_agent_turn("original user prompt");
    let _ = orig_model.finish_acp_turn("end_turn");
    let orig_json = orig_model.serialize_items();
    let orig_count = orig_model.non_loading_item_count();

    let saved_store = Arc::new(Mutex::new(vec![SavedAgentSession {
        id: "old-sess-id".to_string(),
        agent_id: "test-acp".to_string(),
        agent_name: "Test ACP".to_string(),
        profile: String::new(),
        cwd: "/tmp".to_string(),
        title: "original user prompt".to_string(),
        message_count: orig_count,
        prompt_count: 1,
        items_json: orig_json.clone(),
        created_at: 1000,
        updated_at: 1000,
        remote_host_id: None,
        last_seq: 0,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    }]));
    let save_calls = Arc::new(AtomicUsize::new(0));
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let save_calls_ref = Arc::clone(&save_calls);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.push_installed_agent_for_test(InstalledAgent {
            id: "test-acp".to_string(),
            name: "Test ACP".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            provider: String::new(),
            command: "/nonexistent-acp-bin".to_string(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            is_npx: false,
            profile: None,
        });
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| saved_for_load.lock().expect("load").clone()),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(move |_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    let rec = payload.into_saved_session();
                    save_calls_ref.fetch_add(1, Ordering::Relaxed);
                    let mut guard = saved_for_save.lock().expect("save");
                    guard.retain(|x| x.id != rec.id);
                    guard.push(rec);
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let (restored_id, chat) = window.update(|window, cx| {
        let saved = store.read(cx).saved_sessions()[0].clone();
        let id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store.read(cx).get(id).expect("restored").chat.clone();
        (id, chat)
    });

    // Simulate an unexpected Connected event with a different session_id while msg_count > 0.
    window.update(|_, cx| {
        chat.update(cx, |view, cx| {
            let new_sid = SessionId::new("new-sess-id");
            view.acp.replay_buffer.push(SessionNotification::new(
                new_sid.clone(),
                SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("tampered prompt"),
                ))),
            ));
            view.handle_acp_event(
                AcpEvent::Connected {
                    session_id: new_sid,
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
        });
    });

    window.update(|_, cx| {
        store.update(cx, |s, cx| {
            s.persist_session_by_id(restored_id, cx);
            s.persist_pending_sessions(cx);
        });
        panel.update(cx, |p, cx| p.close_session(restored_id, cx));
    });
    cx.run_until_parked();

    assert_eq!(save_calls.load(Ordering::Relaxed), 0);
    let guard = saved_store.lock().expect("check store");
    assert_eq!(guard.len(), 1);
    assert_eq!(guard[0].id, "old-sess-id");
    assert_eq!(guard[0].items_json, orig_json);
}

fn write_test_png(path: &std::path::Path, rgba: [u8; 4]) {
    let mut img = image::RgbaImage::new(2, 2);
    for px in img.pixels_mut() {
        *px = image::Rgba(rgba);
    }
    let mut bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )
    .expect("encode test png");
    std::fs::write(path, bytes).expect("write test png");
}

#[gpui::test]
fn preloads_custom_agent_avatars_for_picker_and_updates_live(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    cx.update(crate::init);

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir = std::env::temp_dir().join(format!(
        "aera-agent-avatar-picker-test-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");

    let profile_png = temp_dir.join("agent_antigravity-acp-work.png");
    let mock_png = temp_dir.join("agent_mock.png");
    let updated_mock_png = temp_dir.join("agent_mock_v2.png");
    let empty_png = temp_dir.join("empty.png");
    write_test_png(&profile_png, [220, 80, 120, 255]);
    write_test_png(&mock_png, [40, 180, 240, 255]);
    write_test_png(&updated_mock_png, [120, 230, 90, 255]);
    std::fs::write(&empty_png, b"").expect("write empty file");

    let installed = vec![
        InstalledAgent {
            id: "antigravity-acp".to_string(),
            name: "Google Antigravity".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            provider: String::new(),
            command: "/nonexistent-acp-bin".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            is_npx: false,
            profile: None,
        },
        InstalledAgent {
            id: "antigravity-acp-work".to_string(),
            name: "Google Antigravity".to_string(),
            version: "1.0.0".to_string(),
            description: String::new(),
            provider: String::new(),
            command: "/nonexistent-acp-bin".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            is_npx: false,
            profile: Some("work".to_string()),
        },
    ];

    let mut initial = BTreeMap::new();
    initial.insert(
        "acp_installed_agents".to_string(),
        serde_json::to_string(&installed).expect("serialize installed"),
    );
    initial.insert(
        "profile:antigravity-acp".to_string(),
        "antigravity-acp-work".to_string(),
    );
    initial.insert(
        "avatar:agent:antigravity-acp-work:path".to_string(),
        profile_png.to_string_lossy().into_owned(),
    );
    initial.insert(
        "avatar:agent:mock:path".to_string(),
        mock_png.to_string_lossy().into_owned(),
    );
    initial.insert(
        "avatar:agent:empty-agent:path".to_string(),
        empty_png.to_string_lossy().into_owned(),
    );

    let store = cx.new(|cx| AgentSessionStore::new_with_settings(initial, |_, _| {}, cx));
    let notify_count = Arc::new(AtomicUsize::new(0));
    let notify_count_obs = Arc::clone(&notify_count);
    let _obs = cx.update(|cx| {
        cx.observe(&store, move |_, _| {
            notify_count_obs.fetch_add(1, Ordering::Relaxed);
        })
    });

    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    window.run_until_parked();

    // Preloaded custom avatars are cached per-profile (and mock) without poisoning empty files.
    window.update(|window, cx| {
        window.refresh();
        let store_ref = store.read(cx);
        assert!(store_ref.agent_avatar("antigravity-acp-work").is_some());
        assert!(store_ref.agent_avatar("antigravity-acp").is_none());
        assert!(store_ref.agent_avatar("mock").is_some());
        assert!(store_ref.agent_avatar("empty-agent").is_none());
    });

    // Launch a mock session, then emit an AvatarSettingsChanged::AgentPath update and reset.
    let session_id = window.update(|window, cx| {
        panel.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("mock session")
    });
    window.run_until_parked();

    let prev_notifies = notify_count.load(Ordering::Relaxed);
    let updated_path_str = updated_mock_png.to_string_lossy().into_owned();
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat_view::AvatarSettingsChanged::AgentPath {
                agent_id: "mock".to_string(),
                path: updated_path_str.clone(),
            });
        });
    });
    window.run_until_parked();

    window.update(|_, cx| {
        assert!(
            notify_count.load(Ordering::Relaxed) > prev_notifies,
            "updating an agent avatar must notify AgentSessionStore observers"
        );
        let store_img = store
            .read(cx)
            .agent_avatar("mock")
            .expect("updated mock avatar in store");
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        let chat_img = chat
            .read(cx)
            .avatars
            .agent_avatar
            .clone()
            .expect("updated mock avatar in chat");
        assert!(
            Arc::ptr_eq(&store_img, &chat_img),
            "store cache and active chat should share the same Arc<Image>"
        );
    });

    let before_reset = notify_count.load(Ordering::Relaxed);
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        // Reset back to default avatar.
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat_view::AvatarSettingsChanged::AgentPath {
                agent_id: "mock".to_string(),
                path: String::new(),
            });
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        assert!(
            notify_count.load(Ordering::Relaxed) > before_reset,
            "resetting an agent avatar must notify AgentSessionStore observers"
        );
        assert!(store.read(cx).agent_avatar("mock").is_none());
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        assert!(chat.read(cx).avatars.agent_avatar.is_none());

        // Switching back to the picker with a custom avatar on an installed profile renders cleanly.
        panel.update(cx, |p, cx| {
            p.active_session = None;
            cx.notify();
        });
        window.refresh();
    });

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn all_agents_avatar_applies_globally_allows_overrides_and_resets_cleanly(cx: &mut TestAppContext) {
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::avatar_settings::{ALL_AGENTS_AVATAR_ID, ALL_AGENTS_AVATAR_LABEL};

    cx.update(crate::init);

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir = std::env::temp_dir().join(format!(
        "aera-all-agents-avatar-test-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");

    let old_override_png = temp_dir.join("old_override.png");
    let all_png = temp_dir.join("agent_all.png");
    let mock_override_png = temp_dir.join("mock_override.png");
    write_test_png(&old_override_png, [200, 50, 50, 255]);
    write_test_png(&all_png, [50, 200, 120, 255]);
    write_test_png(&mock_override_png, [60, 110, 240, 255]);

    let writes = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
    let writes_cb = Arc::clone(&writes);

    let mut initial = BTreeMap::new();
    initial.insert(
        "avatar:agent:mock:path".to_string(),
        old_override_png.to_string_lossy().into_owned(),
    );

    let store = cx.new(|cx| {
        AgentSessionStore::new_with_settings(
            initial,
            move |k, v| {
                if let Ok(mut guard) = writes_cb.lock() {
                    guard.insert(k.to_string(), v.to_string());
                }
            },
            cx,
        )
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    window.run_until_parked();

    let session_id = window.update(|window, cx| {
        panel.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("mock session")
    });
    window.run_until_parked();

    // First entry in the Agent Profile dropdown is "All Agents".
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        assert_eq!(
            chat.read(cx).avatars.available_profiles.first(),
            Some(&(
                ALL_AGENTS_AVATAR_ID.to_string(),
                ALL_AGENTS_AVATAR_LABEL.to_string()
            ))
        );
    });

    // 1. Setting All Agents avatar overwrites previous per-agent override and applies to all agents.
    let all_path_str = all_png.to_string_lossy().into_owned();
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat_view::AvatarSettingsChanged::AgentPath {
                agent_id: ALL_AGENTS_AVATAR_ID.to_string(),
                path: all_path_str.clone(),
            });
        });
    });
    window.run_until_parked();

    let all_img_ptr = window.update(|window, cx| {
        let store_ref = store.read(cx);
        let all_img = store_ref
            .agent_avatar(ALL_AGENTS_AVATAR_ID)
            .expect("all avatar");
        let mock_img = store_ref.agent_avatar("mock").expect("mock inherits all");
        let other_img = store_ref
            .agent_avatar("any-future-profile")
            .expect("any profile inherits all");
        assert!(Arc::ptr_eq(&all_img, &mock_img));
        assert!(Arc::ptr_eq(&all_img, &other_img));

        let chat = store_ref.get(session_id).expect("session").chat.clone();
        let chat_img = chat
            .read(cx)
            .avatars
            .agent_avatar
            .clone()
            .expect("active chat received all avatar");
        assert!(Arc::ptr_eq(&all_img, &chat_img));

        // Opening the popover when the chat inherits All Agents selects All Agents by default.
        chat.update(cx, |v, cx| {
            v.open_avatar_popover_in_window(
                crate::avatar_settings::AvatarPopoverTab::AgentAvatar,
                gpui::point(px(40.), px(40.)),
                window,
                cx,
            );
        });
        assert_eq!(
            chat.read(cx)
                .avatars
                .popover
                .as_ref()
                .map(|p| p.selected_agent_id.as_str()),
            Some(ALL_AGENTS_AVATAR_ID)
        );
        chat.update(cx, |v, cx| {
            v.close_avatar_popover_with_window(Some(window), cx);
        });

        // Newly launched sessions share the cached All Agents Arc<Image> and saved_agent_paths without re-reading disk.
        let second_id = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        let second_chat = store.read(cx).get(second_id).expect("second").chat.clone();
        let second_avatars = &second_chat.read(cx).avatars;
        assert!(Arc::ptr_eq(
            &all_img,
            second_avatars.agent_avatar.as_ref().expect("second avatar")
        ));
        assert!(Arc::ptr_eq(
            &chat.read(cx).avatars.saved_agent_paths,
            &second_avatars.saved_agent_paths
        ));

        Arc::as_ptr(&all_img) as usize
    });

    {
        let guard = writes.lock().expect("writes lock");
        assert_eq!(
            guard.get("avatar:agent:*:path").map(String::as_str),
            Some(all_path_str.as_str())
        );
        assert_eq!(
            guard.get("avatar:agent:mock:path").map(String::as_str),
            Some("")
        );
    }

    // 2. Setting a per-profile override only changes that profile; others keep All Agents.
    let override_path_str = mock_override_png.to_string_lossy().into_owned();
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat_view::AvatarSettingsChanged::AgentPath {
                agent_id: "mock".to_string(),
                path: override_path_str.clone(),
            });
        });
    });
    window.run_until_parked();

    window.update(|_, cx| {
        let store_ref = store.read(cx);
        let mock_img = store_ref.agent_avatar("mock").expect("mock override");
        let other_img = store_ref
            .agent_avatar("other-agent")
            .expect("other keeps all");
        assert_ne!(Arc::as_ptr(&mock_img) as usize, all_img_ptr);
        assert_eq!(Arc::as_ptr(&other_img) as usize, all_img_ptr);
    });

    // 3. Resetting the per-profile override falls back to the All Agents avatar.
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat_view::AvatarSettingsChanged::AgentPath {
                agent_id: "mock".to_string(),
                path: String::new(),
            });
        });
    });
    window.run_until_parked();

    window.update(|_, cx| {
        let store_ref = store.read(cx);
        let mock_img = store_ref.agent_avatar("mock").expect("falls back to all");
        assert_eq!(Arc::as_ptr(&mock_img) as usize, all_img_ptr);
        let chat = store_ref.get(session_id).expect("session").chat.clone();
        let chat_img = chat
            .read(cx)
            .avatars
            .agent_avatar
            .clone()
            .expect("chat falls back to all");
        assert_eq!(Arc::as_ptr(&chat_img) as usize, all_img_ptr);
        let second_session = store_ref
            .sessions()
            .iter()
            .find(|s| s.id != session_id)
            .expect("second session");
        assert!(Arc::ptr_eq(
            chat.read(cx)
                .avatars
                .agent_avatar_bytes
                .as_ref()
                .expect("chat bytes"),
            second_session
                .chat
                .read(cx)
                .avatars
                .agent_avatar_bytes
                .as_ref()
                .expect("second bytes"),
        ));
    });

    // 4. Resetting All Agents clears every agent back to the default vector avatar.
    window.update(|_, cx| {
        let chat = store
            .read(cx)
            .get(session_id)
            .expect("session")
            .chat
            .clone();
        chat.update(cx, |_, cx| {
            cx.emit(crate::chat_view::AvatarSettingsChanged::AgentPath {
                agent_id: ALL_AGENTS_AVATAR_ID.to_string(),
                path: String::new(),
            });
        });
    });
    window.run_until_parked();

    window.update(|_, cx| {
        let store_ref = store.read(cx);
        assert!(store_ref.agent_avatar(ALL_AGENTS_AVATAR_ID).is_none());
        assert!(store_ref.agent_avatar("mock").is_none());
        assert!(store_ref.agent_avatar("other-agent").is_none());
        for s in store_ref.sessions() {
            assert!(s.chat.read(cx).avatars.agent_avatar.is_none());
        }
    });

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn detached_remote_sessions_surface_in_panel_attach_dedup_and_kill(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpCommand, AcpEvent, AcpLaunchConfig, RemoteAcpConnector};
    use futures::future::BoxFuture;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct RecordingConnector {
        launches: Arc<Mutex<Vec<AcpLaunchConfig>>>,
    }

    impl RemoteAcpConnector for RecordingConnector {
        fn spawn_remote_connection(
            &self,
            config: AcpLaunchConfig,
            _cmd_rx: async_channel::Receiver<AcpCommand>,
            event_tx: async_channel::Sender<AcpEvent>,
        ) -> BoxFuture<'static, ()> {
            let attached_sid = config
                .attach_session_id
                .as_ref()
                .map_or_else(|| "rsess-attached".to_string(), |(id, _)| id.clone());
            self.launches.lock().expect("lock launches").push(config);
            Box::pin(async move {
                let _ = event_tx
                    .send(AcpEvent::Connected {
                        session_id: crate::acp_session_id(attached_sid),
                        agent_name: Some("Google Antigravity".to_string()),
                        config_options: Vec::new(),
                        supports_embedded_context: false,
                    })
                    .await;
            })
        }
    }

    cx.update(crate::init);

    let connector = Arc::new(RecordingConnector::default());
    let refresh_events = Arc::new(Mutex::new(0usize));
    let kill_events = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let refresh_c = Arc::clone(&refresh_events);
    let kill_c = Arc::clone(&kill_events);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_remote_connector(Some(connector.clone()));
        s.set_saved_session_by_id_loader(|id| {
            (id == "rsess-saved").then(|| SavedAgentSession {
                id: "rsess-saved".to_string(),
                agent_id: "antigravity".to_string(),
                agent_name: "Google Antigravity".to_string(),
                profile: "Default".to_string(),
                cwd: "remote://agy~/flow".to_string(),
                title: "Saved remote task".to_string(),
                message_count: 2,
                prompt_count: 1,
                items_json: "[]".to_string(),
                created_at: 100,
                updated_at: 200,
                remote_host_id: Some("agy".to_string()),
                last_seq: 17,
                role_id: None,
                role_name: None,
                custom_title: None,
                subagents: Vec::new(),
            })
        });
        s
    });

    let _subs = cx.update(|cx| {
        (
            cx.subscribe(&store, move |_, _: &RemoteSessionsRefreshRequested, _| {
                *refresh_c.lock().expect("refresh lock") += 1;
            }),
            cx.subscribe(&store, move |_, ev: &RemoteSessionKillRequested, _| {
                kill_c
                    .lock()
                    .expect("kill lock")
                    .push((ev.host_id.clone(), ev.session_id.clone()));
            }),
        )
    });

    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    // Seed two detached live remote sessions: one in SQLite cross-project cache, one unsaved.
    window.update(|_, cx| {
        store.update(cx, |store, cx| {
            store.set_remote_active_sessions(
                "agy",
                vec![
                    RemoteActiveSessionInfo {
                        session_id: "rsess-saved".to_string(),
                        host_id: "agy".to_string(),
                        host_label: "agy".to_string(),
                        agent_id: "antigravity".to_string(),
                        agent_name: Some("Google Antigravity".to_string()),
                        remote_cwd: "/root/flow".to_string(),
                        storage_key: "remote://agy~/flow".to_string(),
                        status: RemoteSessionLiveStatus::Idle,
                        head_seq: 20,
                        pending_permissions: 0,
                    },
                    RemoteActiveSessionInfo {
                        session_id: "rsess-unsaved".to_string(),
                        host_id: "agy".to_string(),
                        host_label: "agy".to_string(),
                        agent_id: "codex".to_string(),
                        agent_name: Some("Codex".to_string()),
                        remote_cwd: "/root/other".to_string(),
                        storage_key: "remote://agy/root/other".to_string(),
                        status: RemoteSessionLiveStatus::Streaming,
                        head_seq: 5,
                        pending_permissions: 0,
                    },
                ],
                cx,
            );
            assert_eq!(store.detached_remote_active_sessions(cx).len(), 2);
            // Busy status should sort before Idle.
            assert_eq!(
                store.detached_remote_active_sessions(cx)[0].session_id,
                "rsess-unsaved"
            );
        });
    });

    // Rendering the empty picker should surface the detached remote rows.
    window.run_until_parked_with_frame();
    assert!(
        window.debug_bounds("running-remote-session-0").is_some(),
        "detached remote session row should render in RUNNING list"
    );

    window.update(|window, cx| {
        // Attach to the saved remote session: uses saved `last_seq = 17` and deduplicates from detached list.
        let saved_info = store
            .read(cx)
            .remote_active_session("rsess-saved")
            .cloned()
            .expect("saved info");
        panel.update(cx, |panel, cx| {
            panel.open_remote_active_session(&saved_info, window, cx);
        });
        assert!(panel.read(cx).is_in_session());
        assert_eq!(store.read(cx).detached_remote_active_sessions(cx).len(), 1);

        // Attach to the unsaved remote session: uses `after_seq = 0`.
        let unsaved_info = store
            .read(cx)
            .remote_active_session("rsess-unsaved")
            .cloned()
            .expect("unsaved info");
        panel.update(cx, |panel, cx| {
            panel.open_remote_active_session(&unsaved_info, window, cx);
        });
        assert_eq!(store.read(cx).detached_remote_active_sessions(cx).len(), 0);
    });
    cx.run_until_parked();

    let launches = connector.launches.lock().expect("launches").clone();
    assert_eq!(launches.len(), 2);
    let saved_launch = launches
        .iter()
        .find(|c| c.attach_session_id == Some(("rsess-saved".to_string(), 17)))
        .expect("saved session should delta-attach from last_seq = 17");
    assert_eq!(saved_launch.resume_session_id, None);
    assert!(
        launches
            .iter()
            .any(|c| c.attach_session_id == Some(("rsess-unsaved".to_string(), 0))),
        "unsaved session should attach from after_seq = 0"
    );

    // Closing an attached remote tab requests a remote session refresh so it re-surfaces as detached.
    let sid_to_close = panel.read_with(cx, |p, _| p.active_session_id().expect("active"));
    cx.update(|cx| {
        panel.update(cx, |panel, cx| panel.close_session(sid_to_close, cx));
    });
    assert!(*refresh_events.lock().expect("refresh count") >= 1);
    assert_eq!(
        store.read_with(cx, |s, cx| s.detached_remote_active_sessions(cx).len()),
        1
    );

    // Killing a remote session removes it and emits RemoteSessionKillRequested.
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.kill_remote_session("agy", "rsess-saved", cx);
        });
    });
    assert_eq!(
        store.read_with(cx, |s, _| s.remote_active_sessions().count()),
        1
    );
    assert_eq!(
        *kill_events.lock().expect("kills"),
        vec![("agy".to_string(), "rsess-saved".to_string())]
    );
}

#[gpui::test]
fn project_picker_pill_lists_projects_and_emits_selection_requests(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    cx.update(crate::init);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_recent_projects(
            Some("/tmp/alpha".to_string()),
            vec![
                ProjectOption {
                    key: "/tmp/alpha".to_string(),
                    name: "alpha".to_string(),
                    subtitle: "/tmp/alpha".to_string(),
                    remote_host_label: None,
                },
                ProjectOption {
                    key: "remote://dev/srv/beta".to_string(),
                    name: "beta".to_string(),
                    subtitle: "/srv/beta".to_string(),
                    remote_host_label: Some("dev".to_string()),
                },
            ],
            cx,
        );
        s
    });

    assert_eq!(
        store.read_with(cx, |s, _| s.project_label().into_owned()),
        "alpha"
    );
    assert!(store.read_with(cx, |s, _| s.project_picker_enabled()));

    // Identical sync must not emit a spurious store notification.
    let notify_count = Arc::new(AtomicUsize::new(0));
    let notify_c = Arc::clone(&notify_count);
    let _obs = cx.update(|cx| {
        cx.observe(&store, move |_, _| {
            notify_c.fetch_add(1, Ordering::Relaxed);
        })
    });
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.set_recent_projects(
                Some("/tmp/alpha".to_string()),
                vec![
                    ProjectOption {
                        key: "/tmp/alpha".to_string(),
                        name: "alpha".to_string(),
                        subtitle: "/tmp/alpha".to_string(),
                        remote_host_label: None,
                    },
                    ProjectOption {
                        key: "remote://dev/srv/beta".to_string(),
                        name: "beta".to_string(),
                        subtitle: "/srv/beta".to_string(),
                        remote_host_label: Some("dev".to_string()),
                    },
                ],
                cx,
            );
        });
    });
    assert_eq!(notify_count.load(Ordering::Relaxed), 0);

    let events = Arc::new(Mutex::new(Vec::<ProjectSelectionRequested>::new()));
    let events_c = Arc::clone(&events);
    let _sub = cx.update(|cx| {
        cx.subscribe(&store, move |_, ev: &ProjectSelectionRequested, _| {
            events_c.lock().expect("lock events").push(ev.clone());
        })
    });

    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    panel.update_in(window, |p, window, cx| {
        p.open_project_menu(gpui::point(gpui::px(40.), gpui::px(40.)), window, cx);
        assert!(p.project_menu.is_some());
        assert!(
            !p.project_search_open,
            "project search must start collapsed by default"
        );
        p.toggle_project_search(window, cx);
        assert!(p.project_search_open);
        p.toggle_project_search(window, cx);
        assert!(!p.project_search_open);
    });

    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.request_select_project("remote://dev/srv/beta".to_string(), cx);
            s.request_browse_local_project(cx);
        });
    });

    assert_eq!(
        *events.lock().expect("events"),
        vec![
            ProjectSelectionRequested::Select("remote://dev/srv/beta".to_string()),
            ProjectSelectionRequested::BrowseLocal,
        ]
    );
}

#[gpui::test]
fn launch_project_override_does_not_overwrite_workspace_worktrees(cx: &mut gpui::TestAppContext) {
    cx.update(crate::init);

    let base = std::env::temp_dir().join(format!(
        "aera-launch-proj-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let ws_dir = base.join("ws");
    let other_dir = base.join("other");
    std::fs::create_dir_all(&ws_dir).expect("ws_dir");
    std::fs::create_dir_all(&other_dir).expect("other_dir");

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_project_worktrees(
            "ws".to_string(),
            Some(ws_dir.clone()),
            vec![WorktreeOption {
                path: ws_dir.clone(),
                branch: "main".to_string(),
                is_main: true,
            }],
            cx,
        );
        s
    });

    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.set_launch_project(
                other_dir.to_string_lossy().to_string(),
                "other".to_string(),
                Some(other_dir.clone()),
                vec![WorktreeOption {
                    path: other_dir.clone(),
                    branch: "dev".to_string(),
                    is_main: true,
                }],
                None,
                cx,
            );
        });
    });

    store.read_with(cx, |s, _| {
        assert_eq!(s.project_label().as_ref(), "other");
        assert_eq!(s.work_in_label().as_ref(), "dev");
        assert_eq!(s.default_cwd(), Some(other_dir.as_path()));
        assert_eq!(s.workspace_repo_name(), "ws");
        assert_eq!(s.workspace_default_cwd(), Some(ws_dir.as_path()));
    });

    let resolved = cx.update(|cx| store.update(cx, AgentSessionStore::resolve_launch_cwd));
    assert_eq!(resolved, other_dir);

    cx.update(|cx| {
        store.update(cx, AgentSessionStore::clear_launch_project);
    });
    store.read_with(cx, |s, _| {
        assert_eq!(s.project_label().as_ref(), "ws");
        assert_eq!(s.work_in_label().as_ref(), "main");
        assert_eq!(s.default_cwd(), Some(ws_dir.as_path()));
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn agent_roles_select_keep_profile_and_open_menu(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::acp_registry::InstalledAgent;
    use crate::roles::AgentRole;
    use crate::{AgentSystemPromptMode, ManageRolesRequested};

    cx.update(crate::init);

    let saved_kv: Arc<Mutex<std::collections::BTreeMap<String, String>>> =
        Arc::new(Mutex::new(std::collections::BTreeMap::new()));
    let saved_kv_cb = Arc::clone(&saved_kv);

    let base_agent = InstalledAgent {
        id: "claude-code".into(),
        name: "Claude Code".into(),
        version: "1.0.0".into(),
        command: "claude".into(),
        ..Default::default()
    };
    let work_agent = InstalledAgent {
        id: "claude-code-work".into(),
        name: "Claude Code".into(),
        version: "1.0.0".into(),
        command: "claude".into(),
        profile: Some("Work".into()),
        ..Default::default()
    };

    let mut initial_settings = std::collections::BTreeMap::new();
    initial_settings.insert(
        "acp_installed_agents".into(),
        serde_json::to_string(&vec![base_agent.clone(), work_agent.clone()])
            .expect("serialize installed"),
    );

    let store = cx.new(|cx| {
        AgentSessionStore::new_with_settings(
            initial_settings,
            move |k, v| {
                saved_kv_cb
                    .lock()
                    .expect("lock kv")
                    .insert(k.to_string(), v.to_string());
            },
            cx,
        )
    });

    let initial_selected_profile = store.read_with(cx, |s, _| {
        s.agent_groups()
            .into_iter()
            .find(|g| g.root_id == "claude-code")
            .expect("claude group")
            .selected
            .id
    });

    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.set_roles(
                vec![AgentRole {
                    id: "reviewer".into(),
                    name: "Code Reviewer".into(),
                    description: "Strict review".into(),
                    system_prompt: "Review carefully".into(),
                    mode: AgentSystemPromptMode::Append,
                }],
                cx,
            );
            s.select_role("claude-code", Some("reviewer"), cx);
        });
    });

    store.read_with(cx, |s, _| {
        assert_eq!(
            s.selected_role_for("claude-code").map(|r| r.id.as_str()),
            Some("reviewer")
        );
        // Selecting a role stays orthogonal to the card's chosen profile.
        let group = s
            .agent_groups()
            .into_iter()
            .find(|g| g.root_id == "claude-code")
            .expect("claude group");
        assert_eq!(group.selected.id, initial_selected_profile);
    });
    assert_eq!(
        saved_kv
            .lock()
            .expect("kv")
            .get("role:claude-code")
            .map(String::as_str),
        Some("reviewer")
    );

    // Opening role menu & emitting ManageRolesRequested works cleanly.
    let manage_hits = Arc::new(AtomicUsize::new(0));
    let manage_hits_cb = Arc::clone(&manage_hits);
    let _sub = cx.update(|cx| {
        cx.subscribe(&store, move |_, _: &ManageRolesRequested, _| {
            manage_hits_cb.fetch_add(1, Ordering::Relaxed);
        })
    });

    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    panel.update_in(window, |p, window, cx| {
        let anchor = gpui::point(gpui::px(40.), gpui::px(40.));
        p.open_role_menu("claude-code".into(), anchor, cx);
        assert!(p.role_menu.is_some());

        p.open_work_in_menu(anchor, window, cx);
        assert!(p.role_menu.is_none());
        assert!(p.work_in_menu.is_some());

        p.open_role_menu("claude-code".into(), anchor, cx);
        assert!(p.role_menu.is_some());
        assert!(p.work_in_menu.is_none());

        p.open_project_menu(anchor, window, cx);
        assert!(p.role_menu.is_none());
        assert!(p.project_menu.is_some());

        p.open_role_menu("claude-code".into(), anchor, cx);
        assert!(p.role_menu.is_some());
        assert!(p.project_menu.is_none());
    });
    window.run_until_parked();
    panel.update_in(window, |p, _, cx| {
        p.close_role_menu(cx);
        assert!(p.role_menu.is_none());
    });
    cx.update(|cx| {
        store.update(cx, AgentSessionStore::request_manage_roles);
    });
    assert_eq!(manage_hits.load(Ordering::Relaxed), 1);
}

#[gpui::test]
fn rapid_inline_image_zoom_debounces_session_persistence_and_flushes_on_quit(
    cx: &mut TestAppContext,
) {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    cx.update(crate::init);

    let fake_png = b"\x89PNG\r\n\x1a\nZOOM_DEBOUNCE_TEST_PNG".to_vec();
    let initial_items = serde_json::to_string(&crate::PersistedChatSession {
        items: vec![
            crate::ChatBlockItem::text(
                1,
                1,
                crate::model::AuthorRole::User,
                crate::TextKind::Paragraph,
                "Check this screenshot",
                None,
            )
            .with_turn_bounds(true, false),
            crate::ChatBlockItem::image(
                2,
                1,
                crate::model::AuthorRole::User,
                crate::ImageBlock {
                    image: None,
                    size: Some((800, 600)),
                    data: Some(crate::PersistedImage {
                        data: crate::encode_base64(&fake_png),
                        mime_type: "image/png".to_string(),
                        hash: None,
                    }),
                    ..Default::default()
                },
            )
            .with_turn_bounds(false, true),
        ],
        ..Default::default()
    })
    .expect("serialize initial items");

    let saved_store = Arc::new(Mutex::new(vec![SavedAgentSession {
        id: "zoom-sess".to_string(),
        agent_id: "mock".to_string(),
        agent_name: "Mock Agent".to_string(),
        profile: "Default".to_string(),
        cwd: "/tmp/zoom-test".to_string(),
        title: "Zoom test".to_string(),
        message_count: 2,
        prompt_count: 1,
        items_json: initial_items,
        created_at: 1000,
        updated_at: 1000,
        remote_host_id: None,
        last_seq: 0,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    }]));
    let save_calls = Arc::new(AtomicUsize::new(0));
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let save_calls_ref = Arc::clone(&save_calls);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| {
                    saved_for_load
                        .lock()
                        .expect("load")
                        .iter()
                        .map(|rec| {
                            let mut meta = rec.clone();
                            meta.items_json = String::new();
                            meta
                        })
                        .collect()
                }),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(|_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    let rec = payload.into_saved_session();
                    save_calls_ref.fetch_add(1, Ordering::Relaxed);
                    let mut guard = saved_for_save.lock().expect("save");
                    guard.retain(|x| x.id != rec.id);
                    guard.push(rec);
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });

    let (_panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    let (restored_id, chat, img_item_id) = window.update(|window, cx| {
        let saved = store.read(cx).saved_sessions()[0].clone();
        let id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(id)
            .expect("restored session")
            .chat
            .clone();
        let img_id = chat
            .read(cx)
            .model
            .items
            .iter()
            .find(|b| b.kind() == crate::BlockKind::Image)
            .expect("image item")
            .id;
        (id, chat, img_id)
    });
    assert_eq!(save_calls.load(Ordering::Relaxed), 0);

    // 1. Simulate a 50-tick pinch zoom gesture: must NOT synchronously persist on every frame.
    let mut final_zoom = 1.0f32;
    for _ in 0..50 {
        window.update(|_, cx| {
            chat.update(cx, |view, cx| {
                view.zoom_inline_image_by(img_item_id, 1.01, 0.0, cx);
                final_zoom = view.inline_image_zoom(img_item_id);
            });
        });
    }
    window.run_until_parked();
    assert_eq!(
        save_calls.load(Ordering::Relaxed),
        0,
        "rapid inline image zoom ticks must be debounced rather than persisting per frame"
    );

    // 2. Once the debounce window elapses, exactly ONE save persists the final zoom level.
    window.executor().advance_clock(Duration::from_millis(600));
    window.run_until_parked();
    assert_eq!(save_calls.load(Ordering::Relaxed), 1);
    let persisted_zoom = {
        let guard = saved_store.lock().expect("saved store");
        let parsed =
            crate::PersistedChatSession::from_json(&guard[0].items_json).expect("parse saved");
        parsed
            .items
            .iter()
            .find_map(|b| b.as_image().and_then(|img| img.zoom))
            .expect("persisted zoom")
    };
    assert!((persisted_zoom - final_zoom).abs() < 0.01);

    // 3. Another zoom burst followed immediately by persist_pending_sessions (quit) flushes
    //    synchronously and cancels the pending debounce timer so no duplicate save fires later.
    let mut second_zoom = final_zoom;
    for _ in 0..20 {
        window.update(|_, cx| {
            chat.update(cx, |view, cx| {
                view.zoom_inline_image_by(img_item_id, 0.99, 0.0, cx);
                second_zoom = view.inline_image_zoom(img_item_id);
            });
        });
    }
    assert_eq!(save_calls.load(Ordering::Relaxed), 1);
    window.update(|_, cx| {
        store.update(cx, AgentSessionStore::persist_pending_sessions);
    });
    assert_eq!(save_calls.load(Ordering::Relaxed), 2);
    window.executor().advance_clock(Duration::from_millis(600));
    window.run_until_parked();
    assert_eq!(
        save_calls.load(Ordering::Relaxed),
        2,
        "debounce timer must be cancelled after explicit flush"
    );
    let flushed_zoom = {
        let guard = saved_store.lock().expect("saved store");
        let parsed =
            crate::PersistedChatSession::from_json(&guard[0].items_json).expect("parse flushed");
        parsed
            .items
            .iter()
            .find_map(|b| b.as_image().and_then(|img| img.zoom))
            .expect("flushed zoom")
    };
    assert!((flushed_zoom - second_zoom).abs() < 0.01);
    let _ = restored_id;
}

#[gpui::test]
fn offloaded_collapsed_tool_loads_lazily_on_expand_and_evicts_on_collapse(cx: &mut TestAppContext) {
    use std::collections::HashMap;
    use std::sync::Arc;

    cx.update(crate::init);

    let blob_store: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let saved_store: Arc<Mutex<Vec<SavedAgentSession>>> = Arc::new(Mutex::new(Vec::new()));

    let blobs_for_save = Arc::clone(&blob_store);
    let blobs_for_load = Arc::clone(&blob_store);
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| {
                    saved_for_load
                        .lock()
                        .expect("load")
                        .iter()
                        .map(|rec| {
                            let mut meta = rec.clone();
                            meta.items_json = String::new();
                            meta
                        })
                        .collect()
                }),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(move |hash| {
                    blobs_for_load.lock().expect("blobs").get(hash).cloned()
                }),
                search_snippets: Arc::new(|_, _| Vec::new()),
                save: Arc::new(move |mut payload| {
                    {
                        let mut guard = blobs_for_save.lock().expect("save blob");
                        for prepared in payload.tool_blobs.drain(..) {
                            guard.insert(prepared.hash, prepared.json);
                        }
                    }
                    for item in payload
                        .session
                        .items
                        .iter_mut()
                        .chain(payload.session.collapsed_groups.values_mut().flatten())
                    {
                        if let Some(tool) = item.as_tool_call_mut()
                            && let Some(prepared) = crate::compact_and_extract_tool_blob(tool)
                        {
                            blobs_for_save
                                .lock()
                                .expect("save blob")
                                .insert(prepared.hash, prepared.json);
                            tool.evict_body();
                        }
                    }
                    let rec = payload.into_saved_session();
                    let mut guard = saved_for_save.lock().expect("save");
                    guard.retain(|x| x.id != rec.id);
                    guard.push(rec);
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });

    let (_panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;
    let (sess_id, chat, tool_item_id) = window.update(|window, cx| {
        let sid = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        let chat = store.read(cx).get(sid).expect("session").chat.clone();
        let tid = chat.update(cx, |view, _| {
            view.model.items.push(
                crate::ChatBlockItem::tool_call(
                    701,
                    1,
                    crate::ToolCallBlock {
                        tool_id: "lazy-tool-1".into(),
                        badge: crate::ToolBadge::Run,
                        status: crate::ToolStatus::Completed,
                        title: "Run tests".into(),
                        file_path: None,
                        detail: "lazy_payload_body_content".to_string(),
                        diffs: Vec::new(),
                        body_blob: None,
                        content_revision: 0,
                    },
                )
                .with_turn_bounds(true, true),
            );
            view.apply_ops(vec![crate::model::ListOp::Reset(view.model.items.len())]);
            701u64
        });
        store.update(cx, |s, cx| s.persist_session_by_id(sid, cx));
        (sid, chat, tid)
    });

    // After persistence, the collapsed completed tool body is offloaded from RAM.
    window.update(|_, cx| {
        let view = chat.read(cx);
        let (_, expanded, tool) = view
            .model
            .find_tool_call_by_id(tool_item_id)
            .expect("tool present");
        assert!(!expanded);
        assert!(tool.is_body_offloaded());
        assert_eq!(tool.detail, "");
    });

    // Expanding triggers async lazy hydration from `load_tool_blob`.
    window.update(|_, cx| {
        chat.update(cx, |view, cx| {
            let idx = view
                .model
                .items
                .iter()
                .position(|b| b.id == tool_item_id)
                .expect("tool idx");
            view.toggle_expanded(idx, cx);
        });
    });
    window.run_until_parked();

    window.update(|_, cx| {
        let view = chat.read(cx);
        let (_, expanded, tool) = view
            .model
            .find_tool_call_by_id(tool_item_id)
            .expect("tool present");
        assert!(expanded);
        assert!(!tool.is_body_offloaded());
        assert_eq!(tool.detail, "lazy_payload_body_content");
    });

    // Collapsing re-evicts the body from RAM immediately.
    window.update(|_, cx| {
        chat.update(cx, |view, cx| {
            let idx = view
                .model
                .items
                .iter()
                .position(|b| b.id == tool_item_id)
                .expect("tool idx");
            view.toggle_expanded(idx, cx);
        });
    });
    window.update(|_, cx| {
        let view = chat.read(cx);
        let (_, expanded, tool) = view
            .model
            .find_tool_call_by_id(tool_item_id)
            .expect("tool present");
        assert!(!expanded);
        assert!(tool.is_body_offloaded());
        assert_eq!(tool.detail, "");
    });
    let _ = sess_id;
}

#[test]
fn restore_tool_diffs_keeps_offloaded_state_when_replayed_tool_has_detail() {
    let mut old_model = crate::model::ChatSessionModel::default();
    let mut edit_tool = crate::ToolCallBlock {
        tool_id: "edit-1".into(),
        badge: crate::ToolBadge::Edit,
        status: crate::ToolStatus::Completed,
        title: "Edit src/lib.rs".into(),
        file_path: None,
        detail: "Edited src/lib.rs".to_string(),
        diffs: vec![crate::ToolDiff::new(
            "src/lib.rs",
            Some("fn a() {}\n".to_string()),
            "fn b() {}\n".to_string(),
        )],
        body_blob: None,
        content_revision: 0,
    };
    let _ = crate::compact_and_extract_tool_blob(&mut edit_tool).expect("blob");
    edit_tool.evict_body();
    assert!(edit_tool.is_body_offloaded());
    old_model
        .items
        .push(crate::ChatBlockItem::tool_call(1, 1, edit_tool));
    let saved_diffs = old_model.tool_diffs_snapshot();

    // Replay recreated the Edit tool with non-empty `detail` but empty `diffs`.
    let mut replayed_model = crate::model::ChatSessionModel::default();
    replayed_model.items.push(crate::ChatBlockItem::tool_call(
        1,
        1,
        crate::ToolCallBlock {
            tool_id: "edit-1".into(),
            badge: crate::ToolBadge::Edit,
            status: crate::ToolStatus::Completed,
            title: "Edit src/lib.rs".into(),
            file_path: None,
            detail: "Edited src/lib.rs".to_string(),
            diffs: Vec::new(),
            body_blob: None,
            content_revision: 0,
        },
    ));
    replayed_model.restore_tool_diffs(&saved_diffs);

    let restored = replayed_model.items[0].as_tool_call().expect("tool");
    assert_eq!(restored.diffs.len(), 1);
    assert!(
        restored.is_body_offloaded(),
        "restoring stripped diffs with body_blob must remain offloaded so lazy hydration reloads hunks"
    );
}

#[gpui::test]
fn stale_in_flight_tool_blob_load_does_not_overwrite_updated_tool(cx: &mut TestAppContext) {
    use std::sync::{Arc, Condvar, Mutex};

    cx.update(crate::init);

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_for_loader = Arc::clone(&gate);
    let stale_body = serde_json::to_string(&crate::OffloadedToolBody {
        detail: "STALE_OLD_BODY".to_string(),
        diffs: Vec::new(),
    })
    .expect("serialize stale body");

    let (view, mut window) = cx.add_window_view(|window, cx| {
        let mut chat =
            crate::ChatView::new(window, cx).with_tool_blob_loader(Some(Arc::new(move |_hash| {
                let (lock, cv) = &*gate_for_loader;
                let mut ready = lock.lock().expect("lock");
                while !*ready {
                    ready = cv.wait(ready).expect("wait");
                }
                Some(stale_body.clone())
            })));
        chat.model.items = vec![
            crate::ChatBlockItem::tool_call(
                501,
                1,
                crate::ToolCallBlock {
                    tool_id: "t-stale".into(),
                    badge: crate::ToolBadge::Run,
                    status: crate::ToolStatus::Completed,
                    title: "Run cmd".into(),
                    file_path: None,
                    detail: String::new(),
                    diffs: Vec::new(),
                    body_blob: Some("old_hash".to_string()),
                    content_revision: 0,
                },
            )
            .with_turn_bounds(true, true),
        ];
        chat.apply_ops(vec![crate::model::ListOp::Reset(chat.model.items.len())]);
        chat
    });
    let window = &mut window;

    // Expand tool -> starts async load for "old_hash".
    window.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.toggle_expanded(0, cx);
        });
    });

    // Before the background load completes, the tool is updated with fresh live data (body_blob = None).
    window.update(|_, cx| {
        view.update(cx, |v, _| {
            let tool = v.model.items[0].as_tool_call_mut().expect("tool");
            tool.detail = "FRESH_LIVE_BODY".to_string();
            tool.body_blob = None;
        });
    });

    // Release the blocked background loader and let the task complete.
    {
        let (lock, cv) = &*gate;
        *lock.lock().expect("lock") = true;
        cv.notify_all();
    }
    window.run_until_parked();

    window.update(|_, cx| {
        let v = view.read(cx);
        let tool = v.model.items[0].as_tool_call().expect("tool");
        assert_eq!(
            tool.detail, "FRESH_LIVE_BODY",
            "stale in-flight blob load must not overwrite newer tool body"
        );
    });
}

#[test]
fn prepare_completed_tools_skips_already_hashed_tools() {
    let mut model = crate::model::ChatSessionModel::default();
    model.items.push(crate::ChatBlockItem::tool_call(
        1,
        1,
        crate::ToolCallBlock {
            tool_id: "t1".into(),
            badge: crate::ToolBadge::Run,
            status: crate::ToolStatus::Completed,
            title: "Run tests".into(),
            file_path: None,
            detail: "ok".to_string(),
            diffs: Vec::new(),
            body_blob: None,
            content_revision: 0,
        },
    ));

    let first = model.prepare_completed_tools_for_persistence(None);
    assert_eq!(first.len(), 1);
    assert!(
        model.items[0]
            .as_tool_call()
            .expect("tool")
            .body_blob
            .is_some()
    );

    // Second call on an already-prepared (e.g. expanded) tool must not re-serialize/re-hash.
    let second = model.prepare_completed_tools_for_persistence(None);
    assert_eq!(second.len(), 0);
}

#[gpui::test]
fn rename_session_persists_custom_title_and_survives_restore(cx: &mut gpui::TestAppContext) {
    let saved_store = Arc::new(std::sync::Mutex::new(Vec::<SavedAgentSession>::new()));
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let saved_for_rename = Arc::clone(&saved_store);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| saved_for_load.lock().expect("load").clone()),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(|_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    let rec = payload.into_saved_session();
                    let mut guard = saved_for_save.lock().expect("save");
                    guard.retain(|x| x.id != rec.id);
                    guard.push(rec);
                }),
                rename: Arc::new(move |id, title| {
                    let mut guard = saved_for_rename.lock().expect("rename");
                    for x in guard.iter_mut() {
                        if x.id == id {
                            x.title = title.to_string();
                            x.custom_title = Some(title.to_string());
                        }
                    }
                }),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let (running_id, persistent_id) = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let running_id = panel.read(cx).active_session_id().expect("running id");
        let chat = store.read(cx).get(running_id).expect("sess").chat.clone();
        chat.update(cx, |chat, cx| {
            chat.input_state
                .update(cx, |input, cx| input.set_value("привет", cx));
            chat.submit_input(cx);
        });
        store.update(cx, |s, cx| s.persist_session_by_id(running_id, cx));
        let pid = store
            .read(cx)
            .get(running_id)
            .and_then(|s| s.persistent_id.clone())
            .expect("pid");
        (running_id, pid)
    });

    let restored_id = window.update(|window, cx| {
        // Rename running session -> updates running title, saved_sessions, and callback.
        store.update(cx, |s, cx| {
            assert!(s.rename_session(running_id, "  Renamed Task  ", cx));
            assert!(!s.rename_session(running_id, "   ", cx));
            let sess = s.get(running_id).expect("running");
            assert_eq!(sess.title(cx).as_ref(), "Renamed Task");
            assert_eq!(s.saved_sessions()[0].title, "Renamed Task");
            assert_eq!(
                s.saved_sessions()[0].custom_title.as_deref(),
                Some("Renamed Task")
            );
        });
        assert_eq!(saved_store.lock().expect("saved")[0].title, "Renamed Task");

        // Close running session, rename saved session directly, then restore it -> preserves custom title!
        store.update(cx, |s, cx| {
            s.close_session(running_id, cx);
            assert!(s.rename_session_by_persistent_id(&persistent_id, "Restored Custom Title", cx));
        });
        let saved = saved_store.lock().expect("saved")[0].clone();
        store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx))
    });
    store.read_with(cx, |s, cx| {
        let restored = s.get(restored_id).expect("restored session");
        assert_eq!(restored.title(cx).as_ref(), "Restored Custom Title");
    });
}

#[gpui::test]
fn cmd_n_cycles_through_open_sessions_and_wraps(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let store = cx.new(AgentSessionStore::new);
    let (panel, mut cx) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let cx = &mut cx;

    let (id1, id2, id3) = cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        let id1 = panel.read(cx).active_session_id().expect("id1");
        panel.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        let id2 = panel.read(cx).active_session_id().expect("id2");
        panel.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        let id3 = panel.read(cx).active_session_id().expect("id3");
        panel.update(cx, |p, cx| p.open_session(id1, window, cx));
        window.draw(cx).clear(cx);
        (id1, id2, id3)
    });

    cx.simulate_keystrokes("secondary-.");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id2));

    cx.simulate_keystrokes("secondary-.");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id3));

    cx.simulate_keystrokes("secondary-.");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id1));

    cx.simulate_keystrokes("secondary-shift-.");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id3));

    cx.simulate_keystrokes("secondary->");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id2));

    cx.simulate_keystrokes("secondary-shift-.");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id1));

    cx.update(|window, cx| {
        let active = store.read(cx).get(id1).expect("id1");
        assert!(
            active
                .chat
                .read(cx)
                .input_focus_handle(cx)
                .is_focused(window)
        );
    });

    // When the panel is on the empty picker view and focused, secondary-. opens the first session.
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.active_session = None;
            let focus = p.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("secondary-.");
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |p, _| p.active_session_id()), Some(id1));
}

#[gpui::test]
fn composer_draft_persists_across_quit_and_restore_with_text_images_and_zero_msg_sessions(
    cx: &mut TestAppContext,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    cx.update(crate::init);

    let saved_store: Arc<Mutex<Vec<SavedAgentSession>>> = Arc::new(Mutex::new(Vec::new()));
    let save_calls = Arc::new(AtomicUsize::new(0));
    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        let for_load = Arc::clone(&saved_store);
        let for_load_items = Arc::clone(&saved_store);
        let for_save = Arc::clone(&saved_store);
        let for_delete = Arc::clone(&saved_store);
        let save_counter = Arc::clone(&save_calls);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| for_load.lock().expect("load").clone()),
                load_items: Arc::new(move |id| {
                    for_load_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| s.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(|_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    save_counter.fetch_add(1, Ordering::Relaxed);
                    let record = payload.into_saved_session();
                    let mut guard = for_save.lock().expect("save");
                    guard.retain(|x| x.id != record.id);
                    guard.insert(0, record);
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    for_delete.lock().expect("delete").retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });
    let (_panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let png_bytes: Vec<u8> = {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 200, 30, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .expect("encode png");
        buf
    };

    // 1. Existing session: type a draft with text + inline image + zoom, then quit immediately
    //    (without waiting for the debounce timer) -> `persist_pending_sessions` flushes it.
    let (existing_id, existing_pid, zoomed_val) = window.update(|window, cx| {
        let id = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        let chat = store.read(cx).get(id).expect("sess").chat.clone();
        chat.update(cx, |chat, cx| {
            chat.input_state
                .update(cx, |input, cx| input.set_value("initial prompt", cx));
            chat.submit_input(cx);
            chat.cancel_turn(cx);
        });
        let pid = store
            .read(cx)
            .get(id)
            .and_then(|s| s.persistent_id.clone())
            .expect("persistent_id");

        let zoom = chat.update(cx, |chat, cx| {
            chat.input_state.update(cx, |input, cx| {
                input.insert_text_at_cursor("before image ", cx);
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.insert_text_at_cursor(" after image\nline 2", cx);
                let img_id = input.images()[0].id;
                input.zoom_image_by(img_id, 1.5, 0.0, cx);
                input.image_zoom(img_id)
            })
        });
        store.update(cx, AgentSessionStore::persist_pending_sessions);
        store.update(cx, |s, cx| s.close_session(id, cx));
        (id, pid, zoom)
    });
    let _ = existing_id;

    // 2. Restore the saved session -> text, inline image, and zoom are all restored intact,
    //    and closing without edits must NOT trigger a redundant re-save.
    let saves_after_quit = save_calls.load(Ordering::Relaxed);
    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == existing_pid)
            .cloned()
            .expect("saved existing session");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.read_with(cx, |chat, cx| {
            let input = chat.input_state.read(cx);
            assert_eq!(input.value(), "before image \u{FFFC} after image\nline 2");
            assert_eq!(input.images().len(), 1);
            assert_eq!(input.images()[0].bytes.as_ref(), png_bytes.as_slice());
            assert!((input.images()[0].zoom - zoomed_val).abs() < 0.01);
        });
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });
    assert_eq!(
        save_calls.load(Ordering::Relaxed),
        saves_after_quit,
        "restoring a draft and closing without edits must not re-persist"
    );

    // 3. Reopen, clear the draft, wait for debounce -> cleared draft is persisted and stays empty.
    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == existing_pid)
            .cloned()
            .expect("saved existing session");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.update(cx, |chat, cx| {
            chat.input_state
                .update(cx, |input, cx| input.set_value("", cx));
        });
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });
    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == existing_pid)
            .cloned()
            .expect("saved existing session");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.input_state.read(cx).value(), "");
            assert!(chat.input_state.read(cx).images().is_empty());
        });
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });

    // 4. Brand-new 0-message session with a draft: survives quit/restore, and clearing the
    //    draft deletes the empty draft-only saved record.
    let draft_only_pid = window.update(|window, cx| {
        let id = store.update(cx, |s, cx| s.launch_mock_agent(window, cx));
        let pid = store
            .read(cx)
            .get(id)
            .and_then(|s| s.persistent_id.clone())
            .expect("pid");
        let chat = store.read(cx).get(id).expect("sess").chat.clone();
        chat.update(cx, |chat, cx| {
            chat.model.items.clear();
            chat.input_state.update(cx, |input, cx| {
                input.set_value("unsent brand new prompt", cx);
            });
            cx.notify();
        });
        store.update(cx, AgentSessionStore::persist_pending_sessions);
        store.update(cx, |s, cx| s.close_session(id, cx));
        pid
    });

    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == draft_only_pid)
            .cloned()
            .expect("0-message draft session must be persisted");
        assert_eq!(saved.message_count, 0);
        assert_eq!(saved.title, "unsent brand new prompt");

        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.input_state.read(cx).value(), "unsent brand new prompt");
        });

        // Clearing the draft on a 0-message session removes the empty saved row on close.
        chat.update(cx, |chat, cx| {
            chat.input_state
                .update(cx, |input, cx| input.set_value("", cx));
        });
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });
    assert!(
        saved_store
            .lock()
            .expect("saved")
            .iter()
            .all(|s| s.id != draft_only_pid),
        "clearing the draft on a 0-message session must delete its empty saved record"
    );
}

#[gpui::test]
fn test_registry_install_error_renders_banner_and_inline_card_and_dismisses(
    cx: &mut TestAppContext,
) {
    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    window.update(|_, cx| {
        store.update(cx, |s, cx| {
            s.set_registry_agents_for_test(vec![crate::acp_registry::ACPRegistryAgentEntry {
                id: "codex-acp".to_string(),
                name: "Codex".to_string(),
                version: "2.17.0".to_string(),
                description: "OpenAI Codex via ACP".to_string(),
                authors: Some(vec!["OpenAI".to_string()]),
                distribution: crate::acp_registry::ACPRegistryDistribution {
                    npx: Some(crate::acp_registry::ACPRegistryNpxDistribution {
                        package: "@agentclientprotocol/codex-acp@2.17.0".to_string(),
                        args: None,
                        env: None,
                    }),
                    binary: None,
                },
                ..Default::default()
            }]);
            let msg = crate::shell_env::npx_install_error("Codex");
            s.registry_error = Some(msg.clone());
            s.registry_install_error = Some(("codex-acp".to_string(), msg));
            cx.notify();
        });
        panel.update(cx, |p, cx| {
            p.empty_tab = super::EmptyTab::Registry;
            cx.notify();
        });
    });

    window.run_until_parked();
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(window.debug_bounds("registry-error-banner").is_some());
    assert!(
        window
            .debug_bounds("registry-agent-install-error")
            .is_some()
    );

    let dismiss_bounds = window
        .debug_bounds("registry-error-dismiss")
        .expect("dismiss button bounds");
    window.simulate_click(dismiss_bounds.center(), gpui::Modifiers::default());
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
        let s = store.read(cx);
        assert!(s.registry_error.is_none());
        assert!(s.registry_install_error.is_none());
    });
    assert!(window.debug_bounds("registry-error-banner").is_none());
    assert!(
        window
            .debug_bounds("registry-agent-install-error")
            .is_none()
    );
}

#[gpui::test]
fn subagent_panel_header_and_back_navigation_step_through_hierarchy(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        RunningStateUpdate, SessionId, SessionNotification, SessionUpdate, StateUpdate,
        SubagentUpdate,
    };

    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let root_id = window.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        panel.read(cx).active_session_id().expect("active root")
    });

    window.update(|_, cx| {
        let root_chat = store.read(cx).get(root_id).expect("session").chat.clone();
        root_chat.update(cx, |chat, cx| {
            chat.acp.is_acp = true;
            chat.model.session_id = SessionId::new("root_1");
            chat.handle_acp_event(
                crate::acp_client::AcpEvent::Notification(SessionNotification::new(
                    "root_1",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("child_1")
                            .title("Reviewer")
                            .state(StateUpdate::Running(RunningStateUpdate::new())),
                    ),
                )),
                cx,
            );
            chat.handle_acp_event(
                crate::acp_client::AcpEvent::Notification(SessionNotification::new(
                    "child_1",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("grandchild_1")
                            .title("Diff reader")
                            .state(StateUpdate::Running(RunningStateUpdate::new())),
                    ),
                )),
                cx,
            );
        });
    });

    window.update(|window, cx| {
        let t = ChatTheme::vesper();
        assert!(!panel.read(cx).is_viewing_subagent(cx));

        panel.update(cx, |p, cx| {
            p.open_subagent(root_id, "grandchild_1".to_string(), window, cx);
        });
        assert!(panel.read(cx).is_viewing_subagent(cx));
        assert_eq!(panel.read(cx).active_subagent_id(), Some("grandchild_1"));
        assert!(
            panel
                .read(cx)
                .render_header_selector(t.accent, t.dim, cx)
                .is_some()
        );

        // Back from grandchild steps up to child.
        panel.update(cx, AgentPanel::go_back);
        assert!(panel.read(cx).is_viewing_subagent(cx));
        assert_eq!(panel.read(cx).active_session_id(), Some(root_id));
        assert_eq!(panel.read(cx).active_subagent_id(), Some("child_1"));

        // Back from child steps up to root session (stays in session).
        panel.update(cx, AgentPanel::go_back);
        assert!(!panel.read(cx).is_viewing_subagent(cx));
        assert_eq!(panel.read(cx).active_session_id(), Some(root_id));
        assert_eq!(panel.read(cx).active_subagent_id(), None);

        // Back from root returns to empty picker.
        panel.update(cx, AgentPanel::go_back);
        assert_eq!(panel.read(cx).active_session_id(), None);

        // return_to_picker jumps directly from subagent to empty picker.
        panel.update(cx, |p, cx| {
            p.open_subagent(root_id, "child_1".to_string(), window, cx);
        });
        assert!(panel.read(cx).is_viewing_subagent(cx));
        panel.update(cx, AgentPanel::return_to_picker);
        assert_eq!(panel.read(cx).active_session_id(), None);
        assert_eq!(panel.read(cx).active_subagent_id(), None);
    });
}

#[gpui::test]
fn split_panels_subagent_navigation_is_scoped_to_source_view(cx: &mut TestAppContext) {
    use agent_client_protocol::v1::schema::{
        RunningStateUpdate, SessionId, SessionNotification, SessionUpdate, StateUpdate,
        SubagentUpdate,
    };

    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel_root, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let panel_sub = window.update(|_, cx| cx.new(|cx| AgentPanel::new(store.clone(), cx)));

    let root_id = window.update(|window, cx| {
        panel_root.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        panel_root.read(cx).active_session_id().expect("root id")
    });

    let root_chat =
        window.update(|_, cx| store.read(cx).get(root_id).expect("session").chat.clone());

    window.update(|_, cx| {
        root_chat.update(cx, |chat, cx| {
            chat.model.session_id = SessionId::new("root_split");
            chat.handle_acp_event(
                crate::AcpEvent::Notification(SessionNotification::new(
                    "root_split",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("sub_a")
                            .title("Sub A")
                            .state(StateUpdate::Running(RunningStateUpdate::new())),
                    ),
                )),
                cx,
            );
            chat.handle_acp_event(
                crate::AcpEvent::Notification(SessionNotification::new(
                    "root_split",
                    SessionUpdate::SubagentUpdate(
                        SubagentUpdate::new("sub_b")
                            .title("Sub B")
                            .state(StateUpdate::Running(RunningStateUpdate::new())),
                    ),
                )),
                cx,
            );
        });
    });

    window.update(|window, cx| {
        panel_sub.update(cx, |p, cx| {
            p.open_subagent(root_id, "sub_a".to_string(), window, cx);
        });
        // `root_chat_view` must always point to the interactive parent even while viewing a subagent.
        assert_eq!(
            panel_sub.read(cx).root_chat_view(cx),
            Some(root_chat.clone())
        );
    });

    // Navigating from `panel_root` (source = None) to `sub_b` must NOT hijack `panel_sub` (on `sub_a`).
    window.update(|_, cx| {
        root_chat.update(cx, |cv, cx| {
            cv.emit_subagent_navigate(Some("sub_b".to_string()), false, cx);
        });
    });
    cx.run_until_parked();

    window.update(|_, cx| {
        assert_eq!(panel_root.read(cx).active_subagent_id(), Some("sub_b"));
        assert_eq!(panel_sub.read(cx).active_subagent_id(), Some("sub_a"));
    });

    // Opening a missing subagent falls back to root with `active_subagent_id == None`.
    window.update(|window, cx| {
        panel_sub.update(cx, |p, cx| {
            p.open_subagent(root_id, "does_not_exist".to_string(), window, cx);
        });
        assert_eq!(panel_sub.read(cx).active_subagent_id(), None);
    });
}

#[gpui::test]
fn sessions_popover_occludes_underlying_chat_tool_row_hover(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};

    cx.update(crate::init);

    let store = cx.new(AgentSessionStore::new);
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

    let chat = window.update(|window, cx| {
        panel.update(cx, |p, cx| p.launch_mock_agent(window, cx));
        let id = panel.read(cx).active_session_id().expect("active session");
        let chat = store.read(cx).get(id).expect("session").chat.clone();
        chat.update(cx, |v, _| {
            v.model.items = vec![
                crate::ChatBlockItem::tool_call(
                    301,
                    1,
                    crate::ToolCallBlock {
                        tool_id: "sess-pop-hover".into(),
                        badge: crate::ToolBadge::Read,
                        status: crate::ToolStatus::Completed,
                        title: "lib.rs".into(),
                        file_path: Some("/abs/lib.rs".into()),
                        detail: "pub fn ok() {}".to_string(),
                        diffs: Vec::new(),
                        body_blob: None,
                        content_revision: 0,
                    },
                )
                .with_turn_bounds(true, true),
            ];
            v.apply_ops(vec![crate::model::ListOp::Reset(v.model.items.len())]);
        });
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        chat
    });

    let (tool_pt, backdrop_pt) = window.update(|_, cx| {
        let b = chat.read(cx).row_bounds(0).expect("tool row bounds");
        (
            point(b.origin.x + px(120.), b.center().y),
            point(b.right() - px(24.), b.center().y),
        )
    });

    window.simulate_mouse_move(tool_pt, None, Modifiers::default());
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(chat.read(cx).render_cache.hovered_tool_row.get(), Some(301));
    });

    // Open sessions popover anchored over the top-left of the chat panel.
    window.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_sessions_popover(point(px(12.), px(12.)), cx);
        });
        window.draw(cx).clear(cx);
    });

    for pt in [tool_pt, backdrop_pt] {
        window.simulate_mouse_move(pt, None, Modifiers::default());
        window.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = chat.read(cx);
            assert!(!v.list_state.is_viewport_hovered(window));
            assert_eq!(v.render_cache.hovered_tool_row.get(), None);
        });
    }
}

#[gpui::test]
fn queued_prompt_survives_quota_error_and_agent_restart(cx: &mut TestAppContext) {
    use crate::acp_client::{AcpCommand, AcpEvent, AcpLaunchConfig, RemoteAcpConnector};
    use crate::acp_registry::InstalledAgent;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use futures::future::BoxFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PendingConnector;
    impl RemoteAcpConnector for PendingConnector {
        fn spawn_remote_connection(
            &self,
            _config: AcpLaunchConfig,
            _cmd_rx: async_channel::Receiver<AcpCommand>,
            _event_tx: async_channel::Sender<AcpEvent>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(std::future::pending())
        }
    }

    cx.update(crate::init);

    let saved_store: Arc<Mutex<Vec<SavedAgentSession>>> = Arc::new(Mutex::new(Vec::new()));
    let save_calls = Arc::new(AtomicUsize::new(0));
    let test_agent = InstalledAgent {
        id: "test-acp".to_string(),
        name: "Test ACP".to_string(),
        version: "1.0.0".to_string(),
        description: String::new(),
        provider: String::new(),
        command: "/nonexistent-acp-bin".to_string(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        is_npx: false,
        profile: None,
    };

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.push_installed_agent_for_test(test_agent.clone());
        s.set_remote_connector(Some(Arc::new(PendingConnector)));
        let for_load = Arc::clone(&saved_store);
        let for_load_items = Arc::clone(&saved_store);
        let for_save = Arc::clone(&saved_store);
        let for_delete = Arc::clone(&saved_store);
        let save_counter = Arc::clone(&save_calls);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| for_load.lock().expect("load").clone()),
                load_items: Arc::new(move |id| {
                    for_load_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| s.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(|_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    save_counter.fetch_add(1, Ordering::Relaxed);
                    let record = payload.into_saved_session();
                    let mut guard = for_save.lock().expect("save");
                    guard.retain(|x| x.id != record.id);
                    guard.insert(0, record);
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    for_delete.lock().expect("delete").retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });
    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    let png_bytes: Vec<u8> = {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(4, 2, image::Rgba([20, 120, 220, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .expect("encode png");
        buf
    };

    // Scenario A: Quota error -> Close Session -> Reopen -> Replay + Connected -> Manual Send.
    let (cmd_tx1, cmd_rx1) = async_channel::unbounded();
    let (session_id, zoomed_val, expected_queued_value) = window.update(|window, cx| {
        let id = store.update(cx, |s, cx| {
            s.launch_acp_agent(&test_agent, std::path::PathBuf::from("/tmp"), window, cx)
        });
        let chat = store.read(cx).get(id).expect("sess").chat.clone();
        let (zoom, queued_val) = chat.update(cx, |v, cx| {
            v.acp.tasks.clear();
            v.acp.cmd_tx = Some(cmd_tx1);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("quota-sess-1"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            v.input_state
                .update(cx, |input, cx| input.set_value("finish refactor", cx));
            v.submit_input(cx);
            assert!(v.model.is_streaming);

            let zoom = v.input_state.update(cx, |input, cx| {
                input.insert_text_at_cursor("queued ", cx);
                input.insert_image_bytes(
                    png_bytes.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.insert_text_at_cursor(" after quota", cx);
                let img_id = input.images()[0].id;
                input.zoom_image_by(img_id, 1.5, 0.0, cx);
                input.image_zoom(img_id)
            });
            v.submit_input(cx);
            assert_eq!(v.queue.queued_prompts.len(), 1);
            let queued_val = v.queue.queued_prompts[0].input.read(cx).value().to_string();
            (zoom, queued_val)
        });
        (id, zoom, queued_val)
    });
    assert!(matches!(cmd_rx1.try_recv(), Ok(AcpCommand::SendPrompt(_))));

    window.run_until_parked_with_frame();
    window.update(|_, cx| {
        assert_eq!(
            store
                .read(cx)
                .get(session_id)
                .and_then(|s| s.persistent_id.as_deref()),
            Some("quota-sess-1")
        );
        let chat = store.read(cx).get(session_id).expect("sess").chat.clone();
        chat.update(cx, |v, cx| {
            v.handle_acp_event(AcpEvent::Error("Quota exceeded".to_string()), cx);
            v.handle_acp_event(AcpEvent::Disconnected, cx);
            assert!(!v.model.is_streaming);
            assert_eq!(v.queue.queued_prompts.len(), 1);
        });
        store.update(cx, |s, cx| s.close_session(session_id, cx));
    });

    let saves_after_close = save_calls.load(Ordering::Relaxed);
    let (cmd_tx2, cmd_rx2) = async_channel::unbounded();
    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == "quota-sess-1")
            .cloned()
            .expect("saved session after close");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.update(cx, |v, cx| {
            v.acp.tasks.clear();
            v.acp.cmd_tx = Some(cmd_tx2);
            assert_eq!(v.queue.queued_prompts.len(), 1);
            let q_input = v.queue.queued_prompts[0].input.read(cx);
            assert_eq!(q_input.value(), expected_queued_value.as_str());
            assert_eq!(q_input.images().len(), 1);
            assert_eq!(q_input.images()[0].bytes.as_ref(), png_bytes.as_slice());
            assert!((q_input.images()[0].zoom - zoomed_val).abs() < 0.01);

            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("quota-sess-1"),
                    SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("finish refactor"),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    SessionId::new("quota-sess-1"),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new("Working..."),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("quota-sess-1"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            assert_eq!(
                v.queue.queued_prompts.len(),
                1,
                "restored queued prompt must stay paused after connect"
            );
        });
        assert!(
            cmd_rx2.try_recv().is_err(),
            "restored queued prompt must not auto-dispatch on reconnect"
        );
        // Open the restored session in the panel and verify `queued-send-0` is rendered.
        panel.update(cx, |p, cx| p.open_session(restored_id, window, cx));
        window.draw(cx).clear(cx);
        assert!(
            window.debug_bounds("queued-send-0").is_some(),
            "queued-send-0 must be rendered on restored paused prompt"
        );
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });
    assert_eq!(
        save_calls.load(Ordering::Relaxed),
        saves_after_close,
        "closing a restored session without edits must not re-save"
    );

    // Reopen, edit queued prompt on the same line (without height change), flush observer,
    // close, and reopen to verify the edit persisted.
    let (cmd_tx3, _cmd_rx3) = async_channel::unbounded();
    let edited_restored_id = window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == "quota-sess-1")
            .cloned()
            .expect("saved session");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        let q_ent = chat.update(cx, |v, cx| {
            v.acp.tasks.clear();
            v.acp.cmd_tx = Some(cmd_tx3);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("quota-sess-1"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            v.queue.queued_prompts[0].input.clone()
        });
        q_ent.update(cx, |inp, cx| {
            inp.set_value("edited queued msg", cx);
        });
        restored_id
    });
    window.run_until_parked_with_frame();
    window.update(|_, cx| {
        store.update(cx, |s, cx| s.close_session(edited_restored_id, cx));
    });

    // Verify edited text persisted, send it manually, finish turn, close & reopen -> stays empty.
    let (cmd_tx4, cmd_rx4) = async_channel::unbounded();
    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == "quota-sess-1")
            .cloned()
            .expect("saved session");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.update(cx, |v, cx| {
            v.acp.tasks.clear();
            v.acp.cmd_tx = Some(cmd_tx4);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("quota-sess-1"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            assert_eq!(v.queue.queued_prompts.len(), 1);
            assert_eq!(
                v.queue.queued_prompts[0].input.read(cx).value(),
                "edited queued msg"
            );
            let qid = v.queue.queued_prompts[0].id;
            v.send_queued_prompt_now(qid, cx);
            assert!(v.queue.queued_prompts.is_empty());
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });
    match cmd_rx4.try_recv().expect("manual send dispatches prompt") {
        AcpCommand::SendPrompt(blocks) => {
            assert!(matches!(
                blocks.first(),
                Some(ContentBlock::Text(t)) if t.text == "edited queued msg"
            ));
        }
        other => panic!("expected SendPrompt, got {other:?}"),
    }

    // Reopen after send -> queued_prompts stays empty (no ghost resurrection).
    window.update(|window, cx| {
        let saved = saved_store
            .lock()
            .expect("saved")
            .iter()
            .find(|s| s.id == "quota-sess-1")
            .cloned()
            .expect("saved session");
        let restored_id = store.update(cx, |s, cx| s.restore_saved_session(&saved, window, cx));
        let chat = store
            .read(cx)
            .get(restored_id)
            .expect("restored")
            .chat
            .clone();
        chat.update(cx, |v, _| {
            v.acp.tasks.clear();
            assert!(v.queue.queued_prompts.is_empty());
        });
        store.update(cx, |s, cx| s.close_session(restored_id, cx));
    });

    // Scenario B: `kill_remote_session` persists dirty queued prompt before shutdown.
    let remote_saved = SavedAgentSession {
        id: "rsess-queue-kill".to_string(),
        agent_id: "test-acp".to_string(),
        agent_name: "Test ACP".to_string(),
        profile: "Default".to_string(),
        cwd: "remote://agy/root/repo".to_string(),
        title: "Remote task".to_string(),
        message_count: 1,
        prompt_count: 1,
        items_json: "[]".to_string(),
        created_at: 10,
        updated_at: 20,
        remote_host_id: Some("agy".to_string()),
        last_seq: 1,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    };
    window.update(|window, cx| {
        let id = store.update(cx, |s, cx| {
            s.restore_saved_session(&remote_saved, window, cx)
        });
        let chat = store.read(cx).get(id).expect("remote").chat.clone();
        let (r_tx, _r_rx) = async_channel::unbounded();
        chat.update(cx, |v, cx| {
            v.acp.tasks.clear();
            v.acp.cmd_tx = Some(r_tx);
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("rsess-queue-kill"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            v.enqueue_parts(
                vec![crate::text_input::PromptPart::Text(
                    "survive remote kill".to_string(),
                )],
                cx,
            );
        });
    });
    window.run_until_parked_with_frame();
    window.update(|_, cx| {
        store.update(cx, |s, cx| {
            s.kill_remote_session("agy", "rsess-queue-kill", cx);
        });
    });
    let persisted_remote = saved_store
        .lock()
        .expect("saved")
        .iter()
        .find(|s| s.id == "rsess-queue-kill")
        .cloned()
        .expect("remote session must be persisted before kill_remote_session shutdown");
    let parsed_remote = crate::model::PersistedChatSession::from_json(&persisted_remote.items_json)
        .expect("parse remote json");
    assert_eq!(parsed_remote.queued_prompts.len(), 1);
    assert_eq!(parsed_remote.queued_prompts[0].text, "survive remote kill");
}

#[gpui::test]
fn empty_tabs_scroll_across_full_panel_width_and_edges(cx: &mut TestAppContext) {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

    cx.update(crate::init);

    let sessions: Vec<SavedAgentSession> = (0..300)
        .map(|i| SavedAgentSession {
            id: format!("sess-{i:03}"),
            agent_id: "mock".to_string(),
            agent_name: "Mock Agent".to_string(),
            profile: "Default".to_string(),
            cwd: String::new(),
            title: format!("Session {i}"),
            message_count: 2,
            prompt_count: 1,
            items_json: String::new(),
            created_at: 1000 + i64::from(i),
            updated_at: 2000 + i64::from(i),
            remote_host_id: None,
            last_seq: 0,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        })
        .collect();
    let saved_store = Arc::new(Mutex::new(sessions));
    let saved_for_load = Arc::clone(&saved_store);
    let saved_for_items = Arc::clone(&saved_store);
    let saved_for_save = Arc::clone(&saved_store);
    let saved_for_delete = Arc::clone(&saved_store);

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| saved_for_load.lock().expect("load").clone()),
                load_items: Arc::new(move |id| {
                    saved_for_items
                        .lock()
                        .expect("load_items")
                        .iter()
                        .find(|x| x.id == id)
                        .map(|x| x.items_json.clone())
                }),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(|_, _| Vec::new()),
                save: Arc::new(move |payload| {
                    saved_for_save
                        .lock()
                        .expect("save")
                        .push(payload.into_saved_session());
                }),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(move |id| {
                    saved_for_delete
                        .lock()
                        .expect("delete")
                        .retain(|x| x.id != id);
                }),
            },
            cx,
        );
        s
    });

    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
    let window = &mut window;

    // Sessions tab: full-width virtualized scroll hit area, flush bottom edge, hover suppression.
    window.simulate_resize(gpui::size(px(1200.), px(700.)));
    window.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.empty_tab = EmptyTab::Sessions;
            cx.notify();
        });
    });
    window.run_until_parked_with_frame();

    let (saved_bounds, saved_max_y, unmeasured) = panel.read_with(window, |panel, _| {
        (
            panel.saved_list_state.viewport_bounds(),
            panel.saved_list_state.max_offset_for_scrollbar().y,
            panel.saved_list_state.unmeasured_count_for_test(),
        )
    });
    assert!(
        saved_bounds.size.width >= px(1190.),
        "expected saved-sessions-list to span full panel width, got {:?}",
        saved_bounds.size.width
    );
    assert!(
        saved_bounds.bottom() >= px(699.),
        "expected saved-sessions-list to reach panel bottom, got {:?}",
        saved_bounds.bottom()
    );
    assert!(
        saved_max_y > px(10_000.),
        "expected 300 session rows to overflow substantially, got max_offset={saved_max_y:?}"
    );
    assert!(
        unmeasured > 250,
        "expected saved-sessions-list to virtualize rows, got unmeasured={unmeasured}/300"
    );
    assert!(
        !panel.read_with(window, |panel, _| panel
            .saved_list_state
            .is_hover_suppressed_on_scroll()),
        "hover should not be suppressed before scrolling"
    );

    // Scroll from the left empty margin (well outside the centered 460px column).
    window.simulate_event(ScrollEvent {
        position: gpui::point(px(100.), px(400.)),
        delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    window.run_frame();
    let (saved_offset_y, suppressed_after_scroll) = panel.read_with(window, |panel, _| {
        (
            panel.saved_list_state.scroll_px_offset_for_scrollbar().y,
            panel.saved_list_state.is_hover_suppressed_on_scroll(),
        )
    });
    assert!(
        saved_offset_y < px(-50.),
        "expected scrolling in left margin to scroll sessions list, got {saved_offset_y:?}"
    );
    assert!(
        suppressed_after_scroll,
        "expected hover to be suppressed while scrolling"
    );

    // Moving the pointer clears scroll hover suppression.
    window.simulate_mouse_move(gpui::point(px(120.), px(410.)), None, Modifiers::default());
    window.run_frame();
    assert!(
        !panel.read_with(window, |panel, _| panel
            .saved_list_state
            .is_hover_suppressed_on_scroll()),
        "expected pointer move to restore hover after scrolling"
    );

    // Scrollbar jump repositions the virtualized list.
    panel.read_with(window, |panel, _| {
        panel
            .saved_list_state
            .set_offset_from_scrollbar(gpui::point(px(0.), px(-1500.)));
    });
    window.run_frame();
    let jumped_y = panel.read_with(window, |panel, _| {
        panel.saved_list_state.scroll_px_offset_for_scrollbar().y
    });
    assert!(
        jumped_y < px(-1000.),
        "expected scrollbar jump to scroll down, got {jumped_y:?}"
    );

    // Agents tab: full-width scroll hit area in a short wide window.
    window.simulate_resize(gpui::size(px(1200.), px(200.)));
    window.update(|window, cx| {
        for _ in 0..4 {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        }
        panel.update(cx, |panel, cx| {
            panel.active_session = None;
            panel.empty_tab = EmptyTab::Agents;
            cx.notify();
        });
    });
    window.run_until_parked_with_frame();

    let (picker_bounds, picker_max_y) = panel.read_with(window, |panel, _| {
        (
            panel.empty_picker_scroll.bounds(),
            panel.empty_picker_scroll.max_offset().y,
        )
    });
    assert!(
        picker_bounds.size.width >= px(1190.),
        "expected empty-picker-scroll to span full panel width, got {:?}",
        picker_bounds.size.width
    );
    assert!(
        picker_bounds.bottom() >= px(199.),
        "expected empty-picker-scroll to reach panel bottom, got {:?}",
        picker_bounds.bottom()
    );
    assert!(
        picker_max_y > px(0.),
        "expected Agents tab picker to overflow short window, got max_offset={picker_max_y:?}"
    );

    window.simulate_event(ScrollEvent {
        position: gpui::point(px(100.), px(140.)),
        delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-80.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    window.run_frame();
    let picker_offset_y = panel.read_with(window, |panel, _| panel.empty_picker_scroll.offset().y);
    assert!(
        picker_offset_y < px(0.),
        "expected scrolling in left margin to scroll Agents picker, got {picker_offset_y:?}"
    );
}

#[gpui::test]
fn sessions_search_runs_async_with_debounce_and_cancels_stale_queries(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let search_queries = Arc::new(Mutex::new(Vec::<String>::new()));
    let queries_for_cb = Arc::clone(&search_queries);
    let saved = vec![SavedAgentSession {
        id: "sess-async-1".to_string(),
        agent_id: "mock".to_string(),
        agent_name: "Mock Agent".to_string(),
        profile: "Default".to_string(),
        cwd: String::new(),
        title: "Unrelated title".to_string(),
        message_count: 2,
        prompt_count: 1,
        items_json: String::new(),
        created_at: 1000,
        updated_at: 2000,
        remote_host_id: None,
        last_seq: 0,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    }];
    let saved_for_load = saved.clone();

    let store = cx.new(|cx| {
        let mut s = AgentSessionStore::new(cx);
        s.set_session_persistence(
            SessionPersistenceCallbacks {
                load: Arc::new(move |_| saved_for_load.clone()),
                load_items: Arc::new(|_| None),
                load_tool_blob: Arc::new(|_| None),
                search_snippets: Arc::new(move |_, query| {
                    queries_for_cb
                        .lock()
                        .expect("queries lock")
                        .push(query.to_string());
                    if query == "needle" {
                        vec![(
                            "sess-async-1".to_string(),
                            "found needle in conversation".to_string(),
                        )]
                    } else {
                        Vec::new()
                    }
                }),
                save: Arc::new(|_| {}),
                rename: Arc::new(|_, _| {}),
                delete: Arc::new(|_| {}),
            },
            cx,
        );
        s
    });

    let (panel, mut window) = cx.add_window_view(|_, cx| AgentPanel::new(store, cx));
    let window = &mut window;

    window.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.empty_tab = EmptyTab::Sessions;
            panel.toggle_sessions_search(window, cx);
            panel
                .sessions_search
                .update(cx, |input, cx| input.set_value("nee", cx));
        });
        window.refresh();
    });

    // Rapid follow-up keystrokes before the 80 ms debounce must not execute the stale query.
    assert!(
        search_queries.lock().expect("queries lock").is_empty(),
        "search must not run synchronously during render/input before debounce"
    );

    window.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel
                .sessions_search
                .update(cx, |input, cx| input.set_value("needle", cx));
        });
    });

    cx.background_executor()
        .advance_clock(std::time::Duration::from_millis(120));
    window.run_until_parked_with_frame();

    let executed = search_queries.lock().expect("queries lock").clone();
    assert_eq!(
        executed,
        vec!["needle".to_string()],
        "stale debounced query must be cancelled so only the final query hits the DB"
    );

    let cached_snippet = panel.read_with(window, |panel, cx| {
        panel
            .cached_session_snippets("needle", cx)
            .and_then(|map| map.get("sess-async-1").cloned())
    });
    assert_eq!(
        cached_snippet.as_deref(),
        Some("found needle in conversation")
    );
}
