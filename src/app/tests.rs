use super::editor::preserve_manual_files_on_snapshot;
use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
use gpui::TestBackgroundExecutorExt as _;
use std::collections::HashSet;

#[test]
fn preserve_manual_files_on_snapshot_keeps_clean_committed_file_excerpts() {
    let mut old_mb = MultiBuffer::new();
    let buf_manual = Buffer::new("src/manual.rs", vec!["fn kept() {}".into()], 1, 0, 0);
    let id_manual = old_mb.add_buffer(buf_manual);
    old_mb.add_excerpt(Excerpt::new(
        id_manual,
        "src/manual.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));
    let buf_diff = Buffer::new("src/diff.rs", vec!["fn d() {}".into()], 1, 0, 0);
    let id_diff = old_mb.add_buffer(buf_diff);
    old_mb.add_excerpt(Excerpt::new(
        id_diff,
        "src/diff.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));

    let mut next_mb = MultiBuffer::new();
    let buf_diff2 = Buffer::new("src/diff.rs", vec!["fn d2() {}".into()], 1, 0, 0);
    let id_diff2 = next_mb.add_buffer(buf_diff2);
    next_mb.add_excerpt(Excerpt::new(
        id_diff2,
        "src/diff.rs",
        FileDiffStatus::Modified,
        0..1,
        None,
        true,
    ));

    let mut manual = HashSet::new();
    manual.insert("src/manual.rs".to_string());

    let missing = preserve_manual_files_on_snapshot(&old_mb, &mut next_mb, &manual);
    assert_eq!(missing, vec!["src/manual.rs".to_string()]);
    assert!(
        next_mb
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == "src/manual.rs")
    );
    assert!(
        next_mb
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == "src/diff.rs")
    );
}

#[test]
fn compute_vertical_thumb_handles_small_viewport_and_nan() {
    use super::compute_vertical_thumb;
    // Previously panicked with `min > max` when 16.0 < vp_f < 28.0.
    let (top, thumb) = compute_vertical_thumb(20.0, 100.0, 50.0).expect("visible");
    assert_eq!(thumb, 20.0);
    assert_eq!(top, 0.0);

    let (top, thumb) = compute_vertical_thumb(200.0, 100.0, f32::NAN).expect("sanitized");
    assert!(thumb.is_finite() && top == 0.0);

    assert!(compute_vertical_thumb(f32::NAN, 100.0, 0.0).is_none());
    assert!(compute_vertical_thumb(200.0, f32::NAN, 0.0).is_none());
}

#[gpui::test]
fn markdown_preview_end_to_end_toggle_watcher_and_escape(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, RepoWatchEvent, init};
    use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus};
    use gpui::Focusable as _;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-md-preview-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let md_file = dir.join("README.md");
    std::fs::write(&md_file, "# Initial Title\n\nBody text.\n").expect("write md");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);

        let buf = Buffer::new(
            "README.md",
            vec!["# Initial Title".into(), String::new(), "Body text.".into()],
            1,
            0,
            0,
        );
        let mb = std::sync::Arc::make_mut(&mut app.multi_buffer);
        let bid = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            bid,
            "README.md",
            FileDiffStatus::Modified,
            0..3,
            None,
            true,
        ));
        app.files.manually_opened.insert("README.md".to_string());
        app.refresh_display_map(cx);
        app.ensure_editor_panel_visible(cx);
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();

    // Trigger preview request from the active MultiBufferView (as eye icon click does).
    let editor = app.read_with(cx, |app, _| {
        super::PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    editor.update(cx, |mb, cx| {
        mb.request_preview_markdown("README.md".to_string(), cx);
    });
    cx.run_until_parked();

    let preview_panel = app.read_with(cx, |app, _| {
        super::PanelId::ALL
            .into_iter()
            .find(|&id| {
                app.slots[id.index()]
                    .markdown_preview
                    .as_ref()
                    .is_some_and(|p| p.rel_path == "README.md")
            })
            .expect("active preview panel")
    });

    // Verify live file watcher reloads updated markdown content on disk.
    std::fs::write(&md_file, "# Updated Title\n\nFresh content.\n").expect("update md");
    app.update(cx, |app, cx| {
        app.handle_repo_watch_event(
            RepoWatchEvent::FilesChanged(vec!["README.md".to_string()]),
            cx,
        );
    });
    cx.run_until_parked();

    app.update(cx, |app, cx| {
        let pv = app.slots[preview_panel.index()]
            .markdown_preview
            .as_ref()
            .expect("active preview")
            .view
            .clone();
        pv.update(cx, |v, cx| {
            v.set_search_query("Updated".to_string(), cx);
            assert_eq!(v.search_match_count(), 1);
            v.set_search_query(String::new(), cx);
        });
    });

    // Toggle back to editor via Cmd+E, then toggle back to preview via Cmd+E.
    cx.update(|window, cx| {
        let focus = app.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-e"));
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.slots[preview_panel.index()].markdown_preview.is_none()
    }));

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-e"));
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.slots[preview_panel.index()].markdown_preview.is_some()
    }));

    // Escape dismisses preview when no search/selection is active.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.slots[preview_panel.index()].markdown_preview.is_none()
    }));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn two_editor_panels_preview_and_act_independently(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus};
    use gpui::Focusable as _;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-two-md-panels-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("ONE.md"), "# First Document\n\nAlpha text.\n").expect("one");
    std::fs::write(dir.join("TWO.md"), "# Second Document\n\nBeta text.\n").expect("two");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);

        for (name, body) in [("ONE.md", "Alpha text."), ("TWO.md", "Beta text.")] {
            let buf = Buffer::new(name, vec![format!("# {name}"), body.into()], 1, 0, 0);
            let mb = std::sync::Arc::make_mut(&mut app.multi_buffer);
            let bid = mb.add_buffer(buf);
            mb.add_excerpt(Excerpt::new(
                bid,
                name,
                FileDiffStatus::Modified,
                0..2,
                None,
                true,
            ));
            app.files.manually_opened.insert(name.to_string());
        }
        app.refresh_display_map(cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        app.select_panel_content(PanelId::Right, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        if !app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();

    // Request different markdown previews from Center and Right editors independently.
    let (center_editor, right_editor) = app.read_with(cx, |app, _| {
        (
            app.slots[PanelId::Center.index()]
                .editor
                .clone()
                .expect("center editor"),
            app.slots[PanelId::Right.index()]
                .editor
                .clone()
                .expect("right editor"),
        )
    });

    center_editor.update(cx, |mb, cx| {
        mb.request_preview_markdown("ONE.md".to_string(), cx);
    });
    cx.run_until_parked();

    right_editor.update(cx, |mb, cx| {
        mb.request_preview_markdown("TWO.md".to_string(), cx);
    });
    cx.run_until_parked();

    let (center_pv, right_pv) = app.read_with(cx, |app, _| {
        let p1 = app.slots[PanelId::Center.index()]
            .markdown_preview
            .as_ref()
            .expect("center preview");
        let p2 = app.slots[PanelId::Right.index()]
            .markdown_preview
            .as_ref()
            .expect("right preview");
        assert_eq!(p1.rel_path, "ONE.md");
        assert_eq!(p2.rel_path, "TWO.md");
        assert_ne!(p1.view, p2.view);
        (p1.view.clone(), p2.view.clone())
    });

    // Focusing Right preview and opening search (Cmd+F) must not open search in Center.
    cx.update(|window, cx| {
        let focus = right_pv.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
    cx.run_until_parked();
    assert!(right_pv.read_with(cx, |v, _| v.is_search_open()));
    assert!(!center_pv.read_with(cx, |v, _| v.is_search_open()));

    // Escape closes Right's search bar without closing either preview.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!right_pv.read_with(cx, |v, _| v.is_search_open()));
    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Center.index()]
            .markdown_preview
            .is_some()
            && app.slots[PanelId::Right.index()].markdown_preview.is_some()
    }));

    // Cmd+E while focused on Right closes only Right preview, keeping Center open.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-e"));
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Center.index()]
            .markdown_preview
            .is_some()
            && app.slots[PanelId::Right.index()].markdown_preview.is_none()
    }));

    // Opening a non-markdown or another file in Right via target_editor_panel does not close Center preview.
    std::fs::write(dir.join("THREE.md"), "# Third Document\n").expect("three");
    app.update(cx, |app, cx| {
        app.open_file_in_multibuffer(&dir.join("THREE.md"), "THREE.md", cx);
    });
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Center.index()]
            .markdown_preview
            .as_ref()
            .is_some_and(|p| p.rel_path == "ONE.md")
            && app.slots[PanelId::Right.index()].markdown_preview.is_none()
    }));

    // Focusing Center preview and pressing Escape closes only Center preview.
    cx.update(|window, cx| {
        let focus = center_pv.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Center.index()]
            .markdown_preview
            .is_none()
    }));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn files_tree_eye_button_opens_markdown_preview(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::files::load_directories_batch;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-files-eye-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("README.md"), "# From Files\n\nPreview body.\n").expect("md");
    std::fs::write(dir.join("main.rs"), "fn main() {}\n").expect("rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        let root_gen = app.files.tree.root_generation();
        let loaded = load_directories_batch(vec![dir.clone()], Some(&dir));
        app.files.tree.apply_loaded_dirs(root_gen, loaded);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    let eye_bounds = cx
        .debug_bounds("file-tree-preview-README.md")
        .expect("eye button bounds for README.md");
    assert!(cx.debug_bounds("file-tree-preview-main.rs").is_none());

    cx.simulate_click(eye_bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Center.index()]
            .markdown_preview
            .as_ref()
            .is_some_and(|p| p.rel_path == "README.md")
            && app.multi_buffer.excerpts.is_empty()
    }));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn markdown_preview_reloads_on_watch_and_working_tree_events(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelId, init};
    use crate::files::load_directories_batch;
    use crate::watcher::RepoWatchEvent;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-live-md-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let md_path = dir.join("LIVE.md");
    std::fs::write(&md_path, "# First Version\n\nAlpha body.\n").expect("write initial");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.set_repo_root(None);
        let root_gen = app.files.tree.root_generation();
        let batch = load_directories_batch(vec![dir.clone()], Some(&dir));
        app.files.tree.apply_loaded_dirs(root_gen, batch);
        app.ensure_editor_panel_visible(cx);
        app.open_markdown_preview(md_path.clone(), "LIVE.md".to_string(), cx);
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();
    let pv = app.read_with(cx, |app, _| {
        app.slots[PanelId::Center.index()]
            .markdown_preview
            .as_ref()
            .expect("preview installed")
            .view
            .clone()
    });

    let preview_contains = |cx: &mut gpui::VisualTestContext, needle: &str| -> bool {
        let mut found = false;
        pv.update(cx, |v, cx| {
            v.set_search_query(needle.to_string(), cx);
            found = v.search_match_count() == 1;
            v.set_search_query(String::new(), cx);
        });
        found
    };

    assert!(preview_contains(cx, "Alpha"));

    // 1. Non-git project: RepoWatchEvent::FilesChanged must refresh preview.
    std::fs::write(&md_path, "# Second Version\n\nBravo body.\n").expect("write bravo");
    app.update(cx, |app, cx| {
        app.handle_repo_watch_event(RepoWatchEvent::FilesChanged(vec!["LIVE.md".into()]), cx);
    });
    cx.run_until_parked();
    assert!(
        preview_contains(cx, "Bravo"),
        "expected preview to reload on FilesChanged in non-git workspace"
    );

    // 2. Normalized relative path (`./LIVE.md`) must match too.
    std::fs::write(&md_path, "# Third Version\n\nCharlie body.\n").expect("write charlie");
    app.update(cx, |app, cx| {
        app.handle_repo_watch_event(RepoWatchEvent::FilesChanged(vec!["./LIVE.md".into()]), cx);
    });
    cx.run_until_parked();
    assert!(
        preview_contains(cx, "Charlie"),
        "expected preview to reload on normalized ./LIVE.md FilesChanged"
    );

    // 3. Atomic write + rename followed by WorkingTreeChanged (agent edit).
    let tmp_path = dir.join(".LIVE.md.tmp");
    std::fs::write(&tmp_path, "# Fourth Version\n\nDelta body.\n").expect("write tmp");
    std::fs::rename(&tmp_path, &md_path).expect("atomic rename");
    app.update(cx, |app, cx| {
        app.agent_store
            .update(cx, |_, cx| cx.emit(aera_agent_chat::WorkingTreeChanged));
    });
    cx.run_until_parked();
    assert!(
        preview_contains(cx, "Delta"),
        "expected preview to reload on WorkingTreeChanged"
    );

    // 4. Re-opening the same previewed file refreshes content from disk.
    std::fs::write(&md_path, "# Fifth Version\n\nEcho body.\n").expect("write echo");
    app.update(cx, |app, cx| {
        app.open_markdown_preview(md_path.clone(), "LIVE.md".to_string(), cx);
    });
    cx.run_until_parked();
    assert!(
        preview_contains(cx, "Echo"),
        "expected re-opening preview to refresh disk content"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
#[gpui::test]
fn editor_lock_save_self_save_suppression_and_dirty_preservation(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, RepoWatchEvent, init};
    use crate::files::load_clean_file_buffer;
    use aera_multibuffer::{DisplayPoint, Selection};
    use gpui::Focusable as _;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-edit-lock-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let rs_file = dir.join("main.rs");
    std::fs::write(&rs_file, "fn main() {}\n").expect("write main.rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        let (buf, ex) = load_clean_file_buffer(&rs_file, "main.rs").expect("load clean");
        std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
            "main.rs",
            vec![buf],
            vec![ex],
        );
        app.files.manually_opened.insert("main.rs".to_string());
        app.refresh_display_map(cx);
        app.ensure_editor_panel_visible(cx);
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    assert!(app.read_with(cx, |app, _| app.is_editing_locked));
    assert!(!editor.read_with(cx, |v, _| v.is_editing_enabled()));

    // Unlock editing (quote mode is enabled by default).
    app.update(cx, |app, cx| {
        app.toggle_editing_lock(cx);
    });
    assert!(editor.read_with(cx, |v, _| v.is_editing_enabled()));

    // Place cursor at end of line 1 ("fn main() {}") and type " // ok".
    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            let row = v.first_code_line().expect("first code line");
            v.selection = Some(Selection::caret(DisplayPoint::new(row, 12)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("space / /");
    cx.run_until_parked();

    // Buffer is dirty and synced into AeraApp::multi_buffer.
    assert!(app.read_with(cx, |app, _| app.multi_buffer.is_file_dirty("main.rs")));

    // While buffer is dirty, a FilesChanged watcher event must NOT overwrite in-memory edits.
    app.update(cx, |app, cx| {
        app.handle_repo_watch_event(
            RepoWatchEvent::FilesChanged(vec!["main.rs".to_string()]),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |v, _| {
            let del_row = v.first_code_line().expect("deleted line");
            let add_row = v.last_code_line().expect("added line");
            (
                v.code_line_text(del_row).map(str::to_string),
                v.code_line_text(add_row).map(str::to_string),
            )
        }),
        (
            Some("fn main() {}".to_string()),
            Some("fn main() {} //".to_string()),
        )
    );

    // Save explicitly via Cmd+S and confirm disk content + trailing newline + cleared dirty flag.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-s"));
    cx.run_until_parked();
    assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
    assert_eq!(
        std::fs::read_to_string(&rs_file).expect("read saved"),
        "fn main() {} //\n"
    );

    // Immediately receiving FilesChanged for our own save must be suppressed by FileDiskState
    // so cursor/selection and undo stack remain intact.
    app.update(cx, |app, cx| {
        app.handle_repo_watch_event(
            RepoWatchEvent::FilesChanged(vec!["main.rs".to_string()]),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(editor.read_with(cx, |v, _| {
        v.display_map.multi_buffer.undo_manager.can_undo()
    }));

    // Undo via Cmd+Z restores original text cleanly, then Cmd+Shift+L locks read-only
    // after flushing pending dirty saves.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |v, _| {
            let row = v.first_code_line().expect("line");
            v.code_line_text(row).map(str::to_string)
        }),
        Some("fn main() {}".to_string())
    );
    assert!(app.read_with(cx, |app, _| app.multi_buffer.is_file_dirty("main.rs")));

    cx.update(|window, cx| {
        let focus = app.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-l"));
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| app.is_editing_locked));
    assert!(!editor.read_with(cx, |v, _| v.is_editing_enabled()));
    assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
    assert_eq!(
        std::fs::read_to_string(&rs_file).expect("read flushed"),
        "fn main() {}\n"
    );

    // Toggle back unlocked.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-l"));
    cx.run_until_parked();
    assert!(!app.read_with(cx, |app, _| app.is_editing_locked));
    assert!(editor.read_with(cx, |v, _| v.is_editing_enabled()));

    let _ = std::fs::remove_dir_all(&dir);
}
#[gpui::test]
fn git_diff_lazy_file_promotion_multi_hunk_edit_undo_and_save(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{DisplayPoint, Selection};
    use std::process::Command;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-lazy-git-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    assert!(
        Command::new("git")
            .args(["init"])
            .current_dir(&dir)
            .status()
            .expect("git init")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&dir)
            .status()
            .expect("git config email")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&dir)
            .status()
            .expect("git config name")
            .success()
    );

    let file = dir.join("sample.rs");
    let original = (1..=12)
        .map(|i| format!("let line_{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file, &original).expect("write original");
    assert!(
        Command::new("git")
            .args(["add", "sample.rs"])
            .current_dir(&dir)
            .status()
            .expect("git add")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(&dir)
            .status()
            .expect("git commit")
            .success()
    );

    // Modify lines 2 and 11 (2 separate hunks).
    let modified = (1..=12)
        .map(|i| match i {
            2 => "let line_2 = 200;".to_string(),
            11 => "let line_11 = 1100;".to_string(),
            _ => format!("let line_{i} = {i};"),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file, &modified).expect("write modified");

    let snapshot = crate::git::load_repo_snapshot(&dir);
    assert_eq!(snapshot.multi_buffer.excerpts.len(), 2);
    let lazy_buf_id = snapshot.multi_buffer.excerpts[0].buffer_id;
    assert!(
        !snapshot
            .multi_buffer
            .buffer(lazy_buf_id)
            .expect("lazy buffer")
            .is_full_file
    );

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.apply_repo_snapshot(snapshot, cx);
        app.ensure_editor_panel_visible(cx);
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    // Locate the Added line in hunk 2 ("let line_11 = 1100;") before promotion.
    let target_row = editor.read_with(cx, |v, _| {
        let total = v.display_map.total_display_lines();
        (0..total)
            .find(|&r| v.code_line_text(r) == Some("let line_11 = 1100;"))
            .expect("hunk 2 added line")
    });

    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(
                target_row,
                "let line_11 = 1100;".len(),
            )));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    // First keystroke promotes the lazy diff slice from disk and edits line 11.
    cx.simulate_keystrokes("space / /");
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        let buf = app.multi_buffer.buffer(lazy_buf_id).expect("promoted buf");
        assert!(buf.is_full_file);
        assert!(buf.is_dirty);
        assert_eq!(buf.line_count(), 12);
        assert_eq!(buf.line(10), Some("let line_11 = 1100; //"));
        assert_eq!(buf.baseline_line(10), Some("let line_11 = 11;"));
    });

    // Save via Cmd+S and verify untouched lines 1..10 & 12 stayed intact on disk.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-s"));
    cx.run_until_parked();
    let saved = std::fs::read_to_string(&file).expect("read saved");
    assert!(saved.contains("let line_6 = 6;\n"));
    assert!(saved.contains("let line_11 = 1100; //\n"));
    assert!(saved.ends_with("let line_12 = 12;\n"));

    // Undo restores "let line_11 = 1100;" on line 11.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.run_until_parked();
    assert_eq!(
        app.read_with(cx, |app, _| app
            .multi_buffer
            .buffer(lazy_buf_id)
            .and_then(|b| b.line(10).map(str::to_string))),
        Some("let line_11 = 1100;".to_string())
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn clean_file_edit_renders_live_diff_and_promotes_to_git_changes_on_save(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::files::load_clean_file_buffer;
    use aera_multibuffer::{
        DiffLineKind, DisplayPoint, FileDiffStatus, ResolvedDisplayLine, Selection,
    };
    use std::process::Command;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-clean-edit-git-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    assert!(
        Command::new("git")
            .args(["init"])
            .current_dir(&dir)
            .status()
            .expect("git init")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&dir)
            .status()
            .expect("git config email")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&dir)
            .status()
            .expect("git config name")
            .success()
    );

    let file = dir.join("clean.rs");
    std::fs::write(&file, "let a = 1;\nlet b = 2;\n").expect("write clean.rs");
    assert!(
        Command::new("git")
            .args(["add", "clean.rs"])
            .current_dir(&dir)
            .status()
            .expect("git add")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(&dir)
            .status()
            .expect("git commit")
            .success()
    );

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.toggle_editing_lock(cx);
        let (buf, ex) = load_clean_file_buffer(&file, "clean.rs").expect("load clean");
        std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
            "clean.rs",
            vec![buf],
            vec![ex],
        );
        app.files.manually_opened.insert("clean.rs".to_string());
        app.refresh_display_map(cx);
        app.ensure_editor_panel_visible(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    let line2_row = editor.read_with(cx, |v, _| {
        let total = v.display_map.total_display_lines();
        (0..total)
            .find(|&r| v.code_line_text(r) == Some("let b = 2;"))
            .expect("line 2")
    });

    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(line2_row, 10)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    // Edit line 2 -> +/- diff lines render immediately before save.
    cx.simulate_keystrokes("space / /");
    cx.run_until_parked();

    editor.read_with(cx, |v, _| {
        assert!(matches!(
            v.display_map.resolve_display_line(line2_row),
            Some(ResolvedDisplayLine::Code {
                diff_kind: DiffLineKind::Deleted,
                text: "let b = 2;",
                ..
            })
        ));
        assert!(matches!(
            v.display_map.resolve_display_line(line2_row + 1),
            Some(ResolvedDisplayLine::Code {
                diff_kind: DiffLineKind::Added,
                text: "let b = 2; //",
                ..
            })
        ));
        let buf = v
            .display_map
            .multi_buffer
            .buffer_for_path("clean.rs")
            .expect("buf");
        assert_eq!(buf.total_additions, 1);
        assert_eq!(buf.total_deletions, 1);
    });

    // Save via Cmd+S -> background git check promotes clean.rs into git_files + Modified status
    // while keeping full-file buffer and undo stack intact.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-s"));
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert_eq!(app.changes.git_files.len(), 1);
        assert_eq!(app.changes.git_files[0].path.as_ref(), "clean.rs");
        assert_eq!(app.changes.git_files[0].additions, 1);
        assert_eq!(app.changes.git_files[0].deletions, 1);
        assert_eq!(
            app.multi_buffer.excerpts[0].file_status,
            FileDiffStatus::Modified
        );
        assert!(
            app.multi_buffer
                .buffer_for_path("clean.rs")
                .expect("buf")
                .is_full_file
        );
        assert!(app.multi_buffer.undo_manager.can_undo());
    });

    // Undo clears the live diff hunk immediately (even before save), and save reverts git_files.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(app.multi_buffer.excerpts[0].hunk.is_none());
        assert_eq!(app.changes.git_files[0].additions, 0);
        assert_eq!(app.changes.git_files[0].deletions, 0);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-s"));
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert_eq!(app.changes.git_files.len(), 0);
        assert_eq!(
            app.multi_buffer.excerpts[0].file_status,
            FileDiffStatus::Unmodified
        );
        assert!(app.multi_buffer.excerpts[0].hunk.is_none());
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn autosave_timer_flushes_dirty_buffer_after_600ms_and_updates_markdown_preview(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::files::load_clean_file_buffer;
    use aera_multibuffer::{DisplayPoint, Selection};
    use std::time::Duration;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-autosave-md-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let md_file = dir.join("README.md");
    std::fs::write(&md_file, "# Title\n\nInitial paragraph.\n").expect("write README.md");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        let (buf, ex) = load_clean_file_buffer(&md_file, "README.md").expect("load md");
        std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
            "README.md",
            vec![buf],
            vec![ex],
        );
        app.files.manually_opened.insert("README.md".to_string());
        app.refresh_display_map(cx);
        app.ensure_editor_panel_visible(cx);
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor_panel_id = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .expect("editor panel id")
    });
    let editor = app.read_with(cx, |app, _| {
        app.slots[editor_panel_id.index()]
            .editor
            .clone()
            .expect("editor")
    });

    // Open Markdown Preview in Right panel side-by-side while editing README.md in Center.
    app.update(cx, |app, cx| {
        app.select_panel_content(PanelId::Right, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.open_markdown_preview_in_panel(
            PanelId::Right,
            md_file.clone(),
            "README.md".to_string(),
            cx,
        );
    });
    cx.run_until_parked_with_frame();
    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Right.index()].markdown_preview.is_some()
    }));

    let body_row = editor.read_with(cx, |v, _| {
        let total = v.display_map.total_display_lines();
        (0..total)
            .find(|&r| v.code_line_text(r) == Some("Initial paragraph."))
            .expect("body row")
    });
    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(
                body_row,
                "Initial paragraph.".len(),
            )));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("space o k");
    cx.run_until_parked();

    // Dirty right after typing, not yet flushed to disk before 600ms debounce expires.
    assert!(app.read_with(cx, |app, _| app.multi_buffer.is_file_dirty("README.md")));
    assert_eq!(
        std::fs::read_to_string(&md_file).expect("disk before autosave"),
        "# Title\n\nInitial paragraph.\n"
    );

    // Advance clock past 600ms autosave debounce -> disk updated, dirty cleared, undo kept.
    cx.executor().advance_clock(Duration::from_millis(650));
    cx.run_until_parked();

    assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
    assert_eq!(
        std::fs::read_to_string(&md_file).expect("disk after autosave"),
        "# Title\n\nInitial paragraph. ok\n"
    );
    assert!(app.read_with(cx, |app, _| app.multi_buffer.undo_manager.can_undo()));

    let preview_view = app.read_with(cx, |app, _| {
        app.slots[PanelId::Right.index()]
            .markdown_preview
            .as_ref()
            .expect("preview")
            .view
            .clone()
    });
    let mut preview_updated = false;
    preview_view.update(cx, |pv, cx| {
        pv.set_search_query("Initial paragraph. ok".to_string(), cx);
        preview_updated = pv.search_match_count() == 1;
        pv.set_search_query(String::new(), cx);
    });
    assert!(preview_updated);

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn two_editor_panels_sync_edits_undo_and_selection_across_panels(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::files::load_clean_file_buffer;
    use aera_multibuffer::{DisplayPoint, Selection};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-two-editors-sync-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let rs_file = dir.join("shared.rs");
    std::fs::write(&rs_file, "fn first() {}\nfn second() {}\n").expect("write shared.rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        let (buf, ex) = load_clean_file_buffer(&rs_file, "shared.rs").expect("load shared");
        std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
            "shared.rs",
            vec![buf],
            vec![ex],
        );
        app.files.manually_opened.insert("shared.rs".to_string());
        app.refresh_display_map(cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        app.select_panel_content(PanelId::Right, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        if !app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let (center_editor, right_editor) = app.read_with(cx, |app, _| {
        (
            app.slots[PanelId::Center.index()]
                .editor
                .clone()
                .expect("center editor"),
            app.slots[PanelId::Right.index()]
                .editor
                .clone()
                .expect("right editor"),
        )
    });

    // Place caret in Center on line 1, and in Right on line 2.
    cx.update(|window, cx| {
        center_editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 13)));
            window.focus(&v.focus_handle, cx);
        });
        right_editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(2, 5)));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });

    // Typing in Center immediately propagates the live diff and text into Right editor,
    // while remapping Right editor's cursor to keep pointing at line 2 ("fn second() {}").
    cx.simulate_keystrokes("space / /");
    cx.run_until_parked();

    right_editor.read_with(cx, |v, _| {
        assert_eq!(
            v.display_map
                .multi_buffer
                .buffer_for_path("shared.rs")
                .and_then(|b| b.line(0)),
            Some("fn first() {} //")
        );
        assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_some());
        let right_row = v.selection.map(|s| s.head.row).expect("right selection");
        assert_eq!(v.code_line_text(right_row), Some("fn second() {}"));
    });

    // Undo in Center also clears hunk in Right editor.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.run_until_parked();
    right_editor.read_with(cx, |v, _| {
        assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_none());
        assert_eq!(
            v.display_map
                .multi_buffer
                .buffer_for_path("shared.rs")
                .and_then(|b| b.line(0)),
            Some("fn first() {}")
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn branch_comparison_mode_blocks_editing_and_ignores_save(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, ComparisonTarget, PanelContent, PanelId, init};
    use crate::files::load_clean_file_buffer;
    use aera_multibuffer::{DisplayPoint, Selection};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-branch-ro-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("branch.rs");
    std::fs::write(&file, "let stable = 1;\n").expect("write branch.rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        let (buf, ex) = load_clean_file_buffer(&file, "branch.rs").expect("load branch");
        std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
            "branch.rs",
            vec![buf],
            vec![ex],
        );
        app.files.manually_opened.insert("branch.rs".to_string());
        app.refresh_display_map(cx);
        app.ensure_editor_panel_visible(cx);
        app.branch_popover.comparison_target = ComparisonTarget::Branch("main".to_string());
        app.sync_editor_editability(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    assert!(app.read_with(cx, |app, _| !app.is_editing_allowed()));
    assert!(editor.read_with(cx, |v, _| !v.is_editing_enabled()));

    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(1, 5)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "x backspace enter tab cmd-s",
    ));
    cx.run_until_parked();

    assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
    assert_eq!(
        std::fs::read_to_string(&file).expect("read branch.rs"),
        "let stable = 1;\n"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
#[ignore = "reproduces edit latency on local /Users/max/dev/tmp/bun repo"]
fn bun_repo_typing_at_first_file_latency_repro(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{DisplayPoint, Selection};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    let bun_root = PathBuf::from("/Users/max/dev/tmp/bun");
    assert!(
        bun_root.exists(),
        "expected local repo at {}",
        bun_root.display()
    );

    cx.update(init);

    let t_load = Instant::now();
    let snapshot = crate::git::load_repo_snapshot(&bun_root);
    let load_elapsed = t_load.elapsed();
    let file_count = snapshot.files.len();
    let excerpt_count = snapshot.multi_buffer.excerpts.len();
    let buffer_count = snapshot.multi_buffer.buffers.len();

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(bun_root.clone(), window, cx);
        app.apply_repo_snapshot(snapshot, cx);
        app.ensure_editor_panel_visible(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    let total_display_lines = editor.read_with(cx, |v, _| v.display_map.total_display_lines());
    // Find an editable code row near the very top of the MultiBuffer (first non-deleted code line).
    let (target_row, target_file, target_text) = editor.read_with(cx, |v, _| {
        for r in 0..total_display_lines.min(200) {
            if let Some(loc) = v.display_map.display_point_to_buffer(r, 0)
                && !loc.is_deleted
            {
                let text = v.code_line_text(r).unwrap_or("").to_string();
                return (r, loc.file_path, text);
            }
        }
        panic!("expected editable code line near top of bun MultiBuffer");
    });

    let t_first_draw = Instant::now();
    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            v.selection = Some(Selection::caret(DisplayPoint::new(target_row, 0)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    let first_draw_elapsed = t_first_draw.elapsed();

    eprintln!(
        "[bun-repro] loaded files={file_count} buffers={buffer_count} excerpts={excerpt_count} display_lines={total_display_lines} in {load_elapsed:?}; first_draw={first_draw_elapsed:?}; editing row={target_row} file={target_file} ({target_text:?})",
    );

    let mut key_latencies = Vec::new();
    for ch in ["a", "b", "c", "backspace", "enter", "d", "cmd-z"] {
        let t_key = Instant::now();
        cx.simulate_keystrokes(ch);
        cx.run_until_parked();
        let input_elapsed = t_key.elapsed();
        let t_draw = Instant::now();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let draw_elapsed = t_draw.elapsed();
        let elapsed = t_key.elapsed();
        eprintln!(
            "[bun-repro] keystroke {ch:?} -> total={elapsed:?} (input+state={input_elapsed:?}, draw={draw_elapsed:?})",
        );
        key_latencies.push((ch, elapsed));
    }

    // Verify edits ("abc" -> backspace -> enter -> "d" -> cmd-z) updated lines in memory.
    assert_eq!(
        editor.read_with(cx, |v, _| (
            v.code_line_text(target_row).map(str::to_string),
            v.code_line_text(target_row + 1).map(str::to_string),
        )),
        (Some("ab".to_string()), Some(target_text))
    );

    // Prevent autosave or quit_sub from mutating /Users/max/dev/tmp/bun on disk.
    app.update(cx, |app, cx| {
        app.autosave_task = None;
        let mb = std::sync::Arc::make_mut(&mut app.multi_buffer);
        while mb.undo().is_some() {}
        mb.mark_all_clean();
        app.refresh_display_map(cx);
    });
    cx.run_until_parked();

    let (worst_key, max_key) = key_latencies
        .iter()
        .copied()
        .max_by_key(|(_, d)| *d)
        .unwrap_or(("", Duration::ZERO));
    assert!(
        max_key < Duration::from_millis(10),
        "keystroke {worst_key:?} at start of bun MultiBuffer exceeded 10ms budget: {max_key:?} (note: run with --release for <10ms budget)"
    );
}

#[gpui::test]
fn two_editor_panels_sync_lazy_excerpt_expansion_across_panels(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus};
    use std::sync::Arc;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-expand-sync-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("lazy_sync.rs");
    let content = (1..=20)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file, content).expect("write lazy_sync.rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        let mb = Arc::make_mut(&mut app.multi_buffer);
        mb.base_directory = Some(dir.clone());
        let hunk = Arc::new(DiffHunk::new(
            10..11,
            10..11,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "line 10".to_string(),
                old_lineno: None,
                new_lineno: Some(10),
                word_diff_ranges: None,
            }],
        ));
        let mut buf = Buffer::new_lazy_diff("lazy_sync.rs", 1, 1, 1, 0);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "lazy_sync.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(hunk),
            true,
        ));
        app.refresh_display_map(cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        app.select_panel_content(PanelId::Right, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        if !app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let (center_editor, right_editor) = app.read_with(cx, |app, _| {
        (
            app.slots[PanelId::Center.index()]
                .editor
                .clone()
                .expect("center"),
            app.slots[PanelId::Right.index()]
                .editor
                .clone()
                .expect("right"),
        )
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let expand_info = match center_editor.read(cx).display_map.resolve_display_line(2) {
            Some(aera_multibuffer::ResolvedDisplayLine::Code {
                expand_info: Some(info),
                ..
            }) => info,
            other => panic!("expected UpAndDown expand_info on row 2, got {other:?}"),
        };
        assert!(center_editor.update(cx, |v, cx| {
            v.expand_from_gutter(2, expand_info, true, false, cx)
        }));
    });
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert_eq!(app.multi_buffer.excerpts[0].buffer_range, 4..10);
        assert_eq!(app.display_map.excerpt_locations[0].top_hidden, 4);
    });
    right_editor.read_with(cx, |v, _| {
        assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 4..10);
        assert_eq!(v.code_line_text(2), Some("line 5"));
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn clicking_chat_file_link_opens_file_in_multibuffer_and_scrolls_to_line(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-chat-link-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let nested = dir.join("src");
    std::fs::create_dir_all(&nested).expect("temp dir");
    let file_path = nested.join("sample.rs");
    let content = (1..=160)
        .map(|i| format!("// line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file_path, content).expect("write sample.rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    app.update(cx, |app, cx| {
        app.agent_store.update(cx, |_, cx| {
            cx.emit(aera_agent_chat::OpenFileRequested {
                path: file_path.to_string_lossy().to_string(),
                line: Some(120),
            });
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |app, cx| {
        assert!(
            app.multi_buffer
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref() == "src/sample.rs"),
            "file link should open src/sample.rs in multi_buffer"
        );
        let editor_panel = PanelId::ALL
            .into_iter()
            .find(|&id| {
                app.workspace.panel(id).visible
                    && app.workspace.panel(id).content == Some(PanelContent::Editor)
            })
            .expect("visible editor panel");
        let editor = app.slots[editor_panel.index()]
            .editor
            .as_ref()
            .expect("editor entity");
        let scroll_y = editor.read(cx).current_scroll_y;
        assert!(
            scroll_y > 1000.0,
            "editor should scroll near line 120, got scroll_y={scroll_y}"
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn chat_image_file_link_opens_image_viewer_instead_of_multibuffer(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-chat-img-link-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let img_path = dir.join("generated.png");
    let png_bytes = aera_agent_chat::decode_base64(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    )
    .expect("valid png base64");
    std::fs::write(&img_path, &png_bytes).expect("write png");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    app.update(cx, |app, cx| {
        app.agent_store.update(cx, |_, cx| {
            cx.emit(aera_agent_chat::OpenFileRequested {
                path: img_path.to_string_lossy().to_string(),
                line: None,
            });
        });
    });
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert!(
            app.image_viewer.is_some(),
            "clicking a raster image link in chat should open ImageViewerModal"
        );
        assert!(
            !app.multi_buffer
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref().ends_with("generated.png")),
            "image link must not open inside multi_buffer"
        );
    });

    // Opening a raster image directly via open_file_in_multibuffer (e.g. from the Files panel)
    // should also route to ImageViewerModal instead of MultiBuffer.
    app.update(cx, |app, cx| {
        app.close_image_viewer(None, cx);
        app.open_file_in_multibuffer(&img_path, "generated.png", cx);
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(
            app.image_viewer.is_some(),
            "opening a raster image from Files panel should open ImageViewerModal"
        );
        assert!(
            !app.multi_buffer
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref().ends_with("generated.png")),
            "image file must not open inside multi_buffer"
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn unsupported_files_open_with_system_without_opening_empty_editor(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-open-with-system-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let sub_dir = dir.join("docs");
    std::fs::create_dir_all(&sub_dir).expect("temp dir");

    // Non-UTF-8 PDF without NUL bytes.
    let pdf_path = sub_dir.join("report.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n%%EOF\n").expect("write pdf");
    // Binary DOCX with NUL bytes.
    let docx_path = sub_dir.join("spec.docx");
    std::fs::write(&docx_path, b"PK\x03\x04\x14\x00\x06\x00").expect("write docx");
    // Corrupted raster image that the in-app decoder cannot load.
    let bad_png_path = sub_dir.join("broken.png");
    std::fs::write(&bad_png_path, b"not a valid png").expect("write bad png");
    // Valid UTF-8 .drawio XML file should still open inside MultiBuffer.
    let drawio_path = sub_dir.join("arch.drawio");
    std::fs::write(&drawio_path, "<mxfile><diagram/></mxfile>\n").expect("write drawio");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        app.workspace.clear_content(PanelId::Right);
        if app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app
    });
    cx.run_until_parked();

    let assert_no_editor_opened = |cx: &mut gpui::TestAppContext| {
        window
            .read_with(cx, |app, _| {
                assert!(
                    PanelId::ALL
                        .into_iter()
                        .all(|id| app.workspace.panel(id).content != Some(PanelContent::Editor)),
                    "must not open or switch to an empty Editor panel"
                );
                assert!(
                    app.multi_buffer.excerpts.is_empty(),
                    "unsupported/missing files must not enter multi_buffer"
                );
                assert!(
                    app.files.tree.selected_file_path.is_none(),
                    "unsupported/missing files must not steal selected_file_path"
                );
            })
            .expect("read window");
    };

    // 1. Missing path and directory must neither open an empty Editor nor call open_with_system.
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&sub_dir.join("missing.pdf"), "docs/missing.pdf", cx);
            app.open_file_in_multibuffer(&sub_dir, "docs", cx);
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), None);
    assert_no_editor_opened(cx);

    // 2. Non-UTF-8 PDF opens with the system app without creating an empty Editor panel.
    let pdf_for_open = pdf_path.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&pdf_for_open, "docs/report.pdf", cx);
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), Some(pdf_path));
    assert_no_editor_opened(cx);

    // 3. Binary DOCX link from Agent chat also opens with the system app.
    let docx_str = docx_path.to_string_lossy().to_string();
    window
        .update(cx, |app, _, cx| {
            app.agent_store.update(cx, |_, cx| {
                cx.emit(aera_agent_chat::OpenFileRequested {
                    path: docx_str.clone(),
                    line: None,
                });
            });
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), Some(docx_path));
    assert_no_editor_opened(cx);

    // 4. Undecodable local raster image falls back to the system app.
    let bad_png_for_open = bad_png_path.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&bad_png_for_open, "docs/broken.png", cx);
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), Some(bad_png_path.clone()));
    window
        .read_with(cx, |app, _| {
            assert!(app.image_viewer.is_none());
        })
        .expect("read window");
    assert_no_editor_opened(cx);

    // 5. Valid UTF-8 .drawio XML file still opens inside MultiBuffer (no extra system open).
    let drawio_for_open = drawio_path.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&drawio_for_open, "docs/arch.drawio", cx);
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), Some(bad_png_path));
    window
        .read_with(cx, |app, _| {
            assert!(
                app.multi_buffer
                    .excerpts
                    .iter()
                    .any(|ex| ex.file_path.as_ref() == "docs/arch.drawio"),
                "UTF-8 .drawio file should still open inside multi_buffer"
            );
        })
        .expect("read window");

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn video_files_route_to_player_or_system_fallback_without_opening_editor(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-video-open-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let media_dir = dir.join("recordings");
    std::fs::create_dir_all(&media_dir).expect("temp dir");

    let mkv_path = media_dir.join("capture.mkv");
    std::fs::write(&mkv_path, b"\x1a\x45\xdf\xa3fake-mkv").expect("write mkv");
    let bad_mp4_path = media_dir.join("broken.mp4");
    std::fs::write(&bad_mp4_path, b"not a valid mp4").expect("write bad mp4");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        app.workspace.clear_content(PanelId::Right);
        if app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app
    });
    cx.run_until_parked();

    let assert_no_editor_opened = |cx: &mut gpui::TestAppContext| {
        window
            .read_with(cx, |app, _| {
                assert!(
                    PanelId::ALL
                        .into_iter()
                        .all(|id| app.workspace.panel(id).content != Some(PanelContent::Editor)),
                    "video files must never open an empty Editor panel"
                );
                assert!(app.multi_buffer.excerpts.is_empty());
            })
            .expect("read window");
    };

    // 1. Missing video file does nothing.
    let missing_mp4 = media_dir.join("missing.mp4");
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&missing_mp4, "recordings/missing.mp4", cx);
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), None);
    assert_no_editor_opened(cx);

    // 2. Non-native video container (.mkv) opens directly via system app from Agent chat.
    let mkv_str = mkv_path.to_string_lossy().to_string();
    window
        .update(cx, |app, _, cx| {
            app.agent_store.update(cx, |_, cx| {
                cx.emit(aera_agent_chat::OpenFileRequested {
                    path: mkv_str.clone(),
                    line: None,
                });
            });
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), Some(mkv_path));
    window
        .read_with(cx, |app, _| {
            assert!(!app.has_video_viewer());
        })
        .expect("read window");
    assert_no_editor_opened(cx);

    // 3. Undecodable .mp4 falls back directly to the system app without opening an empty viewer
    //    or an empty Editor panel.
    let mp4_str = bad_mp4_path.to_string_lossy().to_string();
    window
        .update(cx, |app, _, cx| {
            app.agent_store.update(cx, |_, cx| {
                cx.emit(aera_agent_chat::OpenFileRequested {
                    path: mp4_str.clone(),
                    line: None,
                });
            });
        })
        .expect("update window");
    cx.run_until_parked();
    assert_eq!(cx.platform().opened_path(), Some(bad_mp4_path.clone()));
    window
        .read_with(cx, |app, _| {
            assert!(!app.has_video_viewer());
        })
        .expect("read window");
    assert_no_editor_opened(cx);

    // 4. On macOS, opening the VideoViewerModal directly renders cleanly and closes on Escape.
    #[cfg(target_os = "macos")]
    {
        window
            .update(cx, |app, _, cx| {
                app.open_video_viewer(bad_mp4_path.clone(), cx);
            })
            .expect("open video viewer");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let (vp_size, modal_bounds) = vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            (
                window.viewport_size(),
                window.debug_bounds("video-viewer-modal"),
            )
        });
        let modal_bounds = modal_bounds.expect("video-viewer-modal bounds");
        assert!(
            f32::from(modal_bounds.size.width) >= f32::from(vp_size.width) - 1.0
                && f32::from(modal_bounds.size.height) >= f32::from(vp_size.height) - 1.0,
            "VideoViewerModal must cover the full window viewport (got {modal_bounds:?}, vp={vp_size:?})"
        );
        vcx.update(|window, cx| {
            let root = window.root::<AeraApp>().flatten().expect("root app");
            assert!(root.read(cx).has_video_viewer());
            root.update(cx, |app, cx| {
                app.close_video_viewer(Some(window), cx);
            });
            assert!(!root.read(cx).has_video_viewer());
        });
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn file_context_menu_shows_reveal_and_system_open_actions(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::{Modifiers, point, px};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-file-ctx-menu-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let sub_dir = dir.join("docs");
    std::fs::create_dir_all(&sub_dir).expect("temp dir");
    let md_path = sub_dir.join("README.md");
    std::fs::write(&md_path, "# Hi\n").expect("write md");
    let pdf_path = sub_dir.join("report.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n%%EOF\n").expect("write pdf");
    let bad_png_path = sub_dir.join("broken.png");
    std::fs::write(&bad_png_path, b"not a valid png").expect("write png");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app
    });
    cx.run_until_parked();

    let (md_for_open, pdf_for_open, png_for_open, dir_for_open) = (
        md_path.clone(),
        pdf_path.clone(),
        bad_png_path.clone(),
        sub_dir.clone(),
    );

    // 1. Local Markdown file: Preview + Open in Editor + Open with Default App + Reveal.
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                md_for_open,
                "docs/README.md".to_string(),
                false,
                true,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("update window");
    cx.run_until_parked();
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("file-ctx-preview-markdown").is_some());
    assert!(vcx.debug_bounds("file-ctx-open-editor").is_some());
    assert!(vcx.debug_bounds("file-ctx-open-system").is_some());
    assert!(vcx.debug_bounds("file-ctx-reveal-path").is_some());

    // 2. Local non-Markdown file: Open in Editor + Open with Default App + Reveal (no Preview).
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                pdf_for_open,
                "docs/report.pdf".to_string(),
                false,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("update window");
    cx.run_until_parked();
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("file-ctx-preview-markdown").is_none());
    assert!(vcx.debug_bounds("file-ctx-open-editor").is_some());
    assert!(vcx.debug_bounds("file-ctx-open-system").is_some());
    assert!(vcx.debug_bounds("file-ctx-reveal-path").is_some());

    // Clicking Open with Default App closes the context menu and invokes open_with_system.
    let system_bounds = vcx
        .debug_bounds("file-ctx-open-system")
        .expect("open-system menu item bounds");
    vcx.simulate_click(system_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    window
        .read_with(cx, |app, _| {
            assert!(app.file_context_menu.is_none());
        })
        .expect("read window");
    assert_eq!(cx.platform().opened_path(), Some(pdf_path));

    // 3. Local folder: only Reveal is shown.
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                dir_for_open,
                "docs".to_string(),
                true,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("update window");
    cx.run_until_parked();
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("file-ctx-preview-markdown").is_none());
    assert!(vcx.debug_bounds("file-ctx-open-editor").is_none());
    assert!(vcx.debug_bounds("file-ctx-open-system").is_none());
    assert!(vcx.debug_bounds("file-ctx-reveal-path").is_some());

    // 4. Clicking Open in Editor on a local raster image closes the context menu cleanly.
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                png_for_open,
                "docs/broken.png".to_string(),
                false,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("update window");
    cx.run_until_parked();
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let editor_bounds = vcx
        .debug_bounds("file-ctx-open-editor")
        .expect("open-editor menu item bounds");
    vcx.simulate_click(editor_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window
        .read_with(cx, |app, _| {
            assert!(app.file_context_menu.is_none());
        })
        .expect("read window");
    assert!(vcx.debug_bounds("file-ctx-open-editor").is_none());
    assert_eq!(cx.platform().opened_path(), Some(bad_png_path));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn settings_popup_toggles_without_replacing_panels_and_closes_on_escape(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-settings-popup-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(dir.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    let initial_contents: Vec<_> = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .map(|id| app.workspace.panel(id).content)
            .collect()
    });

    // Focus the root view and draw once so keybindings/actions route through AeraApp.
    cx.update(|window, cx| {
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    // Cmd+, opens the settings popup and focuses the search input without altering panels.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-,"));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |app, _| {
        assert!(app.settings_ui.popup_open);
        assert!(!app.settings_ui.search_open);
        let current_contents: Vec<_> = PanelId::ALL
            .into_iter()
            .map(|id| app.workspace.panel(id).content)
            .collect();
        assert_eq!(current_contents, initial_contents);
    });

    // Search starts hidden and opens via toggle_settings_search (the search icon).
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.toggle_settings_search(window, cx);
        });
    });
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| app.settings_ui.search_open));

    // Typing filters settings, 1st Escape clears search, 2nd hides search, 3rd closes popup.
    cx.simulate_keystrokes("d r a c u l a");
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        assert_eq!(app.settings_ui.search_input.read(cx).value(), "dracula");
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        assert!(app.settings_ui.popup_open);
        assert!(app.settings_ui.search_open);
        assert_eq!(app.settings_ui.search_input.read(cx).value(), "");
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(app.settings_ui.popup_open);
        assert!(!app.settings_ui.search_open);
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(!app.settings_ui.popup_open);
    });

    // Opening another toolbar popover closes the settings popup.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-,"));
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| app.settings_ui.popup_open));
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-o"));
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(!app.settings_ui.popup_open);
        assert!(app.project_popover.open);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn terminal_tab_rename_double_click_in_aera_app(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::{Focusable as _, Modifiers, MouseButton};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-term-rename-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Right, PanelContent::Terminal, cx);
        if !app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let term = app.read_with(cx, |app, _| {
        app.slots[PanelId::Right.index()]
            .terminal
            .clone()
            .expect("terminal slot")
    });
    let (tab_id, rename_focus, input_focus) = term.read_with(cx, |t, cx| {
        (
            t.tabs[0].id,
            t.rename_input().focus_handle(cx),
            t.tabs[0].input_focus.clone(),
        )
    });
    // Find PanelId::Right header where term-tab sits (toolbar=44px, close button ~28px, term-tab at +40..100px).
    let click_pt = cx.update(|window, cx| {
        let vw = f32::from(window.viewport_size().width);
        let layout = app.read(cx).workspace.layout(vw);
        let right = layout.frame(PanelId::Right).expect("right frame");
        let right_x = vw - right.width;
        gpui::point(gpui::px(right_x + 55.0), gpui::px(44.0 + 14.0))
    });

    cx.simulate_mouse_down(click_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(click_pt, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();

    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: click_pt,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(click_pt, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();

    let (renaming, is_focused, sel_before) = cx.update(|window, cx| {
        let t = term.read(cx);
        (
            t.renaming_tab_id(),
            rename_focus.is_focused(window),
            t.rename_input().read(cx).selected_range(),
        )
    });
    assert_eq!(renaming, Some(tab_id), "should enter rename mode");
    assert!(is_focused, "rename_input should be focused in AeraApp");
    assert!(!sel_before.is_empty(), "title should be selected");

    cx.simulate_keystrokes("left");
    cx.run_until_parked();

    let (focused_after, sel_after) = cx.update(|window, cx| {
        let t = term.read(cx);
        (
            rename_focus.is_focused(window),
            t.rename_input().read(cx).selected_range(),
        )
    });
    assert!(focused_after);
    assert_eq!(sel_after, 0..0);

    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    let sel_after_right = term.read_with(cx, |t, cx| t.rename_input().read(cx).selected_range());
    assert_eq!(sel_after_right, 1..1);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let (renaming_after_esc, input_refocused) = cx.update(|window, cx| {
        (
            term.read(cx).renaming_tab_id(),
            input_focus.is_focused(window),
        )
    });
    assert_eq!(renaming_after_esc, None);
    assert!(input_refocused);

    // Double-click again, replace selection with a custom name, and press Enter to commit.
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: click_pt,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(click_pt, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_input("custom");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (renaming_after_enter, title_after_enter, refocused_after_enter) =
        cx.update(|window, cx| {
            let t = term.read(cx);
            (
                t.renaming_tab_id(),
                t.tabs[0].display_title(),
                input_focus.is_focused(window),
            )
        });
    assert_eq!(renaming_after_enter, None);
    assert_eq!(title_after_enter, "custom");
    assert!(refocused_after_enter);

    // Double-click again, then click inside the terminal input bar: focus moves to terminal and ends renaming.
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: click_pt,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(click_pt, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(term.read_with(cx, |t, _| t.renaming_tab_id()), Some(tab_id));

    let term_body_pt = cx.update(|window, cx| {
        let vw = f32::from(window.viewport_size().width);
        let vh = f32::from(window.viewport_size().height);
        let layout = app.read(cx).workspace.layout(vw);
        let right = layout.frame(PanelId::Right).expect("right frame");
        let right_x = vw - right.width;
        gpui::point(gpui::px(right_x + 80.0), gpui::px(vh - 20.0))
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_mouse_down(term_body_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(term_body_pt, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let (renaming_after_click_term, input_focused_after_click) = cx.update(|window, cx| {
        (
            term.read(cx).renaming_tab_id(),
            input_focus.is_focused(window),
        )
    });
    assert_eq!(
        renaming_after_click_term, None,
        "clicking on terminal should stop tab renaming"
    );
    assert!(input_focused_after_click);

    term.update(cx, |t, cx| t.close_tab(tab_id, cx));
    cx.run_until_parked();

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn editor_empty_state_renders_when_empty_and_clears_when_file_opens(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, ComparisonTarget, PanelContent, PanelId, init};
    use crate::files::load_clean_file_buffer;
    use crate::icons::Icon;
    use gpui::Modifiers;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-editor-empty-state-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file_path = dir.join("hello.rs");
    std::fs::write(&file_path, "fn hello() {}\n").expect("write hello.rs");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    // Verify all empty-state variants based on repo/project/branch state.
    app.update(cx, |app, _| {
        assert_eq!(
            app.empty_editor_state(),
            (Icon::Editor, "No uncommitted changes")
        );

        app.branch_popover.comparison_target = ComparisonTarget::Branch("main".to_string());
        assert_eq!(
            app.empty_editor_state(),
            (Icon::GitBranch, "No branch differences")
        );
        app.branch_popover.comparison_target = ComparisonTarget::WorkingTree;

        app.set_repo_root(None);
        assert_eq!(app.empty_editor_state(), (Icon::Editor, "No files open"));

        let saved_project = app.project_path.take();
        assert_eq!(app.empty_editor_state(), (Icon::Folder, "No project open"));
        app.project_path = saved_project;
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.activate_window();
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    let empty_bounds = cx
        .debug_bounds("editor-empty-state-center")
        .expect("empty state bounds when editor has no excerpts");
    assert!(f32::from(empty_bounds.size.width) > 0.0);
    assert!(f32::from(empty_bounds.size.height) > 0.0);

    // Clicking empty editor body tracks this panel as last_focused_editor_panel.
    cx.simulate_click(empty_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(app.read_with(cx, |app, _| {
        app.last_focused_editor_panel == Some(PanelId::Center)
    }));

    // Opening a file into MultiBuffer clears the empty state.
    app.update(cx, |app, cx| {
        let (buf, ex) = load_clean_file_buffer(&file_path, "hello.rs").expect("load clean");
        std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
            "hello.rs",
            vec![buf],
            vec![ex],
        );
        app.files.manually_opened.insert("hello.rs".to_string());
        app.refresh_display_map(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    assert!(
        cx.debug_bounds("editor-empty-state-center").is_none(),
        "empty state must disappear once an excerpt is present"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn updates_ui_badge_and_settings_card_reflect_update_states(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, init};
    use crate::update::{AvailableUpdate, ReleaseAsset, UpdateState};
    use gpui::Modifiers;
    use std::path::PathBuf;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-updates-ui-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(dir.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    let sample_update = AvailableUpdate {
        version: "9.9.9".into(),
        url: "https://github.com/vipmax/aera/releases/tag/v9.9.9".into(),
        dmg_asset: Some(ReleaseAsset {
            name: "Aera-9.9.9-macos-arm64.dmg".into(),
            api_url: "https://api.github.com/repos/vipmax/aera/releases/assets/1".into(),
            browser_url:
                "https://github.com/vipmax/aera/releases/download/v9.9.9/Aera-9.9.9-macos-arm64.dmg"
                    .into(),
            size: Some(10_485_760),
        }),
        checksums_asset: Some(ReleaseAsset {
            name: "SHA256SUMS.txt".into(),
            api_url: "https://api.github.com/repos/vipmax/aera/releases/assets/2".into(),
            browser_url: "https://github.com/vipmax/aera/releases/download/v9.9.9/SHA256SUMS.txt"
                .into(),
            size: Some(96),
        }),
    };

    app.update(cx, |app, cx| {
        app.set_repo_root(Some(dir.clone()));
        app.branch_popover.metadata.current_branch = "main".to_string();
        app.update_state = UpdateState::Available(sample_update.clone());
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    let branch_bounds = cx
        .debug_bounds("toolbar-branch-picker")
        .expect("toolbar branch picker bounds");
    let badge_bounds = cx
        .debug_bounds("toolbar-update-open")
        .expect("toolbar update badge bounds");
    assert!(badge_bounds.origin.x > branch_bounds.right());
    assert!(
        badge_bounds.origin.x < branch_bounds.right() + gpui::px(32.0),
        "expected update badge right after branch picker ({branch_bounds:?}), got {badge_bounds:?}"
    );
    let dismiss_bounds = cx
        .debug_bounds("toolbar-update-dismiss")
        .expect("toolbar dismiss bounds");

    // Dismissing the toolbar pill hides it while keeping the update available in Settings.
    cx.simulate_click(dismiss_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("toolbar-update-open").is_none());
    app.read_with(cx, |app, _| {
        assert!(app.update_badge_dismissed);
        assert!(app.current_available_update().is_some());
    });

    // Opening Settings for updates filters straight to Application Updates with install controls.
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_settings_for_updates(Some(window), cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    app.read_with(cx, |app, cx| {
        assert!(app.settings_ui.popup_open);
        assert!(app.settings_ui.search_open);
        assert_eq!(app.settings_ui.search_input.read(cx).value(), "update");
    });
    assert!(cx.debug_bounds("settings-updates-check").is_some());
    assert!(cx.debug_bounds("settings-updates-install").is_some());
    assert!(cx.debug_bounds("settings-updates-release-notes").is_some());

    // Installing renders live progress in both the toolbar badge and the Settings card.
    app.update(cx, |app, cx| {
        app.update_state = UpdateState::Installing {
            update: sample_update.clone(),
            stage: "Downloading v9.9.9...".into(),
            progress: Some(0.45),
            downloaded_bytes: 4_718_592,
            total_bytes: Some(10_485_760),
        };
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("toolbar-update-installing").is_some());
    assert!(cx.debug_bounds("settings-updates-progress").is_some());

    // ReadyToRestart surfaces Restart Now in both toolbar and Settings.
    app.update(cx, |app, cx| {
        app.update_state = UpdateState::ReadyToRestart {
            update: sample_update.clone(),
            target_app: PathBuf::from("/Applications/Aera.app"),
        };
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("toolbar-update-restart").is_some());
    assert!(cx.debug_bounds("settings-updates-restart").is_some());

    // Failed state preserves retry install + check controls.
    app.update(cx, |app, cx| {
        app.update_state = UpdateState::Failed {
            message: "network timeout".into(),
            update: Some(sample_update),
        };
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("settings-updates-check").is_some());
    assert!(cx.debug_bounds("settings-updates-install").is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn periodic_update_poll_retries_after_startup_failure_and_picks_up_new_release(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, init};
    use crate::update::UpdateState;
    use gpui::http_client::{AsyncBody, FakeHttpClient, Response};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    cx.update(init);

    let request_count = Arc::new(AtomicUsize::new(0));
    let count_for_http = Arc::clone(&request_count);
    cx.update(|cx| {
        cx.set_http_client(FakeHttpClient::create(move |_req| {
            let attempt = count_for_http.fetch_add(1, Ordering::SeqCst);
            async move {
                let body = if attempt == 0 {
                    // First periodic check: still up-to-date.
                    br#"{"tag_name":"v0.0.1","html_url":"https://github.com/vipmax/aera/releases/tag/v0.0.1","draft":false,"prerelease":false,"assets":[]}"#.as_slice()
                } else {
                    // Subsequent check: new release published while app remained open.
                    br#"{"tag_name":"v9.9.9","html_url":"https://github.com/vipmax/aera/releases/tag/v9.9.9","draft":false,"prerelease":false,"assets":[]}"#.as_slice()
                };
                Ok(Response::builder()
                    .status(200)
                    .body(AsyncBody::from(body.to_vec()))
                    .expect("build fake release response"))
            }
        }));
    });

    let dir = std::env::temp_dir().join(format!(
        "aera-app-periodic-update-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(dir.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    // Start periodic polling while state is still Idle (simulating a failed silent startup check).
    app.update(cx, |app, cx| {
        app.update_poll_task = Some(AeraApp::spawn_periodic_update_poll(
            Duration::from_secs(5),
            Duration::from_secs(30),
            cx,
        ));
    });

    // After the short startup-retry delay (5s), the poll runs because state was Idle.
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    app.read_with(cx, |app, _| {
        assert_eq!(app.update_state, UpdateState::UpToDate);
    });

    // No extra check happens before the full 30s poll interval elapses.
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    assert_eq!(request_count.load(Ordering::SeqCst), 1);

    // At 30s, the periodic check picks up the newly published v9.9.9 release on the fly.
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    assert_eq!(request_count.load(Ordering::SeqCst), 2);
    app.read_with(cx, |app, _| {
        let UpdateState::Available(update) = &app.update_state else {
            panic!(
                "expected UpdateState::Available, got {:?}",
                app.update_state
            );
        };
        assert_eq!(update.version.as_ref(), "9.9.9");
        assert!(!app.update_badge_dismissed);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn projects_panel_renders_pinned_section_above_projects_and_toggles_pin(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_agent_chat::SavedAgentSession;
    use gpui::Modifiers;

    cx.update(init);

    let root = std::env::temp_dir().join(format!(
        "aera-app-pinned-sessions-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let alpha_dir = root.join("alpha");
    let beta_dir = root.join("beta");
    std::fs::create_dir_all(&alpha_dir).expect("alpha dir");
    std::fs::create_dir_all(&beta_dir).expect("beta dir");
    let alpha_path = alpha_dir.to_string_lossy().to_string();
    let beta_path = beta_dir.to_string_lossy().to_string();

    let saved_alpha = SavedAgentSession {
        id: "sess-alpha".to_string(),
        agent_id: "claude".to_string(),
        agent_name: "Claude".to_string(),
        profile: "Default".to_string(),
        cwd: alpha_path.clone(),
        title: "Alpha pinned task".to_string(),
        message_count: 2,
        prompt_count: 1,
        items_json: String::new(),
        created_at: 100,
        updated_at: 200,
        remote_host_id: None,
        last_seq: 1,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    };
    let saved_beta = SavedAgentSession {
        id: "sess-beta".to_string(),
        agent_id: "claude".to_string(),
        agent_name: "Claude".to_string(),
        profile: "Default".to_string(),
        cwd: beta_path.clone(),
        title: "Beta pinned task".to_string(),
        message_count: 2,
        prompt_count: 1,
        items_json: String::new(),
        created_at: 100,
        updated_at: 300,
        remote_host_id: None,
        last_seq: 1,
        role_id: None,
        role_name: None,
        custom_title: None,
        subagents: Vec::new(),
    };

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(alpha_dir.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    app.update(cx, |app, cx| {
        app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
        app.project_popover.recent_projects = vec![alpha_path.clone(), beta_path.clone()];
        app.projects_panel.saved_sessions_cache = vec![saved_alpha, saved_beta];
        app.projects_panel.saved_sessions_loaded = true;
        app.projects_panel.saved_cache_revision += 1;
        // Collapse both projects — pinned sessions must still render in Pinned above them.
        app.projects_panel.collapsed_projects.insert(alpha_path);
        app.projects_panel.collapsed_projects.insert(beta_path);
        app.projects_panel.pinned_sessions =
            vec!["sess-alpha".to_string(), "sess-beta".to_string()];
        app.projects_panel.ui_revision += 1;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
    });

    let pinned_header = cx
        .debug_bounds("projects-pinned-header")
        .expect("pinned header bounds");
    let pinned_row_0 = cx
        .debug_bounds("pinned-agent-row-0")
        .expect("first pinned row");
    let pinned_row_1 = cx
        .debug_bounds("pinned-agent-row-1")
        .expect("second pinned row");
    let first_project_row = cx
        .debug_bounds("project-tree-row-0")
        .expect("first project folder row");

    assert!(
        pinned_header.origin.y < pinned_row_0.origin.y,
        "pinned header must sit above pinned chats"
    );
    assert!(
        pinned_row_0.origin.y < pinned_row_1.origin.y,
        "pinned chats must preserve pin order"
    );
    assert!(
        pinned_row_1.bottom() < first_project_row.origin.y,
        "pinned section must sit above project folders"
    );

    // Clicking the Pinned header collapses its rows while keeping the header visible.
    cx.simulate_click(pinned_header.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("projects-pinned-header").is_some());
    assert!(cx.debug_bounds("pinned-agent-row-0").is_none());

    // Clicking again expands Pinned, and unpinning via context menu removes the session.
    cx.simulate_click(pinned_header.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("pinned-agent-pin-0").is_none());
    let pinned_row_0 = cx
        .debug_bounds("pinned-agent-row-0")
        .expect("pinned row bounds after expand");
    cx.simulate_mouse_down(
        pinned_row_0.center(),
        gpui::MouseButton::Right,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        pinned_row_0.center(),
        gpui::MouseButton::Right,
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let unpin_item = cx
        .debug_bounds("project-ctx-toggle-pin-session")
        .expect("unpin menu item bounds");
    cx.simulate_click(unpin_item.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    app.read_with(cx, |app, _| {
        assert_eq!(app.projects_panel.pinned_sessions, vec!["sess-beta"]);
    });
    assert!(cx.debug_bounds("pinned-agent-row-0").is_some());
    assert!(cx.debug_bounds("pinned-agent-row-1").is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn apply_repo_snapshot_preserves_collapsed_files_scroll_and_selection(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::git::{GitChangeStatus, GitChangedFile, GitRepoSnapshot};
    use aera_multibuffer::{Buffer, DisplayPoint, Excerpt, FileDiffStatus, MultiBuffer, Selection};
    const HEADER_HEIGHT: f32 = 34.0;
    use std::sync::Arc;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-snapshot-anchor-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let wide = "x".repeat(420);
    let make_snapshot = |include_extra: bool| {
        let mut mb = MultiBuffer::new();
        let mut files = Vec::new();
        if include_extra {
            let ex = Buffer::new(
                "0_extra.rs",
                (1..=15).map(|i| format!("extra_{i}")).collect(),
                1,
                0,
                0,
            );
            let id_ex = mb.add_buffer(ex);
            mb.add_excerpt(Excerpt::new(
                id_ex,
                "0_extra.rs",
                FileDiffStatus::Added,
                0..15,
                None,
                true,
            ));
            files.push(GitChangedFile {
                path: Arc::from("0_extra.rs"),
                status: GitChangeStatus::Added,
                additions: 15,
                deletions: 0,
            });
        }
        let a_len = if include_extra { 20 } else { 15 };
        let a = Buffer::new(
            "a.rs",
            (1..=a_len).map(|i| format!("a_{i}")).collect(),
            1,
            0,
            0,
        );
        let id_a = mb.add_buffer(a);
        mb.add_excerpt(Excerpt::new(
            id_a,
            "a.rs",
            FileDiffStatus::Modified,
            0..a_len,
            None,
            true,
        ));
        files.push(GitChangedFile {
            path: Arc::from("a.rs"),
            status: GitChangeStatus::Modified,
            additions: 1,
            deletions: 0,
        });

        let b = Buffer::new(
            "b.rs",
            (1..=150).map(|i| format!("b_{i} // {wide}")).collect(),
            1,
            0,
            0,
        );
        let id_b = mb.add_buffer(b);
        mb.add_excerpt(Excerpt::new(
            id_b,
            "b.rs",
            FileDiffStatus::Modified,
            0..150,
            None,
            true,
        ));
        files.push(GitChangedFile {
            path: Arc::from("b.rs"),
            status: GitChangeStatus::Modified,
            additions: 1,
            deletions: 0,
        });

        GitRepoSnapshot {
            files,
            multi_buffer: mb,
        }
    };

    let snapshot1 = make_snapshot(false);
    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.apply_repo_snapshot(snapshot1, cx);
        app.ensure_editor_panel_visible(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Collapse "a.rs" and flush its ExcerptExpanded sync back to app.multi_buffer.
    editor.update(cx, |v, cx| {
        v.toggle_collapse(0, cx);
    });
    cx.run_until_parked();

    // Scroll into "b.rs" line 6 + 4.5px with horizontal offset & set selection on b_7.
    let (old_scroll_y, old_b6_screen_y) = editor.update(cx, |v, _| {
        let b6_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_6 ")))
            .expect("b_6 row");
        let b7_row = b6_row + 1;
        let y_b6 = v
            .display_map
            .y_for_line(b6_row, v.theme.line_height, HEADER_HEIGHT);
        v.current_scroll_y = y_b6 + 4.5;
        v.target_scroll_y = y_b6 + 4.5;
        v.current_scroll_x = 110.0;
        v.target_scroll_x = 110.0;
        v.selection = Some(Selection::caret(DisplayPoint::new(b7_row, 3)));
        (v.current_scroll_y, y_b6 - v.current_scroll_y)
    });

    let snapshot2 = make_snapshot(true);
    app.update(cx, |app, cx| {
        app.apply_repo_snapshot(snapshot2, cx);
    });

    app.read_with(cx, |app, _| {
        assert!(!app.multi_buffer.is_file_collapsed("0_extra.rs"));
        assert!(app.multi_buffer.is_file_collapsed("a.rs"));
        assert!(!app.multi_buffer.is_file_collapsed("b.rs"));
    });

    editor.read_with(cx, |v, _| {
        assert!(v.current_scroll_y > old_scroll_y + 100.0);
        assert!((v.current_scroll_x - 110.0).abs() < 0.01);
        assert!((v.target_scroll_x - 110.0).abs() < 0.01);
        assert!(v.max_code_width > 400.0);

        let b6_row = (0..v.display_map.total_display_lines())
            .find(|&r| v.code_line_text(r).is_some_and(|t| t.starts_with("b_6 ")))
            .expect("b_6 row after snapshot");
        let sy = v
            .display_map
            .y_for_line(b6_row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - old_b6_screen_y).abs() < 0.01);

        let sel = v.selection.expect("selection preserved after snapshot");
        assert!(
            v.code_line_text(sel.head.row)
                .is_some_and(|t| t.starts_with("b_7 "))
        );
        assert_eq!(sel.head.col, 3);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn apply_file_updates_ignores_unrelated_clean_files_without_rebuilding_display_map(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::git::{GitChangeStatus, GitChangedFile, GitRepoSnapshot, SingleFileDiff};
    use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::sync::Arc;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-noop-file-update-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let mut mb = MultiBuffer::new();
    let b = Buffer::new(
        "tracked.rs",
        (1..=60).map(|i| format!("line_{i}")).collect(),
        1,
        0,
        0,
    );
    let id = mb.add_buffer(b);
    mb.add_excerpt(Excerpt::new(
        id,
        "tracked.rs",
        FileDiffStatus::Modified,
        0..60,
        None,
        true,
    ));
    let snapshot = GitRepoSnapshot {
        files: vec![GitChangedFile {
            path: Arc::from("tracked.rs"),
            status: GitChangeStatus::Modified,
            additions: 1,
            deletions: 0,
        }],
        multi_buffer: mb,
    };

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.apply_repo_snapshot(snapshot, cx);
        app.ensure_editor_panel_visible(cx);
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    editor.update(cx, |v, _| {
        v.current_scroll_y = 140.0;
        v.target_scroll_y = 140.0;
        v.current_scroll_x = 55.0;
        v.target_scroll_x = 55.0;
    });

    let app_dm_before = app.read_with(cx, |app, _| Arc::clone(&app.display_map));
    let editor_dm_before = editor.read_with(cx, |v, _| Arc::clone(&v.display_map));

    app.update(cx, |app, cx| {
        app.apply_file_updates(
            vec![(
                "target/debug/ignored.log".to_string(),
                SingleFileDiff {
                    file: None,
                    buffers: Vec::new(),
                    excerpts: Vec::new(),
                },
            )],
            cx,
        );
    });

    app.read_with(cx, |app, _| {
        assert!(Arc::ptr_eq(&app.display_map, &app_dm_before));
    });
    editor.read_with(cx, |v, _| {
        assert!(Arc::ptr_eq(&v.display_map, &editor_dm_before));
        assert!((v.current_scroll_y - 140.0).abs() < 0.01);
        assert!((v.current_scroll_x - 55.0).abs() < 0.01);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn multi_file_expand_collapse_and_updates_preserve_scroll_selection_and_expanded_ranges(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{DisplayPoint, ResolvedDisplayLine, Selection};
    use std::process::Command;

    const HEADER_HEIGHT: f32 = 34.0;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-multi-file-expand-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    assert!(
        Command::new("git")
            .args(["init"])
            .current_dir(&dir)
            .status()
            .expect("git init")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(&dir)
            .status()
            .expect("git config email")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&dir)
            .status()
            .expect("git config name")
            .success()
    );

    let wide = "w".repeat(420);
    let make_content = |prefix: &str,
                        count: usize,
                        suffix: &str,
                        mod_line_a: Option<usize>,
                        mod_line_b: Option<usize>| {
        (1..=count)
            .map(|i| {
                if Some(i) == mod_line_a || Some(i) == mod_line_b {
                    format!("let {prefix}_{i} = {};{suffix}", i * 100)
                } else {
                    format!("let {prefix}_{i} = {i};{suffix}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };

    // alpha.rs (30 lines), beta.rs (30 lines), gamma.rs (120 lines, wide)
    std::fs::write(
        dir.join("alpha.rs"),
        make_content("alpha", 30, "", None, None),
    )
    .expect("write alpha");
    std::fs::write(
        dir.join("beta.rs"),
        make_content("beta", 30, "", None, None),
    )
    .expect("write beta");
    let gamma_suffix = format!(" // {wide}");
    std::fs::write(
        dir.join("gamma.rs"),
        make_content("gamma", 120, &gamma_suffix, None, None),
    )
    .expect("write gamma");
    // zeta.rs provides tall diff content below gamma.rs so gamma_24 sits well above max_scroll.
    std::fs::write(
        dir.join("zeta.rs"),
        make_content("zeta", 60, "", None, None),
    )
    .expect("write zeta");

    assert!(
        Command::new("git")
            .args(["add", "alpha.rs", "beta.rs", "gamma.rs", "zeta.rs"])
            .current_dir(&dir)
            .status()
            .expect("git add")
            .success()
    );
    assert!(
        Command::new("git")
            .args(["commit", "-m", "init three files"])
            .current_dir(&dir)
            .status()
            .expect("git commit")
            .success()
    );

    // Give each file 2 separated hunks + fold gaps.
    std::fs::write(
        dir.join("alpha.rs"),
        make_content("alpha", 30, "", Some(8), Some(24)),
    )
    .expect("modify alpha");
    std::fs::write(
        dir.join("beta.rs"),
        make_content("beta", 30, "", Some(8), Some(24)),
    )
    .expect("modify beta");
    std::fs::write(
        dir.join("gamma.rs"),
        make_content("gamma", 120, &gamma_suffix, Some(8), Some(24)),
    )
    .expect("modify gamma");
    std::fs::write(
        dir.join("zeta.rs"),
        (1..=60)
            .map(|i| format!("let zeta_{i} = {};", i * 10))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("modify zeta");

    let snapshot1 = crate::git::load_repo_snapshot(&dir);
    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.set_repo_root(Some(dir.clone()));
        app.apply_repo_snapshot(snapshot1, cx);
        app.ensure_editor_panel_visible(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // 1) Collapse alpha.rs, and expand beta.rs to the full file via Shift+gutter expand!
    editor.update(cx, |v, cx| {
        let alpha_ex = v
            .display_map
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == "alpha.rs")
            .expect("alpha excerpt");
        v.toggle_collapse(alpha_ex, cx);

        let (beta_row, beta_info) = (0..v.display_map.total_display_lines())
            .find_map(|r| {
                let is_beta = v
                    .code_line_text(r)
                    .is_some_and(|t| t.starts_with("let beta_5 = 5;"));
                if !is_beta {
                    return None;
                }
                match v.display_map.resolve_display_line(r) {
                    Some(ResolvedDisplayLine::Code {
                        expand_info: Some(info),
                        ..
                    }) => Some((r, info)),
                    _ => None,
                }
            })
            .expect("expandable beta hunk 1 row");
        assert!(v.expand_from_gutter(beta_row, beta_info, true, true, cx));
    });
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert!(app.multi_buffer.is_file_collapsed("alpha.rs"));
        assert!(!app.multi_buffer.is_file_collapsed("beta.rs"));
        let beta_excerpts: Vec<_> = app
            .multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.file_path.as_ref() == "beta.rs")
            .collect();
        assert_eq!(beta_excerpts.len(), 1);
        assert_eq!(beta_excerpts[0].buffer_range, 0..30);
    });

    // 2) Scroll into gamma.rs hunk 2 with sub-line pixel offset, horizontal scroll & selection.
    let (gamma_24_screen_y, gamma_24_row) = editor.update(cx, |v, _| {
        let row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("let gamma_24 = 2400;"))
            })
            .expect("gamma_24 row");
        let y_row = v
            .display_map
            .y_for_line(row, v.theme.line_height, HEADER_HEIGHT);
        v.current_scroll_y = y_row + 3.5;
        v.target_scroll_y = y_row + 3.5;
        v.selection = Some(Selection::caret(DisplayPoint::new(row + 1, 4)));
        (y_row - v.current_scroll_y, row)
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    editor.update(cx, |v, _| {
        assert!(v.max_code_width > 400.0);
        v.current_scroll_x = 95.0;
        v.target_scroll_x = 95.0;
    });
    assert!(gamma_24_row > 0);

    // 3) Modify alpha.rs on disk (adding extra lines in its diff) and apply file update while alpha is collapsed:
    //    alpha.rs stays collapsed, beta.rs stays expanded 0..30, gamma_24 screen Y, scroll_x, selection stay pinned!
    std::fs::write(
        dir.join("alpha.rs"),
        make_content("alpha", 30, "", Some(3), Some(20)),
    )
    .expect("re-modify alpha");
    let alpha_update = crate::git::load_file_diff(&dir, "alpha.rs", true);
    app.update(cx, |app, cx| {
        app.apply_file_updates(vec![("alpha.rs".to_string(), alpha_update)], cx);
    });

    editor.read_with(cx, |v, _| {
        assert!(v.display_map.multi_buffer.is_file_collapsed("alpha.rs"));
        let beta_excerpts: Vec<_> = v
            .display_map
            .multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.file_path.as_ref() == "beta.rs")
            .collect();
        assert_eq!(beta_excerpts.len(), 1);
        assert_eq!(beta_excerpts[0].buffer_range, 0..30);

        let row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("let gamma_24 = 2400;"))
            })
            .expect("gamma_24 row after alpha update");
        let sy = v
            .display_map
            .y_for_line(row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - gamma_24_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 95.0).abs() < 0.01);
        let sel = v.selection.expect("selection preserved after alpha update");
        assert_eq!(sel.head.row, row + 1);
        assert_eq!(sel.head.col, 4);
    });

    // 4) Expand UP inside gamma.rs hunk 2 (lines inserted immediately above viewport anchor!):
    //    gamma_24 stays pinned at exact screen Y, scroll_x & selection intact, alpha stays collapsed, beta stays full.
    cx.update(|window, cx| {
        let (row, info) = editor.read_with(cx, |v, _| {
            let r = (0..v.display_map.total_display_lines())
                .find(|&idx| {
                    v.code_line_text(idx)
                        .is_some_and(|t| t.starts_with("let gamma_21 = 21;"))
                })
                .expect("gamma_21 row before self expand");
            match v.display_map.resolve_display_line(r) {
                Some(ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => (r, info),
                other => panic!("expected expandable gamma_21 row, got {other:?}"),
            }
        });
        assert!(editor.update(cx, |v, cx| v.expand_from_gutter(row, info, true, false, cx)));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |v, _| {
        assert!(v.display_map.multi_buffer.is_file_collapsed("alpha.rs"));
        assert!(!v.display_map.multi_buffer.is_file_collapsed("beta.rs"));
        let row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("let gamma_24 = 2400;"))
            })
            .expect("gamma_24 row after self expand");
        let sy = v
            .display_map
            .y_for_line(row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - gamma_24_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 95.0).abs() < 0.01);
        let sel = v.selection.expect("selection preserved after gamma expand");
        assert!(
            v.code_line_text(sel.head.row)
                .is_some_and(|t| t.starts_with("let gamma_25 = 25;"))
        );
    });

    // 5) Full repo snapshot with a brand-new 0_top.rs file prepended (fresh BufferIds everywhere):
    //    alpha.rs still stays collapsed, gamma_24 stays pinned, scroll_x & selection survive!
    std::fs::write(
        dir.join("0_top.rs"),
        make_content("top", 20, "", None, None),
    )
    .expect("write 0_top");
    assert!(
        Command::new("git")
            .args(["add", "0_top.rs"])
            .current_dir(&dir)
            .status()
            .expect("git add 0_top")
            .success()
    );
    let snapshot2 = crate::git::load_repo_snapshot(&dir);
    app.update(cx, |app, cx| {
        app.apply_repo_snapshot(snapshot2, cx);
    });

    editor.read_with(cx, |v, _| {
        assert!(v.display_map.multi_buffer.is_file_collapsed("alpha.rs"));
        assert!(!v.display_map.multi_buffer.is_file_collapsed("0_top.rs"));
        assert!(!v.display_map.multi_buffer.is_file_collapsed("gamma.rs"));

        let row = (0..v.display_map.total_display_lines())
            .find(|&r| {
                v.code_line_text(r)
                    .is_some_and(|t| t.starts_with("let gamma_24 = 2400;"))
            })
            .expect("gamma_24 row after repo snapshot");
        let sy = v
            .display_map
            .y_for_line(row, v.theme.line_height, HEADER_HEIGHT)
            - v.current_scroll_y;
        assert!((sy - gamma_24_screen_y).abs() < 0.01);
        assert!((v.current_scroll_x - 95.0).abs() < 0.01);
        let sel = v
            .selection
            .expect("selection preserved after repo snapshot");
        assert!(
            v.code_line_text(sel.head.row)
                .is_some_and(|t| t.starts_with("let gamma_25 = 25;"))
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn dragging_divider_rapidly_across_occluded_empty_editor_resizes_and_releases(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::{Modifiers, MouseButton, point};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-divider-occlude-drag-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Agent, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        if app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    let divider_bounds = cx
        .debug_bounds("divider-left")
        .expect("left divider bounds");
    let empty_bounds = cx
        .debug_bounds("editor-empty-state-center")
        .expect("empty editor state bounds");
    let initial_width = app.read_with(cx, |app, _| app.workspace.panel(PanelId::Left).width);

    // Start dragging the divider and jump straight over the `.occlude()` empty editor state
    // before any intermediate redraw (simulating a fast rightwards drag).
    let start = divider_bounds.center();
    let jump_right = empty_bounds.center();
    assert!(
        f32::from(jump_right.x) > f32::from(start.x) + 40.0,
        "target point must be well inside the occluded right panel"
    );

    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    assert!(app.read_with(cx, |app, _| app.workspace.is_dragging()));

    cx.simulate_mouse_move(jump_right, Some(MouseButton::Left), Modifiers::default());
    let width_after_fast_jump =
        app.read_with(cx, |app, _| app.workspace.panel(PanelId::Left).width);
    assert!(
        width_after_fast_jump > initial_width + 20.0,
        "fast drag over occluded empty editor must resize panel: initial={initial_width}, after={width_after_fast_jump}"
    );

    // Draw mid-drag and continue moving further right over the occluded overlay.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let further_right = point(jump_right.x + gpui::px(30.0), jump_right.y);
    cx.simulate_mouse_move(further_right, Some(MouseButton::Left), Modifiers::default());
    let width_after_second_move =
        app.read_with(cx, |app, _| app.workspace.panel(PanelId::Left).width);
    assert!(
        width_after_second_move > width_after_fast_jump,
        "subsequent drag move over occluded panel must keep resizing: prev={width_after_fast_jump}, next={width_after_second_move}"
    );

    // Releasing the mouse over the occluded overlay must end the drag cleanly.
    cx.simulate_mouse_up(further_right, MouseButton::Left, Modifiers::default());
    assert!(
        !app.read_with(cx, |app, _| app.workspace.is_dragging()),
        "mouse up over occluded overlay must release divider drag"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn git_state_changed_and_reload_repo_sync_agent_store_branch_label(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, RepoWatchEvent, init};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-branch-sync-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let canonical_dir = aera_ui::canonicalize_path(&dir).unwrap_or_else(|_| dir.clone());

    let run_git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&canonical_dir)
                .status()
                .expect("run git")
                .success(),
            "git {args:?} failed"
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    std::fs::write(canonical_dir.join("README.md"), "# Test\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "initial"]);
    run_git(&["checkout", "-b", "perf/render-cache-and-acp-fixes"]);

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(canonical_dir.clone(), window, cx);
        app.repo_root = Some(canonical_dir.clone());
        let meta = crate::git::load_branch_metadata(&canonical_dir);
        app.apply_branch_metadata(meta, cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    assert_eq!(
        app.read_with(cx, |app, cx| app
            .agent_store
            .read(cx)
            .work_in_label()
            .into_owned()),
        "perf/render-cache-and-acp-fixes"
    );

    // Observe agent_store notifications to ensure identical syncs don't cause spurious notify.
    let notify_count = std::sync::Arc::new(AtomicUsize::new(0));
    let notify_count_obs = notify_count.clone();
    let _obs = app.update(cx, |app, cx| {
        cx.observe(&app.agent_store, move |_, _, _| {
            notify_count_obs.fetch_add(1, Ordering::Relaxed);
        })
    });

    // Re-syncing unchanged metadata must be a zero-notify no-op.
    app.update(cx, |app, cx| {
        app.sync_agent_store_worktrees(cx);
    });
    assert_eq!(notify_count.load(Ordering::Relaxed), 0);

    // Switch branch in git and emit RepoWatchEvent::GitStateChanged.
    run_git(&["checkout", "main"]);
    app.update(cx, |app, cx| {
        app.handle_repo_watch_event(RepoWatchEvent::GitStateChanged, cx);
    });
    cx.run_until_parked();

    assert_eq!(
        app.read_with(cx, |app, _| app
            .branch_popover
            .metadata
            .current_branch
            .clone()),
        "main"
    );
    assert_eq!(
        app.read_with(cx, |app, cx| app
            .agent_store
            .read(cx)
            .work_in_label()
            .into_owned()),
        "main"
    );
    assert_eq!(notify_count.load(Ordering::Relaxed), 1);

    // Switch to another branch and trigger reload_repo directly.
    run_git(&["checkout", "-b", "feature/sync-test"]);
    app.update(cx, |app, cx| {
        app.reload_repo(cx);
    });
    cx.run_until_parked();

    assert_eq!(
        app.read_with(cx, |app, cx| app
            .agent_store
            .read(cx)
            .work_in_label()
            .into_owned()),
        "feature/sync-test"
    );
    assert_eq!(notify_count.load(Ordering::Relaxed), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn toggling_agent_chat_smooth_scroll_updates_store_and_open_sessions(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-smooth-scroll-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(dir.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    let session_id = app.update_in(cx, |app, window, cx| {
        app.agent_store
            .update(cx, |store, cx| store.launch_mock_agent(window, cx))
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert!(app.settings.agent_chat_smooth_scroll);
        assert!(app.agent_store.read(cx).smooth_scroll_enabled());
        let chat = app
            .agent_store
            .read(cx)
            .get(session_id)
            .expect("mock session")
            .chat
            .clone();
        assert!(chat.read(cx).smooth_scroll_enabled);
        assert!(chat.read(cx).list_state.smooth_scroll_enabled());
    });

    app.update(cx, |app, cx| {
        app.toggle_agent_chat_smooth_scroll(cx);
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert!(!app.settings.agent_chat_smooth_scroll);
        assert!(!app.agent_store.read(cx).smooth_scroll_enabled());
        let chat = app
            .agent_store
            .read(cx)
            .get(session_id)
            .expect("mock session")
            .chat
            .clone();
        assert!(!chat.read(cx).smooth_scroll_enabled);
        assert!(!chat.read(cx).list_state.smooth_scroll_enabled());
    });

    app.update(cx, |app, cx| {
        app.reset_all_settings(cx);
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert!(app.settings.agent_chat_smooth_scroll);
        assert!(app.agent_store.read(cx).smooth_scroll_enabled());
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn agent_store_project_selection_updates_launch_target_without_changing_app_project(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, init};
    use std::process::Command;

    cx.update(init);

    let base = std::env::temp_dir().join(format!(
        "aera-app-project-switch-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let proj_one = base.join("project-one");
    let proj_two = base.join("project-two");
    std::fs::create_dir_all(&proj_one).expect("proj_one");
    std::fs::create_dir_all(&proj_two).expect("proj_two");
    let canonical_one = aera_ui::canonicalize_path(&proj_one).unwrap_or_else(|_| proj_one.clone());
    let canonical_two = aera_ui::canonicalize_path(&proj_two).unwrap_or_else(|_| proj_two.clone());

    let run_git = |dir: &std::path::Path, args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .expect("run git")
                .success(),
            "git {args:?} failed"
        );
    };
    run_git(&canonical_two, &["init", "-b", "feature/agent-target"]);
    run_git(
        &canonical_two,
        &["config", "user.email", "test@example.com"],
    );
    run_git(&canonical_two, &["config", "user.name", "Test"]);
    std::fs::write(canonical_two.join("README.md"), "# Two\n").expect("write readme");
    run_git(&canonical_two, &["add", "README.md"]);
    run_git(&canonical_two, &["commit", "-m", "init"]);

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(canonical_one.clone(), window, cx);
        app.open_project(canonical_one.clone(), cx);
        app.open_project(canonical_two.clone(), cx);
        app.open_project(canonical_one.clone(), cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let one_key = canonical_one.to_string_lossy().to_string();
    let two_key = canonical_two.to_string_lossy().to_string();
    app.read_with(cx, |app, cx| {
        let store = app.agent_store.read(cx);
        assert_eq!(store.project_label().as_ref(), "project-one");
        assert!(store.recent_projects().iter().any(|p| p.key == two_key));
    });

    app.update(cx, |app, cx| {
        app.agent_store.update(cx, |store, cx| {
            store.request_select_project(two_key.clone(), cx);
        });
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert_eq!(
            app.project_path.as_deref(),
            Some(canonical_one.as_path()),
            "selecting an agent project must NOT change the open workspace project"
        );
        let store = app.agent_store.read(cx);
        assert_eq!(store.active_project_key(), Some(two_key.as_str()));
        assert_eq!(store.project_label().as_ref(), "project-two");
        assert_eq!(store.default_cwd(), Some(canonical_two.as_path()));
        assert_eq!(store.work_in_label().as_ref(), "feature/agent-target");
    });

    // Selecting the active workspace project again clears the launch override.
    app.update(cx, |app, cx| {
        app.agent_store.update(cx, |store, cx| {
            store.request_select_project(one_key.clone(), cx);
        });
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert_eq!(app.project_path.as_deref(), Some(canonical_one.as_path()));
        let store = app.agent_store.read(cx);
        assert_eq!(store.active_project_key(), Some(one_key.as_str()));
        assert_eq!(store.project_label().as_ref(), "project-one");
        assert_eq!(store.default_cwd(), Some(canonical_one.as_path()));
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn projects_panel_groups_sessions_paginates_and_opens_target_project(
    cx: &mut gpui::TestAppContext,
) {
    use super::projects_panel::ProjectAgentTarget;
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_agent_chat::SavedAgentSession;

    cx.update(init);

    let base = std::env::temp_dir().join(format!(
        "aera-projects-panel-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let proj_one = base.join("alpha-proj");
    let proj_two = base.join("beta-proj");
    std::fs::create_dir_all(&proj_one).expect("proj_one");
    std::fs::create_dir_all(&proj_two).expect("proj_two");
    let canonical_one = aera_ui::canonicalize_path(&proj_one).unwrap_or_else(|_| proj_one.clone());
    let canonical_two = aera_ui::canonicalize_path(&proj_two).unwrap_or_else(|_| proj_two.clone());
    let one_key = canonical_one.to_string_lossy().to_string();
    let two_key = canonical_two.to_string_lossy().to_string();

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(canonical_one.clone(), window, cx);
        app.open_project(canonical_two.clone(), cx);
        app.open_project(canonical_one.clone(), cx);
        app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let running_two_id = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_project(canonical_two.clone(), cx);
            let panel_id = app.ensure_agent_panel_visible(cx);
            let agent_panel = app.slots[panel_id].agent.clone().expect("agent panel");
            agent_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            let sid = agent_panel
                .read(cx)
                .active_session_id()
                .expect("launched mock session");
            // Switch workspace back to project one so project two becomes background.
            app.open_project(canonical_one.clone(), cx);
            app.projects_panel.saved_sessions_cache = (1..=7)
                .map(|i| SavedAgentSession {
                    id: format!("saved-{i}"),
                    agent_id: "claude".to_string(),
                    agent_name: "Claude".to_string(),
                    profile: "Default".to_string(),
                    cwd: one_key.clone(),
                    title: format!("Session {i}"),
                    message_count: 2,
                    prompt_count: 1,
                    items_json: String::new(),
                    created_at: i * 10,
                    updated_at: i * 10,
                    remote_host_id: None,
                    last_seq: 1,
                    role_id: None,
                    role_name: None,
                    custom_title: None,
                    subagents: Vec::new(),
                })
                .collect();
            app.projects_panel.saved_sessions_loaded = true;
            sid
        })
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let target_kind_and_session = app.read_with(cx, |app, cx| {
        let groups = app.build_projects_tree(cx);
        assert_eq!(groups.len(), 2);

        let g_one = groups.iter().find(|g| g.key == one_key).expect("proj one");
        assert!(g_one.is_current);
        assert_eq!(g_one.agents.len(), 5);
        assert_eq!(g_one.remaining_saved_count, 2);
        let times: Vec<i64> = g_one.agents.iter().map(|a| a.last_turn_at).collect();
        assert_eq!(times, vec![70, 60, 50, 40, 30]);

        let g_two = groups.iter().find(|g| g.key == two_key).expect("proj two");
        assert!(!g_two.is_current);
        assert_eq!(g_two.agents.len(), 1);
        assert_eq!(
            g_two.agents[0].target,
            ProjectAgentTarget::Running(running_two_id)
        );
        (g_two.kind.clone(), g_two.agents[0].target.clone())
    });

    app.update(cx, |app, cx| {
        app.show_more_saved_sessions(&one_key, 0, cx);
    });
    app.read_with(cx, |app, cx| {
        let groups = app.build_projects_tree(cx);
        let g_one = groups.iter().find(|g| g.key == one_key).expect("proj one");
        assert_eq!(g_one.agents.len(), 7);
        assert_eq!(g_one.remaining_saved_count, 0);
    });

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_project_agent_session(
                &target_kind_and_session.0,
                target_kind_and_session.1.clone(),
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert_eq!(app.project_path.as_deref(), Some(canonical_two.as_path()));
        assert_eq!(
            app.workspace.panel(PanelId::Left).content,
            Some(PanelContent::Projects),
            "clicking a session must not overwrite the Projects panel"
        );
        let agent_slot = PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Agent))
            .expect("agent panel visible");
        assert!(app.workspace.panel(agent_slot).visible);
        let agent_panel = app.slots[agent_slot].agent.as_ref().expect("agent entity");
        assert_eq!(
            agent_panel.read(cx).active_session_id(),
            Some(running_two_id)
        );
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn projects_panel_opens_session_in_last_focused_agent_panel(cx: &mut gpui::TestAppContext) {
    use super::projects_panel::{ProjectAgentTarget, ProjectNodeKind};
    use super::{AeraApp, PanelContent, PanelEvent, PanelId, init};
    use gpui::Modifiers;

    cx.update(init);

    let base = std::env::temp_dir().join(format!(
        "aera-app-focused-agent-panel-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&base).expect("base dir");
    let canonical = aera_ui::canonicalize_path(&base).unwrap_or_else(|_| base.clone());

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(canonical.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        app.select_panel_content(PanelId::Right, PanelContent::Agent, cx);
        app.last_focused_agent_panel = None;
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let (sess_one, sess_two) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let s1 = app
                .agent_store
                .update(cx, |store, cx| store.launch_mock_agent(window, cx));
            let s2 = app
                .agent_store
                .update(cx, |store, cx| store.launch_mock_agent(window, cx));
            (s1, s2)
        })
    });
    cx.run_until_parked();

    let kind = ProjectNodeKind::Local {
        path: canonical.to_string_lossy().to_string(),
    };

    // With no prior focus, Projects picks the first visible Agent panel (Center).
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_project_agent_session(
                &kind,
                ProjectAgentTarget::Running(sess_one),
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert_eq!(
            app.slots[PanelId::Center]
                .agent
                .as_ref()
                .expect("center agent")
                .read(cx)
                .active_session_id(),
            Some(sess_one)
        );
        assert_eq!(
            app.slots[PanelId::Right]
                .agent
                .as_ref()
                .expect("right agent")
                .read(cx)
                .active_session_id(),
            None
        );
    });

    // Click inside the Right Agent panel body so capture_any_mouse_down tracks focus.
    let right_bounds = cx
        .debug_bounds("panel-2")
        .expect("right agent panel bounds");
    cx.simulate_click(
        gpui::point(
            right_bounds.origin.x + gpui::px(8.0),
            right_bounds.origin.y + gpui::px(40.0),
        ),
        Modifiers::default(),
    );
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert_eq!(app.last_focused_agent_panel, Some(PanelId::Right));
    });

    // Now opening a session from Projects must target the Right panel, leaving Center untouched.
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_project_agent_session(
                &kind,
                ProjectAgentTarget::Running(sess_two),
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert_eq!(
            app.slots[PanelId::Center]
                .agent
                .as_ref()
                .expect("center agent")
                .read(cx)
                .active_session_id(),
            Some(sess_one)
        );
        assert_eq!(
            app.slots[PanelId::Right]
                .agent
                .as_ref()
                .expect("right agent")
                .read(cx)
                .active_session_id(),
            Some(sess_two)
        );
    });

    // Clearing Right clears last_focused_agent_panel and falls back to Center.
    app.update(cx, |app, cx| {
        app.handle_panel_event(PanelEvent::ClearContent(PanelId::Right), cx);
        assert_eq!(app.last_focused_agent_panel, None);
        assert_eq!(app.ensure_agent_panel_visible(cx), PanelId::Center);
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn projects_panel_session_context_menu_handles_running_and_saved_sessions(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_agent_chat::SessionPersistenceCallbacks;
    use gpui::Modifiers;
    use std::sync::{Arc, Mutex};

    cx.update(init);
    let base = std::env::temp_dir().join(format!(
        "aera-projects-ctx-menu-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let raw_repo = base.join("repo-ctx");
    std::fs::create_dir_all(&raw_repo).expect("create repo");
    let repo = aera_ui::canonicalize_path(&raw_repo).unwrap_or(raw_repo);
    let repo_key = repo.to_string_lossy().to_string();

    let deleted_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let deleted_ref = Arc::clone(&deleted_ids);

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(repo.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    let (running_sid, running_copy_id) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.agent_store.update(cx, |store, cx| {
                store.set_session_persistence(
                    SessionPersistenceCallbacks {
                        load: Arc::new(|_| Vec::new()),
                        load_items: Arc::new(|_| None),
                        load_tool_blob: Arc::new(|_| None),
                        search_snippets: Arc::new(|_, _| Vec::new()),
                        save: Arc::new(|_| {}),
                        rename: Arc::new(|_, _| {}),
                        delete: Arc::new(move |id| {
                            deleted_ref
                                .lock()
                                .expect("lock deleted")
                                .push(id.to_string());
                        }),
                    },
                    cx,
                );
            });
            app.open_project(repo.clone(), cx);
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
            let sid = app
                .agent_store
                .update(cx, |store, cx| store.launch_mock_agent(window, cx));
            let (copy_id, chat) = {
                let store = app.agent_store.read(cx);
                let sess = store.get(sid).expect("mock session");
                (
                    sess.persistent_id.clone().expect("mock persistent_id"),
                    sess.chat.clone(),
                )
            };
            chat.update(cx, |chat, cx| {
                chat.input_state
                    .update(cx, |input, cx| input.set_value("hello", cx));
                chat.submit_input(cx);
            });
            app.projects_panel.saved_sessions_cache = vec![aera_agent_chat::SavedAgentSession {
                id: "saved-ctx-1".to_string(),
                agent_id: "claude".to_string(),
                agent_name: "Claude".to_string(),
                profile: "Default".to_string(),
                cwd: repo_key.clone(),
                title: "Saved task".to_string(),
                message_count: 2,
                prompt_count: 1,
                items_json: "[]".to_string(),
                created_at: 10,
                updated_at: 20,
                remote_host_id: None,
                last_seq: 0,
                role_id: None,
                role_name: None,
                custom_title: None,
                subagents: Vec::new(),
            }];
            app.projects_panel.saved_sessions_loaded = true;
            (sid, copy_id)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    // Right-click the running session row (first row) -> context menu appears.
    let running_bounds = cx
        .debug_bounds("project-agent-row-0")
        .expect("running row bounds");
    let right_pt = gpui::point(
        running_bounds.origin.x + gpui::px(24.0),
        running_bounds.origin.y + gpui::px(10.0),
    );
    cx.simulate_mouse_down(right_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(right_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("project-session-context-menu-card")
            .is_some()
    );
    assert!(cx.debug_bounds("project-ctx-open-session").is_some());
    assert!(cx.debug_bounds("project-ctx-rename-session").is_some());
    assert!(cx.debug_bounds("project-ctx-close-session").is_some());

    // Escape closes the context menu cleanly.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("project-session-context-menu-card")
            .is_none()
    );

    // Re-open on running session -> Copy Session ID writes ID to clipboard.
    cx.simulate_mouse_down(right_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(right_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked_with_frame();
    let copy_bounds = cx
        .debug_bounds("project-ctx-copy-session-id")
        .expect("copy session id bounds");
    cx.simulate_click(copy_bounds.center(), Modifiers::default());
    cx.run_until_parked_with_frame();
    assert!(
        cx.debug_bounds("project-session-context-menu-card")
            .is_none()
    );
    assert_eq!(
        cx.read(|app| app.read_clipboard(gpui::ClipboardKind::Standard))
            .and_then(|item| item.text()),
        Some(running_copy_id)
    );

    // Re-open on running session -> Close Session closes it from AgentSessionStore.
    cx.simulate_mouse_down(right_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(right_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked_with_frame();
    let close_bounds = cx
        .debug_bounds("project-ctx-close-session")
        .expect("close session bounds");
    cx.simulate_click(close_bounds.center(), Modifiers::default());
    cx.run_until_parked_with_frame();
    app.read_with(cx, |app, cx| {
        assert!(app.agent_store.read(cx).get(running_sid).is_none());
    });

    // Now the saved session is row 0 -> right-click -> Delete Session deletes it.
    let saved_bounds = cx
        .debug_bounds("project-agent-row-0")
        .expect("saved row bounds");
    let saved_pt = gpui::point(
        saved_bounds.origin.x + gpui::px(24.0),
        saved_bounds.origin.y + gpui::px(10.0),
    );
    cx.simulate_mouse_down(saved_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(saved_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked_with_frame();
    let delete_bounds = cx
        .debug_bounds("project-ctx-delete-saved-session")
        .expect("delete saved session bounds");
    cx.simulate_click(delete_bounds.center(), Modifiers::default());
    cx.run_until_parked_with_frame();

    assert_eq!(
        *deleted_ids.lock().expect("lock deleted"),
        vec!["saved-ctx-1"]
    );
    app.read_with(cx, |app, _| {
        assert_eq!(app.projects_panel.saved_sessions_cache.len(), 0);
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn projects_panel_session_context_menu_renames_running_and_saved_sessions(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_agent_chat::SessionPersistenceCallbacks;
    use gpui::Modifiers;
    use std::sync::{Arc, Mutex};

    cx.update(init);
    let base = std::env::temp_dir().join(format!(
        "aera-projects-rename-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let raw_repo = base.join("repo-rename");
    std::fs::create_dir_all(&raw_repo).expect("create repo");
    let repo = aera_ui::canonicalize_path(&raw_repo).unwrap_or(raw_repo);
    let repo_key = repo.to_string_lossy().to_string();

    let renamed_calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let renamed_ref = Arc::clone(&renamed_calls);

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(repo.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    let (running_sid, initial_title) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.agent_store.update(cx, |store, cx| {
                store.set_session_persistence(
                    SessionPersistenceCallbacks {
                        load: Arc::new(|_| Vec::new()),
                        load_items: Arc::new(|_| None),
                        load_tool_blob: Arc::new(|_| None),
                        search_snippets: Arc::new(|_, _| Vec::new()),
                        save: Arc::new(|_| {}),
                        rename: Arc::new(move |id, title| {
                            renamed_ref
                                .lock()
                                .expect("lock renamed")
                                .push((id.to_string(), title.to_string()));
                        }),
                        delete: Arc::new(|_| {}),
                    },
                    cx,
                );
            });
            app.open_project(repo.clone(), cx);
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
            let sid = app
                .agent_store
                .update(cx, |store, cx| store.launch_mock_agent(window, cx));
            let initial_title = app
                .agent_store
                .read(cx)
                .get(sid)
                .expect("mock")
                .title(cx)
                .to_string();
            app.projects_panel.saved_sessions_cache = vec![aera_agent_chat::SavedAgentSession {
                id: "saved-rename-1".to_string(),
                agent_id: "claude".to_string(),
                agent_name: "Claude".to_string(),
                profile: "Default".to_string(),
                cwd: repo_key.clone(),
                title: "Old saved title".to_string(),
                message_count: 2,
                prompt_count: 1,
                items_json: "[]".to_string(),
                created_at: 10,
                updated_at: 20,
                remote_host_id: None,
                last_seq: 0,
                role_id: None,
                role_name: None,
                custom_title: None,
                subagents: Vec::new(),
            }];
            app.projects_panel.saved_sessions_loaded = true;
            (sid, initial_title)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    // 1. Right-click running session -> Rename Session -> Escape cancels without changing title.
    let running_bounds = cx
        .debug_bounds("project-agent-row-0")
        .expect("running row bounds");
    let running_pt = gpui::point(
        running_bounds.origin.x + gpui::px(24.0),
        running_bounds.origin.y + gpui::px(10.0),
    );
    cx.simulate_mouse_down(running_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(running_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    let rename_btn = cx
        .debug_bounds("project-ctx-rename-session")
        .expect("rename menu item bounds");
    cx.simulate_click(rename_btn.center(), Modifiers::default());
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert!(app.projects_panel.renaming_target.is_some());
        assert_eq!(
            app.projects_panel.rename_input.read(cx).value(),
            initial_title
        );
    });
    cx.simulate_keystrokes("TempTitle");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        assert!(app.projects_panel.renaming_target.is_none());
        let sess = app.agent_store.read(cx).get(running_sid).expect("running");
        assert_eq!(sess.title(cx).as_ref(), initial_title);
    });

    // 2. Right-click running session -> Rename Session -> type new name & Enter commits.
    cx.simulate_mouse_down(running_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(running_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    let rename_btn = cx
        .debug_bounds("project-ctx-rename-session")
        .expect("rename menu item bounds");
    cx.simulate_click(rename_btn.center(), Modifiers::default());
    cx.run_until_parked();

    cx.simulate_keystrokes("shift-f i x space l o g i n");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        assert!(app.projects_panel.renaming_target.is_none());
        let sess = app.agent_store.read(cx).get(running_sid).expect("running");
        assert_eq!(sess.title(cx).as_ref(), "Fix login");
        let groups = app.build_projects_tree(cx);
        assert_eq!(groups[0].agents[0].title.as_ref(), "Fix login");
    });

    // 3. Right-click running session -> Rename Session -> focus out commits.
    cx.simulate_mouse_down(running_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(running_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked_with_frame();
    let rename_btn = cx
        .debug_bounds("project-ctx-rename-session")
        .expect("rename menu item bounds");
    cx.simulate_click(rename_btn.center(), Modifiers::default());
    cx.run_until_parked_with_frame();
    cx.simulate_keystrokes("shift-r e f a c t o r space a u t h");
    cx.update(|window, cx| {
        let focus = app.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
    });
    cx.run_until_parked_with_frame();
    app.read_with(cx, |app, cx| {
        assert!(app.projects_panel.renaming_target.is_none());
        let sess = app.agent_store.read(cx).get(running_sid).expect("running");
        assert_eq!(sess.title(cx).as_ref(), "Refactor auth");
    });

    // 3. Right-click saved session (row 1) -> Rename Session -> type new name & Enter commits.
    let saved_bounds = cx
        .debug_bounds("project-agent-row-1")
        .expect("saved row bounds");
    let saved_pt = gpui::point(
        saved_bounds.origin.x + gpui::px(24.0),
        saved_bounds.origin.y + gpui::px(10.0),
    );
    cx.simulate_mouse_down(saved_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(saved_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    let rename_btn = cx
        .debug_bounds("project-ctx-rename-session")
        .expect("rename saved menu item bounds");
    cx.simulate_click(rename_btn.center(), Modifiers::default());
    cx.run_until_parked();

    cx.simulate_keystrokes("shift-d e p l o y space p i p e l i n e");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        assert!(app.projects_panel.renaming_target.is_none());
        assert_eq!(
            app.projects_panel.saved_sessions_cache[0].title,
            "Deploy pipeline"
        );
        assert_eq!(
            app.projects_panel.saved_sessions_cache[0]
                .custom_title
                .as_deref(),
            Some("Deploy pipeline")
        );
        let groups = app.build_projects_tree(cx);
        assert_eq!(groups[0].agents[1].title.as_ref(), "Deploy pipeline");
    });
    assert!(
        renamed_calls
            .lock()
            .expect("lock renamed")
            .iter()
            .any(|(id, title)| id == "saved-rename-1" && title == "Deploy pipeline")
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn projects_panel_context_menu_removes_local_and_remote_projects(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::Modifiers;

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let base = std::env::temp_dir().join(format!("aera-projects-remove-{stamp}"));
    let local_dir = base.join("alpha-proj");
    std::fs::create_dir_all(&local_dir).expect("local dir");
    let canonical_local = aera_ui::canonicalize_path(&local_dir).unwrap_or(local_dir);
    let local_key = canonical_local.to_string_lossy().to_string();

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(canonical_local.clone(), window, cx));
    let cx = &mut cx;
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.project_popover.recent_projects.push(local_key.clone());
            app.project_popover
                .recent_project_mru
                .push(local_key.clone());
            app.projects_panel
                .collapsed_projects
                .insert(local_key.clone());
            app.projects_panel
                .saved_limits
                .insert(local_key.clone(), 15);
            app.remote_hosts.push(crate::storage::RemoteHostRecord {
                id: "host-1".to_string(),
                name: "devbox".to_string(),
                ssh_target: "dev@devbox.example".to_string(),
                port: Some(22),
                identity_file: None,
                extra_ssh_args: Vec::new(),
                default_cwd: None,
                auto_sync_profiles: false,
                upload_binary_over_ssh: false,
                last_connected_at: None,
            });
            app.remote_projects
                .push(crate::storage::RemoteProjectRecord {
                    id: "rproj-1".to_string(),
                    host_id: "host-1".to_string(),
                    remote_path: "/srv/app".to_string(),
                    last_opened_at: 1,
                });
            let remote_key = crate::remote_acp::encode_remote_storage_key("host-1", "/srv/app");
            app.project_popover.recent_project_mru.push(remote_key);
            cx.notify();
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();

    // Right-click the first project row with no prior focus, verify Escape closes the menu.
    let first_row = cx
        .debug_bounds("project-tree-row-0")
        .expect("project row 0 bounds");
    let first_pt = gpui::point(
        first_row.origin.x + gpui::px(24.0),
        first_row.origin.y + gpui::px(12.0),
    );
    cx.simulate_mouse_down(first_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(first_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("project-session-context-menu-card")
            .is_some()
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("project-session-context-menu-card")
            .is_none(),
        "Escape must close project context menu even when no element had focus beforehand"
    );

    // Re-open the first project row and remove it via the context menu.
    cx.simulate_mouse_down(first_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(first_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();

    let remove_btn = cx
        .debug_bounds("project-ctx-remove-project")
        .expect("remove project menu item bounds");
    cx.simulate_click(remove_btn.center(), Modifiers::default());
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert!(!app.project_popover.recent_projects.contains(&local_key));
        assert!(!app.project_popover.recent_project_mru.contains(&local_key));
        assert!(!app.projects_panel.collapsed_projects.contains(&local_key));
        assert!(!app.projects_panel.saved_limits.contains_key(&local_key));
        let groups = app.build_projects_tree(cx);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name.as_ref(), "app");
    });

    // Right-click the remaining remote project row and remove it too.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let remote_row = cx
        .debug_bounds("project-tree-row-0")
        .expect("remote project row bounds");
    let remote_pt = gpui::point(
        remote_row.origin.x + gpui::px(24.0),
        remote_row.origin.y + gpui::px(12.0),
    );
    cx.simulate_mouse_down(remote_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(remote_pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();

    let remove_btn = cx
        .debug_bounds("project-ctx-remove-project")
        .expect("remove remote project menu item bounds");
    cx.simulate_click(remove_btn.center(), Modifiers::default());
    cx.run_until_parked();

    app.read_with(cx, |app, cx| {
        assert_eq!(app.remote_projects.len(), 0);
        assert_eq!(app.project_popover.recent_project_mru.len(), 0);
        assert!(app.build_projects_tree(cx).is_empty());
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn projects_popover_recent_row_context_menu_and_nested_escape(cx: &mut gpui::TestAppContext) {
    use super::remote::ProjectPopoverTab;
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::Modifiers;

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let base = std::env::temp_dir().join(format!("aera-popover-ctx-{stamp}"));
    let local_dir = base.join("alpha-proj");
    std::fs::create_dir_all(&local_dir).expect("local dir");
    let canonical_local = aera_ui::canonicalize_path(&local_dir).unwrap_or(local_dir);
    let local_key = canonical_local.to_string_lossy().to_string();

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(canonical_local.clone(), window, cx));
    let cx = &mut cx;
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.project_popover.recent_projects.push(local_key.clone());
            app.project_popover
                .recent_project_mru
                .push(local_key.clone());
            app.open_project_popover(ProjectPopoverTab::Recent, window, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();

    let row = cx
        .debug_bounds("recent-project-row-0")
        .expect("recent project row bounds");
    let pt = gpui::point(row.origin.x + gpui::px(24.0), row.origin.y + gpui::px(12.0));
    cx.simulate_mouse_down(pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();

    assert!(cx.debug_bounds("project-ctx-remove-project").is_some());
    assert!(cx.debug_bounds("project-ctx-open-session").is_none());

    // First Escape closes only the context menu, keeping the popover open.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("project-session-context-menu-card")
            .is_none()
    );
    app.read_with(cx, |app, _| {
        assert!(app.project_popover.open);
    });

    // Second Escape closes the popover itself.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(!app.project_popover.open);
    });

    // Re-open popover and remove the project via right-click context menu.
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_project_popover(ProjectPopoverTab::Recent, window, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    let row = cx
        .debug_bounds("recent-project-row-0")
        .expect("recent project row bounds");
    let pt = gpui::point(row.origin.x + gpui::px(24.0), row.origin.y + gpui::px(12.0));
    cx.simulate_mouse_down(pt, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(pt, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    let remove_btn = cx
        .debug_bounds("project-ctx-remove-project")
        .expect("remove button bounds");
    cx.simulate_click(remove_btn.center(), Modifiers::default());
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        assert_eq!(app.project_popover.recent_projects.len(), 0);
        assert_eq!(app.project_popover.recent_project_mru.len(), 0);
    });

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn empty_panel_close_button_hides_panel_and_aligns_with_content_close(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::Modifiers;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-empty-panel-close-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Right, PanelContent::Files, cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let content_close = cx
        .debug_bounds("panel-close-2")
        .expect("content panel close button bounds");
    assert!(cx.debug_bounds("empty-panel-close-2").is_none());

    // First click clears content and reveals the empty panel.
    cx.simulate_click(content_close.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |app, _| {
        let right = app.workspace.panel(PanelId::Right);
        assert!(right.visible);
        assert_eq!(right.content, None);
    });

    let empty_close = cx
        .debug_bounds("empty-panel-close-2")
        .expect("empty panel close button bounds");
    assert_eq!(
        empty_close, content_close,
        "empty panel close button should sit in the exact same position as the content header close button"
    );

    // Second click on the same spot closes (hides) the empty panel.
    cx.simulate_click(empty_close.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |app, _| {
        assert!(!app.workspace.panel(PanelId::Right).visible);
    });
    assert!(cx.debug_bounds("empty-panel-close-2").is_none());
    assert!(cx.debug_bounds("panel-2").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn remote_clean_file_reload_preserves_diff_baseline_when_sha_matches(
    cx: &mut gpui::TestAppContext,
) {
    use super::editor::{LoadedCleanFile, ReloadedCleanFile};
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{Buffer, DisplayPoint, Excerpt, FileDiffStatus, Selection};
    use std::collections::HashMap;
    use std::sync::Arc;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-remote-clean-diff-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let initial_sha = [0x11_u8; 32];
    let saved_sha = [0x22_u8; 32];
    let external_sha = [0x33_u8; 32];

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.set_repo_root(None);
        let buf = Buffer::from_disk_text(Arc::from("readme.md"), "line one\n".into(), None, None);
        let lines = buf.line_count();
        let ex = Excerpt::new(
            buf.id,
            Arc::from("readme.md"),
            FileDiffStatus::Unmodified,
            0..lines,
            None,
            true,
        );
        Arc::make_mut(&mut app.multi_buffer).replace_file("readme.md", vec![buf], vec![ex]);
        app.remote_file_hashes
            .insert("readme.md".to_string(), initial_sha);
        app.files.manually_opened.insert("readme.md".to_string());
        app.refresh_display_map(cx);
        app.ensure_editor_panel_visible(cx);
        app.toggle_editing_lock(cx);
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let editor = app.read_with(cx, |app, _| {
        PanelId::ALL
            .into_iter()
            .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
            .and_then(|id| app.slots[id.index()].editor.clone())
            .expect("editor panel")
    });

    cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            let row = v.first_code_line().expect("first code line");
            v.selection = Some(Selection::caret(DisplayPoint::new(row, 8)));
            window.focus(&v.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("! !");
    cx.run_until_parked();

    // Simulate remote save completion (`mark_buffer_saved_by_id` + updated SHA-256).
    let root_gen = app.update(cx, |app, cx| {
        let prepared = app.multi_buffer.prepare_external_saves();
        assert_eq!(prepared.len(), 1);
        app.remote_file_hashes
            .insert("readme.md".to_string(), saved_sha);
        assert!(
            Arc::make_mut(&mut app.multi_buffer)
                .mark_buffer_saved_by_id(prepared[0].buffer_id, prepared[0].version)
                .is_some()
        );
        app.refresh_display_map(cx);
        assert_eq!(
            app.multi_buffer.full_file_diff_counts("readme.md"),
            Some((1, 1))
        );
        app.files.tree.root_generation()
    });

    // Watcher echo returning the exact same SHA-256 must NOT wipe the inline diff baseline.
    let same_buf =
        Buffer::from_disk_text(Arc::from("readme.md"), "line one!!\n".into(), None, None);
    let same_lines = same_buf.line_count();
    let same_ex = Excerpt::new(
        same_buf.id,
        Arc::from("readme.md"),
        FileDiffStatus::Unmodified,
        0..same_lines,
        None,
        true,
    );
    app.update(cx, |app, cx| {
        app.apply_reloaded_clean_files(
            root_gen,
            &HashMap::new(),
            vec![ReloadedCleanFile {
                rel_path: "readme.md".to_string(),
                file: Some(LoadedCleanFile {
                    buffer: same_buf,
                    excerpt: same_ex,
                    sha256: Some(saved_sha),
                }),
            }],
            cx,
        );
        assert_eq!(
            app.multi_buffer.full_file_diff_counts("readme.md"),
            Some((1, 1)),
            "inline diff baseline must stay visible after self-save watcher echo"
        );
    });
    assert!(editor.read_with(cx, |v, _| {
        v.display_map.multi_buffer.undo_manager.can_undo()
    }));

    // A genuine external edit (different SHA-256) must reload the file.
    let ext_buf =
        Buffer::from_disk_text(Arc::from("readme.md"), "external edit\n".into(), None, None);
    let ext_lines = ext_buf.line_count();
    let ext_ex = Excerpt::new(
        ext_buf.id,
        Arc::from("readme.md"),
        FileDiffStatus::Unmodified,
        0..ext_lines,
        None,
        true,
    );
    app.update(cx, |app, cx| {
        app.apply_reloaded_clean_files(
            root_gen,
            &HashMap::new(),
            vec![ReloadedCleanFile {
                rel_path: "readme.md".to_string(),
                file: Some(LoadedCleanFile {
                    buffer: ext_buf,
                    excerpt: ext_ex,
                    sha256: Some(external_sha),
                }),
            }],
            cx,
        );
        assert_eq!(
            app.remote_file_hashes.get("readme.md").copied(),
            Some(external_sha)
        );
        assert_eq!(
            app.multi_buffer.full_file_diff_counts("readme.md"),
            Some((0, 0))
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn toggle_center_panel_shortcut_restores_focus_so_it_reopens(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("aera-toggle-center-{stamp}"));
    std::fs::create_dir_all(&dir).expect("dir");
    let canonical = aera_ui::canonicalize_path(&dir).unwrap_or_else(|_| dir.clone());

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(canonical.clone(), window, cx));
    let cx = &mut cx;
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
            app.workspace.show_all();
            app.workspace.hide(PanelId::Right);
            cx.notify();
        });
        window.activate_window();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    // Put focus inside the center panel (just like typing in the agent chat or editor).
    cx.update(|window, cx| {
        let center_fh = app.read(cx).panel_focus_handles[PanelId::Center.index()].clone();
        window.focus(&center_fh, cx);
        window.draw(cx).clear(cx);
    });

    // First Cmd+2 / Ctrl+2 hides the center panel and must restore focus to AeraApp root.
    cx.simulate_keystrokes("secondary-2");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    app.read_with(cx, |app, _| {
        assert!(!app.workspace.panel(PanelId::Center).visible);
    });

    // Second Cmd+2 / Ctrl+2 must bring the center panel back.
    cx.simulate_keystrokes("secondary-2");
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(app.workspace.panel(PanelId::Center).visible);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn branch_popover_rows_preserve_height_and_scroll_at_200_percent_zoom(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-branch-popover-zoom-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.settings.ui_zoom = 2.0;
        window.set_rem_size(gpui::px(aera_ui::DEFAULT_REM_SIZE * 2.0));
        app.branch_popover.metadata = crate::git::GitBranchMetadata {
            current_branch: "main".to_string(),
            local_branches: (0..15).map(|i| format!("feature/branch-{i}")).collect(),
            worktrees: vec![crate::git::GitWorktree {
                path: dir.clone(),
                canonical_path: Some(dir.clone()),
                branch: "main".to_string(),
                is_main: true,
            }],
        };
        app.branch_popover.open = true;
        app
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    app.read_with(cx, |app, _| {
        let max_scroll_y = f32::from(app.branch_popover.scroll_handle.max_offset().y);
        assert!(
            max_scroll_y > 300.0,
            "15 branch rows at 200% zoom must retain full height and scroll instead of squashing (max_scroll_y={max_scroll_y})"
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn markdown_preview_inline_quote_end_to_end(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::Focusable as _;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-md-inline-quote-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let md_file = dir.join("SPEC.md");
    std::fs::write(&md_file, "# Spec\n\nAlpha target phrase beta.\n").expect("write md");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        let session_id = app
            .agent_store
            .update(cx, |store, cx| store.launch_mock_agent(window, cx));
        if let Some(agent_panel) = app.slots[PanelId::Left.index()].agent.clone() {
            agent_panel.update(cx, |panel, cx| panel.open_session(session_id, window, cx));
        }
        app.open_markdown_preview_in_panel(
            PanelId::Right,
            md_file.clone(),
            "SPEC.md".to_string(),
            cx,
        );
        app
    });
    let cx = &mut cx;

    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (preview_view, chat_view) = app.read_with(cx, |app, cx| {
        let pv = app.slots[PanelId::Right.index()]
            .markdown_preview
            .as_ref()
            .expect("markdown preview")
            .view
            .clone();
        let chat = app.active_chat_view(cx).expect("active chat view");
        (pv, chat)
    });

    // Focus markdown preview, select all, and start typing to trigger inline quote.
    cx.update(|window, cx| {
        let focus = preview_view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a"));
    cx.run_until_parked();
    cx.simulate_keystrokes("h");
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    assert_eq!(
        preview_view.read_with(cx, |v, _| v.inline_quote_slot_ids().len()),
        1,
        "inline quote slot should be inserted into MarkdownPreviewView"
    );
    assert!(
        chat_view.read_with(cx, aera_agent_chat::ChatView::has_sendable_inline_quotes),
        "typed character should populate sendable inline quote in ChatView"
    );

    // Pressing Escape inside the focused inline quote dismisses ONLY the quote, keeping preview open.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Right.index()].markdown_preview.is_some()
    }));
    assert_eq!(
        preview_view.read_with(cx, |v, _| v.inline_quote_slot_ids()),
        Vec::<u64>::new()
    );
    assert!(!chat_view.read_with(cx, aera_agent_chat::ChatView::has_sendable_inline_quotes));

    // Open another quote with text, then close the preview -> draft detaches and stays sendable in chat.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a"));
    cx.run_until_parked();
    cx.simulate_keystrokes("k");
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        preview_view.read_with(cx, |v, _| v.inline_quote_slot_ids().len()),
        1
    );

    app.update(cx, |app, cx| {
        app.close_markdown_preview_in_panel(PanelId::Right, None, cx);
    });
    cx.run_until_parked();

    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Right.index()].markdown_preview.is_none()
    }));
    assert!(
        chat_view.read_with(cx, aera_agent_chat::ChatView::has_sendable_inline_quotes),
        "non-empty markdown quote must stay preserved in composer when preview closes"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn global_search_inline_quote_end_to_end(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{DisplayPoint, Selection};
    use gpui::Focusable as _;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-gs-inline-quote-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("needle.rs"),
        "fn find_me_here() {\n    let value = 42;\n}\n",
    )
    .expect("write file");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        let session_id = app
            .agent_store
            .update(cx, |store, cx| store.launch_mock_agent(window, cx));
        if let Some(agent_panel) = app.slots[PanelId::Left.index()].agent.clone() {
            agent_panel.update(cx, |panel, cx| panel.open_session(session_id, window, cx));
        }
        app.select_panel_content(PanelId::Right, PanelContent::Editor, cx);
        if !app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.open_global_search(PanelId::Right, window, cx);
        app
    });
    let cx = &mut cx;

    app.update(cx, |app, cx| {
        if let Some(gs) = app.slots[PanelId::Right.index()].global_search.as_mut() {
            gs.query.query = "find_me_here".to_string();
        }
        app.trigger_global_search(PanelId::Right, 0, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let (gs_view, chat_view) = app.read_with(cx, |app, cx| {
        let gs = app.slots[PanelId::Right.index()]
            .global_search
            .as_ref()
            .expect("global search");
        let chat = app.active_chat_view(cx).expect("active chat view");
        (gs.view.clone(), chat)
    });

    let target_row = gs_view
        .read_with(cx, |v, _| v.display_map.display_line_for_code_anchor(0, 0))
        .expect("matched code line");

    cx.update(|window, cx| {
        gs_view.update(cx, |v, cx| {
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(target_row, 3),
                head: DisplayPoint::new(target_row, 15),
            });
            cx.notify();
        });
        let focus = gs_view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    assert_eq!(gs_view.read_with(cx, |v, _| v.inline_quote_slots.len()), 1);
    assert!(chat_view.read_with(cx, aera_agent_chat::ChatView::has_sendable_inline_quotes));

    // Escape dismisses ONLY the inline quote, keeping global search open.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(app.read_with(cx, |app, _| {
        app.slots[PanelId::Right.index()]
            .global_search
            .as_ref()
            .is_some_and(|gs| gs.active)
    }));
    assert_eq!(gs_view.read_with(cx, |v, _| v.inline_quote_slots.len()), 0);
    assert!(!chat_view.read_with(cx, aera_agent_chat::ChatView::has_sendable_inline_quotes));

    // Open another quote, then close global search -> non-empty draft stays in chat composer.
    cx.update(|window, cx| {
        gs_view.update(cx, |v, cx| {
            v.selection = Some(Selection {
                anchor: DisplayPoint::new(target_row, 3),
                head: DisplayPoint::new(target_row, 15),
            });
            cx.notify();
        });
        let focus = gs_view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("k");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(gs_view.read_with(cx, |v, _| v.inline_quote_slots.len()), 1);

    app.update_in(cx, |app, window, cx| {
        app.close_global_search(PanelId::Right, window, cx);
    });
    cx.run_until_parked();

    assert_eq!(gs_view.read_with(cx, |v, _| v.inline_quote_slots.len()), 0);
    assert!(chat_view.read_with(cx, aera_agent_chat::ChatView::has_sendable_inline_quotes));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn files_panel_create_rename_trash_and_context_menu_lifecycle(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::{Modifiers, point, px};

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("aera-files-mgr-ui-{stamp}"));
    let trash_dir = std::env::temp_dir().join(format!("aera-files-mgr-trash-{stamp}"));
    let docs_dir = dir.join("docs");
    std::fs::create_dir_all(&docs_dir).expect("create temp docs dir");
    let readme_path = docs_dir.join("README.md");
    std::fs::write(&readme_path, "# Docs\n").expect("write README");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.files.test_trash_dir = Some(trash_dir.clone());
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        app
    });
    cx.run_until_parked();

    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Header shows New File and New Folder buttons for local projects.
    assert!(vcx.debug_bounds("files-header-new-file").is_some());
    assert!(vcx.debug_bounds("files-header-new-folder").is_some());

    // Root folder context menu shows create + reveal, but hides rename + trash.
    let dir_for_ctx = dir.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                dir_for_ctx,
                String::new(),
                true,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("open root ctx menu");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("file-ctx-new-file").is_some());
    assert!(vcx.debug_bounds("file-ctx-new-folder").is_some());
    assert!(vcx.debug_bounds("file-ctx-rename").is_none());
    assert!(vcx.debug_bounds("file-ctx-trash").is_none());

    // Subfolder context menu shows create + rename + trash.
    let docs_for_ctx = docs_dir.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                docs_for_ctx,
                "docs".to_string(),
                true,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("open docs ctx menu");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("file-ctx-new-file").is_some());
    assert!(vcx.debug_bounds("file-ctx-new-folder").is_some());
    assert!(vcx.debug_bounds("file-ctx-rename").is_some());
    assert!(vcx.debug_bounds("file-ctx-trash").is_some());

    // Click New File from context menu -> inline create row appears.
    let new_file_bounds = vcx
        .debug_bounds("file-ctx-new-file")
        .expect("new-file menu item bounds");
    vcx.simulate_click(new_file_bounds.center(), Modifiers::default());
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("files-inline-create-file").is_some());

    // Enter file name and commit -> file created on disk and selected in Files,
    // without automatically opening it in the Editor.
    window
        .update(cx, |app, _, cx| {
            app.files
                .inline_input
                .update(cx, |inp, cx| inp.set_value("notes.md", cx));
            app.commit_files_inline_edit(cx);
        })
        .expect("commit create file");
    cx.run_until_parked();

    let notes_path = docs_dir.join("notes.md");
    assert!(notes_path.is_file());
    window
        .read_with(cx, |app, _| {
            assert!(!app.files.manually_opened.contains("docs/notes.md"));
            assert_eq!(
                app.files.tree.selected_file_path.as_deref(),
                Some("docs/notes.md")
            );
            assert!(app.files.error_message.is_none());
        })
        .expect("verify created file selected without auto-opening");

    // Open notes.md explicitly so we also verify open-buffer reconciliation on rename & trash.
    let notes_for_open = notes_path.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&notes_for_open, "docs/notes.md", cx);
        })
        .expect("open notes.md");
    cx.run_until_parked();

    // Create a nested folder inside docs/.
    let docs_for_folder = docs_dir.clone();
    window
        .update(cx, |app, window, cx| {
            app.start_create_folder(docs_for_folder, window, cx);
            app.files
                .inline_input
                .update(cx, |inp, cx| inp.set_value("archive/2026", cx));
            app.commit_files_inline_edit(cx);
        })
        .expect("create nested folder");
    cx.run_until_parked();
    assert!(docs_dir.join("archive/2026").is_dir());

    // Start inline rename on notes.md -> stem ("notes") is pre-selected, not ".md".
    let notes_for_rename = notes_path.clone();
    window
        .update(cx, |app, window, cx| {
            app.start_rename_entry(notes_for_rename, false, window, cx);
        })
        .expect("start rename");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("files-inline-rename-row").is_some());
    window
        .read_with(cx, |app, cx| {
            let inp = app.files.inline_input.read(cx);
            assert_eq!(inp.value(), "notes.md");
            assert_eq!(inp.selected_range(), 0..5);
        })
        .expect("verify rename stem selection");

    // Attempt colliding rename to README.md -> error banner shown, README preserved.
    window
        .update(cx, |app, _, cx| {
            app.files
                .inline_input
                .update(cx, |inp, cx| inp.set_value("README.md", cx));
            app.commit_files_inline_edit(cx);
        })
        .expect("commit colliding rename");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("files-error-banner").is_some());
    assert_eq!(
        std::fs::read_to_string(&readme_path).expect("read"),
        "# Docs\n"
    );

    // Valid rename notes.md -> summary.md updates disk and open editor buffers.
    let notes_for_rename2 = notes_path.clone();
    window
        .update(cx, |app, window, cx| {
            app.start_rename_entry(notes_for_rename2, false, window, cx);
            app.files
                .inline_input
                .update(cx, |inp, cx| inp.set_value("summary.md", cx));
            app.commit_files_inline_edit(cx);
        })
        .expect("commit valid rename");
    cx.run_until_parked();

    let summary_path = docs_dir.join("summary.md");
    assert!(!notes_path.exists());
    assert!(summary_path.is_file());
    window
        .read_with(cx, |app, _| {
            assert!(!app.files.manually_opened.contains("docs/notes.md"));
            assert!(app.files.manually_opened.contains("docs/summary.md"));
        })
        .expect("verify open buffer reconciled");

    // Move summary.md to Trash via context menu -> moved into test_trash_dir and closed in editor.
    let summary_for_ctx = summary_path.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                summary_for_ctx,
                "docs/summary.md".to_string(),
                false,
                true,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("open summary ctx menu");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let trash_bounds = vcx
        .debug_bounds("file-ctx-trash")
        .expect("trash menu item bounds");
    vcx.simulate_click(trash_bounds.center(), Modifiers::default());
    cx.run_until_parked();

    assert!(!summary_path.exists());
    assert!(trash_dir.join("summary.md").is_file());
    window
        .read_with(cx, |app, _| {
            assert!(!app.files.manually_opened.contains("docs/summary.md"));
            assert!(app.files.error_message.is_none());
        })
        .expect("verify trashed buffer removed");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&trash_dir);
}

#[gpui::test]
fn files_panel_move_and_external_import_reconcile_tree_and_buffers(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("aera-files-dnd-{stamp}"));
    let ext_dir = std::env::temp_dir().join(format!("aera-files-dnd-ext-{stamp}"));
    let sub_dir = dir.join("inbox");
    std::fs::create_dir_all(&sub_dir).expect("create inbox");
    std::fs::create_dir_all(&ext_dir).expect("create ext dir");

    let plan_path = dir.join("plan.md");
    std::fs::write(&plan_path, "# Plan\n").expect("write plan");
    let memo_path = dir.join("memo.txt");
    std::fs::write(&memo_path, "memo text\n").expect("write memo");
    let ext_file = ext_dir.join("brief.txt");
    std::fs::write(&ext_file, "external content").expect("write external file");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        app
    });
    cx.run_until_parked();

    // 1. Open memo.txt in Editor, move it into inbox/ -> buffer updates to inbox/memo.txt.
    let memo_for_open = memo_path.clone();
    let memo_for_move = memo_path.clone();
    let inbox_for_memo = sub_dir.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&memo_for_open, "memo.txt", cx);
        })
        .expect("open memo");
    cx.run_until_parked();

    window
        .update(cx, |app, _, cx| {
            app.move_file_entry(&memo_for_move, false, inbox_for_memo, cx);
        })
        .expect("move memo into inbox");
    cx.run_until_parked();

    let moved_memo = sub_dir.join("memo.txt");
    assert!(!memo_path.exists());
    assert!(moved_memo.is_file());
    window
        .read_with(cx, |app, _| {
            assert!(!app.files.manually_opened.contains("memo.txt"));
            assert!(app.files.manually_opened.contains("inbox/memo.txt"));
        })
        .expect("verify moved editor buffer");

    // 2. Open plan.md in Markdown Preview, move it into inbox/ -> preview stays active at new path.
    let plan_for_open = plan_path.clone();
    let plan_for_move = plan_path.clone();
    let inbox_for_move = sub_dir.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_markdown_preview(plan_for_open, "plan.md".to_string(), cx);
        })
        .expect("open plan preview");
    cx.run_until_parked();

    window
        .update(cx, |app, _, cx| {
            app.move_file_entry(&plan_for_move, false, inbox_for_move, cx);
        })
        .expect("move plan into inbox");
    cx.run_until_parked();

    let moved_plan = sub_dir.join("plan.md");
    assert!(!plan_path.exists());
    assert!(moved_plan.is_file());
    window
        .read_with(cx, |app, _| {
            let preview = app.slots[PanelId::Center.index()]
                .markdown_preview
                .as_ref()
                .expect("markdown preview updated");
            assert_eq!(preview.rel_path, "inbox/plan.md");
            assert_eq!(preview.full_path, moved_plan);
        })
        .expect("verify moved preview");

    // Moving a folder into itself fails safely with an error banner.
    let inbox_self = sub_dir.clone();
    window
        .update(cx, |app, _, cx| {
            app.move_file_entry(&inbox_self, true, inbox_self.clone(), cx);
        })
        .expect("self move");
    cx.run_until_parked();
    window
        .read_with(cx, |app, _| {
            assert!(app.files.error_message.is_some());
        })
        .expect("verify error message on invalid move");

    // Dropping external files imports them into the target folder.
    let inbox_for_import = sub_dir.clone();
    window
        .update(cx, |app, _, cx| {
            app.import_external_paths(vec![ext_file], inbox_for_import, cx);
        })
        .expect("import external");
    cx.run_until_parked();

    let imported = sub_dir.join("brief.txt");
    assert!(imported.is_file());
    assert_eq!(
        std::fs::read_to_string(&imported).expect("read imported"),
        "external content"
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&ext_dir);
}

#[gpui::test]
fn files_panel_repeated_collapse_all_does_not_shift_or_trigger_new_folder(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::Modifiers;

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("aera-files-collapse-ui-{stamp}"));
    let src_dir = dir.join("src");
    std::fs::create_dir_all(&src_dir).expect("create temp src dir");
    std::fs::write(src_dir.join("lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app.files.selected_target_dir = Some(src_dir.clone());
        app
    });
    cx.run_until_parked();

    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let initial_new_folder_bounds = vcx
        .debug_bounds("files-header-new-folder")
        .expect("new-folder button bounds");
    let collapse_bounds = vcx
        .debug_bounds("files-header-collapse-all")
        .expect("collapse-all button bounds");
    let collapse_center = collapse_bounds.center();

    // First click collapses root when only root is expanded.
    vcx.simulate_click(collapse_center, Modifiers::default());
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Buttons must stay in place so a second click at the same point never hits New Folder.
    assert_eq!(
        vcx.debug_bounds("files-header-new-folder"),
        Some(initial_new_folder_bounds)
    );
    assert_eq!(
        vcx.debug_bounds("files-header-collapse-all"),
        Some(collapse_bounds)
    );
    window
        .read_with(cx, |app, _| {
            assert!(!app.files.tree.can_collapse_all());
            assert!(app.files.inline_edit.is_none());
        })
        .expect("read after first collapse click");

    // Second click at the exact same position must remain a no-op.
    vcx.simulate_click(collapse_center, Modifiers::default());
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    window
        .read_with(cx, |app, _| {
            assert!(!app.files.tree.can_collapse_all());
            assert!(app.files.inline_edit.is_none());
        })
        .expect("read after second collapse click");

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn empty_file_opens_with_editable_first_line_and_accepts_typing(cx: &mut gpui::TestAppContext) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use aera_multibuffer::{DisplayPoint, Selection};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-empty-file-edit-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let empty_file = dir.join("test.py");
    std::fs::write(&empty_file, "").expect("write empty file");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Editor, cx);
        app.toggle_editing_lock(cx);
        app
    });
    cx.run_until_parked();

    let empty_for_open = empty_file.clone();
    window
        .update(cx, |app, _, cx| {
            app.open_file_in_multibuffer(&empty_for_open, "test.py", cx);
        })
        .expect("open empty file");
    cx.run_until_parked();

    let editor = window
        .read_with(cx, |app, _| {
            assert_eq!(app.display_map.total_display_lines(), 2);
            app.slots[PanelId::Center.index()]
                .editor
                .clone()
                .expect("editor panel")
        })
        .expect("read editor");

    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Place caret on line 1 (first code line) and type real keystrokes.
    vcx.update(|window, cx| {
        editor.update(cx, |view, cx| {
            let row = view
                .first_code_line()
                .expect("empty file must have an editable first code line");
            assert_eq!(row, 1);
            view.selection = Some(Selection::caret(DisplayPoint::new(row, 0)));
            window.focus(&view.focus_handle, cx);
        });
        window.draw(cx).clear(cx);
    });
    vcx.simulate_keystrokes("x space = space 1");
    cx.run_until_parked();

    vcx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-s"));
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(&empty_file).expect("read saved"),
        "x = 1"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn remote_file_context_menu_enables_file_management_without_local_os_actions(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use crate::remote_acp::RemoteProjectTarget;
    use gpui::{point, px};
    use std::path::PathBuf;

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-remote-files-ctx-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.active_remote_project = Some(RemoteProjectTarget {
            host_id: "gpu-box".to_string(),
            host_name: "gpu-box".to_string(),
            remote_path: "/srv/app".to_string(),
        });
        app.set_remote_files_root(PathBuf::from("/srv/app"), cx);
        app.select_panel_content(PanelId::Left, PanelContent::Files, cx);
        app
    });
    cx.run_until_parked();

    // Subfolder on remote host: New File, New Folder, Rename, Move to Trash — no local Reveal/Open.
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                PathBuf::from("/srv/app/src"),
                "src".to_string(),
                true,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("open remote folder ctx menu");
    cx.run_until_parked();
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("files-header-new-file").is_some());
    assert!(vcx.debug_bounds("files-header-new-folder").is_some());
    assert!(vcx.debug_bounds("file-ctx-new-file").is_some());
    assert!(vcx.debug_bounds("file-ctx-new-folder").is_some());
    assert!(vcx.debug_bounds("file-ctx-rename").is_some());
    assert!(vcx.debug_bounds("file-ctx-trash").is_some());
    assert!(vcx.debug_bounds("file-ctx-open-system").is_none());
    assert!(vcx.debug_bounds("file-ctx-reveal-path").is_none());

    // Root folder on remote host: hides Rename and Move to Trash.
    window
        .update(cx, |app, _, cx| {
            app.open_file_context_menu(
                PathBuf::from("/srv/app"),
                String::new(),
                true,
                false,
                point(px(40.0), px(40.0)),
                cx,
            );
        })
        .expect("open remote root ctx menu");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("file-ctx-new-file").is_some());
    assert!(vcx.debug_bounds("file-ctx-new-folder").is_some());
    assert!(vcx.debug_bounds("file-ctx-rename").is_none());
    assert!(vcx.debug_bounds("file-ctx-trash").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn conversations_appear_in_lists_and_open_lazily(cx: &mut gpui::TestAppContext) {
    use super::remote::ProjectPopoverTab;
    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let base = std::env::temp_dir().join(format!(
        "aera-app-conversations-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let other_dir = base.join("other-project");
    let conv_dir = base.join("aera-conv").join("conversations");
    std::fs::create_dir_all(&other_dir).expect("mkdir other");

    let window = cx.add_window(|window, cx| {
        let mut app = AeraApp::new_for_test(other_dir.clone(), window, cx);
        app.disable_live_file_watcher = true;
        app.disable_terminal_pty = true;
        app.conversations_path = Some(conv_dir.clone());
        app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Files, cx);
        app.sync_agent_store_projects(cx);
        app
    });
    cx.run_until_parked();

    // Conversations is listed as a normal item in the Agent picker, Projects panel, and Recent popover.
    let agent_has_conversations = window
        .read_with(cx, |app, cx| {
            app.agent_store
                .read(cx)
                .recent_projects()
                .iter()
                .any(|p| p.name == "Conversations")
        })
        .expect("read agent store");
    assert!(agent_has_conversations);

    let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window
        .read_with(cx, |app, _| {
            let has_conv = app
                .projects_panel
                .tree_cache
                .as_ref()
                .is_some_and(|c| c.groups.iter().any(|g| g.name.as_ref() == "Conversations"));
            assert!(has_conv);
        })
        .expect("read projects panel cache");

    window
        .update(cx, |app, window, cx| {
            app.open_project_popover(ProjectPopoverTab::Recent, window, cx);
        })
        .expect("open popover");
    cx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(vcx.debug_bounds("recent-project-row-0").is_some());

    // Opening Conversations lazily creates the directory on disk and labels it "Conversations".
    assert!(!conv_dir.exists());
    window
        .update(cx, |app, _, cx| {
            app.open_conversations(cx);
        })
        .expect("open conversations");
    cx.run_until_parked();
    assert!(conv_dir.is_dir());
    window
        .read_with(cx, |app, _| {
            assert!(app.is_in_conversations());
            assert_eq!(app.current_project_name(), "Conversations");
            assert!(app.repo_root.is_none());
        })
        .expect("read conversations state");

    let _ = std::fs::remove_dir_all(&base);
}

#[gpui::test]
fn settings_popup_occludes_underlying_chat_tool_row_hover(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, point, px};

    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-settings-occlude-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.disable_live_file_watcher = true;
        app.disable_terminal_pty = true;
        if app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        if app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let chat = app.update_in(cx, |app, window, cx| {
        let agent_panel = app.slots[PanelId::Center.index()]
            .agent
            .clone()
            .expect("agent panel");
        agent_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let sid = agent_panel
            .read(cx)
            .active_session_id()
            .expect("launched mock session");
        let chat = app
            .agent_store
            .read(cx)
            .get(sid)
            .expect("mock session")
            .chat
            .clone();
        chat.update(cx, |v, _| {
            v.model.items = vec![
                aera_agent_chat::ChatBlockItem::tool_call(
                    401,
                    1,
                    aera_agent_chat::ToolCallBlock {
                        tool_id: "settings-pop-hover".into(),
                        badge: aera_agent_chat::ToolBadge::Read,
                        status: aera_agent_chat::ToolStatus::Completed,
                        title: "app.rs".into(),
                        file_path: Some("/abs/app.rs".into()),
                        detail: "pub fn run() {}".to_string(),
                        diffs: Vec::new(),
                        body_blob: None,
                        content_revision: 0,
                    },
                )
                .with_turn_bounds(true, true),
            ];
            v.list_state.reset(v.model.items.len() + 1);
        });
        chat
    });
    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let (tool_pt, backdrop_pt) = cx.update(|_, cx| {
        let b = chat.read(cx).row_bounds(0).expect("tool row bounds");
        (
            point(b.origin.x + px(140.), b.center().y),
            point(b.right() - px(24.), b.center().y),
        )
    });

    cx.simulate_mouse_move(tool_pt, None, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(chat.read(cx).list_state.is_viewport_hovered(window));
        assert_eq!(chat.read(cx).hovered_tool_row(), Some(401));
    });

    app.update_in(cx, |app, window, cx| {
        app.toggle_settings_popup(Some(window), cx);
        assert!(app.settings_ui.popup_open);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    for pt in [tool_pt, backdrop_pt] {
        cx.simulate_mouse_move(pt, None, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = chat.read(cx);
            assert!(!v.list_state.is_viewport_hovered(window));
            assert_eq!(v.hovered_tool_row(), None);
        });
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn clicking_toolbar_project_picker_closes_open_agent_model_and_sessions_popovers(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{Modifiers, MouseButton};

    use super::{AeraApp, PanelContent, PanelId, init};

    cx.update(init);

    let dir = std::env::temp_dir().join(format!(
        "aera-app-toolbar-dismiss-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let (app, mut cx) = cx.add_window_view(|window, cx| {
        let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
        app.disable_live_file_watcher = true;
        app.disable_terminal_pty = true;
        if app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        if app.workspace.panel(PanelId::Right).visible {
            app.workspace.toggle(PanelId::Right);
        }
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        app
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let chat = app.update_in(cx, |app, window, cx| {
        let agent_panel = app.slots[PanelId::Center.index()]
            .agent
            .clone()
            .expect("agent panel");
        agent_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let sid = agent_panel
            .read(cx)
            .active_session_id()
            .expect("launched mock session");
        let chat = app
            .agent_store
            .read(cx)
            .get(sid)
            .expect("mock session")
            .chat
            .clone();
        chat.update(cx, |v, _| {
            v.model.config_options = vec![aera_agent_chat::SessionConfigOption {
                id: "model".to_string(),
                name: "Model".to_string(),
                category: "model".to_string(),
                current_value: "a".to_string(),
                options: vec![
                    aera_agent_chat::ConfigOptionValue {
                        value: "a".to_string(),
                        name: "Alpha".to_string(),
                    },
                    aera_agent_chat::ConfigOptionValue {
                        value: "b".to_string(),
                        name: "Beta".to_string(),
                    },
                ],
            }];
        });
        chat
    });
    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let click_selector = |cx: &mut gpui::VisualTestContext, sel: &'static str| {
        let bounds = cx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("expected bounds for {sel}"));
        let pt = bounds.center();
        cx.simulate_mouse_move(pt, None, Modifiers::default());
        cx.simulate_mouse_down(pt, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pt, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
    };

    // 1. Model selector opens and toggles closed on repeated click.
    click_selector(cx, "header-model-selector");
    assert!(cx.debug_bounds("config-menu-popover").is_some());
    click_selector(cx, "header-model-selector");
    assert!(cx.debug_bounds("config-menu-popover").is_none());

    // 2. Clicking toolbar project picker closes open model selector and opens project popover.
    click_selector(cx, "header-model-selector");
    assert!(cx.debug_bounds("config-menu-popover").is_some());
    click_selector(cx, "toolbar-project-picker");
    app.read_with(cx, |app, _| {
        assert!(app.project_popover.open);
    });
    assert!(cx.debug_bounds("config-menu-popover").is_none());

    // Close project popover before testing sessions popover.
    app.update(cx, AeraApp::close_project_popover);
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // 3. Sessions popover opens and toggles closed on repeated click.
    click_selector(cx, "panel-title-1");
    assert!(cx.debug_bounds("sessions-popover-card").is_some());
    click_selector(cx, "panel-title-1");
    assert!(cx.debug_bounds("sessions-popover-card").is_none());

    // 4. Clicking toolbar project picker closes open sessions popover and opens project popover.
    click_selector(cx, "panel-title-1");
    assert!(cx.debug_bounds("sessions-popover-card").is_some());
    click_selector(cx, "toolbar-project-picker");
    app.read_with(cx, |app, _| {
        assert!(app.project_popover.open);
    });
    assert!(cx.debug_bounds("sessions-popover-card").is_none());

    let _ = chat;
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn clicking_already_open_session_scrolls_to_bottom_and_focuses_input(
    cx: &mut gpui::TestAppContext,
) {
    use super::{AeraApp, PanelContent, PanelId, init};
    use gpui::Modifiers;

    cx.update(init);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("aera-session-click-autoscroll-{stamp}"));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let canonical = aera_ui::canonicalize_path(&dir).unwrap_or_else(|_| dir.clone());

    let (app, mut cx) =
        cx.add_window_view(|window, cx| AeraApp::new_for_test(canonical.clone(), window, cx));
    let cx = &mut cx;
    cx.run_until_parked();

    let (sid_one, chat_one, chat_two) = app.update_in(cx, |app, window, cx| {
        app.open_project(canonical.clone(), cx);
        app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
        app.select_panel_content(PanelId::Center, PanelContent::Agent, cx);
        if !app.workspace.panel(PanelId::Left).visible {
            app.workspace.toggle(PanelId::Left);
        }
        if !app.workspace.panel(PanelId::Center).visible {
            app.workspace.toggle(PanelId::Center);
        }
        let agent_panel = app.slots[PanelId::Center.index()]
            .agent
            .clone()
            .expect("agent panel");

        agent_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let sid_one = agent_panel
            .read(cx)
            .active_session_id()
            .expect("first mock session");
        let chat_one = app
            .agent_store
            .read(cx)
            .get(sid_one)
            .expect("first session")
            .chat
            .clone();
        chat_one.update(cx, |v, cx| {
            v.append_stress_history(cx);
        });

        agent_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        let sid_two = agent_panel
            .read(cx)
            .active_session_id()
            .expect("second mock session");
        let chat_two = app
            .agent_store
            .read(cx)
            .get(sid_two)
            .expect("second session")
            .chat
            .clone();
        chat_two.update(cx, |v, cx| {
            v.append_stress_history(cx);
        });

        (sid_one, chat_one, chat_two)
    });
    cx.update(|window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    // Scroll session two (currently active) to the top, then switch back to session one
    // and scroll session one to the top as well.
    cx.update(|window, cx| {
        chat_two.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.0),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let agent_panel = app.read(cx).slots[PanelId::Center.index()]
            .agent
            .clone()
            .expect("agent panel");
        agent_panel.update(cx, |panel, cx| panel.open_session(sid_one, window, cx));
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        chat_one.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.0),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |_, cx| {
        assert!(!chat_one.read(cx).is_at_bottom());
        assert!(!chat_two.read(cx).is_at_bottom());
    });

    // 1. Clicking the project folder row must NOT autoscroll the open chat.
    let project_bounds = cx
        .debug_bounds("project-tree-row-0")
        .expect("project row bounds");
    let project_pt = gpui::point(
        project_bounds.origin.x + gpui::px(24.0),
        project_bounds.origin.y + gpui::px(12.0),
    );
    cx.simulate_click(project_pt, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    app.read_with(cx, |_, cx| {
        assert!(
            !chat_one.read(cx).is_at_bottom(),
            "clicking project folder row must not autoscroll open chat"
        );
    });
    // Re-expand project folder.
    cx.simulate_click(project_pt, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // 2. Clicking a DIFFERENT session (session two, newest = row 0) must switch to it
    // without forcing autoscroll.
    let row0_bounds = cx
        .debug_bounds("project-agent-row-0")
        .expect("session row 0 bounds");
    let row0_pt = gpui::point(
        row0_bounds.origin.x + gpui::px(24.0),
        row0_bounds.origin.y + gpui::px(10.0),
    );
    cx.simulate_click(row0_pt, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |_, cx| {
        assert!(
            !chat_two.read(cx).is_at_bottom(),
            "switching to a different session must preserve its scroll position"
        );
    });

    // Blur focus away from the chat input, then click the ALREADY OPEN session (row 0) again.
    cx.update(|window, cx| {
        let root_focus = app.read(cx).focus_handle.clone();
        window.focus(&root_focus, cx);
        window.draw(cx).clear(cx);
        assert!(!chat_two.read(cx).input_focus_handle(cx).is_focused(window));
    });

    cx.simulate_click(row0_pt, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    app.read_with(cx, |_, cx| {
        assert!(
            chat_two.read(cx).is_at_bottom(),
            "clicking an already-open session must scroll it to the bottom"
        );
    });
    cx.update(|window, cx| {
        assert!(
            chat_two.read(cx).input_focus_handle(cx).is_focused(window),
            "clicking an already-open session must focus its input"
        );
    });
    cx.simulate_keystrokes("h i");
    cx.run_until_parked();
    app.read_with(cx, |_, cx| {
        assert_eq!(chat_two.read(cx).input_state.read(cx).value(), "hi");
    });

    let _ = std::fs::remove_dir_all(&dir);
}
