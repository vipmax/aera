use super::*;

impl ChatView {
    pub(super) fn render_inline_quote_composer(
        &self,
        draft: &InlineQuoteDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let draft_id = draft.id;
        let disconnected = self.acp.is_acp && self.acp.cmd_tx.is_none();
        let will_queue = self.acp.is_connecting
            || self.model.is_streaming
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some();
        let can_submit = !disconnected
            && (!draft.input.read(cx).parts().is_empty()
                || !self.input_state.read(cx).parts().is_empty()
                || self.has_sendable_inline_quotes(cx));
        let send_label = if will_queue { "Queue" } else { "Send" };

        let preview_raw = draft
            .selected_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let hint_text: SharedString = if preview_raw.is_empty() {
            "Reply to selection".into()
        } else {
            format!("Reply to \"{preview_raw}\"").into()
        };

        let send_hover_bg = t.accent_tint_hover_bg;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;

        let card = div()
            .id(("inline-quote-card", draft_id))
            .w_full()
            .my(px(8.))
            .pl(px(6.))
            .pr(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(t.surface)
            .flex()
            .flex_row()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drop({
                let input = draft.input.clone();
                cx.listener(move |_, paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input.update(cx, |inp, cx| {
                        inp.insert_image_paths(paths, window, cx);
                    });
                })
            })
            .capture_action(cx.listener(move |this, _: &ClearSelection, window, cx| {
                this.dismiss_inline_quote(draft_id, Some(window), cx);
                cx.stop_propagation();
            }))
            .capture_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                div()
                    .w(px(3.))
                    .self_stretch()
                    .my(px(2.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(t.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        img(self.avatars.user_avatar.clone())
                                            .w(px(16.))
                                            .h(px(16.))
                                            .rounded_full()
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.muted)
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(hint_text),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .id(("iq-send", draft_id))
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded(px(5.))
                                            .bg(if can_submit {
                                                t.accent_tint_bg
                                            } else {
                                                t.control
                                            })
                                            .border_1()
                                            .border_color(if can_submit {
                                                t.accent_tint_border
                                            } else {
                                                t.border
                                            })
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if can_submit { t.accent } else { t.dim })
                                            .when(can_submit, |d| {
                                                d.cursor_pointer()
                                                    .hover(move |s| s.bg(send_hover_bg))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.submit_inline_quotes(cx);
                                                        }),
                                                    )
                                            })
                                            .child(send_label),
                                    )
                                    .child(
                                        div()
                                            .id(("iq-cancel", draft_id))
                                            .px(px(5.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .text_size(px(12.))
                                            .text_color(t.dim)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.dismiss_inline_quote(
                                                        draft_id,
                                                        Some(window),
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child("×"),
                                    ),
                            ),
                    )
                    .child(div().w_full().min_w_0().child(draft.input.clone())),
            );
        TrackQuoteBounds::new(
            draft_id,
            self.selection_state.rendered_inline_quote_bounds.clone(),
            card,
        )
        .into_any_element()
    }

    pub fn render_composer_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let row_idx = self.model.items.len();
        let av = self.avatars.size;
        let text_pl = av + 14.0;
        let text_top = (av * 0.5 - 10.0).max(0.0).round();
        let composer_pl = text_pl - 6.0;
        let composer_pt = (text_top - 6.0).max(0.0);
        let text_max_width = self.layout_widths.text_max_width;

        let ordered_drafts = self.ordered_inline_quote_drafts();
        let has_inline_drafts = !ordered_drafts.is_empty();
        let has_main_input_content = !self.input_state.read(cx).value().trim().is_empty()
            || !self.input_state.read(cx).images().is_empty();

        let mut composer_blocks: Vec<AnyElement> = Vec::new();
        for draft in ordered_drafts {
            let draft_id = draft.id;
            let composer_input = draft.composer_input.clone();
            composer_blocks.push(self.render_composer_quote_badge(draft, cx));
            composer_blocks.push(
                div()
                    .id(("composer-iq-input", draft_id))
                    .w_full()
                    .min_w_0()
                    .on_drop({
                        let input = composer_input.clone();
                        cx.listener(move |_, paths: &gpui::ExternalPaths, window, cx| {
                            cx.stop_propagation();
                            input.update(cx, |inp, cx| {
                                inp.insert_image_paths(paths, window, cx);
                            });
                        })
                    })
                    .capture_action(cx.listener(move |this, _: &ClearSelection, window, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                        cx.stop_propagation();
                    }))
                    .capture_key_down(cx.listener(
                        move |this, ev: &gpui::KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                this.dismiss_inline_quote(draft_id, Some(window), cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(composer_input)
                    .into_any_element(),
            );
        }
        if !has_inline_drafts || has_main_input_content {
            composer_blocks.push(
                div()
                    .w_full()
                    .min_w_0()
                    .child(self.input_state.clone())
                    .into_any_element(),
            );
        }

        let composer_div = div()
            .id("composer-row")
            .w_full()
            .px(px(18.))
            .when(row_idx == 0, |d| d.pt(px(14.)))
            .pb(px(24.))
            .flex()
            .flex_col()
            .when_some(self.queue.pending_permission.as_ref(), |d, perm| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pt(px(4.))
                        .pb(
                            if self.queue.queued_prompts.is_empty()
                                && self.queue.stashed_input_draft.is_none()
                            {
                                px(14.)
                            } else {
                                px(8.)
                            },
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_permission_card(perm, cx)),
                        ),
                )
            })
            .when(!self.queue.queued_prompts.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pt(px(4.))
                        .pb(if self.queue.stashed_input_draft.is_none() {
                            px(14.)
                        } else {
                            px(8.)
                        })
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_queued_prompts_card(cx)),
                        ),
                )
            })
            .when_some(self.queue.stashed_input_draft.as_ref(), |d, draft| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pt(px(2.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_stashed_draft_bar(draft, cx)),
                        ),
                )
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .min_h(px(av))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .child(self.render_avatar(&AuthorRole::User, cx)),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl(px(composer_pl))
                            .pr(px(6.))
                            .pt(px(if has_inline_drafts {
                                (text_top - 4.0).max(0.0)
                            } else {
                                composer_pt
                            }))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .when_some(text_max_width, |d, w| d.max_w(px(w + 12.0)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(composer_blocks),
                            ),
                    ),
            );
        TrackRowBounds::new(
            row_idx,
            self.selection_state.rendered_row_bounds.clone(),
            composer_div,
        )
        .into_any_element()
    }

    pub(super) fn render_composer_quote_badge(
        &self,
        draft: &InlineQuoteDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let badge_hover = t.user_bubble_hover_bg;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let draft_id = draft.id;
        let snippet_raw = if draft.selected_text.trim().is_empty() {
            draft.context_text.as_str()
        } else {
            draft.selected_text.as_str()
        };
        let snippet: SharedString = snippet_raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .into();
        let composer_input = draft.composer_input.clone();
        let group_name: SharedString = format!("composer-iq-badge-grp-{draft_id}").into();

        div()
            .id(("composer-iq-badge", draft_id))
            .group(group_name.clone())
            .mx(px(6.))
            .pl(px(6.))
            .pr(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(t.user_bubble_bg)
            .hover(move |s| s.bg(badge_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    cx.stop_propagation();
                    let focus = composer_input.focus_handle(cx);
                    window.focus(&focus, cx);
                }),
            )
            .child(
                div()
                    .w(px(3.))
                    .self_stretch()
                    .my(px(2.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(t.accent),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.accent)
                    .child("❝"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .whitespace_nowrap()
                            .truncate()
                            .child(draft.source_label.clone()),
                    )
                    .child(
                        div()
                            .font(aera_ui::monospace_font())
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .whitespace_nowrap()
                            .truncate()
                            .child(snippet),
                    ),
            )
            .child(
                div()
                    .id(("composer-iq-remove", draft_id))
                    .flex_shrink_0()
                    .w(px(18.))
                    .h(px(18.))
                    .rounded_full()
                    .bg(t.control)
                    .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(t.muted)
                    .cursor_pointer()
                    .opacity(0.65)
                    .group_hover(group_name, |s| s.opacity(1.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                            if this.queue.inline_quote_drafts.is_empty() {
                                let focus = this.input_state.focus_handle(cx);
                                window.focus(&focus, cx);
                            }
                        }),
                    )
                    .child("×"),
            )
            .into_any_element()
    }
}
