use super::*;

impl AeraApp {
    pub(super) fn clear_all_markdown_previews(&mut self) {
        for idx in 0..3 {
            self.markdown_previews[idx] = None;
            self.markdown_preview_generations[idx] =
                self.markdown_preview_generations[idx].wrapping_add(1);
        }
    }

    pub(super) fn resolve_file_for_preview(&self, rel_path: &str) -> Option<PathBuf> {
        resolve_project_file_path(
            rel_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files_tree.root_dir(),
        )
    }

    pub(super) fn open_markdown_preview_by_rel_path(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let panel_id = self.target_editor_panel(cx);
        self.open_markdown_preview_by_rel_path_in_panel(panel_id, rel_path, cx);
    }

    pub(super) fn open_markdown_preview_by_rel_path_in_panel(
        &mut self,
        panel_id: PanelId,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(full_path) = self.resolve_file_for_preview(rel_path) else {
            return;
        };
        self.open_markdown_preview_in_panel(panel_id, full_path, rel_path.to_string(), cx);
    }

    pub(super) fn open_markdown_preview(
        &mut self,
        full_path: PathBuf,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        let panel_id = self.target_editor_panel(cx);
        self.open_markdown_preview_in_panel(panel_id, full_path, rel_path, cx);
    }

    pub(super) fn open_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        full_path: PathBuf,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        self.files_tree.selected_file_path = Some(rel_path.clone());
        let idx = panel_id.index();
        self.last_focused_editor_panel = Some(panel_id);
        if self.workspace.panel(panel_id).content != Some(PanelContent::Editor) {
            self.workspace
                .select_content(panel_id, PanelContent::Editor);
        }
        if !self.workspace.panel(panel_id).visible {
            self.workspace.toggle(panel_id);
            self.workspace.save();
        }
        if self.editor_panels[idx].is_none() {
            let entity = self.create_editor_entity(cx);
            self.editor_panels[idx] = Some(entity);
        }
        if let Some(gs) = self.global_searches[idx].as_mut() {
            gs.active = false;
        }

        if let Some(existing) = &self.markdown_previews[idx]
            && existing.full_path == full_path
        {
            self.pending_focus = Some(existing.view.read(cx).focus_handle(cx));
            self.refresh_active_markdown_preview_in_panel(panel_id, cx);
            cx.notify();
            return;
        }

        self.markdown_preview_generations[idx] =
            self.markdown_preview_generations[idx].wrapping_add(1);
        let preview_gen = self.markdown_preview_generations[idx];
        let root_gen = self.files_tree.root_generation();
        let fallback_text = extract_file_text_from_multibuffer(&self.multi_buffer, &rel_path)
            .or_else(|| {
                self.commit_diff
                    .as_ref()
                    .and_then(|cd| extract_file_text_from_multibuffer(&cd.multi_buffer, &rel_path))
            })
            .or_else(|| {
                self.review_state.as_ref().and_then(|rv| {
                    extract_file_text_from_multibuffer(
                        &rv.view.read(cx).display_map.multi_buffer,
                        &rel_path,
                    )
                })
            });

