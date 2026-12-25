use super::files_panel::git_status_color;
use super::*;

impl AeraApp {
    pub(super) fn toggle_changes_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.changes.search_open = !self.changes.search_open;
        if self.changes.search_open {
            let focus = self.changes.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.changes
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub(super) fn render_changes_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let active_files = if self.review_state.is_none()
            && let Some(commit_diff) = &self.commit_diff
        {
            &commit_diff.files
        } else {
            &self.changes.git_files
        };
        let file_count = active_files.len();
        let (total_additions, total_deletions) = active_files
            .iter()
            .fold((0usize, 0usize), |(adds, dels), f| {
                (adds + f.additions as usize, dels + f.deletions as usize)
            });

        let search_color = if self.changes.search_open {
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
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child(file_count.to_string()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("changes-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| this.reload_repo(cx)),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("changes-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_changes_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(total_additions > 0 || total_deletions > 0, |el| {
                        el.child(
                            div()
                                .pl_1()
                                .pr(aera_ui::rem_px(8.0))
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

    pub(super) fn render_changes_list(
        &self,
        panel_id: PanelId,
        selected: Option<usize>,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_commit_mode = self.review_state.is_none() && self.commit_diff.is_some();
        let active_files = if let Some(commit_diff) = self
            .commit_diff
            .as_ref()
            .filter(|_| self.review_state.is_none())
        {
            &commit_diff.files
        } else {
            &self.changes.git_files
        };

        let (is_query_empty, filtered_indices) = {
            let query = self.changes.search_input.read(cx).value().trim();
            if query.is_empty() {
                (true, None)
            } else {
                let indices: Vec<usize> = active_files
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, f)| {
                        crate::files::contains_ignore_case(&f.path, query).then_some(idx)
                    })
                    .collect();
                (false, Some(indices))
            }
        };
        let count = filtered_indices
            .as_ref()
            .map_or(active_files.len(), Vec::len);

        let border_color = theme.gutter_foreground.alpha(0.22);
        let search_bar = self.changes.search_open.then(|| {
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
                                .child(self.changes.search_input.clone()),
                        )
                        .child(
                            IconButton::new(
                                ("changes-search-close", panel_id.index()),
                                Icon::Close,
                                theme.fold_placeholder_foreground,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_changes_search(window, cx);
                                }),
                            )
                            .icon_size(11.0)
                            .frame(18.0, 18.0, 4.0),
                        ),
                )
        });

        let list_body = if count == 0 {
            let msg = if self.repo_root.is_none() {
                if self.is_in_conversations() {
                    "Conversations (no Git)"
                } else {
                    "Not a git repository"
                }
            } else if !is_query_empty {
                "No matching files"
            } else if is_commit_mode {
                "No changed files in commit"
            } else {
                "Working tree clean"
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
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    uniform_list(
                        ("changes-list", panel_id.index()),
                        count,
                        move |range, _window, cx| {
                            let app = app_entity.read(cx);
                            let files = if let Some(commit_diff) = app
                                .commit_diff
                                .as_ref()
                                .filter(|_| app.review_state.is_none())
                            {
                                &commit_diff.files
                            } else {
                                &app.changes.git_files
                            };
                            range
                                .filter_map(|row_idx| {
                                    let orig_idx = match &filtered_indices {
                                        Some(indices) => *indices.get(row_idx)?,
                                        None => row_idx,
                                    };
                                    let file = files.get(orig_idx)?;
                                    let is_selected = selected == Some(orig_idx);
                                    let hover_bg = theme.row_hover_bg();
                                    let row_bg = if is_selected {
                                        theme.row_selected_bg()
                                    } else {
                                        theme.panel_bg()
                                    };
                                    let badge_color = git_status_color(file.status, theme);
                                    let (dir_name, file_name): (Option<String>, gpui::SharedString) =
                                        match file.path.rsplit_once('/') {
                                            Some((dir, name)) if !dir.is_empty() => (
                                                Some(dir.to_string()),
                                                gpui::SharedString::from(name.to_string()),
                                            ),
                                            _ => (
                                                None,
                                                gpui::SharedString::from(Arc::clone(&file.path)),
                                            ),
                                        };
                                    let additions = file.additions;
                                    let deletions = file.deletions;
                                    let app_handle = app_entity.clone();

                                    Some(
                                        div().w_full().px(aera_ui::rem_px(4.0)).py(px(0.5)).child(
                                            div()
                                                .id(("change-row", row_idx))
                                                .h(aera_ui::rem_px(34.0))
                                                .w_full()
                                                .px(aera_ui::rem_px(6.0))
                                                .rounded(px(6.0))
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
                                                        .child(
                                                            div()
                                                                .w(px(12.0))
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .text_xs()
                                                                .font_weight(gpui::FontWeight::BOLD)
                                                                .text_color(badge_color)
                                                                .child(file.status.badge()),
                                                        )
                                                        .child(aera_file_icons::render_file_icon(
                                                            &file.path,
                                                            14.0,
                                                            theme.gutter_foreground,
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .justify_center()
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
                                                                        .child(file_name),
                                                                )
                                                                .when_some(dir_name, |col, dir| {
                                                                    col.child(
                                                                        div()
                                                                            .text_size(aera_ui::rem_px(10.5))
                                                                            .text_color(
                                                                                theme
                                                                                    .gutter_foreground,
                                                                            )
                                                                            .overflow_hidden()
                                                                            .text_ellipsis()
                                                                            .whitespace_nowrap()
                                                                            .child(dir),
                                                                    )
                                                                }),
                                                        ),
                                                )
                                                .when(additions > 0 || deletions > 0, |row| {
                                                    row.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .pr(aera_ui::rem_px(4.0))
                                                            .flex()
                                                            .items_center()
                                                            .gap_1p5()
                                                            .text_xs()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .when(additions > 0, |el| {
                                                                el.child(
                                                                    div()
                                                                        .text_color(
                                                                            theme.diff_added_gutter,
                                                                        )
                                                                        .child(format!("+{additions}")),
                                                                )
                                                            })
                                                            .when(deletions > 0, |el| {
                                                                el.child(
                                                                    div()
                                                                        .text_color(
                                                                            theme.diff_deleted_gutter,
                                                                        )
                                                                        .child(format!("-{deletions}")),
                                                                )
                                                            }),
                                                    )
                                                })
                                                .on_click(move |_, _, cx| {
                                                    app_handle.update(cx, |this, cx| {
                                                        this.workspace.select_item(panel_id, orig_idx);
                                                        if this.review_state.is_none()
                                                            && let Some(commit_diff) =
                                                                &this.commit_diff
                                                        {
                                                            if let Some(f) =
                                                                commit_diff.files.get(orig_idx)
                                                                && let Some(excerpt_idx) =
                                                                    commit_diff
                                                                        .multi_buffer
                                                                        .excerpts
                                                                        .iter()
                                                                        .position(|ex| {
                                                                            ex.file_path.as_ref()
                                                                                == f.path.as_ref()
                                                                        })
                                                            {
                                                                commit_diff.view.update(
                                                                    cx,
                                                                    |view, cx| {
                                                                        view.scroll_to_excerpt(
                                                                            excerpt_idx,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            }
                                                        } else if let Some(f) =
                                                            this.changes.git_files.get(orig_idx)
                                                        {
                                                            let p = Arc::clone(&f.path);
                                                            this.scroll_editors_to_file(&p, cx);
                                                        }
                                                        cx.notify();
                                                    });
                                                }),
                                        ),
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
                    ("changes-scrollbar", panel_id.index()),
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
