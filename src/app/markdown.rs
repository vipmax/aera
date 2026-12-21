use super::*;

impl AeraApp {
    pub(super) fn clear_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(removed) = self.slots[panel_id.index()].clear_markdown_preview() else {
            return false;
        };
        let slot_ids = removed.view.read(cx).inline_quote_slot_ids();
        if !slot_ids.is_empty() {
            self.handle_markdown_preview_slots_removed(&slot_ids, cx);
        }
        true
    }

    pub(super) fn clear_all_markdown_previews(&mut self, cx: &mut Context<Self>) {
        let mut removed_ids = Vec::new();
        for slot in self.slots.iter_mut() {
            if let Some(removed) = slot.clear_markdown_preview() {
                removed_ids.extend(removed.view.read(cx).inline_quote_slot_ids());
            }
        }
        if !removed_ids.is_empty() {
            self.handle_markdown_preview_slots_removed(&removed_ids, cx);
        }
    }

    pub(super) fn handle_markdown_preview_inline_quote(
        &mut self,
        md_ent: &Entity<MarkdownPreviewView>,
        ev: &MarkdownPreviewEvent,
        cx: &mut Context<Self>,
    ) {
        let MarkdownPreviewEvent::InlineQuoteRequested {
            file_path,
            start_block_id,
            start_offset,
            end_block_id,
            end_offset,
            start_lineno,
            end_lineno,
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

        if let Some(existing_slot_id) = md_ent.read(cx).find_inline_quote_slot(
            *start_block_id,
            *start_offset,
            *end_block_id,
            *end_offset,
        ) && let Some(focus) = chat.update(cx, |c, cx| {
            c.focus_inline_quote_slot(existing_slot_id, initial_char, cx)
        }) {
            md_ent.update(cx, |v, cx| v.set_pending_inline_focus(focus, cx));
            return;
        }

        let weak_for_remove = md_ent.downgrade();
        let weak_for_focus = md_ent.downgrade();
        let callbacks = MarkdownQuoteCallbacks {
            remove_slot: Arc::new(move |slot_id, cx| {
                let _ = weak_for_remove.update(cx, |v, cx| {
                    v.remove_inline_quote_slot(slot_id, cx);
                });
            }),
            focus_source: Arc::new(move |window, cx| {
                if let Ok(focus) = weak_for_focus.update(cx, |v, cx| v.focus_handle(cx)) {
                    window.focus(&focus, cx);
                }
            }),
        };

        let req = MarkdownInlineQuoteRequest {
            file_path: file_path.clone(),
            start_block_id: *start_block_id,
            start_offset: *start_offset,
            end_block_id: *end_block_id,
            end_offset: *end_offset,
            start_lineno: *start_lineno,
            end_lineno: *end_lineno,
            selected_text: selected_text.clone(),
            context_text: context_text.clone(),
            initial_char: initial_char.clone(),
        };

        let opened: OpenedMarkdownInlineQuote = chat.update(cx, |c, cx| {
            c.open_inline_quote_from_markdown(req, callbacks, cx)
        });

        let slot = MarkdownInlineQuoteSlot {
            id: opened.slot_id,
            after_block_id: *end_block_id,
            highlight: MarkdownQuoteHighlightRange {
                slot_id: opened.slot_id,
                start_block_id: *start_block_id,
                start_offset: *start_offset,
                end_block_id: *end_block_id,
                end_offset: *end_offset,
            },
            render: opened.render,
            on_dismiss: Some(opened.dismiss),
        };

        md_ent.update(cx, |v, cx| {
            v.insert_inline_quote_slot(slot, cx);
            v.set_pending_inline_focus(opened.focus_handle, cx);
        });
    }

    pub(super) fn handle_markdown_preview_slots_removed(
        &mut self,
        ids: &[u64],
        cx: &mut Context<Self>,
    ) {
        let mut seen = Vec::new();
        for panel in self.slots.iter().filter_map(|s| s.agent.as_ref()) {
            if let Some(chat) = panel.read(cx).active_chat_view(cx)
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

    pub(super) fn resolve_file_for_preview(&self, rel_path: &str) -> Option<PathBuf> {
        if self.active_remote_project.is_some() {
            let trimmed = rel_path.trim();
            if trimmed.is_empty() {
                return None;
            }
            let remote_home = self
                .active_remote_project
                .as_ref()
                .and_then(|r| self.remote_host_meta.get(&r.host_id))
                .and_then(|m| m.remote_home.as_deref());
            let expanded = expand_remote_tilde(trimmed, remote_home);
            let candidate = Path::new(&expanded);
            if candidate.is_absolute() {
                return Some(normalize_lexical_path(candidate));
            }
            let remote_root = self.resolved_remote_project_root().map(PathBuf::from);
            let base = remote_root
                .as_deref()
                .or_else(|| self.files.tree.root_dir())?;
            return Some(normalize_lexical_path(&base.join(candidate)));
        }
        resolve_project_file_path(
            rel_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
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

    pub(crate) fn open_markdown_preview_by_rel_path_in_panel(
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
        self.files.tree.selected_file_path = Some(rel_path.clone());
        let idx = panel_id.index();
        self.last_focused_editor_panel = Some(panel_id);
        if self.workspace.panel(panel_id).content != Some(PanelContent::Editor) {
            self.select_panel_content(panel_id, PanelContent::Editor, cx);
        }
        if !self.workspace.panel(panel_id).visible {
            self.workspace.toggle(panel_id);
            self.workspace.save();
        }
        if let Some(gs) = self.slots[idx].global_search.as_mut()
            && gs.active
        {
            gs.active = false;
            self.detach_global_search_inline_quotes(panel_id, cx);
        }

        if let Some(existing) = &self.slots[idx].markdown_preview
            && existing.full_path == full_path
        {
            self.pending_focus = Some(existing.view.read(cx).focus_handle(cx));
            self.refresh_active_markdown_preview_in_panel(panel_id, cx);
            cx.notify();
            return;
        }

        self.slots[idx].markdown_preview_generation =
            self.slots[idx].markdown_preview_generation.wrapping_add(1);
        let preview_gen = self.slots[idx].markdown_preview_generation;
        let root_gen = self.files.tree.root_generation();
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
        let backend = self.active_project_backend();
        cx.spawn(async move |this, cx| {
            let disk_content = match backend {
                Some(ref backend) if backend.is_remote() => {
                    backend.read_file_text(&read_path).await.map(|f| f.text)
                }
                _ => {
                    cx.background_executor()
                        .spawn(async move { std::fs::read_to_string(&read_path).ok() })
                        .await
                }
            };

            let _ = this.update(cx, |app, cx| {
                if app.slots[idx].markdown_preview_generation != preview_gen
                    || app.files.tree.root_generation() != root_gen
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
            .or_else(|| self.resolved_remote_project_root().map(PathBuf::from))
            .or_else(|| self.files.tree.root_dir().map(Path::to_path_buf));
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
            .with_inline_quote_enabled(true)
        });
        let sub = cx.subscribe(
            &view,
            move |this, md_ent, ev: &MarkdownPreviewEvent, cx| match ev {
                MarkdownPreviewEvent::CloseRequested => {
                    this.close_markdown_preview_in_panel(panel_id, None, cx);
                }
                MarkdownPreviewEvent::OpenFileRequested { path, line } => {
                    this.handle_markdown_open_file_in_panel(panel_id, path, *line, cx);
                }
                MarkdownPreviewEvent::OpenExternalUrl(url) => {
                    cx.open_url(url);
                }
                MarkdownPreviewEvent::InlineQuoteRequested { .. } => {
                    this.handle_markdown_preview_inline_quote(&md_ent, ev, cx);
                }
                MarkdownPreviewEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_markdown_preview_slots_removed(ids, cx);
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
            && self.active_remote_project.is_none()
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
        if let Some(prev) = self.slots[panel_id.index()].markdown_preview.take() {
            let slot_ids = prev.view.read(cx).inline_quote_slot_ids();
            if !slot_ids.is_empty() {
                self.handle_markdown_preview_slots_removed(&slot_ids, cx);
            }
        }
        self.last_focused_editor_panel = Some(panel_id);
        self.pending_focus = Some(view.read(cx).focus_handle(cx));
        self.slots[panel_id.index()].markdown_preview = Some(ActiveMarkdownPreview {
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
        let remote_root = self.resolved_remote_project_root().map(PathBuf::from);
        let rel_path = relative_display_path(
            path,
            self.repo_root.as_deref(),
            self.project_path.as_deref().or(remote_root.as_deref()),
            self.files.tree.root_dir(),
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
        if self.clear_markdown_preview_in_panel(panel_id, cx) {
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
        let Some(preview) = self.slots[panel_id.index()].markdown_preview.as_ref() else {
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
        self.slots[panel_id.index()]
            .editor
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
                        self.slots[id.index()]
                            .editor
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
        let selected_tree = self.files.tree.selected_file_path.as_deref();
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
            && let Some(editor) = &self.slots[panel_id.index()].editor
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
                && let Some(preview) = &self.slots[id.index()].markdown_preview
                && preview.view.read(cx).is_focused(window)
            {
                return Some(id);
            }
        }
        if let Some(id) = self.last_focused_editor_panel
            && self.workspace.panel(id).visible
            && self.workspace.panel(id).content == Some(PanelContent::Editor)
            && self.slots[id.index()].markdown_preview.is_some()
        {
            return Some(id);
        }
        PanelId::ALL.into_iter().find(|&id| {
            self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && self.slots[id.index()].markdown_preview.is_some()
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
        if self.slots[panel_id.index()].markdown_preview.is_some() {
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
            self.files.tree.root_dir(),
        ];
        let mut to_refresh = [false; 3];
        for id in PanelId::ALL {
            let Some(preview) = &self.slots[id.index()].markdown_preview else {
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
            if self.slots[id.index()].markdown_preview.is_some() {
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
        let Some(preview) = &self.slots[idx].markdown_preview else {
            return;
        };
        let path = preview.full_path.clone();
        let preview_gen = self.slots[idx].markdown_preview_generation;
        let backend = self.active_project_backend();
        cx.spawn(async move |this, cx| {
            let retry_path = path.clone();
            let mut content = match backend {
                Some(ref backend) if backend.is_remote() => {
                    backend.read_file_text(&path).await.map(|f| f.text)
                }
                _ => {
                    cx.background_executor()
                        .spawn(async move { std::fs::read_to_string(&path).ok() })
                        .await
                }
            };
            if content.is_none() && backend.as_ref().is_none_or(|b| !b.is_remote()) {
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
                if app.slots[idx].markdown_preview_generation != preview_gen {
                    return;
                }
                if let Some(active) = &app.slots[idx].markdown_preview {
                    active
                        .view
                        .update(cx, |view, cx| view.set_content(content, cx));
                }
            });
        })
        .detach();
    }
}