        let read_path = full_path.clone();
        cx.spawn(async move |this, cx| {
            let disk_content = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&read_path).ok() })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.markdown_preview_generations[idx] != preview_gen
                    || app.files_tree.root_generation() != root_gen
                {
                    return;
                }
                let Some(content) = disk_content.or(fallback_text) else {
                    return;
                };
                app.install_markdown_preview(panel_id, full_path, rel_path, content, cx);
            });
        })
        .detach();
    }

    pub(super) fn install_markdown_preview(
        &mut self,
        panel_id: PanelId,
        full_path: PathBuf,
        rel_path: String,
        content: String,
        cx: &mut Context<Self>,
    ) {
        let workspace_root = self
            .repo_root
            .clone()
            .or_else(|| self.project_path.clone())
            .or_else(|| self.files_tree.root_dir().map(Path::to_path_buf));
        let theme = self.markdown_preview_theme.clone();
        let view = cx.new(|cx| {
            MarkdownPreviewView::new(
                full_path.clone(),
                rel_path.clone(),
                workspace_root,
                content,
                theme,
                cx,
            )
        });
        let sub = cx.subscribe(
            &view,
            move |this, _, ev: &MarkdownPreviewEvent, cx| match ev {
                MarkdownPreviewEvent::CloseRequested => {
                    this.close_markdown_preview_in_panel(panel_id, None, cx);
                }
                MarkdownPreviewEvent::OpenFileRequested { path, line } => {
                    this.handle_markdown_open_file_in_panel(panel_id, path, *line, cx);
                }
                MarkdownPreviewEvent::OpenExternalUrl(url) => {
                    cx.open_url(url);
                }
            },
        );
        let enable_file_watcher = {
            #[cfg(test)]
            {
                !self.disable_live_file_watcher
            }
            #[cfg(not(test))]
            {
                true
            }
        };
        let (file_watcher, file_watch_task) = if enable_file_watcher
            && let Some((watcher, rx)) = SingleFileWatcher::start(&full_path)
        {
            let task = cx.spawn(async move |this, cx| {
                while rx.recv().await.is_ok() {
                    let _ = this.update(cx, |app, cx| {
                        app.refresh_active_markdown_preview_in_panel(panel_id, cx);
                    });
                }
            });
            (Some(watcher), Some(task))
        } else {
            (None, None)
        };
        self.last_focused_editor_panel = Some(panel_id);
        self.pending_focus = Some(view.read(cx).focus_handle(cx));
        self.markdown_previews[panel_id.index()] = Some(ActiveMarkdownPreview {
            rel_path,
            full_path,
            view,
            _sub: sub,
            _file_watcher: file_watcher,
            _file_watch_task: file_watch_task,
        });
        cx.notify();
    }

    pub(super) fn handle_markdown_open_file_in_panel(
        &mut self,
        panel_id: PanelId,
        path: &Path,
        line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let rel_path = relative_display_path(
            path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files_tree.root_dir(),
        );
        if is_markdown_path(&rel_path) || is_markdown_path(&path.to_string_lossy()) {
            self.open_markdown_preview_in_panel(panel_id, path.to_path_buf(), rel_path, cx);
        } else {
            self.open_file_in_multibuffer_in_panel(panel_id, path, &rel_path, line, cx);
        }
    }

    pub(super) fn close_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let idx = panel_id.index();
        self.markdown_preview_generations[idx] =
            self.markdown_preview_generations[idx].wrapping_add(1);
        if self.markdown_previews[idx].take().is_some() {
            self.last_focused_editor_panel = Some(panel_id);
            let target = self
                .active_editor_focus_handle_in_panel(panel_id, cx)
                .unwrap_or_else(|| self.focus_handle.clone());
            if let Some(win) = window {
                win.focus(&target, cx);
            } else {
                self.pending_focus = Some(target);
            }
            cx.notify();
        }
    }

    pub(super) fn view_markdown_source_in_panel(
        &mut self,
        panel_id: PanelId,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self.markdown_previews[panel_id.index()].as_ref() else {
            return;
        };
        let rel_path = preview.rel_path.clone();
        let full_path = preview.full_path.clone();
        let in_special_diff = self.review_state.is_some() || self.commit_diff.is_some();
        let already_in_mb = self
            .multi_buffer
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == rel_path.as_str());

        if in_special_diff || already_in_mb {
            self.close_markdown_preview_in_panel(panel_id, window, cx);
            if !in_special_diff {
                self.scroll_panel_editor_to_file_at(panel_id, &rel_path, None, cx);
            }
        } else {
            self.open_file_in_multibuffer_in_panel(panel_id, &full_path, &rel_path, None, cx);
            if let Some(target) = self.active_editor_focus_handle_in_panel(panel_id, cx) {
                if let Some(win) = window {
                    win.focus(&target, cx);
                } else {
                    self.pending_focus = Some(target);
                }
            }
        }
    }

    pub(super) fn active_editor_focus_handle_in_panel(
        &self,
        panel_id: PanelId,
        cx: &App,
    ) -> Option<FocusHandle> {
        if let Some(review) = &self.review_state {
            return Some(review.view.read(cx).focus_handle(cx));
        }
        if let Some(commit_diff) = &self.commit_diff {
            return Some(commit_diff.view.read(cx).focus_handle(cx));
        }
        self.editor_panels[panel_id.index()]
            .as_ref()
            .map(|view| view.read(cx).focus_handle(cx))
            .or_else(|| {
                PanelId::ALL
                    .into_iter()
                    .filter(|&id| {
                        self.workspace.panel(id).visible
                            && self.workspace.panel(id).content == Some(PanelContent::Editor)
                    })
                    .chain(PanelId::ALL)
                    .find_map(|id| {
                        self.editor_panels[id.index()]
                            .as_ref()
                            .map(|view| view.read(cx).focus_handle(cx))
                    })
            })
    }

    pub(super) fn active_markdown_candidate_in_panel(
        &self,
        panel_id: PanelId,
        cx: &App,
    ) -> Option<(String, PathBuf)> {
        let selected_tree = self.files_tree.selected_file_path.as_deref();
        if let Some(review) = &self.review_state
            && let Some(rel) =
                markdown_candidate_in_multibuffer(review.view.read(cx), selected_tree)
            && let Some(full) = self.resolve_file_for_preview(&rel)
        {
            return Some((rel, full));
        }
        if let Some(commit_diff) = &self.commit_diff
            && let Some(rel) =
                markdown_candidate_in_multibuffer(commit_diff.view.read(cx), selected_tree)
            && let Some(full) = self.resolve_file_for_preview(&rel)
        {
            return Some((rel, full));
        }
        if self.workspace.panel(panel_id).content == Some(PanelContent::Editor)
            && let Some(editor) = &self.editor_panels[panel_id.index()]
            && let Some(rel) = markdown_candidate_in_multibuffer(editor.read(cx), selected_tree)
            && let Some(full) = self.resolve_file_for_preview(&rel)
        {
            return Some((rel, full));
        }
        if let Some(rel) = selected_tree
            && is_markdown_path(rel)
            && let Some(full) = self.resolve_file_for_preview(rel)
        {
            return Some((rel.to_string(), full));
        }
        None
    }

    pub(super) fn focused_markdown_preview_panel(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<PanelId> {
        for id in PanelId::ALL {
            if self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && let Some(preview) = &self.markdown_previews[id.index()]
                && preview.view.read(cx).is_focused(window)
            {
                return Some(id);
            }
        }
        if let Some(id) = self.last_focused_editor_panel
            && self.workspace.panel(id).visible
            && self.workspace.panel(id).content == Some(PanelContent::Editor)
            && self.markdown_previews[id.index()].is_some()
        {
            return Some(id);
        }
        PanelId::ALL.into_iter().find(|&id| {
            self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && self.markdown_previews[id.index()].is_some()
        })
    }

    pub(super) fn toggle_markdown_preview(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let panel_id = if let Some(win) = window.as_ref() {
            self.focused_or_first_editor_panel(win, cx)
        } else {
            self.target_editor_panel(cx)
        };
        if self.markdown_previews[panel_id.index()].is_some() {
            self.view_markdown_source_in_panel(panel_id, window, cx);
        } else if let Some((rel_path, full_path)) =
            self.active_markdown_candidate_in_panel(panel_id, cx)
        {
            self.open_markdown_preview_in_panel(panel_id, full_path, rel_path, cx);
        }
    }

    pub(super) fn refresh_markdown_preview_if_changed(
        &mut self,
        changed_paths: &[String],
        cx: &mut Context<Self>,
    ) {
        let roots = [
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files_tree.root_dir(),
        ];
        let mut to_refresh = [false; 3];
        for id in PanelId::ALL {
            let Some(preview) = &self.markdown_previews[id.index()] else {
                continue;
            };
            if changed_paths_match_preview(
                changed_paths,
                &preview.rel_path,
                &preview.full_path,
                &roots,
            ) {
                to_refresh[id.index()] = true;
            }
        }
        for id in PanelId::ALL {
            if to_refresh[id.index()] {
                self.refresh_active_markdown_preview_in_panel(id, cx);
            }
        }
    }

    pub(super) fn refresh_all_active_markdown_previews(&mut self, cx: &mut Context<Self>) {
        for id in PanelId::ALL {
            if self.markdown_previews[id.index()].is_some() {
                self.refresh_active_markdown_preview_in_panel(id, cx);
            }
        }
    }

    pub(super) fn refresh_active_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) {
        let idx = panel_id.index();
        let Some(preview) = &self.markdown_previews[idx] else {
            return;
        };
        let path = preview.full_path.clone();
        let preview_gen = self.markdown_preview_generations[idx];
        cx.spawn(async move |this, cx| {
            let retry_path = path.clone();
            let mut content = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path).ok() })
                .await;
            if content.is_none() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(30))
                    .await;
                content = cx
                    .background_executor()
                    .spawn(async move { std::fs::read_to_string(&retry_path).ok() })
                    .await;
            }
            let Some(content) = content else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.markdown_preview_generations[idx] != preview_gen {
                    return;
                }
                if let Some(active) = &app.markdown_previews[idx] {
                    active
                        .view
                        .update(cx, |view, cx| view.set_content(content, cx));
                }
            });
        })
        .detach();
    }
}
