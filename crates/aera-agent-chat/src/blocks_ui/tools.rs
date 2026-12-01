use super::*;

impl ChatView {
    pub(super) fn render_tool_group(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = item.expanded;
        let is_active = self.model.is_tool_group_active(item.group_id);
        let display_title = tool_group_display_title(item.tool_title(), is_active);
        let header_content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .ml(px(-3.))
                    .flex_shrink_0()
                    .child(self.render_chevron(expanded)),
            )
            .child(
                div()
                    .min_w_0()
                    .font(aera_ui::monospace_font())
                    .text_size(px(12.))
                    .text_color(if is_active {
                        self.theme.muted
                    } else {
                        self.theme.dim
                    })
                    .truncate()
                    .child(display_title),
            );
        let header_el: AnyElement = if is_active {
            header_content
                .with_animation(
                    ("tool-group-pulse", item.id),
                    Animation::new(Duration::from_millis(AURA_BREATHE_DURATION_MS))
                        .repeat_synced()
                        .with_easing(pulsating_between(0.0, 1.0)),
                    |el, t| el.opacity(0.35 + 0.60 * t),
                )
                .into_any_element()
        } else {
            header_content.into_any_element()
        };
        div()
            .id(("tg", item.id))
            .w_full()
            .h(px(22.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_expanded(idx, cx);
            }))
            .child(header_el)
            .into_any_element()
    }

    pub(super) fn render_tool_call(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tool) = item.as_tool_call() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let expanded = item.expanded;
        let indented = item.group_id > 0;
        let (badge_bg, badge_fg) = match tool.badge {
            ToolBadge::Read => (t.success_bg, t.success),
            ToolBadge::Search => (t.info_bg, t.info),
            ToolBadge::Edit => (t.accent_tint_bg, t.accent),
            ToolBadge::Think => (t.control, t.muted),
            _ => (t.purple_bg, t.purple),
        };
        let hover_bg = t.hover;
        let pill_icon_svg = tool_pill_icon_svg(tool.badge);
        let has_diffs = !tool.diffs.is_empty();
        let has_body = has_diffs || !tool.detail.is_empty();
        let (added_lines, deleted_lines) =
            tool.diffs.iter().fold((0usize, 0usize), |(a, d), diff| {
                (a + diff.added_lines, d + diff.deleted_lines)
            });
        let header_title = if has_diffs {
            single_line_header(&diff_header_label(&tool.diffs, &tool.title))
        } else {
            single_line_header(&tool.title)
        };

        div()
            .id(("tc", item.id))
            .w_full()
            .when(indented, |d| d.pl(px(10.)))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .id(("tc-hdr", item.id))
                            .w_full()
                            .rounded(px(6.))
                            .px(px(2.))
                            .py(px(1.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_expanded(idx, cx);
                            }))
                            .child(
                                div()
                                    .w(px(68.))
                                    .h(px(19.))
                                    .px(px(6.))
                                    .flex_shrink_0()
                                    .rounded(px(5.))
                                    .bg(badge_bg)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        svg()
                                            .data(pill_icon_svg)
                                            .size(px(11.))
                                            .flex_shrink_0()
                                            .text_color(badge_fg),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(badge_fg)
                                            .truncate()
                                            .child(tool.badge.as_str()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font(aera_ui::monospace_font())
                                    .text_size(px(12.))
                                    .when(has_diffs, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .text_color(if has_diffs { t.fg } else { t.muted })
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(header_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .when(added_lines > 0 || deleted_lines > 0, |d| {
                                        let diffs_for_review = tool.diffs.clone();
                                        let tool_turn_id = item.turn_id;
                                        d.child(
                                            div()
                                                .id(("tc-review", item.id))
                                                .px(px(4.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg))
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let turn_label = this
                                                        .model
                                                        .preceding_user_turn_text(tool_turn_id);
                                                    cx.emit(ReviewDiffsRequested {
                                                        diffs: diffs_for_review.clone(),
                                                        raw_patch: None,
                                                        focus_path: None,
                                                        turn_label,
                                                        turn_key: None,
                                                        is_live_update: false,
                                                    });
                                                }))
                                                .when(added_lines > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .font(aera_ui::monospace_font())
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(
                                                                self.render_cache
                                                                    .tool_mb_theme
                                                                    .fg_added,
                                                            )
                                                            .child(format!("+{added_lines}")),
                                                    )
                                                })
                                                .when(deleted_lines > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .font(aera_ui::monospace_font())
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(
                                                                self.render_cache
                                                                    .tool_mb_theme
                                                                    .fg_deleted,
                                                            )
                                                            .child(format!("-{deleted_lines}")),
                                                    )
                                                }),
                                        )
                                    })
                                    .when(has_body, |d| d.child(self.render_chevron(expanded))),
                            ),
                    )
                    .when(expanded && has_body, |d| {
                        if tool.badge == ToolBadge::Think && !has_diffs {
                            d.child(self.render_thought_detail(&tool.detail))
                        } else {
                            d.child(self.render_tool_multibuffer(item, cx))
                        }
                    }),
            )
            .into_any_element()
    }

    fn render_thought_detail(&self, detail: &str) -> AnyElement {
        div()
            .w_full()
            .px(px(2.))
            .py(px(4.))
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(self.theme.muted)
            .child(detail.to_string())
            .into_any_element()
    }

    pub(super) fn render_thought(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(thought) = item.as_thought() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let expanded = item.expanded;
        let has_body = !thought.detail.is_empty();
        let header_title = if thought.title.as_ref() == "Thought Process" && has_body {
            single_line_header(&thought.detail)
        } else {
            single_line_header(&thought.title)
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .id(("th-hdr", item.id))
                    .w_full()
                    .rounded(px(6.))
                    .px(px(2.))
                    .py(px(1.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_expanded(idx, cx);
                    }))
                    .child(
                        div()
                            .w(px(68.))
                            .h(px(19.))
                            .px(px(6.))
                            .flex_shrink_0()
                            .rounded(px(5.))
                            .bg(t.control)
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                svg()
                                    .data(THINK_PILL_ICON_SVG)
                                    .size(px(11.))
                                    .flex_shrink_0()
                                    .text_color(t.muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.muted)
                                    .truncate()
                                    .child("Think"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font(aera_ui::monospace_font())
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .whitespace_nowrap()
                            .truncate()
                            .child(header_title),
                    )
                    .when(has_body, |d| d.child(self.render_chevron(expanded))),
            )
            .when(expanded && has_body, |d| {
                d.child(self.render_thought_detail(&thought.detail))
            })
            .into_any_element()
    }

    pub(super) fn render_edited_files_card(
        &self,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(summary) = item.as_edited_files() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let item_id = item.id;
        let is_live_streaming = self.model.active_streaming_turn_id() == Some(item.turn_id);
        let is_reverting = self.turn_diff.reverting_item_ids.contains(&item_id);
        let is_reverted = summary.is_reverted || summary.checkpoint_reverted;
        let show_revert_btn =
            self.turn_diff.backend.is_some() && !is_live_streaming && summary.can_undo_or_redo();
        let show_review_btn = !summary.files.is_empty();
        let total_additions = summary.total_additions();
        let total_deletions = summary.total_deletions();
        let show_header_stats = !is_reverted && (total_additions > 0 || total_deletions > 0);

        let card_bg = t.bg.blend(t.accent.alpha(0.06));
        let btn_bg = t.bg.blend(t.fg.alpha(0.06));
        let btn_hover = t.bg.blend(t.fg.alpha(0.12));
        let row_hover = t.fg.alpha(0.05);
        let divider_bg = t.fg.alpha(0.08);

        let fg_added: Hsla = self.render_cache.tool_mb_theme.fg_added.into();
        let fg_deleted: Hsla = self.render_cache.tool_mb_theme.fg_deleted.into();
        let revert_label = if is_reverting {
            if is_reverted {
                "Redoing..."
            } else {
                "Undoing..."
            }
        } else if is_reverted {
            "Redo"
        } else {
            "Undo"
        };
        let revert_color = if is_reverting {
            t.muted
        } else if is_reverted {
            t.info
        } else {
            fg_deleted
        };

        let mut card = div()
            .id(("edited-files-card", item_id))
            .w_full()
            .rounded(px(10.))
            .bg(card_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_reverted { t.muted } else { t.fg })
                            .truncate()
                            .child(summary.display_title()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(show_revert_btn, |d| {
                                d.child(
                                    div()
                                        .id(("ef-revert", item_id))
                                        .h(px(24.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .bg(btn_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(!is_reverting, |btn| {
                                            btn.cursor_pointer().hover(move |s| s.bg(btn_hover))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_revert_edited_files(item_id, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(revert_color)
                                                .child(revert_label),
                                        ),
                                )
                            })
                            .when(show_review_btn, |d| {
                                d.child(
                                    div()
                                        .id(("ef-review", item_id))
                                        .h(px(24.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .bg(btn_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(btn_hover))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.review_edited_files(item_id, None, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.fg)
                                                .child("Review"),
                                        ),
                                )
                            })
                            .when(show_header_stats, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .when(total_additions > 0, |el| {
                                            el.child(
                                                div()
                                                    .font(aera_ui::monospace_font())
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(fg_added)
                                                    .child(format!("+{total_additions}")),
                                            )
                                        })
                                        .when(total_deletions > 0, |el| {
                                            el.child(
                                                div()
                                                    .font(aera_ui::monospace_font())
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(fg_deleted)
                                                    .child(format!("-{total_deletions}")),
                                            )
                                        }),
                                )
                            }),
                    ),
            );

        if !summary.files.is_empty() {
            card = card.child(div().h(px(1.)).mx(px(10.)).bg(divider_bg));
            let mut rows = div()
                .w_full()
                .px(px(4.))
                .py(px(4.))
                .flex()
                .flex_col()
                .gap(px(2.));
            for (file_ix, file) in summary.files.iter().enumerate() {
                let filename = file.filename().to_string();
                let dir = file.directory();
                let file_path = file.path.clone();
                let file_icon = self
                    .turn_diff
                    .file_icon_renderer
                    .as_ref()
                    .map(|render_icon| {
                        render_icon(
                            &file.path,
                            13.0,
                            if is_reverted { t.muted } else { t.dim }.into(),
                        )
                    });
                let show_row_stats = !is_reverted && (file.additions > 0 || file.deletions > 0);
                let row_id = SharedString::from(format!("ef-row-{item_id}-{file_ix}"));

                rows = rows.child(
                    div()
                        .id(row_id)
                        .w_full()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(row_hover))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.review_edited_files(item_id, Some(file_path.clone()), cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .when_some(file_icon, gpui::ParentElement::child)
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font(aera_ui::monospace_font())
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_reverted { t.muted } else { t.fg })
                                        .whitespace_nowrap()
                                        .child(filename),
                                )
                                .when(!dir.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font(aera_ui::monospace_font())
                                            .text_size(px(11.5))
                                            .text_color(t.muted)
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(dir),
                                    )
                                }),
                        )
                        .when(show_row_stats, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .when(file.additions > 0, |el| {
                                        el.child(
                                            div()
                                                .font(aera_ui::monospace_font())
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg_added)
                                                .child(format!("+{}", file.additions)),
                                        )
                                    })
                                    .when(file.deletions > 0, |el| {
                                        el.child(
                                            div()
                                                .font(aera_ui::monospace_font())
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg_deleted)
                                                .child(format!("-{}", file.deletions)),
                                        )
                                    }),
                            )
                        }),
                );
            }
            card = card.child(rows);
        }

        card.into_any_element()
    }
}

