use std::borrow::Cow;

use super::compact_tool_row::{CompactToolRow, CompactToolRowKind};
use super::*;
use crate::chat_view::{CachedEditedFileRow, CachedEditedFilesCard};

impl ChatView {
    pub(crate) fn toggle_expanded_by_id(
        &mut self,
        item_id: u64,
        hint_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let resolved_idx = self
            .model
            .items
            .get(hint_idx)
            .is_some_and(|b| b.id == item_id)
            .then_some(hint_idx)
            .or_else(|| self.model.items.iter().position(|b| b.id == item_id));
        if let Some(idx) = resolved_idx {
            self.toggle_expanded(idx, cx);
        }
    }

    pub(crate) fn try_open_tool_media_by_id(
        &mut self,
        item_id: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, _, tool)) = self.model.find_tool_call_by_id(item_id) else {
            return false;
        };
        let Some(path) = tool.openable_media_path() else {
            return false;
        };
        cx.emit(crate::chat_view::OpenFileRequested {
            path: path.to_string(),
            line: None,
        });
        true
    }

    pub(crate) fn request_review_diffs_for_item(&mut self, item_id: u64, cx: &mut Context<Self>) {
        let Some((turn_id, _, tool)) = self.model.find_tool_call_by_id(item_id) else {
            return;
        };
        if tool.diffs.is_empty() {
            return;
        }
        if tool.is_body_offloaded() {
            if let Some(hash) = tool.body_blob.clone() {
                self.ensure_tool_blob_loaded(item_id, hash, true, cx);
                cx.notify();
            }
            return;
        }
        let diffs = tool.diffs.clone();
        let turn_label = self.model.preceding_user_turn_text(turn_id);
        cx.emit(ReviewDiffsRequested {
            diffs,
            raw_patch: None,
            focus_path: None,
            turn_label,
            turn_key: None,
            is_live_update: false,
        });
    }

    pub(super) fn render_tool_group(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        active_caret: Option<ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = item.expanded;
        let is_active = self.model.is_tool_group_active(item.group_id);
        let scale = self.theme.text_scale();
        let focused = active_caret.is_some_and(|c| c.item_idx == idx);
        let hovered = !self.list_state.is_hover_suppressed_on_scroll()
            && self.render_cache.hovered_tool_row.get() == Some(item.id);
        let row = CompactToolRow {
            chat_view: cx.entity(),
            item_id: item.id,
            idx,
            row_height: px(22. * scale),
            zoom: scale,
            font_weight: self.theme.font_weight,
            focused,
            hovered,
            focus_bg: self.theme.hover,
            focus_accent: self.theme.accent,
            header_cache: Rc::clone(&self.render_cache.tool_headers),
            badge_cache: Rc::clone(&self.render_cache.badge_labels),
            kind: CompactToolRowKind::Group {
                is_active,
                expanded,
                text_color: if is_active || focused || hovered {
                    self.theme.fg
                } else {
                    self.theme.dim
                },
                chevron_color: if focused || hovered {
                    self.theme.fg
                } else {
                    self.theme.dim
                },
            },
        };
        if is_active {
            synced_pulse_element(
                ("tool-group-pulse", item.id),
                div().w_full().child(row),
                Duration::from_millis(AURA_BREATHE_DURATION_MS),
                |el, delta| {
                    let t = pulsating_between(0.0, 1.0)(delta);
                    el.opacity(0.35 + 0.60 * t)
                },
            )
            .into_any_element()
        } else {
            row.into_any_element()
        }
    }

    pub(super) fn render_tool_call(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        active_caret: Option<ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tool) = item.as_tool_call() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let expanded = item.expanded;
        let focused = active_caret.is_some_and(|c| c.item_idx == idx);
        let (badge_bg, badge_fg) = match tool.badge {
            ToolBadge::Read => (t.success_bg, t.success),
            ToolBadge::Search => (t.info_bg, t.info),
            ToolBadge::Edit => (t.accent_tint_bg, t.accent),
            ToolBadge::Compact if tool.status == ToolStatus::Failed => (t.danger_bg, t.danger),
            ToolBadge::Think | ToolBadge::Compact => (t.control, t.muted),
            _ => (t.purple_bg, t.purple),
        };
        let has_diffs = !tool.diffs.is_empty();
        let has_body = tool.has_body();
        let has_media_link = tool.openable_media_path().is_some();
        let (added_lines, deleted_lines) =
            tool.diffs.iter().fold((0usize, 0usize), |(a, d), diff| {
                (a + diff.added_lines, d + diff.deleted_lines)
            });

        let scale = t.text_scale();
        let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
        let hovered = !suppress_hover && self.render_cache.hovered_tool_row.get() == Some(item.id);
        let hovered_review =
            !suppress_hover && self.render_cache.hovered_review_item.get() == Some(item.id);
        let row = CompactToolRow {
            chat_view: cx.entity(),
            item_id: item.id,
            idx,
            row_height: px(21. * scale),
            zoom: scale,
            font_weight: t.font_weight,
            focused,
            hovered,
            focus_bg: t.hover,
            focus_accent: t.accent,
            header_cache: Rc::clone(&self.render_cache.tool_headers),
            badge_cache: Rc::clone(&self.render_cache.badge_labels),
            kind: CompactToolRowKind::ToolCall {
                badge: tool.badge,
                badge_bg,
                badge_fg,
                title_color: if tool.badge == ToolBadge::Compact
                    && tool.status == ToolStatus::Failed
                {
                    t.danger
                } else if has_diffs || focused || hovered {
                    t.fg
                } else {
                    t.muted
                },
                added_color: self.render_cache.tool_mb_theme.fg_added.into(),
                deleted_color: self.render_cache.tool_mb_theme.fg_deleted.into(),
                hover_bg: t.hover_strong,
                has_diffs,
                added_lines,
                deleted_lines,
                hovered_review,
                has_media_link,
                link_icon_color: if focused || hovered { t.fg } else { t.dim },
            },
        };

        if !(expanded && has_body) {
            return row.into_any_element();
        }

        let body = if tool.is_body_offloaded() {
            self.render_tool_loading(item.id)
        } else {
            self.render_tool_multibuffer(item, cx)
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(row)
            .child(body)
            .into_any_element()
    }

    pub(super) fn render_thought(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        active_caret: Option<ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(thought) = item.as_thought() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let expanded = item.expanded;
        let has_body = !thought.detail.is_empty();
        let focused = active_caret.is_some_and(|c| c.item_idx == idx);
        let hovered = !self.list_state.is_hover_suppressed_on_scroll()
            && self.render_cache.hovered_tool_row.get() == Some(item.id);
        let scale = t.text_scale();
        let row = CompactToolRow {
            chat_view: cx.entity(),
            item_id: item.id,
            idx,
            row_height: px(21. * scale),
            zoom: scale,
            font_weight: t.font_weight,
            focused,
            hovered,
            focus_bg: t.hover,
            focus_accent: t.accent,
            header_cache: Rc::clone(&self.render_cache.tool_headers),
            badge_cache: Rc::clone(&self.render_cache.badge_labels),
            kind: CompactToolRowKind::Thought {
                badge_bg: t.control,
                badge_fg: t.muted,
                title_color: if focused || hovered { t.fg } else { t.muted },
                chevron_color: if focused || hovered { t.fg } else { t.dim },
                expanded,
                has_body,
            },
        };

        if !(expanded && has_body) {
            return row.into_any_element();
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(row)
            .child(self.render_tool_multibuffer(item, cx))
            .into_any_element()
    }

    pub(super) fn render_edited_files_card(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        active_caret: Option<ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(summary) = item.as_edited_files() else {
            return div().into_any_element();
        };
        let caret_offset = active_caret.filter(|c| c.item_idx == idx).map(|c| c.offset);
        let card_focused = caret_offset == Some(0);
        let inner_target = caret_offset.and_then(|off| self.edited_files_focus_target(item, off));
        let revert_focused =
            inner_target == Some(crate::chat_selection::EditedFilesFocusTarget::Revert);
        let review_focused =
            inner_target == Some(crate::chat_selection::EditedFilesFocusTarget::Review);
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
        let fingerprint = edited_files_fingerprint(summary);

        let cache_hit = {
            let cache = self.render_cache.edited_files.borrow();
            cache.get(item_id).is_some_and(|entry| {
                entry.file_count == summary.files.len()
                    && entry.total_additions == total_additions
                    && entry.total_deletions == total_deletions
                    && entry.is_reverted == is_reverted
                    && entry.fingerprint == fingerprint
            })
        };
        if !cache_hit {
            let rows = summary
                .files
                .iter()
                .map(|file| CachedEditedFileRow {
                    filename: SharedString::from(file.filename().to_string()),
                    directory: SharedString::from(file.directory()),
                    added_label: (file.additions > 0)
                        .then(|| SharedString::from(format!("+{}", file.additions))),
                    deleted_label: (file.deletions > 0)
                        .then(|| SharedString::from(format!("-{}", file.deletions))),
                })
                .collect();
            let built = CachedEditedFilesCard {
                file_count: summary.files.len(),
                total_additions,
                total_deletions,
                is_reverted,
                fingerprint,
                title: SharedString::from(summary.display_title()),
                total_added_label: (total_additions > 0)
                    .then(|| SharedString::from(format!("+{total_additions}"))),
                total_deleted_label: (total_deletions > 0)
                    .then(|| SharedString::from(format!("-{total_deletions}"))),
                rows,
            };
            let limit = self.model.items.len().saturating_add(64).max(64);
            self.render_cache
                .edited_files
                .borrow_mut()
                .insert_bounded(item_id, built, limit);
        }

        let card_bg = t.bg.blend(t.accent.alpha(0.06));
        let btn_bg = t.bg.blend(t.fg.alpha(0.06));
        let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
        let btn_hover = t.bg.blend(t.fg.alpha(0.12));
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

        let cache = self.render_cache.edited_files.borrow();
        let Some(cached) = cache.get(item_id) else {
            return div().into_any_element();
        };

        let mut card = div()
            .id(("edited-files-card", item_id))
            .relative()
            .w_full()
            .rounded(px(10.))
            .bg(card_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(card_focused || inner_target.is_some(), |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(if card_focused {
                            t.accent
                        } else {
                            t.accent.opacity(0.35)
                        }),
                )
            })
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(t.scaled_px(12.5))
                            .font_weight(t.bold_weight())
                            .text_color(if is_reverted { t.muted } else { t.fg })
                            .truncate()
                            .child(cached.title.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .when(show_revert_btn, |d| {
                                d.child(
                                    div()
                                        .id(("ef-revert", item_id))
                                        .h(t.scaled_px(24.))
                                        .px(t.scaled_px(10.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(if revert_focused {
                                            t.accent
                                        } else {
                                            Hsla::transparent_black()
                                        })
                                        .bg(if revert_focused { btn_hover } else { btn_bg })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(!is_reverting, |btn| {
                                            btn.cursor_pointer().when(!suppress_hover, |btn| {
                                                btn.hover(move |s| s.bg(btn_hover))
                                            })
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
                                                .text_size(t.scaled_px(12.))
                                                .font_weight(t.bold_weight())
                                                .text_color(revert_color)
                                                .child(revert_label),
                                        ),
                                )
                            })
                            .when(show_review_btn, |d| {
                                d.child(
                                    div()
                                        .id(("ef-review", item_id))
                                        .h(t.scaled_px(24.))
                                        .px(t.scaled_px(10.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(if review_focused {
                                            t.accent
                                        } else {
                                            Hsla::transparent_black()
                                        })
                                        .bg(if review_focused { btn_hover } else { btn_bg })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .when(!suppress_hover, |d| {
                                            d.hover(move |s| s.bg(btn_hover))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.review_edited_files(item_id, None, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(t.scaled_px(12.))
                                                .font_weight(t.bold_weight())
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
                                        .when_some(cached.total_added_label.clone(), |el, label| {
                                            el.child(
                                                div()
                                                    .font(aera_ui::monospace_font())
                                                    .text_size(t.scaled_px(11.5))
                                                    .font_weight(t.bold_weight())
                                                    .text_color(fg_added)
                                                    .child(label),
                                            )
                                        })
                                        .when_some(
                                            cached.total_deleted_label.clone(),
                                            |el, label| {
                                                el.child(
                                                    div()
                                                        .font(aera_ui::monospace_font())
                                                        .text_size(t.scaled_px(11.5))
                                                        .font_weight(t.bold_weight())
                                                        .text_color(fg_deleted)
                                                        .child(label),
                                                )
                                            },
                                        ),
                                )
                            }),
                    ),
            );

        if !summary.files.is_empty() {
            let vp_w: f32 = self.list_state.viewport_bounds().size.width.into();
            let scale = t.text_scale();
            let av = self.effective_avatar_size();
            let card_row_w = (vp_w > 1.0).then(|| {
                let max_tool_w = self.layout_widths.tool_max_width.unwrap_or(f32::INFINITY);
                let avail_card_w = (vp_w - 36.0 - (av + 14.0) - 12.0).min(max_tool_w);
                (avail_card_w - 24.0).max(0.0)
            });
            let char_w = 11.5 * scale * 0.64;

            card = card.child(div().h(px(1.)).mx(px(10.)).bg(divider_bg));
            let mut rows = div().w_full().px(px(4.)).py(px(3.)).flex().flex_col();
            for (file_ix, (file, row_cache)) in
                summary.files.iter().zip(cached.rows.iter()).enumerate()
            {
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
                let icon_w = if file_icon.is_some() {
                    13.0 * aera_ui::icon_scale() + 7.0
                } else {
                    0.0
                };
                let name_w = row_cache.filename.chars().count() as f32 * char_w;
                let stats_chars = row_cache
                    .added_label
                    .as_ref()
                    .map_or(0, |s| s.chars().count())
                    + row_cache
                        .deleted_label
                        .as_ref()
                        .map_or(0, |s| s.chars().count());
                let stats_gap =
                    if row_cache.added_label.is_some() && row_cache.deleted_label.is_some() {
                        6.0
                    } else {
                        0.0
                    };
                let stats_w = if stats_chars > 0 {
                    stats_chars as f32 * char_w + stats_gap + 12.0
                } else {
                    0.0
                };
                // Prioritize the filename over diff stats when the card is narrow.
                let stats_fit = card_row_w.is_none_or(|w| icon_w + name_w + stats_w <= w);
                let show_row_stats =
                    !is_reverted && (file.additions > 0 || file.deletions > 0) && stats_fit;
                let show_dir = !row_cache.directory.is_empty()
                    && card_row_w.is_none_or(|w| {
                        let reserved = icon_w + name_w + if show_row_stats { stats_w } else { 0.0 };
                        w - reserved >= 24.0
                    });
                let row_key = item_id.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (file_ix as u64);
                let row_focused = inner_target
                    == Some(crate::chat_selection::EditedFilesFocusTarget::File(file_ix));

                rows = rows.child(
                    div()
                        .id(("ef-row", row_key))
                        .group("ef-row")
                        .w_full()
                        .py(px(1.))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.review_edited_file_at(item_id, file_ix, cx);
                        }))
                        .child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .pl(px(6.))
                                .pr(px(8.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .border_l_2()
                                .border_color(if row_focused {
                                    t.accent
                                } else {
                                    Hsla::transparent_black()
                                })
                                .when(row_focused, |d| d.bg(btn_hover))
                                .when(!suppress_hover, |d| {
                                    d.group_hover("ef-row", move |s| s.bg(btn_hover))
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .when_some(file_icon, gpui::ParentElement::child)
                                        .child(
                                            div()
                                                .min_w_0()
                                                .when(!show_dir, gpui::Styled::flex_1)
                                                .font(aera_ui::monospace_font())
                                                .text_size(t.scaled_px(11.5))
                                                .font_weight(t.bold_weight())
                                                .text_color(if is_reverted {
                                                    t.muted
                                                } else {
                                                    t.fg
                                                })
                                                .whitespace_nowrap()
                                                .truncate()
                                                .child(row_cache.filename.clone()),
                                        )
                                        .when(show_dir, |d| {
                                            d.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font(aera_ui::monospace_font())
                                                    .text_size(t.scaled_px(11.5))
                                                    .font_weight(t.font_weight)
                                                    .text_color(t.muted)
                                                    .whitespace_nowrap()
                                                    .truncate()
                                                    .child(row_cache.directory.clone()),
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
                                            .when_some(
                                                row_cache.added_label.clone(),
                                                |el, label| {
                                                    el.child(
                                                        div()
                                                            .font(aera_ui::monospace_font())
                                                            .text_size(t.scaled_px(11.5))
                                                            .font_weight(t.bold_weight())
                                                            .text_color(fg_added)
                                                            .child(label),
                                                    )
                                                },
                                            )
                                            .when_some(
                                                row_cache.deleted_label.clone(),
                                                |el, label| {
                                                    el.child(
                                                        div()
                                                            .font(aera_ui::monospace_font())
                                                            .text_size(t.scaled_px(11.5))
                                                            .font_weight(t.bold_weight())
                                                            .text_color(fg_deleted)
                                                            .child(label),
                                                    )
                                                },
                                            ),
                                    )
                                }),
                        ),
                );
            }
            card = card.child(rows);
        }

        card.into_any_element()
    }
}

fn edited_files_fingerprint(summary: &crate::turn_diff::EditedFilesSummary) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let prime: u64 = 0x0100_0000_01b3;
    for file in &summary.files {
        for &b in file.path.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(prime);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(prime);
        for b in file.additions.to_le_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(prime);
        }
        for b in file.deletions.to_le_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(prime);
        }
    }
    hash
}

pub(super) fn single_line_header(raw: &str) -> Cow<'_, str> {
    if raw.len() <= 256
        && raw.is_ascii()
        && !raw.starts_with(' ')
        && !raw.ends_with(' ')
        && !raw.contains("  ")
        && !raw.bytes().any(|b| b.is_ascii_whitespace() && b != b' ')
    {
        return Cow::Borrowed(raw);
    }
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
    Cow::Owned(out)
}

fn write_elapsed_secs(out: &mut String, secs: u32) {
    use std::fmt::Write as _;
    if secs < 60 {
        let _ = write!(out, "{secs}s");
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            let _ = write!(out, "{mins}m");
        } else {
            let _ = write!(out, "{mins}m {rem}s");
        }
    } else {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 {
            let _ = write!(out, "{hours}h");
        } else {
            let _ = write!(out, "{hours}h {mins}m");
        }
    }
}

