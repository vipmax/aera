use super::*;

impl AeraApp {
    pub(super) fn toggle_files_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.search_open = !self.files.search_open;
        if self.files.search_open {
            let focus = self.files.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.files.search_task = None;
            self.files
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            let _ = self.files.tree.set_search_query("");
        }
        cx.notify();
    }

    pub(super) fn spawn_load_file_dirs(&self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            return;
        }
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let root_gen = self.files.tree.root_generation();
        let root_dir = self.files.tree.root_dir().map(Path::to_path_buf);
        cx.spawn(async move |this, cx| {
            let loaded = if backend.is_remote() {
                backend.read_dirs_batch(dirs, root_dir).await
            } else {
                cx.background_executor()
                    .spawn(async move { load_directories_batch(dirs, root_dir.as_deref()) })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                app.files.tree.apply_loaded_dirs(root_gen, loaded);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn spawn_reload_file_dirs(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            self.files.reload_in_flight = false;
            self.files.reload_pending = false;
            return;
        }
        let Some(backend) = self.active_project_backend() else {
            self.files.reload_in_flight = false;
            self.files.reload_pending = false;
            return;
        };
        let root_gen = self.files.tree.root_generation();
        let reload_gen = self.files.tree.reload_generation();
        let root_dir = self.files.tree.root_dir().map(Path::to_path_buf);
        self.files.reload_in_flight = true;
        self.files.reload_pending = false;
        cx.spawn(async move |this, cx| {
            let loaded = if backend.is_remote() {
                backend.read_dirs_batch(dirs, root_dir).await
            } else {
                cx.background_executor()
                    .spawn(async move { load_directories_batch(dirs, root_dir.as_deref()) })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() == root_gen
                    && app.files.tree.reload_generation() == reload_gen
                {
                    app.files.reload_in_flight = false;
                }
                if app
                    .files
                    .tree
                    .apply_reloaded_dirs(root_gen, reload_gen, loaded)
                {
                    cx.notify();
                }
                if app.files.reload_pending && app.files.tree.root_generation() == root_gen {
                    app.files.reload_pending = false;
                    app.reload_files_tree(false, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn set_files_root(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.files.search_task = None;
        self.files.reload_in_flight = false;
        self.files.reload_pending = false;
        if let Some(root_to_load) = self.files.tree.set_root(dir) {
            self.spawn_load_file_dirs(vec![root_to_load], cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn set_remote_files_root(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.files.search_task = None;
        self.files.reload_in_flight = false;
        self.files.reload_pending = false;
        if let Some(root_to_load) = self.files.tree.set_remote_root(dir) {
            self.spawn_load_file_dirs(vec![root_to_load], cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn toggle_files_dir(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(dir_to_load) = self.files.tree.toggle_expand(path) {
            self.spawn_load_file_dirs(vec![dir_to_load], cx);
        }
        cx.notify();
    }

    pub(super) fn reload_files_tree(&mut self, ensure_root_expanded: bool, cx: &mut Context<Self>) {
        if !ensure_root_expanded && self.files.reload_in_flight {
            self.files.reload_pending = true;
            return;
        }
        let dirs = self.files.tree.prepare_reload(ensure_root_expanded);
        self.spawn_reload_file_dirs(dirs, cx);

        if let Some(req) = self.files.tree.refresh_search_request() {
            let root_gen = self.files.tree.root_generation();
            self.spawn_files_search(root_gen, req, false, cx);
        }
        if ensure_root_expanded {
            cx.notify();
        }
    }

    pub(super) fn update_files_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(req) = self.files.tree.set_search_query(query) {
            let root_gen = self.files.tree.root_generation();
            cx.notify();
            self.spawn_files_search(root_gen, req, true, cx);
        } else {
            self.files.search_task = None;
            cx.notify();
        }
    }

    pub(super) fn spawn_files_search(
        &mut self,
        root_gen: u64,
        req: FileSearchRequest,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        self.files.search_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
            let search_gen = req.search_gen;
            let result = if backend.is_remote() {
                backend.search_files(req).await
            } else {
                cx.background_executor()
                    .spawn(async move {
                        search_project_files(&req.root_dir, &req.query_lower, &req.cached_dirs)
                    })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                app.files
                    .tree
                    .apply_search_result(root_gen, search_gen, result);
                cx.notify();
            });
        }));
    }

    pub(super) fn open_file_context_menu(
        &mut self,
        full_path: PathBuf,
        rel_path: String,
        is_dir: bool,
        is_markdown: bool,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.context_menu = None;
        self.projects_panel.context_menu = None;
        let is_local = self.active_remote_project.is_none();
        if is_dir && !is_local {
            self.file_context_menu = None;
            cx.notify();
            return;
        }
        self.file_context_menu = Some(FileContextMenuState {
            full_path,
            rel_path,
            is_dir,
            is_markdown,
            is_local,
            position,
        });
        cx.notify();
    }

    pub(super) fn close_file_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.file_context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_files_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let root_label = self.files.tree.root_name().unwrap_or("").to_string();
        let can_collapse = self.files.tree.can_collapse_all();
        let search_color = if self.files.search_open {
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
                    .flex_1()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(11.0))
                    .text_color(theme.gutter_foreground.alpha(0.8))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(root_label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(can_collapse, |actions| {
                        actions.child(
                            IconButton::new(
                                ("files-collapse-all", panel_id.index()),
                                Icon::CollapseAll,
                                theme.gutter_foreground,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.files.tree.collapse_all();
                                    cx.notify();
                                }),
                            )
                            .icon_size(13.0)
                            .frame(22.0, 22.0, 5.0),
                        )
                    })
                    .child(
                        IconButton::new(
                            ("files-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.reload_files_tree(true, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("files-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_files_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    ),
            )
    }

    pub(super) fn render_files_search_bar(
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
                            .child(self.files.search_input.clone()),
                    )
                    .child(
                        IconButton::new(
                            ("files-search-close", panel_id.index()),
                            Icon::Close,
                            theme.fold_placeholder_foreground,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_files_search(window, cx);
                            }),
                        )
                        .icon_size(11.0)
                        .frame(18.0, 18.0, 4.0),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_files_tree(
        &self,
        panel_id: PanelId,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let search_bar = self
            .files
            .search_open
            .then(|| self.render_files_search_bar(panel_id, cx));
        let snapshot = self.files.tree.visible_snapshot();
        let is_searching = !self.files.tree.search_query().trim().is_empty();

        let list_body = if snapshot.is_empty() {
            render_files_empty_state(self.files.tree.root_dir().is_none(), is_searching, theme)
        } else {
            let count = snapshot.len();
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();
            let git_status_map: HashMap<Arc<str>, GitChangeStatus> = self
                .changes
                .git_files
                .iter()
                .map(|f| (Arc::clone(&f.path), f.status))
                .collect();
            let open_file_paths: HashSet<Arc<str>> = self
                .multi_buffer
                .excerpts
                .iter()
                .map(|e| Arc::clone(&e.file_path))
                .collect();
            let previewed_file_paths: HashSet<String> = PanelId::ALL
                .into_iter()
                .filter(|&id| {
                    self.workspace.panel(id).visible
                        && self.workspace.panel(id).content == Some(PanelContent::Editor)
                })
                .filter_map(|id| self.slots[id.index()].markdown_preview.as_ref())
                .map(|p| p.rel_path.clone())
                .collect();
            let selected_file_path = self.files.tree.selected_file_path.clone();
            let repo_root = self.repo_root.clone();
            let canonical_repo_root = self.canonical_repo_root.clone();
            let repo_path_mode = self
                .files
                .tree
                .repo_path_mode(repo_root.as_deref(), canonical_repo_root.as_deref());

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    uniform_list(
                        ("files-tree", panel_id.index()),
                        count,
                        move |range, _window, _cx| {
                            range
                                .filter_map(|row_idx| {
                                    let row = *snapshot.rows().get(row_idx)?;
                                    let entry = snapshot.entry(row.entry)?;
                                    let is_dir = row.is_directory();
                                    let rel_path = if is_dir {
                                        RowRelPath::None
                                    } else {
                                        match &repo_path_mode {
                                            RepoPathMode::TreeRelative => {
                                                RowRelPath::Shared(Arc::clone(&entry.relative_path))
                                            }
                                            RepoPathMode::Prefix(prefix) => {
                                                if entry.relative_path.is_empty() {
                                                    RowRelPath::Shared(Arc::clone(prefix))
                                                } else {
                                                    RowRelPath::Owned(format!(
                                                        "{prefix}/{}",
                                                        entry.relative_path
                                                    ))
                                                }
                                            }
                                            RepoPathMode::StripFromFullPath => {
                                                match repo_relative_path(
                                                    entry.full_path.as_ref(),
                                                    entry.relative_path.as_ref(),
                                                    repo_root.as_deref(),
                                                    canonical_repo_root.as_deref(),
                                                ) {
                                                    std::borrow::Cow::Borrowed(_) => {
                                                        RowRelPath::Shared(Arc::clone(
                                                            &entry.relative_path,
                                                        ))
                                                    }
                                                    std::borrow::Cow::Owned(s) => {
                                                        RowRelPath::Owned(s)
                                                    }
                                                }
                                            }
                                        }
                                    };
                                    let rel_str = rel_path.as_str();
                                    let git_status = if is_dir {
                                        None
                                    } else {
                                        git_status_map.get(rel_str).copied()
                                    };
                                    let is_open = !is_dir && open_file_paths.contains(rel_str);
                                    let is_previewed =
                                        !is_dir && previewed_file_paths.contains(rel_str);
                                    let is_selected =
                                        !is_dir && selected_file_path.as_deref() == Some(rel_str);
                                    Some(render_file_tree_row(
                                        panel_id,
                                        row_idx,
                                        row,
                                        entry,
                                        rel_path,
                                        FileRowVisuals {
                                            git_status,
                                            is_open,
                                            is_previewed,
                                            is_selected,
                                            is_searching,
                                        },
                                        theme,
                                        app_entity.clone(),
                                    ))
                                })
                                .collect()
                        },
                    )
                    .h_full()
                    .w_full()
                    .track_scroll(scroll_handle),
                )
                .child(OverlayScrollbar::uniform(
                    ("files-scrollbar", panel_id.index()),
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

enum RowRelPath {
    None,
    Shared(Arc<str>),
    Owned(String),
}

impl RowRelPath {
    #[inline]
    fn as_str(&self) -> &str {
        match self {
            Self::None => "",
            Self::Shared(s) => s.as_ref(),
            Self::Owned(s) => s.as_str(),
        }
    }

    fn into_shared(self) -> Arc<str> {
        match self {
            Self::None => Arc::from(""),
            Self::Shared(s) => s,
            Self::Owned(s) => Arc::from(s.as_str()),
        }
    }
}

#[derive(Clone, Copy)]
struct FileRowVisuals {
    git_status: Option<GitChangeStatus>,
    is_open: bool,
    is_previewed: bool,
    is_selected: bool,
    is_searching: bool,
}

fn render_files_empty_state(no_root: bool, is_searching: bool, theme: &Theme) -> gpui::AnyElement {
    let msg = if no_root {
        "No project open"
    } else if is_searching {
        "No matching files"
    } else {
        "Empty directory"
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
}

pub(super) fn git_status_color(status: GitChangeStatus, theme: &Theme) -> gpui::Rgba {
    match status {
        GitChangeStatus::Added => theme.diff_added_gutter,
        GitChangeStatus::Deleted => theme.diff_deleted_gutter,
        GitChangeStatus::Modified | GitChangeStatus::Renamed => theme.diff_modified_gutter,
    }
}

fn render_file_row_badges(visuals: FileRowVisuals, theme: &Theme) -> gpui::Div {
    div()
        .flex_shrink_0()
        .pr(px(4.0))
        .flex()
        .items_center()
        .gap_1p5()
        .when(visuals.is_open, |trailing| {
            trailing.child(div().size(px(5.0)).rounded_full().bg(theme.accent))
        })
        .when_some(visuals.git_status, |trailing, status| {
            let badge_color = git_status_color(status, theme);
            trailing.child(
                div()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .bg(badge_color.alpha(0.14))
                    .text_size(aera_ui::rem_px(10.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(badge_color)
                    .child(status.badge()),
            )
        })
}

fn render_file_row_label(
    name: gpui::SharedString,
    search_parent: Option<String>,
    name_weight: gpui::FontWeight,
    name_color: gpui::Rgba,
    theme: &Theme,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .font_weight(name_weight)
                .text_color(name_color)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name),
        )
        .when_some(search_parent, |el, parent| {
            el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(10.5))
                    .text_color(theme.gutter_foreground.alpha(0.75))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(parent),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn render_file_tree_row(
    panel_id: PanelId,
    row_idx: usize,
    row: VisibleFileRow,
    entry: &FileEntry,
    rel_path: RowRelPath,
    visuals: FileRowVisuals,
    theme: &'static Theme,
    app_handle: Entity<AeraApp>,
) -> gpui::Div {
    let hover_bg = theme.row_hover_bg();
    let row_bg = if visuals.is_selected {
        theme.row_selected_bg()
    } else {
        theme.panel_bg()
    };
    let indent_px = f32::from(row.level.min(32)) * 14.0;
    let is_dir = row.is_directory();
    let row_icon: gpui::AnyElement = if is_dir {
        let icon = if row.is_expanded() {
            Icon::FolderOpen
        } else {
            Icon::Folder
        };
        crate::icons::render_icon(icon, 14.0, theme.accent.alpha(0.85)).into_any_element()
    } else {
        aera_file_icons::render_file_icon(&entry.name, 14.0, theme.gutter_foreground)
    };
    let name_color = if !is_dir && let Some(status) = visuals.git_status {
        git_status_color(status, theme)
    } else {
        theme.foreground
    };
    let name_weight = if (is_dir && row.level == 0) || visuals.is_selected {
        gpui::FontWeight::SEMIBOLD
    } else {
        gpui::FontWeight::NORMAL
    };
    let search_parent = visuals
        .is_searching
        .then(|| {
            entry
                .relative_path
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_string())
                .filter(|dir| !dir.is_empty())
        })
        .flatten();
    let full_path = Arc::clone(&entry.full_path);
    let name = gpui::SharedString::from(Arc::clone(&entry.name));
    let can_preview_md = !is_dir && is_markdown_path(&entry.name);
    let (md_rel_path, ctx_rel_path, click_rel_path) = if is_dir {
        (None, Arc::clone(&entry.relative_path), rel_path)
    } else {
        let shared = rel_path.into_shared();
        let md = can_preview_md.then(|| Arc::clone(&shared));
        (md, Arc::clone(&shared), RowRelPath::Shared(shared))
    };
    let row_item_id = panel_id.index() * 100_000 + row_idx;

    div().w_full().px(px(4.0)).child(
        div()
            .id(("file-tree-row", row_item_id))
            .h(aera_ui::rem_px(26.0))
            .w_full()
            .px(px(6.0))
            .rounded(px(5.0))
            .bg(row_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(indent_px > 0.0, |el| {
                        el.child(div().w(px(indent_px)).flex_shrink_0())
                    })
                    .child(row_icon)
                    .child(render_file_row_label(
                        name,
                        search_parent,
                        name_weight,
                        name_color,
                        theme,
                    )),
            )
            .when(
                can_preview_md || (!is_dir && (visuals.is_open || visuals.git_status.is_some())),
                |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(md_rel_path.as_ref(), |trailing, preview_rel_path| {
                                let preview_app = app_handle.clone();
                                let preview_full_path = Arc::clone(&full_path);
                                let preview_rel_path = Arc::clone(preview_rel_path);
                                let preview_selector =
                                    format!("file-tree-preview-{preview_rel_path}");
                                let eye_color = if visuals.is_previewed {
                                    theme.accent
                                } else {
                                    theme.gutter_foreground.alpha(0.75)
                                };
                                trailing.child(
                                    div()
                                        .flex_shrink_0()
                                        .debug_selector(move || preview_selector.clone())
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            IconButton::new(
                                                ("file-tree-preview", row_item_id),
                                                Icon::Eye,
                                                eye_color,
                                                theme,
                                                move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    preview_app.update(cx, |this, cx| {
                                                        this.close_file_context_menu(cx);
                                                        this.open_markdown_preview(
                                                            preview_full_path.to_path_buf(),
                                                            preview_rel_path.to_string(),
                                                            cx,
                                                        );
                                                    });
                                                },
                                            )
                                            .icon_size(13.0)
                                            .frame(20.0, 20.0, 4.0)
                                            .tooltip("Preview Markdown", theme),
                                        ),
                                )
                            })
                            .when(
                                !is_dir && (visuals.is_open || visuals.git_status.is_some()),
                                |trailing| trailing.child(render_file_row_badges(visuals, theme)),
                            ),
                    )
                },
            )
            .on_mouse_down(MouseButton::Right, {
                let ctx_app = app_handle.clone();
                let ctx_full_path = Arc::clone(&full_path);
                move |ev, _, cx| {
                    cx.stop_propagation();
                    ctx_app.update(cx, |this, cx| {
                        this.open_file_context_menu(
                            ctx_full_path.to_path_buf(),
                            ctx_rel_path.to_string(),
                            is_dir,
                            can_preview_md,
                            ev.position,
                            cx,
                        );
                    });
                }
            })
            .on_click(move |_, _, cx| {
                app_handle.update(cx, |this, cx| {
                    this.close_file_context_menu(cx);
                    if is_dir {
                        this.toggle_files_dir(full_path.as_ref(), cx);
                    } else {
                        this.open_file_in_multibuffer(
                            full_path.as_ref(),
                            click_rel_path.as_str(),
                            cx,
                        );
                    }
                });
            }),
    )
}
