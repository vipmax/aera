use super::*;

fn merge_history_commits(
    prev: &[GitCommit],
    new_commits: Vec<GitCommit>,
    query_empty: bool,
) -> (Arc<[GitCommit]>, bool, Option<Arc<GraphLayout>>) {
    let has_more = new_commits.len() >= HISTORY_BATCH_SIZE;
    let keep: Vec<bool> = {
        let mut seen: HashSet<&str> = HashSet::with_capacity(prev.len() + new_commits.len());
        seen.extend(prev.iter().map(|c| c.hash.as_str()));
        new_commits
            .iter()
            .map(|c| seen.insert(c.hash.as_str()))
            .collect()
    };
    let mut merged = Vec::with_capacity(prev.len() + new_commits.len());
    merged.extend(prev.iter().cloned());
    for (commit, should_keep) in new_commits.into_iter().zip(keep) {
        if should_keep {
            merged.push(commit);
        }
    }
    let merged: Arc<[GitCommit]> = Arc::from(merged);
    let layout = query_empty.then(|| Arc::new(build_graph_layout(Arc::clone(&merged), true)));
    (merged, has_more, layout)
}

impl AeraApp {
    pub(super) fn load_history_commits(&mut self, clear_immediately: bool, cx: &mut Context<Self>) {
        self.history.load_generation = self.history.load_generation.wrapping_add(1);
        let load_gen = self.history.load_generation;

        if clear_immediately {
            self.history.commits = Arc::from([]);
            self.history.graph_layout = Arc::new(GraphLayout::default());
            self.history.has_more = true;
        }

        let (Some(root), Some(backend)) = (self.repo_root.clone(), self.active_project_backend())
        else {
            self.history.commits = Arc::from([]);
            self.history.graph_layout = Arc::new(GraphLayout::default());
            self.history.is_loading = false;
            self.history.is_loading_more = false;
            self.history.has_more = false;
            cx.notify();
            return;
        };

        let query = self.history.search_input.read(cx).value().to_string();
        self.history.is_loading = clear_immediately || self.history.commits.is_empty();
        self.history.is_loading_more = false;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (commits, graph_layout) = if backend.is_remote() {
                let commits: Arc<[GitCommit]> =
                    Arc::from(backend.read_commits(&root, HISTORY_BATCH_SIZE, 0).await);
                let layout = Arc::new(
                    backend
                        .search_graph_commits(&root, Arc::clone(&commits), &query)
                        .await,
                );
                (commits, layout)
            } else {
                cx.background_executor()
                    .spawn(async move {
                        let commits: Arc<[GitCommit]> =
                            Arc::from(read_commits(&root, HISTORY_BATCH_SIZE, 0));
                        let layout = Arc::new(calculate_graph_rows_with_search(
                            Arc::clone(&commits),
                            &query,
                            Some(&root),
                        ));
                        (commits, layout)
                    })
                    .await
            };

            let _ = this.update(cx, |app, cx| {
                if app.history.load_generation != load_gen {
                    return;
                }
                app.history.has_more = commits.len() >= HISTORY_BATCH_SIZE;
                app.history.commits = commits;
                app.history.graph_layout = graph_layout;
                app.history.is_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_more_history(&mut self, cx: &mut Context<Self>) {
        if self.history.is_loading || self.history.is_loading_more || !self.history.has_more {
            return;
        }
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };

        self.history.is_loading_more = true;
        let load_gen = self.history.load_generation;
        let prev = Arc::clone(&self.history.commits);
        let skip = prev.len();
        let query_empty = self.history.search_input.read(cx).value().trim().is_empty();

        cx.spawn(async move |this, cx| {
            let (merged, has_more, layout) = if backend.is_remote() {
                let new_commits = backend.read_commits(&root, HISTORY_BATCH_SIZE, skip).await;
                merge_history_commits(&prev, new_commits, query_empty)
            } else {
                cx.background_executor()
                    .spawn(async move {
                        let new_commits = read_commits(&root, HISTORY_BATCH_SIZE, skip);
                        merge_history_commits(&prev, new_commits, query_empty)
                    })
                    .await
            };

            let _ = this.update(cx, |app, cx| {
                if app.history.load_generation != load_gen {
                    return;
                }
                app.history.is_loading_more = false;
                app.history.has_more = has_more;
                app.history.commits = merged;

                let query = app.history.search_input.read(cx).value().to_string();
                if query.trim().is_empty() {
                    app.history.graph_layout = layout.unwrap_or_else(|| {
                        Arc::new(build_graph_layout(Arc::clone(&app.history.commits), true))
                    });
                } else {
                    app.trigger_history_search(&query, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn trigger_history_search(&mut self, query: &str, cx: &mut Context<Self>) {
        if query.trim().is_empty() {
            self.history.search_task = None;
            self.history.graph_layout =
                Arc::new(build_graph_layout(Arc::clone(&self.history.commits), true));
            cx.notify();
            return;
        }

        let commits = Arc::clone(&self.history.commits);
        let root = self.repo_root.clone();
        let backend = self.active_project_backend();
        let query_owned = query.to_string();
        let load_gen = self.history.load_generation;

        self.history.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let layout = if let (Some(r), Some(b)) = (&root, backend)
                && b.is_remote()
            {
                Arc::new(b.search_graph_commits(r, commits, &query_owned).await)
            } else {
                cx.background_executor()
                    .spawn(async move {
                        Arc::new(calculate_graph_rows_with_search(
                            commits,
                            &query_owned,
                            root.as_deref(),
                        ))
                    })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.history.load_generation != load_gen {
                    return;
                }
                app.history.graph_layout = layout;
                cx.notify();
            });
        }));
    }

    pub(super) fn toggle_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.search_open = !self.history.search_open;
        if self.history.search_open {
            let focus = self.history.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.history.search_task = None;
            self.history
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            self.history.graph_layout =
                Arc::new(build_graph_layout(Arc::clone(&self.history.commits), true));
        }
        cx.notify();
    }

    pub(super) fn toggle_history_graph(&mut self, cx: &mut Context<Self>) {
        let next = !self.history.graph_visible;
        self.update_settings(cx, |s| s.history_show_graph = next);
    }

    pub(super) fn select_working_changes(&mut self, cx: &mut Context<Self>) {
        self.clear_all_markdown_previews(cx);
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.review_state = None;
        cx.notify();
    }

    pub(super) fn select_history_commit(
        &mut self,
        commit: &GitCommit,
        target_file: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.clear_all_markdown_previews(cx);
        self.review_state = None;
        self.ensure_editor_panel_visible(cx);

        if let Some(ref commit_diff) = self.commit_diff
            && commit_diff.commit.hash == commit.hash
        {
            if let Some(file_path) = target_file
                && let Some(excerpt_idx) = commit_diff
                    .multi_buffer
                    .excerpts
                    .iter()
                    .position(|ex| ex.file_path.as_ref() == file_path)
            {
                commit_diff.view.update(cx, |view, cx| {
                    view.scroll_to_excerpt(excerpt_idx, cx);
                });
            }
            cx.notify();
            return;
        }

        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };

        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        let diff_gen = self.commit_diff_generation;
        let commit_owned = commit.clone();
        let hash = commit.hash.clone();
        let target_file_owned = target_file.map(ToOwned::to_owned);

        cx.spawn(async move |this, cx| {
            let snapshot = if backend.is_remote() {
                backend.load_commit_diff_snapshot(&root, &hash).await
            } else {
                cx.background_executor()
                    .spawn(async move { crate::git::load_commit_diff_snapshot(&root, &hash) })
                    .await
            };

            let _ = this.update(cx, |app, cx| {
                if app.commit_diff_generation != diff_gen {
                    return;
                }
                let (additions, deletions) = snapshot
                    .files
                    .iter()
                    .fold((0usize, 0usize), |(adds, dels), f| {
                        (adds + f.additions as usize, dels + f.deletions as usize)
                    });
                let dm = Arc::new(DisplayMap::new(snapshot.multi_buffer.clone()));
                let theme = app.multibuffer_theme.clone();
                let view = cx.new(|cx| {
                    MultiBufferView::new(dm, theme, cx)
                        .with_inline_quote_enabled(true)
                        .with_file_icon_painter(Some(Arc::new(aera_file_icons::paint_file_icon)))
                });
                cx.observe(&view, |_, _, cx| cx.notify()).detach();
                cx.subscribe(&view, |this, mb_ent, ev: &MultiBufferEvent, cx| match ev {
                    MultiBufferEvent::InlineQuoteRequested { .. } => {
                        this.handle_multibuffer_inline_quote(&mb_ent, ev, cx);
                    }
                    MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                        this.handle_multibuffer_slots_removed(ids, cx);
                    }
                    MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                        this.handle_multibuffer_slots_remapped(remapped, cx);
                    }
                    MultiBufferEvent::PreviewMarkdownRequested(path) => {
                        this.open_markdown_preview_by_rel_path(path, cx);
                    }
                    MultiBufferEvent::CloseFileRequested(_)
                    | MultiBufferEvent::Edited { .. }
                    | MultiBufferEvent::ExcerptExpanded
                    | MultiBufferEvent::SaveRequested => {}
                })
                .detach();

                if let Some(ref file_path) = target_file_owned
                    && let Some(excerpt_idx) = snapshot
                        .multi_buffer
                        .excerpts
                        .iter()
                        .position(|ex| ex.file_path.as_ref() == *file_path)
                {
                    view.update(cx, |v, cx| v.scroll_to_excerpt(excerpt_idx, cx));
                }

                app.commit_diff = Some(CommitDiffState {
                    commit: commit_owned,
                    files: snapshot.files,
                    multi_buffer: snapshot.multi_buffer,
                    view,
                    additions,
                    deletions,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_commit_detail_popover(
        &mut self,
        commit: &GitCommit,
        anchor: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.context_menu = None;
        self.close_all_agent_popovers(cx);
        let commit_owned = commit.clone();
        let hash = commit.hash.clone();
        let root = self.repo_root.clone();
        let backend = self.active_project_backend();

        self.history.popover = Some(CommitDetailPopoverState {
            commit: commit_owned,
            anchor,
            files: Vec::new(),
            is_loading_files: root.is_some() && backend.is_some(),
            copied_hash: false,
            copied_message: false,
            scroll_handle: gpui::ScrollHandle::new(),
        });
        cx.notify();

        let (Some(root), Some(backend)) = (root, backend) else {
            return;
        };

        cx.spawn(async move |this, cx| {
            let hash_for_bg = hash.clone();
            let files = if backend.is_remote() {
                backend.read_commit_files(&root, &hash_for_bg).await
            } else {
                cx.background_executor()
                    .spawn(async move { read_commit_files(&root, &hash_for_bg) })
                    .await
            };

            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut popover) = app.history.popover
                    && popover.commit.hash == hash
                {
                    popover.files = files;
                    popover.is_loading_files = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn close_commit_detail_popover(&mut self, cx: &mut Context<Self>) {
        if self.history.popover.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn copy_popover_hash(&mut self, hash: &str, cx: &mut Context<Self>) {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(hash.to_string()),
        );
        let expected_hash = hash.to_string();
        if let Some(ref mut popover) = self.history.popover {
            popover.copied_hash = true;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut popover) = app.history.popover
                    && popover.commit.hash == expected_hash
                {
                    popover.copied_hash = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn copy_popover_message(&mut self, msg: &str, cx: &mut Context<Self>) {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(msg.to_string()),
        );
        if let Some(ref mut popover) = self.history.popover {
            popover.copied_message = true;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut popover) = app.history.popover {
                    popover.copied_message = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn open_commit_context_menu(
        &mut self,
        commit: &GitCommit,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.popover = None;
        self.file_context_menu = None;
        self.projects_panel.context_menu = None;
        self.projects_panel.settings_popup = None;
        self.close_all_agent_popovers(cx);
        self.history.context_menu = Some(CommitContextMenuState {
            commit: commit.clone(),
            position,
        });
        cx.notify();
    }

    pub(super) fn close_commit_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.history.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_history_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let commit_count = self.history.commits.len();
        let graph_color = if self.history.graph_visible {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let search_color = if self.history.search_open {
            theme.accent
        } else {
            theme.gutter_foreground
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
                    .text_size(aera_ui::rem_px(11.0))
                    .text_color(theme.gutter_foreground.alpha(0.8))
                    .when(commit_count > 0, |el| el.child(commit_count.to_string())),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("history-graph-toggle", panel_id.index()),
                            Icon::GitGraph,
                            graph_color,
                            theme,
                            cx.listener(|this, _, _, cx| this.toggle_history_graph(cx)),
                        )
                        .icon_size(13.5)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("history-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.load_history_commits(false, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("history-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_history_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    ),
            )
    }

    pub(super) fn render_history_search_bar(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
        div()
            .w_full()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(6.0))
                    .bg(theme.row_alt_bg())
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(crate::icons::render_icon(
                        Icon::Search,
                        12.0,
                        theme.gutter_foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.history.search_input.clone()),
                    )
                    .child(
                        IconButton::new(
                            ("history-search-close", panel_id.index()),
                            Icon::Close,
                            theme.fold_placeholder_foreground,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_history_search(window, cx);
                            }),
                        )
                        .icon_size(11.0)
                        .frame(18.0, 18.0, 4.0),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_history_panel(
        &self,
        panel_id: PanelId,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let search_bar = self
            .history
            .search_open
            .then(|| self.render_history_search_bar(panel_id, cx));
        let query_empty = self.history.search_input.read(cx).value().trim().is_empty();
        let layout = Arc::clone(&self.history.graph_layout);

        let list_body = if self.history.is_loading && layout.is_empty() {
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.gutter_foreground)
                .child("Loading commits...")
                .into_any_element()
        } else if layout.is_empty() {
            let msg = if self.repo_root.is_none() {
                "Not a git repository"
            } else if !query_empty {
                "No matching commits"
            } else {
                "No commits found"
            };
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.gutter_foreground)
                .child(msg)
                .into_any_element()
        } else {
            let total_rows = layout.len();
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();
            let selected_commit_hash = self.commit_diff.as_ref().map(|cd| cd.commit.hash.clone());
            let working_changes_count = self.changes.git_files.len();
            let graph_visible = self.history.graph_visible;
            let has_more = self.history.has_more;
            let is_loading = self.history.is_loading;
            let is_loading_more = self.history.is_loading_more;
            let now_secs = now_unix_seconds();

            let app_wc = app_entity.clone();
            let app_commit = app_entity.clone();
            let app_details = app_entity.clone();
            let app_menu = app_entity.clone();
            let commits_for_commit = Arc::clone(&layout.commits);
            let commits_for_details = Arc::clone(&layout.commits);
            let commits_for_menu = Arc::clone(&layout.commits);

            let callbacks = Rc::new(HistoryRowCallbacks {
                on_select_working_changes: Box::new(move |_, cx| {
                    app_wc.update(cx, AeraApp::select_working_changes);
                }),
                on_select_commit: Box::new(move |commit_idx, _, cx| {
                    if let Some(commit) = commits_for_commit.get(commit_idx as usize).cloned() {
                        app_commit.update(cx, |this, cx| {
                            this.select_history_commit(&commit, None, cx);
                        });
                    }
                }),
                on_show_details: Box::new(move |commit_idx, anchor, _, cx| {
                    if let Some(commit) = commits_for_details.get(commit_idx as usize).cloned() {
                        app_details.update(cx, |this, cx| {
                            this.open_commit_detail_popover(&commit, anchor, cx);
                        });
                    }
                }),
                on_context_menu: Box::new(move |commit_idx, pos, _, cx| {
                    if let Some(commit) = commits_for_menu.get(commit_idx as usize).cloned() {
                        app_menu.update(cx, |this, cx| {
                            this.open_commit_context_menu(&commit, pos, cx);
                        });
                    }
                }),
            });

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.close_commit_detail_popover(cx);
                    this.close_commit_context_menu(cx);
                }))
                .child(
                    uniform_list(
                        ("history-list", panel_id.index()),
                        total_rows,
                        move |range, _window, cx| {
                            if let Some(last) = range.clone().next_back()
                                && has_more
                                && !is_loading
                                && !is_loading_more
                                && query_empty
                                && total_rows > 0
                                && last + 25 >= total_rows
                            {
                                let app_more = app_entity.clone();
                                cx.defer(move |cx| {
                                    app_more.update(cx, |this, cx| {
                                        this.load_more_history(cx);
                                    });
                                });
                            }

                            range
                                .map(|row_idx| {
                                    let is_selected = layout.rows.get(row_idx).is_some_and(|row| {
                                        if row.is_working_changes {
                                            selected_commit_hash.is_none()
                                        } else {
                                            layout.commit_for_row(row).is_some_and(|c| {
                                                selected_commit_hash.as_deref()
                                                    == Some(c.hash.as_str())
                                            })
                                        }
                                    });
                                    render_history_row(
                                        row_idx,
                                        &layout,
                                        is_selected,
                                        working_changes_count,
                                        graph_visible,
                                        now_secs,
                                        theme,
                                        &callbacks,
                                    )
                                })
                                .collect()
                        },
                    )
                    .h_full()
                    .w_full()
                    .track_scroll(scroll_handle),
                )
                .child(OverlayScrollbar::uniform(
                    ("history-scrollbar", panel_id.index()),
                    scroll_for_canvas,
                    self.theme.foreground.alpha(0.30).into(),
                ))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(search_bar, gpui::ParentElement::child)
            .child(list_body)
            .into_any_element()
    }
}