pub(super) fn single_line_header(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(256));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.len() >= 256 {
            break;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn tool_group_display_title(tool_title: &str, is_active: bool) -> String {
    if is_active {
        if let Some(rest) = tool_title.strip_prefix("worked ") {
            return format!("working {rest}");
        }
        if tool_title == "worked" {
            return "working".to_string();
        }
    } else if let Some(rest) = tool_title.strip_prefix("working ") {
        return format!("worked {rest}");
    } else if tool_title == "working" {
        return "worked".to_string();
    }
    tool_title.to_string()
}

pub(super) fn tool_pill_icon_svg(badge: ToolBadge) -> &'static [u8] {
    match badge {
        ToolBadge::Read => READ_PILL_ICON_SVG,
        ToolBadge::Search => SEARCH_PILL_ICON_SVG,
        ToolBadge::Edit => EDIT_PILL_ICON_SVG,
        ToolBadge::Think => THINK_PILL_ICON_SVG,
        _ => RUN_PILL_ICON_SVG,
    }
}

impl ChatView {
    pub(super) fn render_image_block(
        &self,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(img_blk) = item.as_image() else {
            return div().into_any_element();
        };
        let Some(image) = &img_blk.image else {
            return div().into_any_element();
        };
        let item_id = item.id;
        let (w, h) = img_blk.size.unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
        let (base_w, base_h) = fit_inline_image_size(w, h);
        let avail_w = self.inline_image_avail_width();
        let (min_z, max_z) = compute_inline_zoom_bounds(base_w, base_h, w, h, avail_w);
        let zoom = self.inline_image_zoom(item_id).clamp(min_z, max_z);
        let (disp_w, disp_h) = scaled_inline_image_size(w, h, zoom, avail_w);
        let can_zoom_out = zoom > min_z + 0.01;
        let can_zoom_in = zoom < max_z - 0.01;
        let show_pill = self.inline_image_zoom_pill_visible(item_id);
        let click_img = image.clone();
        let (raw_w, raw_h) = img_blk.size.unwrap_or((0, 0));
        let title = match item.author {
            AuthorRole::User => "User image",
            AuthorRole::Agent => "Agent image",
        };

        build_inline_image_container(image.clone(), disp_w, disp_h)
            .id(("chat-img", item_id))
            .on_pinch(cx.listener(move |this, ev: &gpui::PinchEvent, _, cx| {
                if let Some(factor) = inline_zoom_factor_from_pinch(ev) {
                    cx.stop_propagation();
                    this.zoom_inline_image_by(item_id, factor, INLINE_ZOOM_SNAP_GESTURE, cx);
                }
            }))
            .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
                if let Some(factor) = inline_zoom_factor_from_scroll(ev) {
                    cx.stop_propagation();
                    this.zoom_inline_image_by(item_id, factor, INLINE_ZOOM_SNAP_GESTURE, cx);
                }
            }))
            .child(
                div()
                    .id(("chat-img-open", item_id))
                    .absolute()
                    .inset_0()
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_image_viewer(
                            OpenImageViewerRequested {
                                image: click_img.clone(),
                                width: raw_w,
                                height: raw_h,
                                title: Some(title.to_string()),
                            },
                            Some(window),
                            cx,
                        );
                    })),
            )
            .when(disp_w >= 84.0, |d| {
                d.child(render_inline_image_zoom_pill(
                    "chat-img-zoom-pill",
                    item_id,
                    show_pill,
                    zoom,
                    can_zoom_out,
                    can_zoom_in,
                    &self.theme,
                    cx.listener(move |this, _, _, cx| {
                        this.zoom_inline_image_by(
                            item_id,
                            1.0 / INLINE_ZOOM_STEP,
                            INLINE_ZOOM_SNAP_CLICK,
                            cx,
                        );
                    }),
                    cx.listener(move |this, _, _, cx| {
                        this.reset_inline_image_zoom(item_id, cx);
                    }),
                    cx.listener(move |this, _, _, cx| {
                        this.zoom_inline_image_by(
                            item_id,
                            INLINE_ZOOM_STEP,
                            INLINE_ZOOM_SNAP_CLICK,
                            cx,
                        );
                    }),
                ))
            })
            .into_any_element()
    }

    pub(super) fn render_plan_block(&self, item: &ChatBlockItem) -> AnyElement {
        let Some(plan) = item.as_plan() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let done = plan.status == ToolStatus::Completed;
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(10.))
            .bg(t.surface)
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.success)
                            .child("ACP Plan"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if done { t.success } else { t.accent })
                            .child(if done { "Done" } else { "Running" }),
                    ),
            )
            .children(plan.lines.iter().map(|line| {
                let color = if line.done {
                    t.success
                } else if line.in_progress {
                    t.accent
                } else {
                    t.dim
                };
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .child(div().flex_shrink_0().text_color(color).child(line.mark))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(t.text)
                            .child(line.text.clone()),
                    )
            }))
            .into_any_element()
    }

    fn render_tool_multibuffer(&self, item: &ChatBlockItem, cx: &mut Context<Self>) -> AnyElement {
        let Some(tool) = item.as_tool_call() else {
            return div().into_any_element();
        };
        let has_diffs = !tool.diffs.is_empty();
        let detail = if has_diffs {
            String::new()
        } else if tool.badge == ToolBadge::Run && !tool.title.trim().is_empty() {
            let cmd = tool.title.trim();
            let body = tool.detail.trim();
            let prefixed_cmd = format!("$ {cmd}");
            if body.is_empty() || body == cmd || body == prefixed_cmd {
                prefixed_cmd
            } else if let Some(rest) = body
                .strip_prefix(&prefixed_cmd)
                .or_else(|| body.strip_prefix(cmd))
                .map(str::trim_start)
                .filter(|r| !r.is_empty())
            {
                format!("{prefixed_cmd}\n{rest}")
            } else {
                format!("{prefixed_cmd}\n{body}")
            }
        } else {
            tool.detail.to_string()
        };
        let cache_key_len = if has_diffs {
            tool.diffs
                .iter()
                .map(|d| {
                    d.path.len() + d.old_text.as_deref().map_or(0, str::len) + d.new_text.len()
                })
                .sum::<usize>()
                + 1
        } else {
            detail.len()
        };
        let file_label = extract_file_label(&tool.title, tool.badge);

        let mut cache = self.render_cache.tool_multibuffers.borrow_mut();
        let (view, total_display_lines, inline_quote_lines) =
            if let Some((cached_len, entity)) = cache.get_mut(&item.id) {
                if *cached_len != cache_key_len {
                    let dm = if has_diffs {
                        build_tool_diff_display_map(&tool.diffs)
                    } else {
                        build_tool_display_map(&file_label, &detail)
                    };
                    entity.update(cx, |v, cx| v.set_display_map(dm, cx));
                    *cached_len = cache_key_len;
                }
                let r = entity.read(cx);
                let lines = r.display_map.total_display_lines();
                let iq_lines = r.inline_quote_total_lines();
                (entity.clone(), lines, iq_lines)
            } else {
                let dm = if has_diffs {
                    build_tool_diff_display_map(&tool.diffs)
                } else {
                    build_tool_display_map(&file_label, &detail)
                };
                let theme = self.render_cache.tool_mb_theme.clone();
                let line_h = theme.line_height;
                let weak_chat = cx.weak_entity();
                let matching_drafts: Vec<_> = self
                    .queue
                    .inline_quote_drafts
                    .iter()
                    .filter_map(|d| {
                        let mb = d.multibuffer.as_ref()?;
                        (!mb.detached && mb.item_id == Some(item.id)).then(|| {
                            let explicit_lines = d.input.read(cx).value().matches('\n').count() + 1;
                            (
                                d.id,
                                d.input.clone(),
                                explicit_lines,
                                mb.start_excerpt_index,
                                mb.start_code_offset,
                                mb.start_col,
                                mb.end_excerpt_index,
                                mb.end_code_offset,
                                mb.end_col,
                            )
                        })
                    })
                    .collect();
                let file_icon_painter = self.turn_diff.file_icon_painter.clone();
                let entity = cx.new(|cx| {
                    let mut view = aera_multibuffer::MultiBufferView::new(dm, theme, cx)
                        .with_inline_quote_enabled(true)
                        .with_file_icon_painter(file_icon_painter);
                    for (
                        draft_id,
                        slot_input,
                        height_in_lines,
                        start_excerpt_index,
                        start_code_offset,
                        start_col,
                        end_excerpt_index,
                        end_code_offset,
                        end_col,
                    ) in &matching_drafts
                    {
                        let render_fn = Self::make_multibuffer_inline_quote_render(
                            weak_chat.clone(),
                            *draft_id,
                            slot_input.clone(),
                            line_h,
                        );
                        let slot = aera_multibuffer::InlineQuoteSlot {
                            block: aera_multibuffer::InlineQuoteBlock {
                                id: *draft_id,
                                excerpt_index: *end_excerpt_index,
                                after_code_offset: *end_code_offset,
                                height_in_lines: *height_in_lines,
                            },
                            highlight: aera_multibuffer::QuoteHighlightRange {
                                block_id: *draft_id,
                                start_excerpt_index: *start_excerpt_index,
                                start_code_offset: *start_code_offset,
                                start_col: *start_col,
                                end_excerpt_index: *end_excerpt_index,
                                end_code_offset: *end_code_offset,
                                end_col: *end_col,
                            },
                            render: render_fn,
                        };
                        view.insert_inline_quote_slot(slot, cx);
                    }
                    view
                });
                if !matching_drafts.is_empty() {
                    let weak_mb = entity.downgrade();
                    let draft_ids: Vec<u64> = matching_drafts.iter().map(|t| t.0).collect();
                    cx.defer(move |cx| {
                        let _ = weak_chat.update(cx, |this, _| {
                            for id in draft_ids {
                                this.update_inline_quote_mb_view(id, weak_mb.clone());
                            }
                        });
                    });
                }
                let (lines, iq_lines) = {
                    let r = entity.read(cx);
                    (
                        r.display_map.total_display_lines(),
                        r.inline_quote_total_lines(),
                    )
                };
                let item_id = item.id;
                let sub_ev = cx.subscribe(&entity, move |this, mb_ent, ev, cx| match ev {
                    aera_multibuffer::MultiBufferEvent::InlineQuoteRequested { .. } => {
                        let _ = this.open_inline_quote_from_multibuffer_event(
                            &mb_ent,
                            Some(item_id),
                            ev,
                            cx,
                        );
                    }
                    aera_multibuffer::MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                        for &id in ids {
                            this.detach_or_dismiss_inline_quote(id, cx);
                        }
                    }
                    aera_multibuffer::MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                        this.remap_inline_quotes(remapped, cx);
                    }
                    aera_multibuffer::MultiBufferEvent::CloseFileRequested(_)
                    | aera_multibuffer::MultiBufferEvent::Edited { .. }
                    | aera_multibuffer::MultiBufferEvent::ExcerptExpanded
                    | aera_multibuffer::MultiBufferEvent::SaveRequested => {}
                    aera_multibuffer::MultiBufferEvent::PreviewMarkdownRequested(path) => {
                        cx.emit(crate::chat_view::PreviewMarkdownRequested { path: path.clone() });
                    }
                });
                let prev_lines = std::cell::Cell::new(lines);
                let sub_obs = cx.observe(&entity, move |this, mb_ent, cx| {
                    let cur_lines = mb_ent.read(cx).display_map.total_display_lines();
                    if cur_lines != prev_lines.get() {
                        prev_lines.set(cur_lines);
                        this.remeasure_item_by_id(item_id);
                        cx.notify();
                    }
                });
                self.render_cache
                    .tool_multibuffer_subs
                    .borrow_mut()
                    .insert(item.id, vec![sub_ev, sub_obs]);
                cache.insert(item.id, (cache_key_len, entity.clone()));
                (entity, lines, iq_lines)
            };

        let line_h = self.render_cache.tool_mb_theme.line_height;
        let max_height = 320.0 + inline_quote_lines as f32 * line_h;
        let height = if line_h.is_finite() && max_height.is_finite() {
            let lo = line_h.min(max_height);
            (total_display_lines as f32 * line_h).clamp(lo, max_height)
        } else {
            320.0
        };

        div()
            .id(("tc-mb", item.id))
            .w_full()
            .h(px(height))
            .bg(self.theme.bg)
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(view)
            .into_any_element()
    }
}