fn format_group_title_parts(
    verb: &str,
    rest: Option<&str>,
    elapsed_secs: Option<u32>,
) -> Cow<'static, str> {
    let elapsed = elapsed_secs.filter(|&s| s > 0);
    let extra = if elapsed.is_some() { 10 } else { 0 };
    let rest_len = rest.map_or(0, |r| 1 + r.len());
    let mut out = String::with_capacity(verb.len() + extra + rest_len);
    out.push_str(verb);
    if let Some(secs) = elapsed {
        out.push(' ');
        write_elapsed_secs(&mut out, secs);
    }
    if let Some(rest) = rest {
        out.push(' ');
        out.push_str(rest);
    }
    Cow::Owned(out)
}

#[cfg(test)]
pub(super) fn tool_group_display_title(tool_title: &str, is_active: bool) -> Cow<'_, str> {
    tool_group_display_title_with_elapsed(tool_title, is_active, None)
}

pub(super) fn tool_group_display_title_with_elapsed(
    tool_title: &str,
    is_active: bool,
    elapsed_secs: Option<u32>,
) -> Cow<'_, str> {
    let elapsed = elapsed_secs.filter(|&s| s > 0);
    if is_active {
        if let Some(rest) = tool_title
            .strip_prefix("Worked ")
            .or_else(|| tool_title.strip_prefix("worked "))
            .or_else(|| tool_title.strip_prefix("Working "))
            .or_else(|| tool_title.strip_prefix("working "))
        {
            if elapsed.is_none() && tool_title.starts_with("Working ") {
                return Cow::Borrowed(tool_title);
            }
            return format_group_title_parts("Working", Some(rest), elapsed);
        }
        if matches!(tool_title, "Worked" | "worked" | "Working" | "working") {
            if elapsed.is_none() {
                return Cow::Borrowed("Working");
            }
            return format_group_title_parts("Working", None, elapsed);
        }
    } else {
        if let Some(rest) = tool_title
            .strip_prefix("Worked ")
            .or_else(|| tool_title.strip_prefix("Working "))
            .or_else(|| tool_title.strip_prefix("working "))
            .or_else(|| tool_title.strip_prefix("worked "))
        {
            if elapsed.is_none() && tool_title.starts_with("Worked ") {
                return Cow::Borrowed(tool_title);
            }
            return format_group_title_parts("Worked", Some(rest), elapsed);
        }
        if matches!(tool_title, "Worked" | "Working" | "working" | "worked") {
            if elapsed.is_none() {
                return Cow::Borrowed("Worked");
            }
            return format_group_title_parts("Worked", None, elapsed);
        }
    }
    if let Some(secs) = elapsed {
        return format_group_title_parts(tool_title, None, Some(secs));
    }
    Cow::Borrowed(tool_title)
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_zoomable_inline_image(
        &self,
        item_id: u64,
        image: Arc<gpui::Image>,
        size: (u32, u32),
        raw_zoom: f32,
        source_uri: Option<String>,
        focused: bool,
        on_open: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (w, h) = size;
        let (base_w, base_h) = fit_inline_image_size(w, h);
        let avail_w = self.inline_image_avail_width();
        let (min_z, max_z) = compute_inline_zoom_bounds(base_w, base_h, w, h, avail_w);
        let zoom = crate::inline_image::sanitized_inline_zoom(raw_zoom).clamp(min_z, max_z);
        let (disp_w, disp_h) = scaled_inline_image_size(w, h, zoom, avail_w);
        let can_zoom_out = zoom > min_z + 0.01;
        let can_zoom_in = zoom < max_z - 0.01;
        let show_pill = self.inline_image_zoom_pill_visible(item_id);

        let image_id = image.id();
        let image_for_ctx = Arc::clone(&image);
        let image_source = crate::inline_image::BoundedInlineImageCache::image_source(
            Rc::clone(&self.render_cache.inline_images),
            image,
            crate::inline_image::InlineImageQuality::for_inline_zoom(zoom),
        );
        crate::inline_image::build_inline_image_container_with_source(
            ("chat-img-el", image_id),
            image_source,
            disp_w,
            disp_h,
        )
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
                .cursor(CursorStyle::Arrow)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        cx.stop_propagation();
                        this.open_image_attachment_context_menu(
                            item_id,
                            Arc::clone(&image_for_ctx),
                            source_uri.clone(),
                            zoom,
                            ev.position,
                            cx,
                        );
                    }),
                )
                .on_click(on_open),
        )
        .when(focused, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .border_2()
                    .border_color(self.theme.accent),
            )
        })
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_inline_video_for_slot(
        &self,
        key: crate::inline_video::InlineVideoSlotKey,
        slot_id: u64,
        path: &std::path::Path,
        label: SharedString,
        tooltip_path: Option<SharedString>,
        max_width: Option<f32>,
        zoom: f32,
        zoomable: bool,
        show_zoom_pill: bool,
        debug_tag: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Entity<crate::inline_video::InlineVideoView>> {
        if !crate::inline_video::is_inline_video_candidate(path, false, cx) {
            return None;
        }
        let path_buf = path.to_path_buf();
        if self
            .render_cache
            .failed_inline_videos
            .borrow()
            .contains(&(key, path_buf.clone()))
        {
            return None;
        }

        let existing = self
            .render_cache
            .inline_videos
            .borrow()
            .get(&key)
            .and_then(|(p, entity, _)| (p == &path_buf).then(|| entity.clone()));
        if let Some(entity) = existing {
            if entity.read(cx).is_failed() {
                self.render_cache.inline_videos.borrow_mut().remove(&key);
                self.render_cache
                    .failed_inline_videos
                    .borrow_mut()
                    .insert((key, path_buf));
                return None;
            }
            entity.update(cx, |video, cx| {
                video.sync_host_props(
                    label,
                    tooltip_path,
                    max_width,
                    zoom,
                    show_zoom_pill,
                    false,
                    cx,
                );
            });
            return Some(entity);
        }

        let entity = cx.new(|cx| {
            crate::inline_video::InlineVideoView::new(
                slot_id,
                path_buf.clone(),
                label,
                tooltip_path,
                max_width,
                zoom,
                zoomable,
                show_zoom_pill,
                false,
                debug_tag,
                cx,
            )
        });
        if entity.read(cx).is_failed() {
            self.render_cache
                .failed_inline_videos
                .borrow_mut()
                .insert((key, path_buf));
            return None;
        }
        let failed_path = path_buf.clone();
        let ctx_path = path_buf.to_string_lossy().into_owned();
        let sub = cx.subscribe(
            &entity,
            move |this, _, ev: &crate::inline_video::InlineVideoEvent, cx| match ev {
                crate::inline_video::InlineVideoEvent::ProbeFinished { playable } => {
                    if !playable {
                        this.render_cache.inline_videos.borrow_mut().remove(&key);
                        this.render_cache
                            .failed_inline_videos
                            .borrow_mut()
                            .insert((key, failed_path.clone()));
                    }
                    match key {
                        crate::inline_video::InlineVideoSlotKey::Sent { item_id, .. } => {
                            this.render_cache.row_cache.remove(item_id);
                            if let Some(idx) = this.model.items.iter().position(|b| b.id == item_id)
                            {
                                this.apply_ops(vec![crate::model::ListOp::Remeasure(idx..idx + 1)]);
                            }
                        }
                        crate::inline_video::InlineVideoSlotKey::Queued { .. } => {
                            this.remeasure_composer_row();
                        }
                    }
                    cx.notify();
                }
                crate::inline_video::InlineVideoEvent::OpenFullscreen { path } => {
                    this.close_link_context_menu(cx);
                    cx.emit(crate::chat_view::OpenFileRequested {
                        path: path.to_string_lossy().into_owned(),
                        line: None,
                    });
                }
                crate::inline_video::InlineVideoEvent::ContextMenuRequested { anchor } => {
                    let reset_video_zoom = match key {
                        crate::inline_video::InlineVideoSlotKey::Sent { item_id, file_ix } => this
                            .model
                            .items
                            .iter()
                            .rposition(|b| b.id == item_id && b.kind() == BlockKind::Files)
                            .and_then(|ix| this.model.items[ix].as_files())
                            .and_then(|f| f.files.get(file_ix))
                            .and_then(|f| f.zoom)
                            .and_then(crate::inline_image::persisted_inline_zoom)
                            .map(|_| (item_id, file_ix)),
                        crate::inline_video::InlineVideoSlotKey::Queued { .. } => None,
                    };
                    this.open_video_attachment_context_menu(
                        ctx_path.clone(),
                        reset_video_zoom,
                        *anchor,
                        cx,
                    );
                }
                crate::inline_video::InlineVideoEvent::ZoomBy {
                    factor,
                    snap_threshold,
                } => {
                    if let crate::inline_video::InlineVideoSlotKey::Sent { item_id, file_ix } = key
                    {
                        this.zoom_inline_video_by(item_id, file_ix, *factor, *snap_threshold, cx);
                    }
                }
                crate::inline_video::InlineVideoEvent::ResetZoom => {
                    if let crate::inline_video::InlineVideoSlotKey::Sent { item_id, file_ix } = key
                    {
                        this.reset_inline_video_zoom(item_id, file_ix, cx);
                    }
                }
                crate::inline_video::InlineVideoEvent::RemoveRequested => {}
            },
        );
        self.render_cache
            .inline_videos
            .borrow_mut()
            .insert(key, (path_buf, entity.clone(), sub));
        Some(entity)
    }

    pub(super) fn render_files_block(
        &self,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(files_blk) = item.as_files() else {
            return div().into_any_element();
        };
        if files_blk.files.is_empty() {
            return div().into_any_element();
        }
        let labels: Option<Vec<SharedString>> = if files_blk.files.len() > 1 {
            let pairs: Vec<(&std::path::Path, &str)> = files_blk
                .files
                .iter()
                .map(|f| (std::path::Path::new(&f.path), f.name.as_str()))
                .collect();
            Some(crate::inline_file::disambiguated_file_labels(&pairs))
        } else {
            None
        };
        let item_id = item.id;
        let show_tooltips = !self.has_open_context_menu();
        let avail_w = self.inline_image_avail_width();
        let t = &self.theme;

        let mut blocks: Vec<AnyElement> = Vec::new();
        let mut pending_pills: Vec<AnyElement> = Vec::new();
        let mut has_inline_video = false;

        let flush_pills = |pills: &mut Vec<AnyElement>, out: &mut Vec<AnyElement>| {
            if !pills.is_empty() {
                let row = std::mem::take(pills);
                out.push(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(5.))
                        .children(row)
                        .into_any_element(),
                );
            }
        };

        for (ix, file) in files_blk.files.iter().enumerate() {
            let label: SharedString = labels
                .as_ref()
                .and_then(|ls| ls.get(ix))
                .cloned()
                .unwrap_or_else(|| file.name.clone().into());
            let tip: Option<SharedString> = show_tooltips.then(|| file.path.clone().into());
            let slot_id = item_id.wrapping_mul(1024).wrapping_add(ix as u64);
            let file_zoom = file.zoom.unwrap_or(1.0);
            let show_zoom_pill = self.overlays.zoom_pill.is_visible(slot_id);

            if !file.is_dir
                && let Some(video_entity) = self.ensure_inline_video_for_slot(
                    crate::inline_video::InlineVideoSlotKey::Sent {
                        item_id,
                        file_ix: ix,
                    },
                    slot_id,
                    std::path::Path::new(&file.path),
                    label.clone(),
                    tip.clone(),
                    avail_w,
                    file_zoom,
                    true,
                    show_zoom_pill,
                    "chat-video",
                    cx,
                )
            {
                has_inline_video = true;
                flush_pills(&mut pending_pills, &mut blocks);
                blocks.push(video_entity.into_any_element());
                continue;
            }

            let ctx_path = file.path.clone();
            let ctx_is_dir = file.is_dir;
            let open_handler: Option<crate::inline_file::FilePillClickHandler> = (!ctx_is_dir)
                .then(|| {
                    let open_path = file.path.clone();
                    Box::new(cx.listener(move |this, _, _, cx| {
                        this.close_link_context_menu(cx);
                        cx.emit(crate::chat_view::OpenFileRequested {
                            path: open_path.clone(),
                            line: None,
                        });
                    })) as crate::inline_file::FilePillClickHandler
                });
            pending_pills.push(
                crate::inline_file::render_file_pill(
                    ("chat-file-pill", slot_id),
                    label,
                    &file.name,
                    file.is_dir,
                    tip,
                    false,
                    t,
                    open_handler,
                    None,
                )
                .debug_selector(move || format!("chat-file-pill-{ix}"))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        cx.stop_propagation();
                        this.open_file_attachment_context_menu(
                            ctx_path.clone(),
                            ctx_is_dir,
                            ev.position,
                            cx,
                        );
                    }),
                )
                .into_any_element(),
            );
        }

        if !has_inline_video {
            return div()
                .id(("chat-files-row", item_id))
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .children(pending_pills)
                .into_any_element();
        }
        flush_pills(&mut pending_pills, &mut blocks);
        div()
            .id(("chat-files-row", item_id))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(blocks)
            .into_any_element()
    }

    pub(super) fn render_image_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        active_caret: Option<ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(img_blk) = item.as_image() else {
            return div().into_any_element();
        };
        let focused = active_caret.is_some_and(|c| c.item_idx == idx);
        let Some(image) = &img_blk.image else {
            if img_blk.source_uri.is_some() {
                return self.render_uri_image_block(item, img_blk, focused, cx);
            }
            return div().into_any_element();
        };
        let item_id = item.id;
        let size = img_blk.size.unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
        let zoom = img_blk.zoom.unwrap_or(1.0);
        let source_uri = img_blk.source_uri.as_deref().map(str::to_string);
        self.render_zoomable_inline_image(
            item_id,
            image.clone(),
            size,
            zoom,
            source_uri,
            focused,
            cx.listener(move |this, _, window, cx| {
                this.open_chat_image_viewer(item_id, Some(window), cx);
            }),
            cx,
        )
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
                    .text_size(self.theme.scaled_px(13.))
                    .font_weight(self.theme.font_weight)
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

    fn format_tool_multibuffer_detail(tool: &crate::model::ToolCallBlock) -> String {
        if tool.badge == ToolBadge::Run && !tool.title.trim().is_empty() {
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
            tool.detail.clone()
        }
    }

    fn build_tool_multibuffer_map(
        tool: &crate::model::ToolCallBlock,
    ) -> Arc<aera_multibuffer::DisplayMap> {
        if tool.diffs.is_empty() {
            let file_label = extract_file_label(&tool.title, tool.badge);
            let detail = Self::format_tool_multibuffer_detail(tool);
            build_tool_display_map(&file_label, &detail)
        } else {
            build_tool_diff_display_map(&tool.diffs)
        }
    }

    fn item_multibuffer_cache_key(
        item: &ChatBlockItem,
    ) -> Option<crate::chat_view::ToolMultibufferCacheKey> {
        if let Some(tool) = item.as_tool_call() {
            Some((
                tool.content_revision,
                tool.diffs.len(),
                tool.detail.len(),
                tool.title.len(),
            ))
        } else {
            item.as_thought().map(|thought| {
                (
                    u64::from(item.content_revision),
                    0,
                    thought.detail.len(),
                    thought.title.len(),
                )
            })
        }
    }

    fn build_item_multibuffer_map(
        item: &ChatBlockItem,
    ) -> Option<Arc<aera_multibuffer::DisplayMap>> {
        if let Some(tool) = item.as_tool_call() {
            Some(Self::build_tool_multibuffer_map(tool))
        } else {
            item.as_thought()
                .map(|thought| build_tool_display_map("thought.txt", &thought.detail))
        }
    }

    fn render_tool_loading(&self, item_id: u64) -> AnyElement {
        let label = if self.tool_blobs.in_flight.contains_key(&item_id) {
            "Loading…"
        } else {
            "Payload unavailable"
        };
        div()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(self.theme.border)
            .bg(self.theme.bg)
            .text_size(aera_ui::rem_px(12.))
            .text_color(self.theme.dim)
            .child(label)
            .into_any_element()
    }

    fn render_tool_multibuffer(&self, item: &ChatBlockItem, cx: &mut Context<Self>) -> AnyElement {
        let Some(cache_key) = Self::item_multibuffer_cache_key(item) else {
            return div().into_any_element();
        };

        let next_tick = self
            .render_cache
            .tool_multibuffer_clock
            .get()
            .wrapping_add(1);
        self.render_cache.tool_multibuffer_clock.set(next_tick);
        self.render_cache
            .tool_multibuffer_last_used
            .borrow_mut()
            .insert(item.id, next_tick);

        let mut cache = self.render_cache.tool_multibuffers.borrow_mut();
        let (view, total_display_lines, inline_quote_lines) =
            if let Some((cached_key, entity)) = cache.get_mut(&item.id) {
                if *cached_key != cache_key
                    && let Some(dm) = Self::build_item_multibuffer_map(item)
                {
                    entity.update(cx, |v, cx| v.set_display_map(dm, cx));
                    *cached_key = cache_key;
                }
                let r = entity.read(cx);
                let lines = r.display_map.total_display_lines();
                let iq_lines = r.inline_quote_total_lines();
                (entity.clone(), lines, iq_lines)
            } else {
                let Some(dm) = Self::build_item_multibuffer_map(item) else {
                    return div().into_any_element();
                };
                let theme = self.render_cache.tool_mb_theme.clone();
                let line_h = theme.line_height;
                let owner_weak = self
                    .subagent_role
                    .as_ref()
                    .map_or_else(|| cx.weak_entity(), |role| role.root_chat.clone());
                let matching_drafts: Vec<_> = if let Some(ref role) = self.subagent_role {
                    role.root_chat.upgrade().map_or_default(|root| {
                        root.read(cx)
                            .queue
                            .inline_quote_drafts
                            .iter()
                            .filter_map(|d| {
                                let mb = d.multibuffer.as_ref()?;
                                let sub = d.subagent.as_ref()?;
                                (!mb.detached
                                    && !sub.detached
                                    && sub.subagent_session_id == role.session_id
                                    && mb.item_id == Some(item.id))
                                .then(|| {
                                    let explicit_lines =
                                        d.input.read(cx).value().matches('\n').count() + 1;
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
                            .collect()
                    })
                } else {
                    self.queue
                        .inline_quote_drafts
                        .iter()
                        .filter_map(|d| {
                            let mb = d.multibuffer.as_ref()?;
                            (d.subagent.is_none() && !mb.detached && mb.item_id == Some(item.id))
                                .then(|| {
                                    let explicit_lines =
                                        d.input.read(cx).value().matches('\n').count() + 1;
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
                        .collect()
                };
                let file_icon_painter = self.turn_diff.file_icon_painter.clone();
                let outer_list_state = self.list_state.clone();
                let entity = cx.new(|cx| {
                    let mut view = aera_multibuffer::MultiBufferView::new(dm, theme, cx)
                        .with_inline_quote_enabled(true)
                        .with_file_icon_painter(file_icon_painter)
                        .with_defer_vertical_scroll(Rc::new(move |ev| {
                            outer_list_state.owns_vertical_scroll(ev)
                        }));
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
                            owner_weak.clone(),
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
                        let _ = owner_weak.update(cx, |this, _| {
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
                        if let Some(role) = this.subagent_role.clone()
                            && let Some(root) = role.root_chat.upgrade()
                        {
                            let child_weak = cx.weak_entity();
                            let input = root.update(cx, |root_view, cx| {
                                root_view.open_inline_quote_from_subagent_multibuffer_event(
                                    child_weak,
                                    role.session_id,
                                    role.title,
                                    &mb_ent,
                                    item_id,
                                    ev,
                                    cx,
                                )
                            });
                            if let Some(input) = input {
                                this.scroll.pending_focus_handle = Some(input.focus_handle(cx));
                                this.pin_scroll_to_visual_top(cx);
                                this.remeasure_item_by_id(item_id);
                                cx.notify();
                            }
                        } else {
                            let _ = this.open_inline_quote_from_multibuffer_event(
                                &mb_ent,
                                Some(item_id),
                                ev,
                                cx,
                            );
                        }
                    }
                    aera_multibuffer::MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                        if let Some(root) = this
                            .subagent_role
                            .as_ref()
                            .and_then(|role| role.root_chat.upgrade())
                        {
                            root.update(cx, |root_view, cx| {
                                for &id in ids {
                                    root_view.detach_or_dismiss_inline_quote(id, cx);
                                }
                            });
                        } else {
                            for &id in ids {
                                this.detach_or_dismiss_inline_quote(id, cx);
                            }
                        }
                    }
                    aera_multibuffer::MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                        if let Some(root) = this
                            .subagent_role
                            .as_ref()
                            .and_then(|role| role.root_chat.upgrade())
                        {
                            root.update(cx, |root_view, cx| {
                                root_view.remap_inline_quotes(remapped, cx);
                            });
                        } else {
                            this.remap_inline_quotes(remapped, cx);
                        }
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
                cache.insert(item.id, (cache_key, entity.clone()));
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

        let item_id = item.id;
        div()
            .id(("tc-mb", item_id))
            .w_full()
            .h(px(height))
            .bg(self.theme.bg)
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_action(
                cx.listener(move |this, _: &aera_multibuffer::MoveUp, window, cx| {
                    if this.try_exit_tool_multibuffer_up(item_id, false, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(
                cx.listener(move |this, _: &aera_multibuffer::MoveLeft, window, cx| {
                    if this.try_exit_tool_multibuffer_up(item_id, true, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(
                cx.listener(move |this, _: &aera_multibuffer::MoveDown, window, cx| {
                    if this.try_exit_tool_multibuffer_down(item_id, false, window, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(cx.listener(
                move |this, _: &aera_multibuffer::MoveRight, window, cx| {
                    if this.try_exit_tool_multibuffer_down(item_id, true, window, cx) {
                        cx.stop_propagation();
                    }
                },
            ))
            .capture_action(cx.listener(
                move |this, _: &aera_multibuffer::MoveToDocEnd, window, cx| {
                    if this.try_exit_tool_multibuffer_doc_end(item_id, window, cx) {
                        cx.stop_propagation();
                    }
                },
            ))
            .capture_action(cx.listener(
                move |this, _: &aera_multibuffer::ClearSelection, window, cx| {
                    if this.try_exit_tool_multibuffer_escape(item_id, window, cx) {
                        cx.stop_propagation();
                    }
                },
            ))
            .capture_action(cx.listener(
                move |this, _: &crate::chat_view::ActivateFocused, window, cx| {
                    if this
                        .focused_tool_multibuffer_entity(item_id, window, cx)
                        .is_some()
                        && this
                            .model
                            .find_tool_call_by_id(item_id)
                            .is_some_and(|(_, _, tc)| !tc.diffs.is_empty())
                    {
                        this.request_review_diffs_for_item(item_id, cx);
                        cx.stop_propagation();
                    }
                },
            ))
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
        let (hunks, added, deleted) = if diff.hunks.is_empty() {
            aera_multibuffer::compute_diff_hunks(diff.old_text.as_deref(), &diff.new_text)
        } else {
            let mut parsed = Vec::with_capacity(diff.hunks.len());
            let mut file_added = 0usize;
            let mut file_deleted = 0usize;
            for th in &diff.hunks {
                let (hunk, a, d) = th.to_diff_hunk();
                if hunk.line_count() > 0 {
                    file_added += a;
                    file_deleted += d;
                    parsed.push(hunk);
                }
            }
            (parsed, file_added, file_deleted)
        };
        total_added += added;
        total_deleted += deleted;
        let total_lines: usize = hunks
            .iter()
            .map(aera_multibuffer::DiffHunk::line_count)
            .sum();
        if total_lines == 0 {
            continue;
        }
        let is_added = if diff.hunks.is_empty() {
            diff.old_text.is_none()
        } else {
            deleted == 0 && hunks.iter().all(|h| h.old_range.is_empty())
        };
        let status = if is_added {
            aera_multibuffer::FileDiffStatus::Added
        } else {
            aera_multibuffer::FileDiffStatus::Modified
        };
        let path_arc: Arc<str> = Arc::from(diff.path.as_str());
        let buf = aera_multibuffer::Buffer::new_lazy_diff(
            Arc::clone(&path_arc),
            1,
            total_lines,
            added,
            deleted,
        );
        let buf_id = mb.add_buffer(buf);
        let mut line_offset = 0usize;
        let mut is_first = true;
        for hunk in hunks {
            let line_count = hunk.line_count();
            if line_count == 0 {
                continue;
            }
            mb.add_excerpt(aera_multibuffer::Excerpt::new(
                buf_id,
                Arc::clone(&path_arc),
                status,
                line_offset..(line_offset + line_count),
                Some(Arc::new(hunk)),
                is_first,
            ));
            line_offset += line_count;
            is_first = false;
        }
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
    if badge == ToolBadge::Compact {
        return "compaction.txt".to_string();
    }
    let trimmed = tool_title.trim();
    for token in trimmed.split_whitespace().rev() {
        let clean = token.trim_matches(|c| c == '`' || c == '\'' || c == '"' || c == ',');
        if (!clean.ends_with('.') && clean.contains('.')) || clean.contains('/') {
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
