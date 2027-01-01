use super::*;

impl AeraApp {
    pub(super) fn apply_branch_metadata(
        &mut self,
        meta: GitBranchMetadata,
        cx: &mut Context<Self>,
    ) {
        self.branch_popover.metadata = meta;
        self.sync_agent_store_worktrees(cx);
    }

    pub(super) fn sync_agent_store_worktrees(&self, cx: &mut Context<Self>) {
        let repo_name = self.current_project_name_cow();
        let remote_default_cwd = self
            .active_remote_project
            .is_some()
            .then(|| {
                self.active_project_target()
                    .map(|t| PathBuf::from(t.storage_key()))
            })
            .flatten();
        let default_cwd = if self.active_remote_project.is_some() {
            remote_default_cwd.as_deref()
        } else {
            self.repo_root.as_deref().or(self.project_path.as_deref())
        };
        let host_id_opt = self
            .active_remote_project
            .as_ref()
            .map(|r| r.host_id.as_str());
        let meta_worktrees = &self.branch_popover.metadata.worktrees;

        if host_id_opt.is_none() {
            let store = self.agent_store.read(cx);
            let worktrees_match = store.workspace_worktrees().len() == meta_worktrees.len()
                && store
                    .workspace_worktrees()
                    .iter()
                    .zip(meta_worktrees)
                    .all(|(a, b)| {
                        a.is_main == b.is_main && a.branch == b.branch && a.path == b.path
                    });
            let work_in_needs_update = match store.workspace_work_in_target() {
                Some(aera_agent_chat::WorkInTarget::Existing(p)) => {
                    !meta_worktrees.iter().any(|w| w.path == *p) && default_cwd != Some(p.as_path())
                }
                None => default_cwd.is_some(),
                Some(aera_agent_chat::WorkInTarget::NewWorktree) => false,
            };
            if worktrees_match
                && !work_in_needs_update
                && store.workspace_repo_name() == repo_name.as_ref()
                && store.workspace_default_cwd() == default_cwd
            {
                return;
            }
        }

        let worktrees: Vec<WorktreeOption> = meta_worktrees
            .iter()
            .map(|w| {
                let path = if let Some(host_id) = host_id_opt {
                    let raw = crate::project_backend::path_to_remote_string(&w.path);
                    PathBuf::from(crate::remote_acp::encode_remote_storage_key(host_id, &raw))
                } else {
                    w.path.clone()
                };
                WorktreeOption {
                    path,
                    branch: w.branch.clone(),
                    is_main: w.is_main,
                }
            })
            .collect();
        if host_id_opt.is_some() {
            let store = self.agent_store.read(cx);
            let worktrees_match = store.workspace_worktrees().len() == worktrees.len()
                && store
                    .workspace_worktrees()
                    .iter()
                    .zip(&worktrees)
                    .all(|(a, b)| {
                        a.is_main == b.is_main && a.branch == b.branch && a.path == b.path
                    });
            let work_in_needs_update = match store.workspace_work_in_target() {
                Some(aera_agent_chat::WorkInTarget::Existing(p)) => {
                    !worktrees.iter().any(|w| w.path == *p) && default_cwd != Some(p.as_path())
                }
                None => default_cwd.is_some(),
                Some(aera_agent_chat::WorkInTarget::NewWorktree) => false,
            };
            if worktrees_match
                && !work_in_needs_update
                && store.workspace_repo_name() == repo_name.as_ref()
                && store.workspace_default_cwd() == default_cwd
            {
                return;
            }
        }
        let default_cwd = default_cwd.map(Path::to_path_buf);
        let repo_name = repo_name.into_owned();
        self.agent_store.update(cx, |store, cx| {
            store.set_project_worktrees(repo_name, default_cwd, worktrees, cx);
        });
    }

