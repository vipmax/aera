use super::*;

pub(super) struct LoadedCleanFile {
    pub(super) buffer: aera_multibuffer::Buffer,
    pub(super) excerpt: aera_multibuffer::Excerpt,
    pub(super) sha256: Option<[u8; 32]>,
}

impl LoadedCleanFile {
    fn from_remote(loaded: crate::project_backend::LoadedFile, rel_path: &str) -> Self {
        let sha256 = loaded.sha256;
        let (buffer, excerpt) = loaded.into_buffer_excerpt(rel_path);
        Self {
            buffer,
            excerpt,
            sha256,
        }
    }

    fn load_local(full_path: &Path, rel_path: &str) -> Option<Self> {
        let (buffer, excerpt) = load_clean_file_buffer(full_path, rel_path)?;
        Some(Self {
            buffer,
            excerpt,
            sha256: None,
        })
    }
}

pub(super) struct ReloadedCleanFile {
    pub(super) rel_path: String,
    pub(super) file: Option<LoadedCleanFile>,
}

impl AeraApp {
    pub(super) fn reload_repo(&mut self, cx: &mut Context<Self>) {
        self.refresh_all_active_markdown_previews(cx);
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        let target = self.branch_popover.comparison_target.clone();
        cx.spawn(async move |this, cx| {
            let (snapshot, meta) = if backend.is_remote() {
                futures::future::join(
                    backend.load_repo_snapshot_for_target(&root, &target),
                    backend.load_branch_metadata(&root),
                )
                .await
            } else {
                cx.background_executor()
                    .spawn(async move {
                        (
                            crate::git::load_repo_snapshot_for_target(&root, &target),
                            crate::git::load_branch_metadata(&root),
                        )
                    })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.repo_generation != generation {
                    return;
                }
                app.apply_branch_metadata(meta, cx);
                app.apply_repo_snapshot(snapshot, cx);
            });
        })
        .detach();
    }

    pub(super) fn reload_clean_files_async(&self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let base = backend.root_path_buf();
        let root_gen = self.files.tree.root_generation();
        let collapsed: HashMap<String, bool> = paths
            .iter()
            .map(|p| (p.clone(), self.multi_buffer.is_file_collapsed(p)))
            .collect();

        cx.spawn(async move |this, cx| {
            let loaded: Vec<ReloadedCleanFile> = if backend.is_remote() {
                let mut out = Vec::with_capacity(paths.len());
                for rel_path in paths {
                    let full_path = base.join(&rel_path);
                    let file = backend
                        .read_file_text(&full_path)
                        .await
                        .map(|f| LoadedCleanFile::from_remote(f, &rel_path));
                    out.push(ReloadedCleanFile { rel_path, file });
                }
                out
            } else {
                cx.background_executor()
                    .spawn(async move {
                        paths
                            .into_iter()
                            .map(|rel_path| {
                                let full_path = base.join(&rel_path);
                                let file = LoadedCleanFile::load_local(&full_path, &rel_path);
                                ReloadedCleanFile { rel_path, file }
                            })
                            .collect()
                    })
                    .await
            };

            let _ = this.update(cx, |app, cx| {
                app.apply_reloaded_clean_files(root_gen, &collapsed, loaded, cx);
            });
        })
        .detach();
    }

    pub(super) fn apply_reloaded_clean_files(
        &mut self,
        root_gen: u64,
        collapsed: &HashMap<String, bool>,
        loaded: Vec<ReloadedCleanFile>,
        cx: &mut Context<Self>,
    ) {
        if self.files.tree.root_generation() != root_gen {
            return;
        }
        let mut changed = false;
        for ReloadedCleanFile { rel_path, file } in loaded {
            if !self.files.manually_opened.contains(&rel_path)
                || self.multi_buffer.is_file_dirty(&rel_path)
            {
                continue;
            }
            let has_git_diff = self
                .changes
                .git_files
                .iter()
                .any(|f| f.path.as_ref() == rel_path);
            if has_git_diff {
                continue;
            }
            if let Some(mut loaded_file) = file {
                if let Some(sha) = loaded_file.sha256 {
                    // Remote self-saves already updated `remote_file_hashes` and cleared `is_dirty`;
                    // when the echoed `FilesChanged` returns the same SHA-256, keep the existing
                    // buffer so its inline diff baseline and undo history stay intact.
                    if self.remote_file_hashes.get(&rel_path).copied() == Some(sha)
                        && self
                            .multi_buffer
                            .buffer_for_path(&rel_path)
                            .is_some_and(|b| b.is_full_file)
                    {
                        continue;
                    }
                    self.remote_file_hashes.insert(rel_path.clone(), sha);
                }
                loaded_file.excerpt.is_collapsed =
                    collapsed.get(&rel_path).copied().unwrap_or(false);
                Arc::make_mut(&mut self.multi_buffer).replace_file(
                    &rel_path,
                    vec![loaded_file.buffer],
                    vec![loaded_file.excerpt],
                );
                changed = true;
            } else {
                self.remote_file_hashes.remove(&rel_path);
                Arc::make_mut(&mut self.multi_buffer).remove_file(&rel_path);
                self.files.manually_opened.remove(&rel_path);
                changed = true;
            }
        }
        if changed {
            self.refresh_display_map(cx);
        }
    }

    pub(super) fn is_editing_allowed(&self) -> bool {
        !self.is_editing_locked
            && matches!(
                self.branch_popover.comparison_target,
                ComparisonTarget::WorkingTree
            )
    }

    pub(super) fn sync_editor_editability(&self, cx: &mut Context<Self>) {
        let editable = self.is_editing_allowed();
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            editor.update(cx, |view, cx| view.set_editable(editable, cx));
        }
    }

    pub(super) fn toggle_editing_lock(&mut self, cx: &mut Context<Self>) {
        if !self.is_editing_locked {
            self.flush_dirty_saves(cx);
        }
        self.is_editing_locked = !self.is_editing_locked;
        self.sync_editor_editability(cx);
        cx.notify();
    }

    pub(super) fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |app, cx| {
                app.flush_dirty_saves(cx);
            });
        }));
    }

    pub(super) fn flush_dirty_saves(&mut self, cx: &mut Context<Self>) {
        self.autosave_task = None;
        if !self.multi_buffer.has_dirty_buffers() {
            return;
        }
        if self.active_remote_project.is_some() {
            self.flush_remote_dirty_saves(None, false, cx);
            return;
        }
        let (saved_paths, _errors) = Arc::make_mut(&mut self.multi_buffer).save_all_dirty_buffers();
        if saved_paths.is_empty() {
            return;
        }
        self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            let dm = self.display_map.clone();
            editor.update(cx, |view, cx| {
                view.update_display_map_preserving_state(dm, cx);
            });
        }
        self.refresh_markdown_preview_if_changed(&saved_paths, cx);
        self.refresh_git_files_for_saved_paths(&saved_paths, cx);
        cx.notify();
    }

    pub(super) fn flush_remote_dirty_saves(
        &mut self,
        only_rel_path: Option<&str>,
        force_overwrite: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        if !backend.is_remote() {
            return;
        }
        let remote_root = backend.root_path_buf();
        let pending = self.multi_buffer.prepare_external_saves();
        let root_gen = self.files.tree.root_generation();

        for snap in pending {
            let rel_path = snap.file_path.to_string();
            if let Some(filter) = only_rel_path
                && rel_path != filter
            {
                continue;
            }
            if !force_overwrite && self.remote_save_conflicts.contains_key(&rel_path) {
                continue;
            }
            if self.remote_save_in_flight.get(&snap.buffer_id) == Some(&snap.version) {
                continue;
            }
            let full_path = snap
                .full_disk_path
                .clone()
                .unwrap_or_else(|| normalize_lexical_path(&remote_root.join(&rel_path)));
            let expected_sha256 = if force_overwrite {
                None
            } else {
                self.remote_file_hashes.get(&rel_path).copied()
            };

            self.remote_save_in_flight
                .insert(snap.buffer_id, snap.version);
            let backend_clone = backend.clone();
            let buf_id = snap.buffer_id;
            let version = snap.version;
            let content = snap.content;
            cx.spawn(async move |this, cx| {
                let res = backend_clone
                    .write_file_text(&full_path, &content, expected_sha256)
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if app.remote_save_in_flight.get(&buf_id) == Some(&version) {
                        app.remote_save_in_flight.remove(&buf_id);
                    }
                    if app.files.tree.root_generation() != root_gen {
                        return;
                    }
                    match res {
                        Ok(sha_opt) => {
                            if let Some(sha) = sha_opt {
                                app.remote_file_hashes.insert(rel_path.clone(), sha);
                            }
                            app.remote_save_conflicts.remove(&rel_path);
                            if let Some(saved_rel) = Arc::make_mut(&mut app.multi_buffer)
                                .mark_buffer_saved_by_id(buf_id, version)
                            {
                                app.display_map =
                                    Arc::new(DisplayMap::from_shared(app.multi_buffer.clone()));
                                for editor in app.slots.iter().filter_map(|s| s.editor.as_ref()) {
                                    let dm = app.display_map.clone();
                                    editor.update(cx, |view, cx| {
                                        view.update_display_map_preserving_state(dm, cx);
                                    });
                                }
                                let saved = vec![saved_rel.to_string()];
                                app.refresh_markdown_preview_if_changed(&saved, cx);
                                app.refresh_git_files_for_saved_paths(&saved, cx);
                            }
                        }
                        Err(WriteFileError::HashConflict { .. }) => {
                            app.autosave_task = None;
                            app.remote_save_conflicts.insert(
                                rel_path.clone(),
                                RemoteSaveConflict {
                                    rel_path,
                                    full_path,
                                },
                            );
                        }
                        Err(WriteFileError::Other { .. }) => {}
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn resolve_remote_conflict_reload(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(conflict) = self.remote_save_conflicts.remove(rel_path) else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let root_gen = self.files.tree.root_generation();
        let rel_owned = conflict.rel_path;
        let full_path = conflict.full_path;
        let collapsed = self.multi_buffer.is_file_collapsed(&rel_owned);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let loaded = backend.read_file_text(&full_path).await;
            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() != root_gen {
                    return;
                }
                if let Some(loaded) = loaded {
                    if let Some(sha) = loaded.sha256 {
                        app.remote_file_hashes.insert(rel_owned.clone(), sha);
                    }
                    let (buffer, mut excerpt) = loaded.into_buffer_excerpt(&rel_owned);
                    excerpt.is_collapsed = collapsed;
                    Arc::make_mut(&mut app.multi_buffer).replace_file(
                        &rel_owned,
                        vec![buffer],
                        vec![excerpt],
                    );
                    app.refresh_display_map(cx);
                } else {
                    app.remote_file_hashes.remove(&rel_owned);
                    Arc::make_mut(&mut app.multi_buffer).remove_file(&rel_owned);
                    app.files.manually_opened.remove(&rel_owned);
                    app.refresh_display_map(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn resolve_remote_conflict_force_overwrite(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        self.remote_save_conflicts.remove(rel_path);
        self.flush_remote_dirty_saves(Some(rel_path), true, cx);
        cx.notify();
    }

    pub(super) fn render_remote_conflict_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.remote_save_conflicts.is_empty() {
            return None;
        }
        let theme = self.theme;
        let mut keys: Vec<&String> = self.remote_save_conflicts.keys().collect();
        keys.sort();
        let warn_color = theme.diff_modified_gutter;
        let danger_color = theme.diff_deleted_gutter;

        let mut list = div()
            .w_full()
            .flex_shrink_0()
            .bg(warn_color.alpha(0.10))
            .border_b_1()
            .border_color(warn_color.alpha(0.35))
            .flex()
            .flex_col();

        for (idx, key) in keys.into_iter().enumerate() {
            let rel_for_reload = key.clone();
            let rel_for_force = key.clone();
            list = list.child(
                div()
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(warn_color.alpha(0.2))
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(crate::icons::render_icon(Icon::Info, 13.0, warn_color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(format!(
                                        "{key} was modified externally on the remote host"
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .id(("remote-conflict-reload", idx))
                                    .px_2()
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(theme.button_bg())
                                    .border_1()
                                    .border_color(theme.gutter_foreground.alpha(0.25))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.resolve_remote_conflict_reload(&rel_for_reload, cx);
                                    }))
                                    .child("Reload Remote"),
                            )
                            .child(
                                div()
                                    .id(("remote-conflict-force", idx))
                                    .px_2()
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(danger_color.alpha(0.16))
                                    .border_1()
                                    .border_color(danger_color.alpha(0.35))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(danger_color)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(danger_color.alpha(0.25)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.resolve_remote_conflict_force_overwrite(
                                            &rel_for_force,
                                            cx,
                                        );
                                    }))
                                    .child("Force Overwrite"),
                            ),
                    ),
            );
        }

        Some(list.into_any_element())
    }

    pub(super) fn refresh_git_files_for_saved_paths(
        &self,
        saved_paths: &[String],
        cx: &mut Context<Self>,
    ) {
        if saved_paths.is_empty()
            || self.review_state.is_some()
            || !matches!(
                self.branch_popover.comparison_target,
                ComparisonTarget::WorkingTree
            )
        {
            return;
        }
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        if !backend.is_remote() && !root.join(".git").exists() {
            return;
        }
        let generation = self.repo_generation;
        let collapsed_flags: Vec<(String, bool)> = saved_paths
            .iter()
            .map(|p| (p.clone(), self.multi_buffer.is_file_collapsed(p)))
            .collect();

        cx.spawn(async move |this, cx| {
            let updates = if backend.is_remote() {
                let mut out = Vec::with_capacity(collapsed_flags.len());
                for (path, collapsed) in collapsed_flags {
                    let diff = backend.load_file_diff(&root, &path, collapsed).await;
                    out.push((path, diff));
                }
                out
            } else {
                cx.background_executor()
                    .spawn(async move {
                        collapsed_flags
                            .into_iter()
                            .map(|(path, collapsed)| {
                                let diff = crate::git::load_file_diff(&root, &path, collapsed);
                                (path, diff)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
            };

            let _ = this.update(cx, |app, cx| {
                if app.repo_generation != generation
                    || app.review_state.is_some()
                    || !matches!(
                        app.branch_popover.comparison_target,
                        ComparisonTarget::WorkingTree
                    )
                {
                    return;
                }
                app.apply_saved_git_file_updates(updates, cx);
            });
        })
        .detach();
    }

    pub(super) fn apply_saved_git_file_updates(
        &mut self,
        updates: Vec<(String, crate::git::SingleFileDiff)>,
        cx: &mut Context<Self>,
    ) {
        let mut status_changed = false;
        for (path, diff) in updates {
            if let Some(mut changed_file) = diff.file {
                if self.multi_buffer.is_file_dirty(&path)
                    && let Some((adds, dels)) = self.multi_buffer.full_file_diff_counts(&path)
                {
                    changed_file.additions = u32::try_from(adds).unwrap_or(u32::MAX);
                    changed_file.deletions = u32::try_from(dels).unwrap_or(u32::MAX);
                }
                let target_status = diff
                    .excerpts
                    .first()
                    .map_or(FileDiffStatus::Modified, |e| e.file_status);
                if Arc::make_mut(&mut self.multi_buffer).set_file_status(&path, target_status) {
                    status_changed = true;
                }
                if let Some(existing) = self
                    .changes
                    .git_files
                    .iter_mut()
                    .find(|f| f.path.as_ref() == path)
                {
                    *existing = changed_file;
                } else {
                    let pos = self
                        .changes
                        .git_files
                        .iter()
                        .position(|f| f.path.as_ref() > path.as_str())
                        .unwrap_or(self.changes.git_files.len());
                    self.changes.git_files.insert(pos, changed_file);
                }
            } else if !self.multi_buffer.is_file_dirty(&path) {
                self.changes.git_files.retain(|f| f.path.as_ref() != path);
                if Arc::make_mut(&mut self.multi_buffer)
                    .set_file_status(&path, FileDiffStatus::Unmodified)
                {
                    status_changed = true;
                }
            }
        }
        if status_changed {
            self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
            for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
                let dm = self.display_map.clone();
                editor.update(cx, |view, cx| {
                    view.update_display_map_preserving_state(dm, cx);
                });
            }
        }
        cx.notify();
    }

    pub(super) fn handle_editor_edited(
        &mut self,
        source_editor: &Entity<MultiBufferView>,
        edited_paths: &[String],
        cx: &mut Context<Self>,
    ) {
        let source_dm = source_editor.read(cx).display_map.clone();
        self.multi_buffer = source_dm.multi_buffer.clone();
        if self.repo_root.is_some()
            && self.review_state.is_none()
            && matches!(
                self.branch_popover.comparison_target,
                ComparisonTarget::WorkingTree
            )
        {
            for edited_path in edited_paths {
                if let Some((adds, dels)) = self.multi_buffer.full_file_diff_counts(edited_path)
                    && let Some(file) = self
                        .changes
                        .git_files
                        .iter_mut()
                        .find(|f| f.path.as_ref() == edited_path.as_str())
                {
                    file.additions = u32::try_from(adds).unwrap_or(u32::MAX);
                    file.deletions = u32::try_from(dels).unwrap_or(u32::MAX);
                }
            }
        }
        self.display_map = if source_dm.inline_blocks.is_empty() && source_dm.show_headers {
            source_dm
        } else {
            Arc::new(source_dm.with_inline_blocks(Vec::new()))
        };
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            if editor != source_editor {
                let dm = self.display_map.clone();
                editor.update(cx, |view, cx| {
                    view.update_display_map_preserving_state(dm, cx);
                });
            }
        }
        let has_non_conflicting_dirty =
            if self.active_remote_project.is_some() && !self.remote_save_conflicts.is_empty() {
                self.multi_buffer
                    .dirty_file_paths()
                    .iter()
                    .any(|p| !self.remote_save_conflicts.contains_key(p))
            } else {
                self.multi_buffer.has_dirty_buffers()
            };
        if has_non_conflicting_dirty {
            self.schedule_autosave(cx);
        } else {
            self.autosave_task = None;
        }
        cx.notify();
    }

    pub(super) fn handle_editor_expanded(
        &mut self,
        source_editor: &Entity<MultiBufferView>,
        cx: &mut Context<Self>,
    ) {
        let source_dm = source_editor.read(cx).display_map.clone();
        self.multi_buffer = source_dm.multi_buffer.clone();
        self.display_map = if source_dm.inline_blocks.is_empty() && source_dm.show_headers {
            source_dm
        } else {
            Arc::new(source_dm.with_inline_blocks(Vec::new()))
        };
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            if editor != source_editor {
                let dm = self.display_map.clone();
                editor.update(cx, |view, cx| {
                    view.update_display_map_preserving_state(dm, cx);
                });
            }
        }
        cx.notify();
    }

    pub(super) fn apply_repo_snapshot(
        &mut self,
        snapshot: crate::git::GitRepoSnapshot,
        cx: &mut Context<Self>,
    ) {
        self.changes.git_files = snapshot.files;
        let old_multi_buffer =
            std::mem::replace(&mut self.multi_buffer, Arc::new(snapshot.multi_buffer));
        let mut missing_manual = {
            let next_mb = Arc::make_mut(&mut self.multi_buffer);
            if next_mb.base_directory.is_none() {
                next_mb.base_directory =
                    self.repo_root.clone().or_else(|| self.project_path.clone());
            }
            let missing_manual = preserve_manual_files_on_snapshot(
                &old_multi_buffer,
                next_mb,
                &self.files.manually_opened,
            );
            preserve_dirty_files_on_snapshot(&old_multi_buffer, next_mb);
            preserve_collapsed_files_on_snapshot(&old_multi_buffer, next_mb);
            missing_manual
        };

        if self.active_remote_project.is_some() && !self.remote_file_hashes.is_empty() {
            for git_file in &self.changes.git_files {
                let path = git_file.path.as_ref();
                if self.remote_file_hashes.contains_key(path)
                    && !self.multi_buffer.is_file_dirty(path)
                {
                    self.remote_file_hashes.remove(path);
                    if self.remote_file_hashes.is_empty() {
                        break;
                    }
                }
            }
        }

        self.refresh_display_map(cx);
        missing_manual.retain(|path| !self.multi_buffer.is_file_dirty(path));
        if !missing_manual.is_empty() {
            self.reload_clean_files_async(missing_manual, cx);
        }
    }

    pub(super) fn refresh_display_map(&mut self, cx: &mut Context<Self>) {
        self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            let dm = self.display_map.clone();
            editor.update(cx, |view, cx| {
                view.update_display_map_preserving_state(dm, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn reset_editor_display_maps(&mut self, cx: &mut Context<Self>) {
        self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            let dm = self.display_map.clone();
            editor.update(cx, |view, cx| view.reset_display_map(dm, cx));
        }
        cx.notify();
    }

    pub(super) fn handle_repo_watch_event(
        &mut self,
        event: RepoWatchEvent,
        cx: &mut Context<Self>,
    ) {
        self.reload_files_tree(false, cx);
        self.agent_store.update(cx, |store, cx| {
            store.notify_working_tree_changed(cx);
        });

        match event {
            RepoWatchEvent::GitStateChanged => {
                self.refresh_all_active_markdown_previews(cx);
                for id in PanelId::ALL {
                    if self.slots[id.index()]
                        .global_search
                        .as_ref()
                        .is_some_and(|gs| gs.active && !gs.query.is_empty())
                    {
                        self.refresh_global_search_full(id, cx);
                    }
                }
                let Some(root) = self.repo_root.clone() else {
                    return;
                };
                let Some(backend) = self.active_project_backend() else {
                    return;
                };
                self.load_history_commits(false, cx);
                self.repo_generation = self.repo_generation.wrapping_add(1);
                let generation = self.repo_generation;
                let target = self.branch_popover.comparison_target.clone();
                cx.spawn(async move |this, cx| {
                    let (snapshot, meta) = if backend.is_remote() {
                        futures::future::join(
                            backend.load_repo_snapshot_for_target(&root, &target),
                            backend.load_branch_metadata(&root),
                        )
                        .await
                    } else {
                        cx.background_executor()
                            .spawn(async move {
                                (
                                    crate::git::load_repo_snapshot_for_target(&root, &target),
                                    crate::git::load_branch_metadata(&root),
                                )
                            })
                            .await
                    };
                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.apply_branch_metadata(meta, cx);
                        app.apply_repo_snapshot(snapshot, cx);
                    });
                })
                .detach();
            }
            RepoWatchEvent::FilesChanged(paths) => {
                let base_dir = self.repo_root.clone().or_else(|| self.project_path.clone());
                let is_local = self.active_remote_project.is_none();
                let paths: Vec<String> = paths
                    .into_iter()
                    .filter(|p| {
                        if self.multi_buffer.is_file_dirty(p) {
                            return false;
                        }
                        if is_local
                            && let Some(ref base) = base_dir
                            && self.multi_buffer.should_ignore_self_saved(p, &base.join(p))
                        {
                            return false;
                        }
                        true
                    })
                    .collect();
                if paths.is_empty() {
                    return;
                }
                self.refresh_markdown_preview_if_changed(&paths, cx);
                for id in PanelId::ALL {
                    if self.slots[id.index()]
                        .global_search
                        .as_ref()
                        .is_some_and(|gs| gs.active && !gs.query.is_empty())
                    {
                        self.refresh_global_search_files(id, paths.clone(), cx);
                    }
                }
                let Some(root) = self.repo_root.clone() else {
                    let clean_paths: Vec<String> = paths
                        .into_iter()
                        .filter(|p| self.files.manually_opened.contains(p))
                        .collect();
                    if !clean_paths.is_empty() {
                        self.reload_clean_files_async(clean_paths, cx);
                    }
                    return;
                };
                if !matches!(
                    self.branch_popover.comparison_target,
                    ComparisonTarget::WorkingTree
                ) {
                    self.reload_repo(cx);
                    return;
                }
                let Some(backend) = self.active_project_backend() else {
                    return;
                };
                let generation = self.repo_generation;
                let collapsed_flags: Vec<(String, bool)> = paths
                    .into_iter()
                    .map(|p| {
                        let collapsed = self.multi_buffer.is_file_collapsed(&p);
                        (p, collapsed)
                    })
                    .collect();

                cx.spawn(async move |this, cx| {
                    let updates = if backend.is_remote() {
                        let mut out = Vec::with_capacity(collapsed_flags.len());
                        for (path, collapsed) in collapsed_flags {
                            let diff = backend.load_file_diff(&root, &path, collapsed).await;
                            out.push((path, diff));
                        }
                        out
                    } else {
                        cx.background_executor()
                            .spawn(async move {
                                collapsed_flags
                                    .into_iter()
                                    .map(|(path, collapsed)| {
                                        let diff =
                                            crate::git::load_file_diff(&root, &path, collapsed);
                                        (path, diff)
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .await
                    };

                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.apply_file_updates(updates, cx);
                    });
                })
                .detach();
            }
        }
    }

    pub(super) fn apply_file_updates(
        &mut self,
        updates: Vec<(String, crate::git::SingleFileDiff)>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut clean_to_reload = Vec::new();
        for (path, diff) in updates {
            if self.multi_buffer.is_file_dirty(&path) {
                continue;
            }
            if let Some(changed_file) = diff.file {
                changed = true;
                Arc::make_mut(&mut self.multi_buffer).replace_file(
                    &path,
                    diff.buffers,
                    diff.excerpts,
                );
                if let Some(existing) = self
                    .changes
                    .git_files
                    .iter_mut()
                    .find(|f| f.path.as_ref() == path)
                {
                    *existing = changed_file;
                } else {
                    let pos = self
                        .changes
                        .git_files
                        .iter()
                        .position(|f| f.path.as_ref() > path.as_str())
                        .unwrap_or(self.changes.git_files.len());
                    self.changes.git_files.insert(pos, changed_file);
                }
            } else {
                let prev_len = self.changes.git_files.len();
                self.changes.git_files.retain(|f| f.path.as_ref() != path);
                if self.changes.git_files.len() != prev_len {
                    changed = true;
                }
                if self.files.manually_opened.contains(&path) {
                    clean_to_reload.push(path);
                } else if self
                    .multi_buffer
                    .excerpts
                    .iter()
                    .any(|e| e.file_path.as_ref() == path.as_str())
                    && Arc::make_mut(&mut self.multi_buffer).remove_file(&path)
                {
                    changed = true;
                }
            }
        }
        if changed {
            self.refresh_display_map(cx);
        }
        if !clean_to_reload.is_empty() {
            self.reload_clean_files_async(clean_to_reload, cx);
        }
    }

    pub(super) fn scroll_editors_to_file(&self, file_path: &str, cx: &mut Context<Self>) {
        self.scroll_editors_to_file_at(file_path, None, cx);
    }

    pub(super) fn scroll_editors_to_file_at(
        &self,
        file_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(line) = target_line {
            for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
                editor.update(cx, |view, cx| {
                    view.scroll_to_file_line(file_path, line, cx);
                });
            }
            return;
        }
        let Some(excerpt_idx) = self
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == file_path)
        else {
            return;
        };
        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            editor.update(cx, |view, cx| {
                view.scroll_to_excerpt(excerpt_idx, cx);
            });
        }
    }

    pub(super) fn scroll_panel_editor_to_file_at(
        &self,
        panel_id: PanelId,
        file_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.slots[panel_id.index()].editor else {
            return;
        };
        if let Some(line) = target_line {
            editor.update(cx, |view, cx| {
                view.scroll_to_file_line(file_path, line, cx);
            });
            return;
        }
        let Some(excerpt_idx) = self
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == file_path)
        else {
            return;
        };
        editor.update(cx, |view, cx| {
            view.scroll_to_excerpt(excerpt_idx, cx);
        });
    }

    pub(super) fn active_chat_view(&self, cx: &App) -> Option<Entity<aera_agent_chat::ChatView>> {
        PanelId::ALL
            .into_iter()
            .filter(|&id| {
                self.workspace.panel(id).visible
                    && self.workspace.panel(id).content == Some(PanelContent::Agent)
            })
            .chain(PanelId::ALL)
            .find_map(|id| {
                self.slots[id.index()]
                    .agent
                    .as_ref()
                    .and_then(|panel| panel.read(cx).root_chat_view(cx))
            })
    }

    pub(crate) fn handle_multibuffer_inline_quote(
        &mut self,
        mb_view: &Entity<MultiBufferView>,
        ev: &MultiBufferEvent,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self.active_chat_view(cx) {
            chat.update(cx, |chat, cx| {
                let _ = chat.open_inline_quote_from_multibuffer_event(mb_view, None, ev, cx);
            });
        }
    }

    pub(crate) fn handle_multibuffer_slots_removed(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        if let Some(chat) = self.active_chat_view(cx) {
            chat.update(cx, |chat, cx| {
                for &id in ids {
                    chat.detach_or_dismiss_inline_quote(id, cx);
                }
            });
        }
    }

    pub(crate) fn handle_multibuffer_slots_remapped(
        &mut self,
        remapped: &[aera_multibuffer::RemappedInlineQuoteSlot],
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self.active_chat_view(cx) {
            chat.update(cx, |chat, cx| {
                chat.remap_inline_quotes(remapped, cx);
            });
        }
    }

    pub(super) fn create_editor_entity(&self, cx: &mut Context<Self>) -> Entity<MultiBufferView> {
        let dm = self.display_map.clone();
        let theme = self.multibuffer_theme.clone();
        let editable = self.is_editing_allowed();
        let entity = cx.new(|cx| {
            MultiBufferView::new(dm, theme, cx)
                .with_editable(editable)
                .with_inline_quote_enabled(true)
                .with_file_icon_painter(Some(Arc::new(aera_file_icons::paint_file_icon)))
        });
        cx.observe(&entity, |_, _, cx| cx.notify()).detach();
        cx.subscribe(
            &entity,
            |this, mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::CloseFileRequested(path) => {
                    this.close_file_in_multibuffer(path, cx);
                }
                MultiBufferEvent::PreviewMarkdownRequested(path) => {
                    if let Some(panel_id) = this.panel_id_for_editor(&mb_ent) {
                        this.open_markdown_preview_by_rel_path_in_panel(panel_id, path, cx);
                    } else {
                        this.open_markdown_preview_by_rel_path(path, cx);
                    }
                }
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    this.handle_multibuffer_inline_quote(&mb_ent, ev, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_multibuffer_slots_removed(ids, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    this.handle_multibuffer_slots_remapped(remapped, cx);
                }
                MultiBufferEvent::Edited { edited_paths, .. } => {
                    this.handle_editor_edited(&mb_ent, edited_paths, cx);
                }
                MultiBufferEvent::ExcerptExpanded => {
                    this.handle_editor_expanded(&mb_ent, cx);
                }
                MultiBufferEvent::SaveRequested => {
                    this.flush_dirty_saves(cx);
                }
            },
        )
        .detach();
        entity
    }

    pub(super) fn handle_terminal_inline_quote(
        &mut self,
        term_ent: &Entity<TerminalPanel>,
        ev: &TerminalPanelEvent,
        cx: &mut Context<Self>,
    ) {
        let TerminalPanelEvent::InlineQuoteRequested {
            tab_id,
            start_block_id,
            start_line_idx,
            start_col,
            end_block_id,
            end_line_idx,
            end_col,
            command,
            working_directory,
            selected_text,
            context_text,
            initial_char,
        } = ev
        else {
            return;
        };
        let Some(chat) = self.active_chat_view(cx) else {
            return;
        };

        if let Some(existing_slot_id) = term_ent.read(cx).find_inline_quote_slot(
            *tab_id,
            *start_block_id,
            *start_line_idx,
            *start_col,
            *end_block_id,
            *end_line_idx,
            *end_col,
        ) && let Some(focus) = chat.update(cx, |c, cx| {
            c.focus_inline_quote_slot(existing_slot_id, initial_char, cx)
        }) {
            term_ent.update(cx, |p, cx| p.set_pending_inline_focus(focus, cx));
            return;
        }

        let weak_for_height = term_ent.downgrade();
        let weak_for_remove = term_ent.downgrade();
        let weak_for_focus = term_ent.downgrade();
        let target_tab_id = *tab_id;
        let callbacks = TerminalQuoteCallbacks {
            set_height: Arc::new(move |slot_id, lines, cx| {
                let _ = weak_for_height.update(cx, |p, cx| {
                    p.set_inline_quote_height(slot_id, lines, cx);
                });
            }),
            remove_slot: Arc::new(move |slot_id, cx| {
                let _ = weak_for_remove.update(cx, |p, cx| {
                    p.remove_inline_quote_slot(slot_id, cx);
                });
            }),
            focus_source: Arc::new(move |window, cx| {
                if let Ok(focus) =
                    weak_for_focus.update(cx, |p, _cx| p.focus_handle_for_tab(target_tab_id))
                {
                    window.focus(&focus, cx);
                }
            }),
        };

        let req = TerminalInlineQuoteRequest {
            tab_id: *tab_id,
            start_block_id: *start_block_id,
            start_line_idx: *start_line_idx,
            start_col: *start_col,
            end_block_id: *end_block_id,
            end_line_idx: *end_line_idx,
            end_col: *end_col,
            command: command.clone(),
            working_directory: working_directory.clone(),
            selected_text: selected_text.clone(),
            context_text: context_text.clone(),
            initial_char: initial_char.clone(),
            line_height: TERMINAL_LINE_HEIGHT,
        };

        let opened: OpenedTerminalInlineQuote = chat.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(req, callbacks, cx)
        });

        let slot = TerminalInlineQuoteSlot {
            block: TerminalInlineQuoteBlock {
                id: opened.slot_id,
                tab_id: *tab_id,
                block_id: *end_block_id,
                after_line_idx: *end_line_idx,
                height_in_lines: initial_char.matches('\n').count() + 1,
            },
            highlight: TerminalQuoteHighlightRange {
                block_id: opened.slot_id,
                start_block_id: *start_block_id,
                start_line_idx: *start_line_idx,
                start_col: *start_col,
                end_block_id: *end_block_id,
                end_line_idx: *end_line_idx,
                end_col: *end_col,
            },
            render: opened.render,
        };

        term_ent.update(cx, |p, cx| {
            p.insert_inline_quote_slot(slot, cx);
            p.set_pending_inline_focus(opened.focus_handle, cx);
        });
    }

    pub(super) fn handle_terminal_slots_removed(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        let mut seen = Vec::new();
        for panel in self.slots.iter().filter_map(|s| s.agent.as_ref()) {
            if let Some(chat) = panel.read(cx).root_chat_view(cx)
                && !seen
                    .iter()
                    .any(|c: &Entity<aera_agent_chat::ChatView>| c == &chat)
            {
                seen.push(chat);
            }
        }
        for chat in seen {
            chat.update(cx, |chat, cx| {
                for &id in ids {
                    chat.detach_or_dismiss_inline_quote(id, cx);
                }
            });
        }
    }

    pub(super) fn terminal_options(&self) -> TerminalOptions {
        let (remote_pty_connector, defer_initial_remote_spawn, display_cwd) =
            if let Some(ref remote) = self.active_remote_project {
                let connector = self
                    .remote_registry
                    .get_client(&remote.host_id)
                    .filter(|c| {
                        matches!(
                            c.state(),
                            aera_remote::client::ConnectionState::Connected { .. }
                                | aera_remote::client::ConnectionState::Degraded { .. }
                        )
                    })
                    .map(|client| {
                        Arc::new(crate::remote_terminal::DaemonRemotePtyConnector::new(
                            client,
                            remote.remote_path.clone(),
                        )) as Arc<dyn aera_terminal::RemotePtyConnector>
                    });
                let display = Some(format!("{}:{}", remote.host_name, remote.remote_path));
                (connector, true, display)
            } else {
                (None, false, None)
            };
        TerminalOptions {
            default_display_mode: self.settings.terminal_default_mode.into(),
            font_size: self.effective_terminal_font_size(),
            font_weight: self.settings.terminal_font_weight.to_gpui(),
            shell: self.settings.terminal_shell_override(),
            command_override: None,
            remote_pty_connector,
            defer_initial_remote_spawn,
            display_cwd,
        }
    }

    pub(super) fn create_terminal_entity(&self, cx: &mut Context<Self>) -> Entity<TerminalPanel> {
        let cwd = self.terminal_cwd();
        let term_theme = terminal_theme_from(self.theme);
        let term_options = self.terminal_options();
        let disable_pty = {
            #[cfg(test)]
            {
                self.disable_terminal_pty
            }
            #[cfg(not(test))]
            {
                false
            }
        };
        let entity = cx.new(|cx| {
            let panel = if disable_pty {
                TerminalPanel::new_headless_with_options(cwd, term_theme, term_options, cx)
            } else {
                TerminalPanel::new_with_options(cwd, term_theme, term_options, cx)
            };
            panel.with_inline_quote_enabled(true)
        });
        cx.observe(&entity, |_, _, cx| cx.notify()).detach();
        cx.subscribe(
            &entity,
            |this, term_ent, ev: &TerminalPanelEvent, cx| match ev {
                TerminalPanelEvent::InlineQuoteRequested { .. } => {
                    this.handle_terminal_inline_quote(&term_ent, ev, cx);
                }
                TerminalPanelEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_terminal_slots_removed(ids, cx);
                }
            },
        )
        .detach();
        entity
    }

    pub(crate) fn ensure_editor_panel_visible(&mut self, cx: &mut Context<Self>) -> PanelId {
        let existing_editor = PanelId::ALL
            .into_iter()
            .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Editor));

        if let Some(id) = existing_editor {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
            id
        } else {
            let slot = if self.workspace.panel(PanelId::Center).content.is_none() {
                PanelId::Center
            } else if self.workspace.panel(PanelId::Right).content.is_none() {
                PanelId::Right
            } else if self.workspace.panel(PanelId::Center).content != Some(PanelContent::Agent) {
                PanelId::Center
            } else {
                PanelId::Right
            };
            self.select_panel_content(slot, PanelContent::Editor, cx);
            if !self.workspace.panel(slot).visible {
                self.workspace.toggle(slot);
            }
            self.workspace.save();
            slot
        }
    }

    pub(super) fn panel_id_for_editor(&self, editor: &Entity<MultiBufferView>) -> Option<PanelId> {
        PanelId::ALL
            .into_iter()
            .find(|&id| self.slots[id.index()].editor.as_ref() == Some(editor))
    }

    pub(crate) fn target_editor_panel(&mut self, cx: &mut Context<Self>) -> PanelId {
        if let Some(id) = self.last_focused_editor_panel
            && self.workspace.panel(id).visible
            && self.workspace.panel(id).content == Some(PanelContent::Editor)
        {
            if self.slots[id.index()].editor.is_none() {
                let entity = self.create_editor_entity(cx);
                self.slots[id.index()].editor = Some(entity);
            }
            return id;
        }
        let visible_editor = PanelId::ALL.into_iter().find(|&id| {
            self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
        });
        if let Some(id) = visible_editor {
            if self.slots[id.index()].editor.is_none() {
                let entity = self.create_editor_entity(cx);
                self.slots[id.index()].editor = Some(entity);
            }
            return id;
        }
        self.ensure_editor_panel_visible(cx)
    }

    pub(super) fn open_file_in_multibuffer(
        &mut self,
        full_path: &Path,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        self.open_file_in_multibuffer_at(full_path, rel_path, None, cx);
    }

    pub(super) fn open_chat_file_link_in_multibuffer(
        &mut self,
        raw_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(ref remote) = self.active_remote_project {
            let remote_home = self
                .remote_host_meta
                .get(&remote.host_id)
                .and_then(|m| m.remote_home.as_deref());
            let trimmed = raw_path.trim();
            if trimmed.is_empty() {
                return;
            }
            let expanded = expand_remote_tilde(trimmed, remote_home);
            let remote_root = self.resolved_remote_project_root().map(PathBuf::from);
            let tree_root = self.files.tree.root_dir().map(Path::to_path_buf);
            let bases: [Option<&Path>; 2] = [remote_root.as_deref(), tree_root.as_deref()];
            let candidate_path = Path::new(&expanded);
            let mut candidates: Vec<PathBuf> = Vec::with_capacity(2);
            if candidate_path.is_absolute() {
                candidates.push(normalize_lexical_path(candidate_path));
                if let Some(stripped) = expanded.strip_prefix('/')
                    && let Some(base) = bases.into_iter().flatten().next()
                {
                    candidates.push(normalize_lexical_path(&base.join(stripped)));
                }
            } else if let Some(base) = bases.into_iter().flatten().next() {
                candidates.push(normalize_lexical_path(&base.join(candidate_path)));
            } else {
                candidates.push(normalize_lexical_path(candidate_path));
            }
            let primary_rel = relative_display_path(
                &candidates[0],
                self.repo_root.as_deref(),
                remote_root.as_deref(),
                tree_root.as_deref(),
            );
            if self
                .multi_buffer
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref() == primary_rel)
            {
                let first = candidates.remove(0);
                self.open_file_in_multibuffer_at(&first, &primary_rel, target_line, cx);
                return;
            }
            let Some(backend) = self.active_project_backend() else {
                return;
            };
            let root_gen = self.files.tree.root_generation();
            cx.spawn(async move |this, cx| {
                let mut found = None;
                for cand in candidates {
                    if let Ok(stat) = backend.stat(&cand).await
                        && stat.exists
                        && !stat.is_dir
                    {
                        found = Some(cand);
                        break;
                    }
                }
                let Some(full_path) = found else {
                    return;
                };
                let _ = this.update(cx, |app, cx| {
                    if app.files.tree.root_generation() != root_gen {
                        return;
                    }
                    let remote_root = app.resolved_remote_project_root().map(PathBuf::from);
                    let rel_path = relative_display_path(
                        &full_path,
                        app.repo_root.as_deref(),
                        remote_root.as_deref(),
                        app.files.tree.root_dir(),
                    );
                    app.open_file_in_multibuffer_at(&full_path, &rel_path, target_line, cx);
                });
            })
            .detach();
            return;
        }

        let Some(full_path) = resolve_chat_file_path(
            raw_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        ) else {
            return;
        };
        if aera_agent_chat::is_raster_image_path(&full_path) {
            self.open_image_file(&full_path, cx);
            return;
        }
        if aera_agent_chat::is_video_path(&full_path) || aera_agent_chat::is_audio_path(&full_path)
        {
            self.open_video_file(&full_path, cx);
            return;
        }
        let rel_path = relative_display_path(
            &full_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        );
        let already_in_mb = self
            .multi_buffer
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == rel_path);
        if !already_in_mb && !full_path.is_file() {
            return;
        }
        self.open_file_in_multibuffer_at(&full_path, &rel_path, target_line, cx);
    }

    pub(super) fn handle_chat_file_path_action(
        &mut self,
        raw_path: &str,
        action: aera_agent_chat::FilePathAction,
        cx: &mut Context<Self>,
    ) {
        if self.active_remote_project.is_some() {
            return;
        }
        let Some(full_path) = resolve_chat_file_path(
            raw_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        ) else {
            return;
        };
        match action {
            aera_agent_chat::FilePathAction::OpenWithSystem => {
                if full_path.is_file() {
                    cx.open_with_system(&full_path);
                }
            }
            aera_agent_chat::FilePathAction::RevealInFileManager => {
                if full_path.exists() {
                    cx.reveal_path(&full_path);
                }
            }
        }
    }

    pub(super) fn open_video_file(&mut self, full_path: &Path, cx: &mut Context<Self>) {
        if self.active_remote_project.is_some() || !full_path.is_file() {
            return;
        }
        #[cfg(target_os = "macos")]
        if aera_agent_chat::is_native_macos_video_path(full_path)
            || aera_agent_chat::is_native_macos_audio_path(full_path)
        {
            let video_path = full_path.to_path_buf();
            let root_gen = self.files.tree.root_generation();
            let task = cx.spawn(async move |this, cx| {
                let probe_path = video_path.clone();
                let playable = cx
                    .background_executor()
                    .spawn(async move {
                        crate::video_player::MacVideoPlayer::is_playable_media(&probe_path)
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.video_open_task = None;
                    if app.files.tree.root_generation() != root_gen {
                        return;
                    }
                    if playable {
                        app.open_video_viewer(video_path, cx);
                    } else if video_path.is_file() {
                        cx.open_with_system(&video_path);
                    }
                });
            });
            self.video_open_task = Some(task);
            return;
        }
        cx.open_with_system(full_path);
    }

    pub(super) fn open_image_file(&mut self, full_path: &Path, cx: &mut Context<Self>) {
        let title = full_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| gpui::SharedString::from(s.to_string()));
        let img_path = full_path.to_path_buf();
        let backend = self.active_project_backend();
        let is_remote = backend.as_ref().is_some_and(ProjectBackend::is_remote);
        let root_gen = self.files.tree.root_generation();
        cx.spawn(async move |this, cx| {
            let loaded = match backend {
                Some(ref backend) if backend.is_remote() => {
                    match backend
                        .read_file_bytes(&img_path, aera_agent_chat::MAX_MARKDOWN_IMAGE_BYTES)
                        .await
                    {
                        Ok(bytes) => {
                            let decode_path = img_path.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    aera_agent_chat::decode_image_bytes(
                                        bytes,
                                        Some(&decode_path),
                                        None,
                                    )
                                })
                                .await
                        }
                        Err(err) => Err(err),
                    }
                }
                _ => {
                    let load_path = img_path.clone();
                    cx.background_executor()
                        .spawn(async move { aera_agent_chat::load_local_image(&load_path) })
                        .await
                }
            };
            let Ok((image, width, height)) = loaded else {
                if !is_remote {
                    let fallback_path = img_path.clone();
                    let is_file = cx
                        .background_executor()
                        .spawn(async move { fallback_path.is_file() })
                        .await;
                    if is_file {
                        let _ = this.update(cx, |app, cx| {
                            if app.files.tree.root_generation() != root_gen {
                                return;
                            }
                            cx.open_with_system(&img_path);
                        });
                    }
                }
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() != root_gen {
                    return;
                }
                let mut req =
                    aera_agent_chat::OpenImageViewerRequested::single(image, width, height, title);
                if !is_remote {
                    req = req.with_source_path(img_path);
                }
                app.open_image_viewer(req, cx);
            });
        })
        .detach();
    }

    pub(super) fn open_file_in_multibuffer_at(
        &mut self,
        full_path: &Path,
        rel_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.open_file_in_multibuffer_inner(None, full_path, rel_path, target_line, cx);
    }

    pub(super) fn open_file_in_multibuffer_in_panel(
        &mut self,
        panel_id: PanelId,
        full_path: &Path,
        rel_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.open_file_in_multibuffer_inner(Some(panel_id), full_path, rel_path, target_line, cx);
    }

    fn activate_editor_panel_for_file(
        &mut self,
        panel_id: PanelId,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let idx = panel_id.index();
        let cleared_preview = self.clear_markdown_preview_in_panel(panel_id, cx);
        if let Some(gs) = self.slots[idx].global_search.as_mut()
            && gs.active
        {
            gs.active = false;
            self.detach_global_search_inline_quotes(panel_id, cx);
        }
        self.files.tree.selected_file_path = Some(rel_path.to_string());
        self.review_state = None;
        self.last_focused_editor_panel = Some(panel_id);
        if self.workspace.panel(panel_id).content == Some(PanelContent::Editor) {
            self.ensure_panel_entity(panel_id, PanelContent::Editor, cx);
        } else {
            self.select_panel_content(panel_id, PanelContent::Editor, cx);
        }
        if !self.workspace.panel(panel_id).visible {
            self.workspace.toggle(panel_id);
            self.workspace.save();
        }
        if cleared_preview
            && let Some(target) = self.active_editor_focus_handle_in_panel(panel_id, cx)
        {
            self.pending_focus = Some(target);
        }
    }

    fn open_file_in_multibuffer_inner(
        &mut self,
        preferred_panel: Option<PanelId>,
        full_path: &Path,
        rel_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        enum OpenFileOutcome {
            Loaded {
                rel_path: String,
                buffer: Box<aera_multibuffer::Buffer>,
                excerpt: aera_multibuffer::Excerpt,
                sha256: Option<[u8; 32]>,
            },
            OpenWithSystem(PathBuf),
            Unavailable,
        }

        if self.file_context_menu.take().is_some() {
            cx.notify();
        }
        if aera_agent_chat::is_raster_image_path(full_path) {
            self.open_image_file(full_path, cx);
            return;
        }
        if aera_agent_chat::is_video_path(full_path) || aera_agent_chat::is_audio_path(full_path) {
            self.open_video_file(full_path, cx);
            return;
        }

        let already_in_mb = self
            .multi_buffer
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == rel_path);

        if already_in_mb {
            let panel_id = preferred_panel.unwrap_or_else(|| self.target_editor_panel(cx));
            self.activate_editor_panel_for_file(panel_id, rel_path, cx);
            self.scroll_panel_editor_to_file_at(panel_id, rel_path, target_line, cx);
            cx.notify();
            return;
        }

        let root_gen = self.files.tree.root_generation();
        let full_path_buf = full_path.to_path_buf();
        let rel_path_owned = rel_path.to_string();
        let backend = self.active_project_backend();

        cx.spawn(async move |this, cx| {
            let outcome = match backend {
                Some(ref backend) if backend.is_remote() => {
                    match backend.read_file_text(&full_path_buf).await {
                        Some(f) => {
                            let sha256 = f.sha256;
                            let (buffer, excerpt) = f.into_buffer_excerpt(&rel_path_owned);
                            OpenFileOutcome::Loaded {
                                rel_path: rel_path_owned,
                                buffer: Box::new(buffer),
                                excerpt,
                                sha256,
                            }
                        }
                        None => OpenFileOutcome::Unavailable,
                    }
                }
                _ => {
                    cx.background_executor()
                        .spawn(async move {
                            match try_load_clean_file_buffer(&full_path_buf, &rel_path_owned) {
                                CleanFileLoad::Loaded(buffer, excerpt) => OpenFileOutcome::Loaded {
                                    rel_path: rel_path_owned,
                                    buffer,
                                    excerpt,
                                    sha256: None,
                                },
                                CleanFileLoad::UnsupportedFile => {
                                    OpenFileOutcome::OpenWithSystem(full_path_buf)
                                }
                                CleanFileLoad::Unavailable => OpenFileOutcome::Unavailable,
                            }
                        })
                        .await
                }
            };

            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() != root_gen {
                    return;
                }
                match outcome {
                    OpenFileOutcome::OpenWithSystem(path) => {
                        cx.open_with_system(&path);
                    }
                    OpenFileOutcome::Unavailable => {}
                    OpenFileOutcome::Loaded {
                        rel_path,
                        buffer,
                        excerpt,
                        sha256,
                    } => {
                        let panel_id =
                            preferred_panel.unwrap_or_else(|| app.target_editor_panel(cx));
                        app.activate_editor_panel_for_file(panel_id, &rel_path, cx);
                        if let Some(sha) = sha256 {
                            app.remote_file_hashes.insert(rel_path.clone(), sha);
                        }
                        let already = app
                            .multi_buffer
                            .excerpts
                            .iter()
                            .any(|ex| ex.file_path.as_ref() == rel_path.as_str());
                        if !already {
                            Arc::make_mut(&mut app.multi_buffer).replace_file(
                                &rel_path,
                                vec![*buffer],
                                vec![excerpt],
                            );
                            app.files.manually_opened.insert(rel_path.clone());
                            app.refresh_display_map(cx);
                        }
                        app.scroll_panel_editor_to_file_at(panel_id, &rel_path, target_line, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn close_file_in_multibuffer(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if self.multi_buffer.is_file_dirty(rel_path) {
            self.flush_dirty_saves(cx);
        }
        self.remote_save_conflicts.remove(rel_path);
        self.files.manually_opened.remove(rel_path);
        if self.files.tree.selected_file_path.as_deref() == Some(rel_path) {
            self.files.tree.selected_file_path = None;
        }
        if Arc::make_mut(&mut self.multi_buffer).remove_file(rel_path) {
            self.refresh_display_map(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn render_editor_header_extra(
        &self,
        panel_id: PanelId,
        editor_panel: &Entity<MultiBufferView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let all_collapsed = editor_panel.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let file_count = self.changes.git_files.len();
        let open_clean_count = self.files.manually_opened.len();
        let changes_label = if file_count == 0 && open_clean_count > 0 {
            if open_clean_count == 1 {
                "1 file".to_string()
            } else {
                format!("{open_clean_count} files")
            }
        } else if file_count == 1 {
            "1 change".to_string()
        } else {
            format!("{file_count} changes")
        };

        let (total_additions, total_deletions) = self
            .changes
            .git_files
            .iter()
            .fold((0usize, 0usize), |(adds, dels), f| {
                (adds + f.additions as usize, dels + f.deletions as usize)
            });

        let editor_handle = editor_panel.clone();
        let is_branch_target = !matches!(
            self.branch_popover.comparison_target,
            ComparisonTarget::WorkingTree
        );
        let is_locked = self.is_editing_locked || is_branch_target;
        let quote_icon = Icon::Quote;
        let quote_color = if is_locked {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let quote_tooltip = if is_branch_target {
            "Quote mode (read-only in branch comparison)".to_string()
        } else if self.is_editing_locked {
            format!(
                "Quote mode active ({} to enable editing)",
                aera_ui::shortcut_label!(shift + "L")
            )
        } else {
            format!(
                "Editing enabled ({} for quote mode)",
                aera_ui::shortcut_label!(shift + "L")
            )
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(changes_label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("editor-lock-toggle", panel_id.index()),
                            quote_icon,
                            quote_color,
                            theme,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if matches!(
                                    this.branch_popover.comparison_target,
                                    ComparisonTarget::WorkingTree
                                ) {
                                    this.toggle_editing_lock(cx);
                                }
                            }),
                        )
                        .icon_size(12.5)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip(quote_tooltip, theme),
                    )
                    .child(
                        IconButton::new(
                            ("editor-global-search", panel_id.index()),
                            Icon::Search,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_global_search(panel_id, window, cx);
                            }),
                        )
                        .icon_size(12.5)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("collapse-all-files", panel_id.index()),
                            Icon::ChevronsUpDown,
                            collapse_btn_color,
                            theme,
                            move |_, _, cx| {
                                editor_handle.update(cx, MultiBufferView::toggle_collapse_all);
                            },
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(total_additions > 0 || total_deletions > 0, |el| {
                        el.child(
                            div()
                                .pr(px(4.0))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(total_additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{total_additions}")),
                                    )
                                })
                                .when(total_deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{total_deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }
}

pub(super) fn preserve_manual_files_on_snapshot(
    old_multi_buffer: &MultiBuffer,
    next_multi_buffer: &mut MultiBuffer,
    manually_opened_files: &HashSet<String>,
) -> Vec<String> {
    let missing_manual: Vec<String> = manually_opened_files
        .iter()
        .filter(|rel_path| {
            !next_multi_buffer
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref() == **rel_path)
        })
        .cloned()
        .collect();

    for rel_path in &missing_manual {
        let carried_excerpts: Vec<aera_multibuffer::Excerpt> = old_multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.file_path.as_ref() == *rel_path)
            .cloned()
            .collect();
        if !carried_excerpts.is_empty() {
            let mut seen_bufs = HashSet::new();
            let carried_buffers: Vec<aera_multibuffer::Buffer> = carried_excerpts
                .iter()
                .filter(|ex| seen_bufs.insert(ex.buffer_id))
                .filter_map(|ex| old_multi_buffer.buffer(ex.buffer_id).cloned())
                .collect();
            next_multi_buffer.replace_file(rel_path, carried_buffers, carried_excerpts);
        }
    }

    missing_manual
}

fn preserve_dirty_files_on_snapshot(
    old_multi_buffer: &MultiBuffer,
    next_multi_buffer: &mut MultiBuffer,
) {
    for rel_path in old_multi_buffer.dirty_file_paths() {
        let carried_excerpts: Vec<aera_multibuffer::Excerpt> = old_multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.file_path.as_ref() == rel_path.as_str())
            .cloned()
            .collect();
        if carried_excerpts.is_empty() {
            continue;
        }
        let mut seen_bufs = HashSet::new();
        let carried_buffers: Vec<aera_multibuffer::Buffer> = carried_excerpts
            .iter()
            .filter(|ex| seen_bufs.insert(ex.buffer_id))
            .filter_map(|ex| old_multi_buffer.buffer(ex.buffer_id).cloned())
            .collect();
        next_multi_buffer.replace_file(&rel_path, carried_buffers, carried_excerpts);
    }
}

pub(super) fn preserve_collapsed_files_on_snapshot(
    old_multi_buffer: &MultiBuffer,
    next_multi_buffer: &mut MultiBuffer,
) {
    let collapsed_paths: HashSet<&str> = old_multi_buffer
        .excerpts
        .iter()
        .filter(|ex| ex.is_collapsed)
        .map(|ex| ex.file_path.as_ref())
        .collect();
    if collapsed_paths.is_empty() {
        return;
    }
    next_multi_buffer.excerpts.for_each_mut_matching(
        |ex| collapsed_paths.contains(ex.file_path.as_ref()) && !ex.is_collapsed,
        |ex| ex.is_collapsed = true,
    );
}

pub(super) fn resolve_chat_file_path(
    raw_path: &str,
    repo_root: Option<&Path>,
    project_path: Option<&Path>,
    files_root: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded = aera_ui::expand_tilde(trimmed);
    let candidate = expanded.as_path();
    let bases = [repo_root, project_path, files_root];
    if candidate.is_absolute() {
        let normalized = normalize_chat_path(candidate);
        if normalized.is_file() {
            return Some(normalized);
        }
        if let Some(stripped) = trimmed.strip_prefix('/') {
            for base in bases.into_iter().flatten() {
                let joined = normalize_chat_path(&base.join(stripped));
                if joined.is_file() {
                    return Some(joined);
                }
            }
        }
        return Some(normalized);
    }
    for base in bases.into_iter().flatten() {
        let joined = normalize_chat_path(&base.join(candidate));
        if joined.is_file() {
            return Some(joined);
        }
    }
    bases
        .into_iter()
        .flatten()
        .next()
        .map(|base| normalize_chat_path(&base.join(candidate)))
        .or_else(|| Some(normalize_chat_path(candidate)))
}

fn normalize_chat_path(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => {
                    out.push(comp);
                }
            },
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{normalize_chat_path, resolve_chat_file_path};

    #[test]
    fn normalize_chat_path_preserves_parent_dirs_and_root() {
        assert_eq!(
            normalize_chat_path(Path::new("../../src/lib.rs")),
            PathBuf::from("../../src/lib.rs")
        );
        assert_eq!(
            normalize_chat_path(Path::new("a/../../b/./c")),
            PathBuf::from("../b/c")
        );
        assert_eq!(
            normalize_chat_path(Path::new("/../foo/bar/../baz")),
            PathBuf::from("/foo/baz")
        );
        assert_eq!(
            normalize_chat_path(Path::new("/a/b/../../..")),
            PathBuf::from("/")
        );
    }

    #[test]
    fn resolve_chat_file_path_keeps_relative_parent_dirs_without_bases() {
        assert_eq!(
            resolve_chat_file_path("../../src/lib.rs", None, None, None),
            Some(PathBuf::from("../../src/lib.rs"))
        );
    }
}
