use super::*;

impl AeraApp {
    pub(super) fn current_project_name_cow(&self) -> std::borrow::Cow<'_, str> {
        self.project_path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy())
            .filter(|s| !s.is_empty())
            .unwrap_or(std::borrow::Cow::Borrowed("Open Project"))
    }

    pub(super) fn current_project_name(&self) -> String {
        self.current_project_name_cow().into_owned()
    }

    pub(super) fn toggle_project_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_popover.open = false;
        self.settings_ui.popup_open = false;
        self.project_popover.open = !self.project_popover.open;
        self.project_popover.error = None;
        if self.project_popover.open {
            let focus = self.project_popover.path_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub(super) fn close_project_popover(&mut self, cx: &mut Context<Self>) {
        if self.project_popover.open {
            self.project_popover.open = false;
            self.project_popover.error = None;
            cx.notify();
        }
    }

    pub(super) fn browse_project_folder(&mut self, cx: &mut Context<Self>) {
        self.project_popover.open = false;
        self.project_popover.error = None;
        cx.notify();

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.open_project(path, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn submit_project_path(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .project_popover
            .path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw.is_empty() {
            return;
        }
        let expanded = if let Some(rest) = raw.strip_prefix("~/") {
            if let Some(home) = std::env::var_os("HOME") {
                PathBuf::from(home).join(rest)
            } else {
                PathBuf::from(&raw)
            }
        } else if raw == "~" {
            std::env::var_os("HOME").map_or_else(|| PathBuf::from(&raw), PathBuf::from)
        } else {
            PathBuf::from(&raw)
        };

        if !expanded.is_dir() {
            self.project_popover.error = Some(format!("Folder not found: {}", expanded.display()));
            cx.notify();
            return;
        }

        self.project_popover
            .path_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.open_project(expanded, cx);
    }

    pub(super) fn open_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        if !resolved.is_dir() {
            self.project_popover.error = Some(format!("Not a directory: {}", resolved.display()));
            cx.notify();
            return;
        }
        self.flush_dirty_saves(cx);
        self.autosave_task = None;

        let path_str = resolved.to_string_lossy().to_string();
        self.project_popover
            .recent_projects
            .retain(|item| item != &path_str);
        self.project_popover.recent_projects.insert(0, path_str);
        self.project_popover.recent_projects.truncate(20);

        self.project_path = Some(resolved.clone());
        self.project_popover.open = false;
        self.branch_popover.open = false;
        self.project_popover.error = None;
        self.branch_popover.comparison_target = ComparisonTarget::WorkingTree;
        self.changes.search_open = false;
        self.changes
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.search_open = false;
        self.files
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.file_context_menu = None;
        self.clear_all_markdown_previews();
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.history.reset();
        self.history.search_open = false;
        self.history
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.manually_opened.clear();
        self.set_files_root(Some(resolved.clone()), cx);

        let new_repo_root = crate::git::find_repo_root(&resolved);
        self.set_repo_root(new_repo_root.clone());
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        self.repo_watcher = None;
        self.watcher_task = None;

        let term_cwd = self.terminal_cwd();
        for terminal_panel in self.slots.iter().filter_map(|s| s.terminal.as_ref()) {
            let cwd = term_cwd.clone();
            terminal_panel.update(cx, |tp, _| tp.set_working_dir(cwd));
        }

        self.changes.git_files.clear();
        let mut next_mb = MultiBuffer::new();
        next_mb.base_directory = Some(resolved.clone());
        self.multi_buffer = Arc::new(next_mb);
        self.reset_editor_display_maps(cx);

        if let Some(root) = new_repo_root.clone() {
            let root_clone = root.clone();
            cx.spawn(async move |this, cx| {
                let (snapshot, meta) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            crate::git::load_repo_snapshot(&root_clone),
                            crate::git::load_branch_metadata(&root_clone),
                        )
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if app.repo_generation != generation {
                        return;
                    }
                    app.apply_branch_metadata(meta, cx);
                    app.apply_repo_snapshot(snapshot, cx);
                });
            })
            .detach();

            self.load_history_commits(true, cx);
        } else {
            self.apply_branch_metadata(GitBranchMetadata::default(), cx);
        }

        let watch_root = new_repo_root.unwrap_or(resolved);
        if let Some((watcher, rx)) = RepoWatcher::start(watch_root.clone()) {
            self.agent_store.update(cx, |store, cx| {
                store.set_watched_root(Some(watch_root), cx);
            });
            self.repo_watcher = Some(watcher);
            self.watcher_task = Some(cx.spawn(async move |this, cx| {
                while let Ok(event) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| {
                        app.handle_repo_watch_event(event, cx);
                    });
                }
            }));
        } else {
            self.agent_store
                .update(cx, |store, cx| store.set_watched_root(None, cx));
        }

        self.persist_projects();
        cx.notify();
    }

    pub(super) fn remove_recent_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.project_popover
            .recent_projects
            .retain(|item| item != path);
        self.persist_projects();
        cx.notify();
    }

    pub(super) fn persist_projects(&self) {
        let Some(db) = &self.db else {
            return;
        };
        db.save_recent_projects(self.project_popover.recent_projects.clone());
        if let Some(ref current) = self.project_path {
            db.save_current_project(current.to_string_lossy().to_string());
        }
    }

    pub(super) fn render_project_popover(
        &self,
        left_inset: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let current_path_str = self
            .project_path
            .as_deref()
            .map(|p| p.to_string_lossy().to_string());
        let has_input = !self
            .project_popover
            .path_input
            .read(cx)
            .value()
            .trim()
            .is_empty();
        let recents_count = self.project_popover.recent_projects.len();

        div()
            .id("project-popover-backdrop")
            .absolute()
            .top(px(TOOLBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_project_popover(cx)),
            )
            .child(
                div()
                    .id("project-popover-card")
                    .absolute()
                    .top(px(2.0))
                    .left(px(left_inset + 76.0))
                    .w(px(368.0))
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.panel_header_bg())
                    .border_1()
                    .border_color(border_color)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        if let Some(first) = paths.paths().first()
                            && first.is_dir()
                        {
                            this.open_project(first.clone(), cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(2.0))
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.gutter_foreground)
                                    .child("LOCAL PROJECT"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme.gutter_foreground.alpha(0.8))
                                    .child("Drag & drop folder anywhere"),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(32.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(if self.project_popover.error.is_some() {
                                theme.diff_deleted_gutter.alpha(0.7)
                            } else {
                                border_color
                            })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(crate::icons::render_icon(
                                Icon::Files,
                                13.0,
                                theme.gutter_foreground,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.project_popover.path_input.clone()),
                            )
                            .when(has_input, |row| {
                                row.child(
                                    div()
                                        .id("project-open-btn")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(theme.accent.alpha(0.2))
                                        .border_1()
                                        .border_color(theme.accent.alpha(0.4))
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(|s| s.bg(theme.accent.alpha(0.3)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.submit_project_path(cx);
                                        }))
                                        .child("Open"),
                                )
                            })
                            .child(
                                div()
                                    .id("project-browse-btn")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.browse_project_folder(cx);
                                    }))
                                    .child(crate::icons::render_icon(
                                        Icon::Files,
                                        11.0,
                                        theme.foreground,
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child("Browse..."),
                                    ),
                            ),
                    )
                    .when_some(self.project_popover.error.clone(), |card, err| {
                        card.child(
                            div()
                                .px(px(4.0))
                                .text_size(px(11.0))
                                .text_color(theme.diff_deleted_gutter)
                                .child(err),
                        )
                    })
                    .when(recents_count > 0, |card| {
                        card.child(div().w_full().h(px(1.0)).bg(border_color))
                            .child(
                                div()
                                    .px(px(2.0))
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.gutter_foreground)
                                    .child(format!("RECENT PROJECTS ({recents_count})")),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .child(
                                        div()
                                            .id("recent-projects-scroll")
                                            .w_full()
                                            .max_h(px(240.0))
                                            .overflow_y_scroll()
                                            .track_scroll(&self.project_popover.scroll_handle)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .children(self.project_popover.recent_projects.iter().enumerate().map(
                                        |(ix, path_str)| {
                                            let is_current = current_path_str.as_deref()
                                                == Some(path_str.as_str());
                                            let path_buf = PathBuf::from(path_str);
                                            let name = path_buf
                                                .file_name()
                                                .map(|n| n.to_string_lossy().to_string())
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or_else(|| path_str.clone());
                                            let full_path = path_str.clone();
                                            let path_for_open = path_buf.clone();
                                            let path_for_remove = path_str.clone();
                                            let row_bg = if is_current {
                                                theme.row_selected_bg()
                                            } else {
                                                theme.panel_header_bg()
                                            };

                                            div()
                                                .id(("recent-project-row", ix))
                                                .group("recent-project-row")
                                                .w_full()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(px(6.0))
                                                .bg(row_bg)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .cursor(CursorStyle::PointingHand)
                                                .hover(|s| s.bg(theme.row_hover_bg()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_project(path_for_open.clone(), cx);
                                                }))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(crate::icons::render_icon(
                                                            Icon::Files,
                                                            14.0,
                                                            if is_current {
                                                                theme.accent
                                                            } else {
                                                                theme.gutter_foreground
                                                            },
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_weight(
                                                                            gpui::FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(theme.foreground)
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(name),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(10.5))
                                                                        .text_color(
                                                                            theme.gutter_foreground,
                                                                        )
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(full_path),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.0))
                                                        .when(is_current, |el| {
                                                            el.child(crate::icons::render_icon(
                                                                Icon::Check,
                                                                13.0,
                                                                theme.accent,
                                                            ))
                                                        })
                                                        .child(
                                                            div()
                                                                .id(("remove-recent", ix))
                                                                .w(px(18.0))
                                                                .h(px(18.0))
                                                                .rounded(px(4.0))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .opacity(0.0)
                                                                .group_hover(
                                                                    "recent-project-row",
                                                                    |s| s.opacity(0.8),
                                                                )
                                                                .hover(|s| {
                                                                    s.bg(theme.button_hover_bg())
                                                                        .opacity(1.0)
                                                                })
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    |_, _, cx| {
                                                                        cx.stop_propagation();
                                                                    },
                                                                )
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.remove_recent_project(
                                                                            &path_for_remove,
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(crate::icons::render_icon(
                                                                    Icon::Close,
                                                                    10.0,
                                                                    theme.gutter_foreground,
                                                                )),
                                                        ),
                                                )
                                        },
                                    )),
                                    )
                                    .child(OverlayScrollbar::scroll(
                                        "project-popover-scrollbar",
                                        self.project_popover.scroll_handle.clone(),
                                        theme.foreground.alpha(0.30).into(),
                                    )),
                            )
                    }),
            )
    }
}
