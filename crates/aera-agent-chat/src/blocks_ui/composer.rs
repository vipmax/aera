use super::*;

impl ChatView {
    pub(super) fn render_inline_quote_composer(
        &self,
        draft: &RenderableInlineDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let draft_id = draft.id;
        let input = draft.input.clone();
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

        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let owner_for_action = draft.owner_chat.clone();
        let owner_for_esc = draft.owner_chat.clone();
        let owner_for_close = draft.owner_chat.clone();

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
                let input = input.clone();
                cx.listener(move |_, paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input.update(cx, |inp, cx| {
                        inp.insert_image_paths(paths, window, cx);
                    });
                })
            })
            .capture_action(cx.listener(move |this, _: &ClearSelection, window, cx| {
                if let Some(ref owner) = owner_for_action {
                    if let Some(root) = owner.upgrade() {
                        root.update(cx, |root_view, cx| {
                            root_view.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    }
                } else {
                    this.dismiss_inline_quote(draft_id, Some(window), cx);
                }
                cx.stop_propagation();
            }))
            .capture_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        if let Some(ref owner) = owner_for_esc {
                            if let Some(root) = owner.upgrade() {
                                root.update(cx, |root_view, cx| {
                                    root_view.dismiss_inline_quote(draft_id, Some(window), cx);
                                });
                            }
                        } else {
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                        }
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
                                    .child(match &self.avatars.user_avatar {
                                        Some(img_src) => img(img_src.clone())
                                            .w(px(16.))
                                            .h(px(16.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .into_any_element(),
                                        None => crate::avatar_settings::render_default_user_avatar(
                                            16., t,
                                        ),
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(aera_ui::rem_px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.muted)
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(hint_text),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("iq-cancel", draft_id))
                                    .flex_shrink_0()
                                    .px(px(5.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .text_size(aera_ui::rem_px(12.))
                                    .text_color(t.dim)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            if let Some(ref owner) = owner_for_close {
                                                if let Some(root) = owner.upgrade() {
                                                    root.update(cx, |root_view, cx| {
                                                        root_view.dismiss_inline_quote(
                                                            draft_id,
                                                            Some(window),
                                                            cx,
                                                        );
                                                    });
                                                }
                                            } else {
                                                this.dismiss_inline_quote(
                                                    draft_id,
                                                    Some(window),
                                                    cx,
                                                );
                                            }
                                        }),
                                    )
                                    .child("×"),
                            ),
                    )
                    .child(div().w_full().min_w_0().child(input)),
            );
        TrackQuoteBounds::new(
            draft_id,
            self.selection_state.rendered_inline_quote_bounds.clone(),
            card,
        )
        .into_any_element()
    }

    pub fn render_composer_row(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_idx = self.model.items.len();
        if let Some(ref role) = self.subagent_role {
            let footer = self.render_subagent_readonly_footer(role, cx);
            return TrackRowBounds::new(
                u64::MAX,
                row_idx,
                self.selection_state.rendered_row_bounds.clone(),
                footer,
            )
            .into_any_element();
        }
        let av = self.effective_avatar_size();
        let text_pl = av + 14.0;
        let text_top = (av * 0.5 - 10.0 * self.theme.zoom()).max(0.0).round();
        let composer_pl = text_pl - 6.0;
        let composer_pt = (text_top - 6.0).max(0.0);
        let text_max_width = self.layout_widths.text_max_width;

        let ordered_drafts = self.ordered_inline_quote_drafts();
        let has_inline_drafts = !ordered_drafts.is_empty();
        let t = &self.theme;
        let main_input_border = t.border.opacity(0.6);

        let mut composer_blocks: Vec<AnyElement> = Vec::new();
        for draft in ordered_drafts {
            let draft_id = draft.id;
            let composer_input = draft.composer_input.clone();
            composer_blocks.push(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(self.render_composer_quote_badge(draft, cx))
                    .child(
                        div()
                            .id(("composer-iq-input", draft_id))
                            .debug_selector(move || format!("composer-iq-input-{draft_id}"))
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
                            .capture_action(cx.listener(
                                move |this, _: &ClearSelection, window, cx| {
                                    this.dismiss_inline_quote(draft_id, Some(window), cx);
                                    cx.stop_propagation();
                                },
                            ))
                            .capture_key_down(cx.listener(
                                move |this, ev: &gpui::KeyDownEvent, window, cx| {
                                    if ev.keystroke.key == "escape" {
                                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(composer_input),
                    )
                    .into_any_element(),
            );
        }
        composer_blocks.push(
            div()
                .debug_selector(|| "composer-main-input".to_string())
                .w_full()
                .min_w_0()
                .when(has_inline_drafts, |d| {
                    d.mt(px(2.))
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(main_input_border)
                })
                .child(self.input_state.clone())
                .into_any_element(),
        );

        let mirrored_subagent_approval: Option<AnyElement> = if self
            .queue
            .pending_permission
            .is_none()
            && self.queue.pending_elicitation.is_none()
        {
            if let Some((cid, child_order, ctitle, child_chat)) =
                self.first_pending_subagent_permission(cx)
            {
                let weak_self = cx.weak_entity();
                child_chat
                    .read(cx)
                    .queue
                    .pending_permission
                    .as_ref()
                    .map(|perm| {
                        self.render_mirrored_subagent_permission_card(
                            cid,
                            child_order,
                            &ctitle,
                            child_chat.clone(),
                            perm,
                            weak_self,
                        )
                    })
            } else if let Some((cid, ctitle, message, child_chat)) =
                self.first_pending_subagent_elicitation(cx)
            {
                Some(self.render_mirrored_subagent_elicitation_card(
                    cid, &ctitle, message, child_chat, cx,
                ))
            } else {
                None
            }
        } else {
            None
        };
        let running_subagents_strip = self.render_running_subagents_strip(cx);

        let composer_div = div()
            .id("composer-row")
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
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
                        .pb(
                            if self.queue.queued_prompts.is_empty()
                                && self.queue.pending_elicitation.is_none()
                            {
                                px(14.)
                            } else {
                                px(10.)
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
            .when_some(self.queue.pending_elicitation.as_ref(), |d, elicit| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pb(if self.queue.queued_prompts.is_empty() {
                            px(14.)
                        } else {
                            px(10.)
                        })
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_elicitation_card(elicit, cx)),
                        ),
                )
            })
            .when_some(mirrored_subagent_approval, |d, card| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(card),
                        ),
                )
            })
            .when_some(running_subagents_strip, |d, strip| {
                d.child(
                    div().w_full().pl(px(text_pl)).pr(px(12.)).pb(px(8.)).child(
                        div()
                            .w_full()
                            .min_w_0()
                            .when_some(text_max_width, |d, w| d.max_w(px(w)))
                            .child(strip),
                    ),
                )
            })
            .when(!self.queue.queued_prompts.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .pb(px(12.))
                        .child(self.render_queued_prompts(window, cx)),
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
                                    .gap(px(if has_inline_drafts { 8. } else { 4. }))
                                    .children(composer_blocks),
                            ),
                    ),
            );
        TrackRowBounds::new(
            u64::MAX,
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
        let snippet_joined = snippet_raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let snippet: SharedString = if snippet_joined.is_empty() {
            "(empty line)".into()
        } else {
            snippet_joined.into()
        };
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
                    .text_size(aera_ui::rem_px(11.))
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
                            .text_size(aera_ui::rem_px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .whitespace_nowrap()
                            .truncate()
                            .child(draft.source_label.clone()),
                    )
                    .child(
                        div()
                            .font(aera_ui::monospace_font())
                            .text_size(aera_ui::rem_px(11.))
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
                    .text_size(aera_ui::rem_px(10.5))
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