    pub(super) fn terminal_cwd(&self) -> PathBuf {
        if let Some(ref remote) = self.active_remote_project {
            return PathBuf::from(&remote.remote_path);
        }
        self.project_path
            .clone()
            .or_else(|| self.repo_root.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")))
    }

    pub(super) fn toggle_branch_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_popover.close();
        self.settings_ui.popup_open = false;
        self.projects_panel.settings_popup = None;
        self.branch_popover.open = !self.branch_popover.open;
        self.branch_popover.worktree_error = None;
        if self.branch_popover.open {
            self.close_all_agent_popovers(cx);
            self.branch_popover.new_worktree_open = false;
            self.branch_popover
                .filter_input
                .update(cx, |input, cx| input.set_value("", cx));
            let focus = self.branch_popover.filter_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            if let Some(ref root) = self.repo_root
                && let Some(backend) = self.active_project_backend()
            {
                let root_clone = root.clone();
                let generation = self.repo_generation;
                cx.spawn(async move |this, cx| {
                    let meta = if backend.is_remote() {
                        backend.load_branch_metadata(&root_clone).await
                    } else {
                        cx.background_executor()
                            .spawn(async move { crate::git::load_branch_metadata(&root_clone) })
                            .await
                    };
                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.apply_branch_metadata(meta, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(super) fn close_branch_popover(&mut self, cx: &mut Context<Self>) {
        if self.branch_popover.open {
            self.branch_popover.open = false;
            self.branch_popover.new_worktree_open = false;
            self.branch_popover.worktree_error = None;
            cx.notify();
        }
    }

    pub(super) fn select_comparison_target(
        &mut self,
        target: ComparisonTarget,
        cx: &mut Context<Self>,
    ) {
        self.flush_dirty_saves(cx);
        self.autosave_task = None;
        self.branch_popover.comparison_target = target;
        self.branch_popover.open = false;
        self.sync_editor_editability(cx);
        self.reload_repo(cx);
        cx.notify();
    }

    pub(super) fn switch_to_worktree(&mut self, wt_path: PathBuf, cx: &mut Context<Self>) {
        if let Some(ref mut remote) = self.active_remote_project {
            let wt_str = crate::project_backend::path_to_remote_string(&wt_path);
            if wt_str.trim().is_empty() {
                return;
            }
            let host_id = remote.host_id.clone();
            let host_name = remote.host_name.clone();
            remote.remote_path.clone_from(&wt_str);
            let storage_key = remote.storage_key();
            let display_name = remote.display_name();

            self.flush_dirty_saves(cx);
            self.autosave_task = None;
            self.branch_popover.open = false;
            self.branch_popover.new_worktree_open = false;
            self.branch_popover.worktree_error = None;
            self.branch_popover.comparison_target = ComparisonTarget::WorkingTree;
            self.sync_editor_editability(cx);
            self.changes.search_open = false;
            self.changes
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            self.files.search_open = false;
            self.files
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            self.file_context_menu = None;
            self.clear_all_markdown_previews(cx);
            self.commit_diff = None;
            self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
            self.history.reset();
            self.history.search_open = false;
            self.history
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            self.files.manually_opened.clear();
            self.remote_file_hashes.clear();
            self.remote_save_conflicts.clear();
            self.remote_save_in_flight.clear();

            self.set_remote_files_root(wt_path.clone(), cx);
            self.set_repo_root(Some(wt_path.clone()));
            self.remote_git_probed_target = None;
            Arc::make_mut(&mut self.multi_buffer).base_directory = Some(wt_path.clone());
            self.repo_generation = self.repo_generation.wrapping_add(1);
            let generation = self.repo_generation;
            self.repo_watcher = None;
            self.watcher_task = None;

            self.agent_store.update(cx, |store, cx| {
                store.set_remote_project(
                    Some(aera_agent_chat::RemoteAgentContext {
                        host_id,
                        host_label: host_name,
                        remote_cwd: wt_str,
                        storage_key,
                    }),
                    display_name,
                    cx,
                );
            });
            self.sync_agent_store_project_backends(cx);
            self.sync_open_terminals_target(cx);

            if let Some(backend) = self.active_project_backend() {
                let root_clone = wt_path;
                let backend_clone = backend;
                cx.spawn(async move |this, cx| {
                    let (snapshot, meta) = futures::future::join(
                        backend_clone.load_repo_snapshot_for_target(
                            &root_clone,
                            &ComparisonTarget::WorkingTree,
                        ),
                        backend_clone.load_branch_metadata(&root_clone),
                    )
                    .await;
                    let watch_res = backend_clone.start_repo_watcher(root_clone).await;
                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.branch_popover.metadata = meta;
                        app.sync_agent_store_worktrees(cx);
                        app.apply_repo_snapshot(snapshot, cx);
                        if app.repo_watcher.is_none()
                            && let Some((watcher, rx)) = watch_res
                        {
                            app.repo_watcher = Some(watcher);
                            app.watcher_task = Some(cx.spawn(async move |this, cx| {
                                while let Ok(event) = rx.recv().await {
                                    let _ = this.update(cx, |app, cx| {
                                        app.handle_repo_watch_event(event, cx);
                                    });
                                }
                            }));
                        }
                    });
                })
                .detach();
            }

            self.load_history_commits(true, cx);
            cx.notify();
            return;
        }
        let resolved = aera_ui::canonicalize_path(&wt_path).unwrap_or(wt_path);
        if !resolved.is_dir() {
            return;
        }
        self.flush_dirty_saves(cx);
        self.autosave_task = None;
        self.branch_popover.open = false;
        self.branch_popover.new_worktree_open = false;
        self.branch_popover.worktree_error = None;
        self.branch_popover.comparison_target = ComparisonTarget::WorkingTree;
        self.sync_editor_editability(cx);
        self.changes.search_open = false;
        self.changes
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.search_open = false;
        self.files
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.file_context_menu = None;
        self.clear_all_markdown_previews(cx);
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.history.reset();
        self.history.search_open = false;
        self.history
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.manually_opened.clear();
        self.set_files_root(Some(resolved.clone()), cx);

        self.repo_root = Some(resolved.clone());
        self.canonical_repo_root = Some(resolved.clone());
        self.remote_git_probed_target = None;
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        self.repo_watcher = None;
        self.watcher_task = None;

        self.sync_open_terminals_target(cx);

        let root_clone = resolved.clone();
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

        if let Some((watcher, rx)) = RepoWatcher::start(resolved.clone()) {
            self.agent_store.update(cx, |store, cx| {
                store.set_watched_root(Some(resolved), cx);
            });
            self.repo_watcher = Some(ProjectWatcherHandle::Local(watcher));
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

        cx.notify();
    }

    pub(super) fn create_new_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let branch = self
            .branch_popover
            .new_worktree_branch_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if branch.is_empty() {
            self.branch_popover.worktree_error = Some("Enter a branch name".to_string());
            cx.notify();
            return;
        }
        let base_raw = self
            .branch_popover
            .new_worktree_base_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let base = if base_raw.is_empty() {
            None
        } else {
            Some(base_raw)
        };

        self.branch_popover.worktree_creating = true;
        self.branch_popover.worktree_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = if backend.is_remote() {
                backend
                    .create_worktree(&root, &branch, base.as_deref())
                    .await
            } else {
                cx.background_executor()
                    .spawn(
                        async move { crate::git::create_worktree(&root, &branch, base.as_deref()) },
                    )
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                app.branch_popover.worktree_creating = false;
                match res {
                    Ok(wt_path) => {
                        app.branch_popover
                            .new_worktree_branch_input
                            .update(cx, |input, cx| input.set_value("", cx));
                        app.branch_popover
                            .new_worktree_base_input
                            .update(cx, |input, cx| input.set_value("", cx));
                        app.switch_to_worktree(wt_path, cx);
                    }
                    Err(err) => {
                        app.branch_popover.worktree_error = Some(err);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn remove_worktree(&mut self, wt_path: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let generation = self.repo_generation;
        let wt_canon = self
            .branch_popover
            .metadata
            .worktrees
            .iter()
            .find(|w| w.path == wt_path)
            .and_then(|w| w.canonical_path.as_ref());
        let switching_away = match (self.canonical_repo_root.as_ref(), wt_canon) {
            (Some(canon_root), Some(wt_canon)) => wt_canon == canon_root,
            _ => wt_path == root,
        };
        let main_wt = self
            .branch_popover
            .metadata
            .worktrees
            .iter()
            .find(|w| w.is_main)
            .map(|w| w.path.clone());

        let cmd_root = if switching_away {
            main_wt.clone().unwrap_or(root)
        } else {
            root
        };

        cx.spawn(async move |this, cx| {
            let res = if backend.is_remote() {
                backend.remove_worktree(&cmd_root, &wt_path, false).await
            } else {
                cx.background_executor()
                    .spawn(async move { crate::git::remove_worktree(&cmd_root, &wt_path, false) })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.repo_generation != generation {
                    return;
                }
                match res {
                    Ok(()) => {
                        if switching_away && let Some(main_path) = main_wt {
                            app.switch_to_worktree(main_path, cx);
                        } else if let Some(ref cur) = app.repo_root
                            && let Some(meta_backend) = app.active_project_backend()
                        {
                            let cur_clone = cur.clone();
                            cx.spawn(async move |this, cx| {
                                let meta = if meta_backend.is_remote() {
                                    meta_backend.load_branch_metadata(&cur_clone).await
                                } else {
                                    cx.background_executor()
                                        .spawn(async move {
                                            crate::git::load_branch_metadata(&cur_clone)
                                        })
                                        .await
                                };
                                let _ = this.update(cx, |app, cx| {
                                    if app.repo_generation != generation {
                                        return;
                                    }
                                    app.apply_branch_metadata(meta, cx);
                                    cx.notify();
                                });
                            })
                            .detach();
                        }
                    }
                    Err(err) => {
                        app.branch_popover.worktree_error = Some(err);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn render_branch_popover(
        &self,
        left_inset: f32,
        top_offset: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let current_repo_canon = self.canonical_repo_root.as_ref();
        let scale = aera_ui::rem_scale(window);
        let icon_scale = scale.clamp(0.85, 1.5);
        let vp_w = f32::from(window.viewport_size().width);
        let vp_h = f32::from(window.viewport_size().height);
        let card_w = (360.0 * scale).min(560.0).min((vp_w - 24.0).max(220.0));
        let card_left = (left_inset + 170.0 * scale)
            .min((vp_w - card_w - 12.0).max(12.0))
            .max(12.0);
        let list_max_h = (340.0 * scale).min((vp_h - top_offset - 180.0 * scale).max(120.0));

        let (worktrees, branches): (Vec<&crate::git::GitWorktree>, Vec<&str>) = {
            let query = self.branch_popover.filter_input.read(cx).value().trim();
            let worktrees = self
                .branch_popover
                .metadata
                .worktrees
                .iter()
                .filter(|w| {
                    query.is_empty()
                        || crate::files::contains_ignore_case(&w.branch, query)
                        || crate::files::contains_ignore_case(&w.path.to_string_lossy(), query)
                })
                .collect();
            let branches = self
                .branch_popover
                .metadata
                .local_branches
                .iter()
                .filter(|b| query.is_empty() || crate::files::contains_ignore_case(b, query))
                .map(String::as_str)
                .collect();
            (worktrees, branches)
        };

        let is_working_tree_target = matches!(
            self.branch_popover.comparison_target,
            ComparisonTarget::WorkingTree
        );

        div()
            .id("branch-popover-backdrop")
            .absolute()
            .top(px(top_offset))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_branch_popover(cx)),
            )
            .child(
                div()
                    .id("branch-popover-card")
                    .absolute()
                    .top(px(2.0))
                    .left(px(card_left))
                    .w(px(card_w))
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.panel_header_bg())
                    .border_1()
                    .border_color(border_color)
                    .shadow_lg()
                    .overflow_hidden()
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .h(aera_ui::rem_px(30.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(border_color)
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .child(crate::icons::render_icon(
                                        Icon::Search,
                                        12.0 * icon_scale,
                                        theme.gutter_foreground,
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.branch_popover.filter_input.clone()),
                            ),
                    )
                    .child(
                        div()
                            .px(px(2.0))
                            .text_size(aera_ui::rem_px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.gutter_foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child("COMPARISON TARGET"),
                    )
                    .child(
                        div()
                            .id("branch-target-working-tree")
                            .w_full()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(if is_working_tree_target {
                                theme.row_selected_bg()
                            } else {
                                theme.panel_header_bg()
                            })
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.row_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_comparison_target(ComparisonTarget::WorkingTree, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .child(crate::icons::render_icon(
                                                Icon::History,
                                                14.0 * icon_scale,
                                                theme.accent,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child("Working Tree (Uncommitted)"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .text_color(theme.gutter_foreground)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child("staged + unstaged vs HEAD"),
                                            ),
                                    ),
                            )
                            .when(is_working_tree_target, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .child(crate::icons::render_icon(
                                            Icon::Check,
                                            13.0 * icon_scale,
                                            theme.accent,
                                        )),
                                )
                            }),
                    )
                    .child(div().w_full().h(px(1.0)).bg(border_color))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .child(
                                div()
                                    .id("branch-popover-scroll")
                                    .w_full()
                                    .max_h(px(list_max_h))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.branch_popover.scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(2.0))
                                    .py(px(2.0))
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(10.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(theme.gutter_foreground)
                                            .child(format!("WORKTREES ({})", worktrees.len())),
                                    )
                                    .child(
                                        div()
                                            .id("new-worktree-toggle")
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.0))
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(|s| s.bg(theme.button_hover_bg()))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.branch_popover.new_worktree_open = !this.branch_popover.new_worktree_open;
                                                this.branch_popover.worktree_error = None;
                                                if this.branch_popover.new_worktree_open {
                                                    let focus = this
                                                        .branch_popover.new_worktree_branch_input
                                                        .read(cx)
                                                        .focus_handle(cx);
                                                    window.focus(&focus, cx);
                                                }
                                                cx.notify();
                                            }))
                                            .child(crate::icons::render_icon(
                                                Icon::Plus,
                                                10.0 * icon_scale,
                                                theme.accent,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.accent)
                                                    .child("New"),
                                            ),
                                    ),
                            )
                            .when(self.branch_popover.new_worktree_open, |card| {
                                card.child(
                                    div()
                                        .w_full()
                                        .flex_shrink_0()
                                        .p(px(8.0))
                                        .my(px(2.0))
                                        .rounded(px(7.0))
                                        .bg(theme.row_alt_bg())
                                        .border_1()
                                        .border_color(border_color)
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .h(aera_ui::rem_px(28.0))
                                                .px(px(8.0))
                                                .rounded(px(5.0))
                                                .bg(theme.panel_bg())
                                                .border_1()
                                                .border_color(border_color)
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .child(self.branch_popover.new_worktree_branch_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .h(aera_ui::rem_px(28.0))
                                                .px(px(8.0))
                                                .rounded(px(5.0))
                                                .bg(theme.panel_bg())
                                                .border_1()
                                                .border_color(border_color)
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .child(self.branch_popover.new_worktree_base_input.clone()),
                                        )
                                        .when_some(self.branch_popover.worktree_error.clone(), |form, err| {
                                            form.child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .text_color(theme.diff_deleted_gutter)
                                                    .child(err),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_end()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .id("new-worktree-cancel")
                                                        .px(px(8.0))
                                                        .py(px(3.0))
                                                        .rounded(px(5.0))
                                                        .text_xs()
                                                        .text_color(theme.gutter_foreground)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|s| s.bg(theme.button_hover_bg()))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.branch_popover.new_worktree_open = false;
                                                            this.branch_popover.worktree_error = None;
                                                            cx.notify();
                                                        }))
                                                        .child("Cancel"),
                                                )
                                                .child(
                                                    div()
                                                        .id("new-worktree-create")
                                                        .px(px(10.0))
                                                        .py(px(3.0))
                                                        .rounded(px(5.0))
                                                        .bg(theme.accent.alpha(0.22))
                                                        .border_1()
                                                        .border_color(theme.accent.alpha(0.45))
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(theme.foreground)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|s| s.bg(theme.accent.alpha(0.32)))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            if !this.branch_popover.worktree_creating {
                                                                this.create_new_worktree(cx);
                                                            }
                                                        }))
                                                        .child(if self.branch_popover.worktree_creating {
                                                            "Creating..."
                                                        } else {
                                                            "Create"
                                                        }),
                                                ),
                                        ),
                                )
                            })
                            .children(worktrees.into_iter().enumerate().map(|(ix, wt)| {
                                let is_active_wt = current_repo_canon.is_some()
                                    && current_repo_canon == wt.canonical_path.as_ref();
                                let title = if wt.is_main {
                                    format!("{} (main)", wt.branch)
                                } else {
                                    wt.branch.clone()
                                };
                                let subtitle = wt.path.to_string_lossy().to_string();
                                let path_for_switch = wt.path.clone();
                                let path_for_remove = wt.path.clone();

                                div()
                                    .id(("worktree-row", ix))
                                    .group("worktree-row")
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(if is_active_wt {
                                        theme.row_selected_bg()
                                    } else {
                                        theme.panel_header_bg()
                                    })
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.row_hover_bg()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.switch_to_worktree(path_for_switch.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .child(crate::icons::render_icon(
                                                        if wt.is_main {
                                                            Icon::Files
                                                        } else {
                                                            Icon::GitBranch
                                                        },
                                                        13.0 * icon_scale,
                                                        if is_active_wt {
                                                            theme.accent
                                                        } else {
                                                            theme.gutter_foreground
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .whitespace_nowrap()
                                                            .child(title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(aera_ui::rem_px(10.5))
                                                            .text_color(theme.gutter_foreground)
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .whitespace_nowrap()
                                                            .child(subtitle),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(is_active_wt, |el| {
                                                el.child(crate::icons::render_icon(
                                                    Icon::Check,
                                                    13.0 * icon_scale,
                                                    theme.accent,
                                                ))
                                            })
                                            .when(!wt.is_main, |el| {
                                                el.child(
                                                    div()
                                                        .id(("remove-worktree", ix))
                                                        .w(aera_ui::rem_px(18.0))
                                                        .h(aera_ui::rem_px(18.0))
                                                        .rounded(px(4.0))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .opacity(0.0)
                                                        .group_hover("worktree-row", |s| {
                                                            s.opacity(0.8)
                                                        })
                                                        .hover(|s| {
                                                            s.bg(theme.button_hover_bg())
                                                                .opacity(1.0)
                                                        })
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.remove_worktree(
                                                                    path_for_remove.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(crate::icons::render_icon(
                                                            Icon::Close,
                                                            10.0 * icon_scale,
                                                            theme.gutter_foreground,
                                                        )),
                                                )
                                            }),
                                    )
                            }))
                            .when(!branches.is_empty(), |col| {
                                col.child(
                                    div()
                                        .w_full()
                                        .flex_shrink_0()
                                        .h(px(1.0))
                                        .my(px(4.0))
                                        .bg(border_color),
                                )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(2.0))
                                            .py(px(2.0))
                                            .text_size(aera_ui::rem_px(10.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(theme.gutter_foreground)
                                            .child(format!("BRANCHES ({})", branches.len())),
                                    )
                                    .children(branches.into_iter().enumerate().map(
                                        |(ix, branch)| {
                                            let is_current =
                                                branch == self.branch_popover.metadata.current_branch;
                                            let is_selected_target = matches!(
                                                &self.branch_popover.comparison_target,
                                                ComparisonTarget::Branch(b) if b == branch
                                            );
                                            let subtitle = if is_current {
                                                "Active checkout".to_string()
                                            } else {
                                                format!("Compare against {branch}")
                                            };
                                            let branch_label = branch.to_string();
                                            let target_branch =
                                                (!is_current).then(|| branch.to_string());

                                            div()
                                                .id(("branch-row", ix))
                                                .w_full()
                                                .flex_shrink_0()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(px(6.0))
                                                .bg(if is_selected_target {
                                                    theme.row_selected_bg()
                                                } else {
                                                    theme.panel_header_bg()
                                                })
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .cursor(CursorStyle::PointingHand)
                                                .hover(|s| s.bg(theme.row_hover_bg()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(ref target) = target_branch {
                                                        this.select_comparison_target(
                                                            ComparisonTarget::Branch(
                                                                target.clone(),
                                                            ),
                                                            cx,
                                                        );
                                                    } else {
                                                        this.select_comparison_target(
                                                            ComparisonTarget::WorkingTree,
                                                            cx,
                                                        );
                                                    }
                                                }))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .child(crate::icons::render_icon(
                                                                    Icon::GitBranch,
                                                                    13.0 * icon_scale,
                                                                    if is_selected_target
                                                                        || is_current
                                                                    {
                                                                        theme.accent
                                                                    } else {
                                                                        theme.gutter_foreground
                                                                    },
                                                                )),
                                                        )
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
                                                                        .child(branch_label),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(aera_ui::rem_px(10.5))
                                                                        .text_color(
                                                                            theme.gutter_foreground,
                                                                        )
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(subtitle),
                                                                ),
                                                        ),
                                                )
                                                .when(is_selected_target, |row| {
                                                    row.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .child(crate::icons::render_icon(
                                                                Icon::Check,
                                                                13.0 * icon_scale,
                                                                theme.accent,
                                                            )),
                                                    )
                                                })
                                        },
                                    ))
                            }),
                            )
                            .child(OverlayScrollbar::scroll(
                                "branch-popover-scrollbar",
                                self.branch_popover.scroll_handle.clone(),
                                theme.foreground.alpha(0.30).into(),
                            )),
                    ),
            )
    }
}
