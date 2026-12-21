use super::*;

impl AeraApp {
    pub(super) fn open_review_diffs(
        &mut self,
        ev: &aera_agent_chat::ReviewDiffsRequested,
        cx: &mut Context<Self>,
    ) {
        if ev.is_live_update {
            let matches_open = self
                .review_state
                .as_ref()
                .is_some_and(|r| ev.turn_key.is_some() && r.turn_key == ev.turn_key);
            if !matches_open {
                return;
            }
            if ev.raw_patch.as_deref().is_none_or(|p| p.trim().is_empty()) && ev.diffs.is_empty() {
                self.review_state = None;
                cx.notify();
                return;
            }
        }

        if !ev.is_live_update {
            self.clear_all_markdown_previews(cx);
        }
        let diffs = &ev.diffs;
        let raw_patch = ev.raw_patch.as_deref();
        let focus_path = ev.focus_path.as_deref();

        let (dm, file_count, additions, deletions) =
            if let Some(patch) = raw_patch.filter(|p| !p.trim().is_empty()) {
                let (mb, files) =
                    crate::git::parse_diff_bytes(patch.as_bytes(), &HashSet::new(), false);
                let count = files.len();
                if count > 0 {
                    let adds = files.iter().map(|f| f.additions as usize).sum();
                    let dels = files.iter().map(|f| f.deletions as usize).sum();
                    (Arc::new(DisplayMap::new(mb)), count, adds, dels)
                } else if !diffs.is_empty() {
                    let (dm, adds, dels) = aera_agent_chat::build_review_display_map(diffs);
                    let count = dm
                        .multi_buffer
                        .excerpts
                        .iter()
                        .filter(|ex| ex.is_file_start)
                        .count();
                    (dm, count, adds, dels)
                } else {
                    return;
                }
            } else if !diffs.is_empty() {
                let (dm, adds, dels) = aera_agent_chat::build_review_display_map(diffs);
                let count = dm
                    .multi_buffer
                    .excerpts
                    .iter()
                    .filter(|ex| ex.is_file_start)
                    .count();
                (dm, count, adds, dels)
            } else {
                return;
            };

        let target_excerpt = focus_path.and_then(|target| {
            let norm = target.trim().trim_start_matches("./");
            dm.multi_buffer
                .excerpts
                .iter()
                .position(|ex| ex.file_path.as_ref() == norm || ex.file_path.as_ref() == target)
                .or_else(|| {
                    dm.multi_buffer.excerpts.iter().position(|ex| {
                        norm.ends_with(&format!("/{}", ex.file_path))
                            || ex.file_path.ends_with(&format!("/{norm}"))
                    })
                })
        });

        let reuse_existing = self
            .review_state
            .as_ref()
            .is_some_and(|r| ev.turn_key.is_some() && r.turn_key == ev.turn_key);

        if reuse_existing && let Some(review) = self.review_state.as_mut() {
            review.view.update(cx, |v, cx| {
                v.update_display_map_preserving_state(dm, cx);
                if let Some(excerpt_idx) = target_excerpt {
                    v.scroll_to_excerpt(excerpt_idx, cx);
                }
            });
            review.file_count = file_count;
            review.additions = additions;
            review.deletions = deletions;
            if ev.turn_label.is_some() {
                review.turn_label.clone_from(&ev.turn_label);
            }
            if ev.is_live_update {
                cx.notify();
                return;
            }
        } else {
            let theme = self.multibuffer_theme.clone();
            let view = cx.new(|cx| {
                MultiBufferView::new(dm, theme, cx)
                    .with_inline_quote_enabled(true)
                    .with_file_icon_painter(Some(Arc::new(aera_file_icons::paint_file_icon)))
            });
            if let Some(excerpt_idx) = target_excerpt {
                view.update(cx, |v, cx| v.scroll_to_excerpt(excerpt_idx, cx));
            }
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
            self.review_state = Some(ReviewState {
                view,
                file_count,
                additions,
                deletions,
                turn_key: ev.turn_key,
                turn_label: ev.turn_label.clone(),
            });
        }

        let existing_editor = PanelId::ALL
            .into_iter()
            .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Editor));

        if let Some(id) = existing_editor {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
        } else {
            let target = if self.workspace.panel(PanelId::Right).content.is_none() {
                PanelId::Right
            } else if self.workspace.panel(PanelId::Center).content.is_none() {
                PanelId::Center
            } else {
                PanelId::Right
            };
            self.select_panel_content(target, PanelContent::Editor, cx);
            if !self.workspace.panel(target).visible {
                self.workspace.toggle(target);
            }
            self.workspace.save();
        }
        cx.notify();
    }

    pub(super) fn render_review_header_extra(
        &self,
        panel_id: PanelId,
        review: &ReviewState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all_collapsed = review.view.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            self.theme.accent
        } else {
            self.theme.gutter_foreground
        };
        let changes_label = if review.file_count == 1 {
            "1 change".to_string()
        } else {
            format!("{} changes", review.file_count)
        };
        let review_view = review.view.clone();
        let theme = self.theme;
        let additions = review.additions;
        let deletions = review.deletions;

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
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.gutter_foreground)
                            .whitespace_nowrap()
                            .child(changes_label),
                    )
                    .child(
                        div()
                            .id(("close-review-pill", panel_id.index()))
                            .flex_shrink_0()
                            .h(px(22.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(theme.foreground.alpha(0.08))
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.foreground.alpha(0.10)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.review_state = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.0))
                                    .text_color(theme.gutter_foreground)
                                    .child("Read-Only"),
                            )
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.5))
                                    .text_color(theme.gutter_foreground)
                                    .child("×"),
                            ),
                    )
                    .when_some(review.turn_label.as_ref(), |el, label| {
                        el.child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(theme.gutter_foreground.alpha(0.75))
                                        .whitespace_nowrap()
                                        .child("turn"),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_color(theme.foreground.alpha(0.78))
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(label.clone()),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        IconButton::new(
                            ("collapse-all-review", panel_id.index()),
                            Icon::ChevronsUpDown,
                            collapse_btn_color,
                            theme,
                            move |_, _, cx| {
                                review_view.update(cx, MultiBufferView::toggle_collapse_all);
                            },
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(additions > 0 || deletions > 0, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{additions}")),
                                    )
                                })
                                .when(deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }

    pub(super) fn render_commit_header_extra(
        &self,
        panel_id: PanelId,
        commit_diff: &CommitDiffState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all_collapsed = commit_diff.view.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            self.theme.accent
        } else {
            self.theme.gutter_foreground
        };
        let file_count = commit_diff.files.len();
        let changes_label = if file_count == 1 {
            "1 change".to_string()
        } else {
            format!("{file_count} changes")
        };
        let commit_view = commit_diff.view.clone();
        let theme = self.theme;
        let additions = commit_diff.additions;
        let deletions = commit_diff.deletions;

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.gutter_foreground)
                            .whitespace_nowrap()
                            .child(changes_label),
                    )
                    .child(
                        div()
                            .id(("close-commit-diff-pill", panel_id.index()))
                            .h(px(22.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(theme.foreground.alpha(0.08))
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.foreground.alpha(0.10)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_working_changes(cx);
                            }))
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.0))
                                    .text_color(theme.gutter_foreground)
                                    .child("Read-Only"),
                            )
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.5))
                                    .text_color(theme.gutter_foreground)
                                    .child("×"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        IconButton::new(
                            ("collapse-all-commit", panel_id.index()),
                            Icon::ChevronsUpDown,
                            collapse_btn_color,
                            theme,
                            move |_, _, cx| {
                                commit_view.update(cx, MultiBufferView::toggle_collapse_all);
                            },
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(additions > 0 || deletions > 0, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{additions}")),
                                    )
                                })
                                .when(deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }
}