pub(super) fn diff_header_label(diffs: &[ToolDiff], fallback: &str) -> String {
    let first = diffs
        .first()
        .and_then(|d| std::path::Path::new(&d.path).file_name())
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());
    match (first, diffs.len()) {
        (Some(name), 1) => name,
        (Some(name), n) => format!("{name} (+{})", n - 1),
        _ => fallback.to_string(),
    }
}

pub(super) fn build_diff_multibuffer(
    diffs: &[ToolDiff],
) -> (aera_multibuffer::MultiBuffer, usize, usize) {
    let mut mb = aera_multibuffer::MultiBuffer::new();
    let mut total_added = 0usize;
    let mut total_deleted = 0usize;
    for diff in diffs {
        let (hunk, added, deleted) =
            aera_multibuffer::compute_diff_hunk(diff.old_text.as_deref(), &diff.new_text);
        total_added += added;
        total_deleted += deleted;
        let line_count = hunk.line_count();
        if line_count == 0 {
            continue;
        }
        let mut text = String::with_capacity(hunk.text().len() + line_count);
        for (idx, l) in hunk.lines().enumerate() {
            if idx > 0 {
                text.push('\n');
            }
            text.push_str(l.text);
        }
        let mut buf = aera_multibuffer::Buffer::from_text(diff.path.as_str(), &text);
        buf.total_additions = added;
        buf.total_deletions = deleted;
        let buf_id = mb.add_buffer(buf);
        mb.add_excerpt(aera_multibuffer::Excerpt::new(
            buf_id,
            diff.path.as_str(),
            aera_multibuffer::FileDiffStatus::Modified,
            0..line_count,
            Some(Arc::new(hunk)),
            true,
        ));
    }
    (mb, total_added, total_deleted)
}

pub(super) fn build_tool_diff_display_map(diffs: &[ToolDiff]) -> Arc<aera_multibuffer::DisplayMap> {
    let (mb, _, _) = build_diff_multibuffer(diffs);
    Arc::new(aera_multibuffer::DisplayMap::new_headless(mb))
}

pub fn build_review_display_map(
    diffs: &[ToolDiff],
) -> (Arc<aera_multibuffer::DisplayMap>, usize, usize) {
    let (mb, added, deleted) = build_diff_multibuffer(diffs);
    (
        Arc::new(aera_multibuffer::DisplayMap::new(mb)),
        added,
        deleted,
    )
}

pub(super) fn extract_file_label(tool_title: &str, badge: ToolBadge) -> String {
    if badge == ToolBadge::Think {
        return "thought.txt".to_string();
    }
    let trimmed = tool_title.trim();
    for token in trimmed.split_whitespace().rev() {
        let clean = token.trim_matches(|c| c == '`' || c == '\'' || c == '"' || c == ',');
        if clean.contains('.') || clean.contains('/') {
            return clean.to_string();
        }
    }
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else if badge == ToolBadge::Run {
        "output.sh".to_string()
    } else {
        "output.txt".to_string()
    }
}

pub(super) fn build_tool_display_map(
    file_label: &str,
    detail: &str,
) -> Arc<aera_multibuffer::DisplayMap> {
    let mut mb = aera_multibuffer::MultiBuffer::new();
    let buf = aera_multibuffer::Buffer::from_text(file_label, detail);
    let line_count = buf.line_count();
    let buf_id = mb.add_buffer(buf);
    if line_count > 0 {
        mb.add_excerpt(aera_multibuffer::Excerpt::new(
            buf_id,
            file_label,
            aera_multibuffer::FileDiffStatus::Modified,
            0..line_count,
            None,
            true,
        ));
    }
    Arc::new(aera_multibuffer::DisplayMap::new_headless(mb))
}
