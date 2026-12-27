use super::*;

/// Computes the avatar diameter for inline quote cards (placed to the left of the
/// vertical accent bar), scaling with the user's configured avatar size and UI zoom.
pub(crate) fn inline_quote_avatar_size(effective_avatar_size: f32, zoom: f32) -> f32 {
    let scale = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let eff = if effective_avatar_size.is_finite() && effective_avatar_size > 0.0 {
        effective_avatar_size
    } else {
        crate::avatar_settings::DEFAULT_AVATAR_SIZE * scale
    };
    (eff * 0.82).clamp(24.0 * scale, 50.0 * scale).round()
}

fn basename_only(path: &str) -> &str {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path.trim())
}

fn compact_composer_source_label(draft: &InlineQuoteDraft) -> SharedString {
    if let Some(ref mb) = draft.multibuffer {
        let start_name = basename_only(&mb.file_path);
        let end_name = mb.end_file_path.as_deref().map(basename_only);
        let loc = crate::quote::format_code_location_range(
            start_name,
            end_name,
            mb.start_lineno,
            mb.end_lineno,
        );
        if !loc.is_empty() {
            return loc.into();
        }
    } else if let Some(ref md) = draft.markdown {
        let name = basename_only(&md.file_path);
        let loc = crate::quote::format_code_location(name, md.start_lineno, md.end_lineno);
        if !loc.is_empty() {
            return loc.into();
        }
    }
    draft.source_label.clone()
}

pub(crate) fn render_inline_quote_user_avatar(
    user_avatar: Option<&Arc<gpui::Image>>,
    size_px: f32,
    theme: &ChatTheme,
) -> AnyElement {
    let avatar = match user_avatar {
        Some(img_src) => img(img_src.clone())
            .w(px(size_px))
            .h(px(size_px))
            .rounded_full()
            .flex_shrink_0()
            .into_any_element(),
        None => crate::avatar_settings::render_default_user_avatar(size_px, theme),
    };
    div()
        .self_start()
        .flex_shrink_0()
        .child(avatar)
        .into_any_element()
}

impl ChatView {
    pub(super) fn render_inline_quote_composer(
        &self,
        draft: &RenderableInlineDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let quote_av = inline_quote_avatar_size(self.effective_avatar_size(), t.zoom());
        let draft_id = draft.id;
        let input = draft.input.clone();
        let preview_raw = draft
            .selected_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let hint_text: SharedString = if preview_raw.is_empty() {
            "Selection".into()
        } else {
            preview_raw.into()
        };

        let hover_bg = t.hover;
        let target_for_action = draft.owner_chat.clone().unwrap_or_else(|| cx.weak_entity());
        let target_for_esc = target_for_action.clone();
        let target_for_close = target_for_action.clone();

        let card = div()
            .id(("inline-quote-card", draft_id))
            .w_full()
            .my(px(8.))
            .pl(px(10.))
            .pr(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(t.surface)
            .flex()
            .flex_row()
            .gap(px(10.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drop({
                let input = input.clone();
                cx.listener(move |_, paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input.update(cx, |inp, cx| {
                        inp.insert_external_paths(paths, window, cx);
                    });
                })
            })
            .on_drop({
                let input = input.clone();
                cx.listener(move |_, dragged: &aera_ui::DraggedFileEntry, window, cx| {
                    cx.stop_propagation();
                    input.update(cx, |inp, cx| {
                        inp.insert_dragged_file(dragged, window, cx);
                    });
                })
            })
            .capture_action(move |_: &ClearSelection, window, cx| {
                if let Some(target) = target_for_action.upgrade() {
                    target.update(cx, |view, cx| {
                        view.dismiss_inline_quote(draft_id, Some(window), cx);
                    });
                }
                cx.stop_propagation();
            })
            .capture_key_down(move |ev: &gpui::KeyDownEvent, window, cx| {
                let mods = &ev.keystroke.modifiers;
                if ev.keystroke.key == "escape" {
                    if let Some(target) = target_for_esc.upgrade() {
                        target.update(cx, |view, cx| {
                            view.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    }
                    cx.stop_propagation();
                } else if ev.keystroke.key == "tab"
                    && !mods.platform
                    && !mods.control
                    && !mods.alt
                    && !mods.function
                {
                    let forward = !mods.shift;
                    let cycled = target_for_esc.upgrade().is_some_and(|target| {
                        target.update(cx, |view, cx| {
                            view.cycle_inline_quote_draft(draft_id, forward, false, window, cx)
                        })
                    });
                    if cycled {
                        cx.stop_propagation();
                    }
                }
            })
            .child(render_inline_quote_user_avatar(
                self.avatars.user_avatar.as_ref(),
                quote_av,
                t,
            ))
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
                                    .items_stretch()
                                    .gap(px(6.))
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
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(5.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .tooltip(|_, cx| {
                                        crate::agent_panel::HeaderTooltip::new("Remove quote", cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(target) = target_for_close.upgrade() {
                                            target.update(cx, |view, cx| {
                                                view.dismiss_inline_quote(
                                                    draft_id,
                                                    Some(window),
                                                    cx,
                                                );
                                            });
                                        }
                                    })
                                    .child(
                                        svg()
                                            .data(crate::theme::CLOSE_SVG)
                                            .size(aera_ui::icon_px(11.))
                                            .text_color(t.muted)
                                            .flex_shrink_0(),
                                    ),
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

    fn render_composer_inline_quote_block(
        &self,
        draft: &InlineQuoteDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let draft_id = draft.id;
        let composer_input = draft.composer_input.clone();
        let stop = crate::chat_selection::ComposerStackStop::ComposerInlineQuote(draft_id);

        div()
            .mx(px(6.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(self.theme.surface)
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                                inp.insert_external_paths(paths, window, cx);
                            });
                        })
                    })
                    .on_drop({
                        let input = composer_input.clone();
                        cx.listener(move |_, dragged: &aera_ui::DraggedFileEntry, window, cx| {
                            cx.stop_propagation();
                            input.update(cx, |inp, cx| {
                                inp.insert_dragged_file(dragged, window, cx);
                            });
                        })
                    })
                    .capture_action(cx.listener(
                        move |this, _: &crate::text_input::Up, window, cx| {
                            if this.try_step_composer_input_up(stop, window, cx) {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .capture_action(cx.listener(
                        move |this, _: &crate::text_input::Down, window, cx| {
                            if this.try_step_composer_input_down(stop, window, cx) {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .capture_action(cx.listener(
                        move |this, _: &crate::text_input::Left, window, cx| {
                            if this.try_step_composer_input_left(stop, window, cx) {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .capture_action(cx.listener(
                        move |this, _: &crate::text_input::Right, window, cx| {
                            if this.try_step_composer_input_right(stop, window, cx) {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .capture_action(cx.listener(move |this, _: &ClearSelection, window, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                        cx.stop_propagation();
                    }))
                    .capture_key_down(cx.listener(
                        move |this, ev: &gpui::KeyDownEvent, window, cx| {
                            let mods = &ev.keystroke.modifiers;
                            if ev.keystroke.key == "escape" {
                                this.dismiss_inline_quote(draft_id, Some(window), cx);
                                cx.stop_propagation();
                            } else if ev.keystroke.key == "tab"
                                && !mods.platform
                                && !mods.control
                                && !mods.alt
                                && !mods.function
                                && this.cycle_inline_quote_draft(
                                    draft_id,
                                    !mods.shift,
                                    true,
                                    window,
                                    cx,
                                )
                            {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(composer_input),
            )
            .into_any_element()
    }

    fn render_composer_main_input_block(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "composer-main-input".to_string())
            .w_full()
            .min_w_0()
            .capture_action(cx.listener(|this, _: &crate::text_input::Up, window, cx| {
                if this.try_step_composer_input_up(
                    crate::chat_selection::ComposerStackStop::MainInput,
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(
                cx.listener(|this, _: &crate::text_input::Left, window, cx| {
                    if this.try_step_composer_input_left(
                        crate::chat_selection::ComposerStackStop::MainInput,
                        window,
                        cx,
                    ) {
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                let mods = &ev.keystroke.modifiers;
                if ev.keystroke.key != "tab"
                    || mods.platform
                    || mods.control
                    || mods.alt
                    || mods.function
                    || !this.input_state.read(cx).value().is_empty()
                {
                    return;
                }
                if !this.queue.inline_quote_drafts.is_empty() {
                    let ordered_ids: Vec<u64> = this
                        .ordered_inline_quote_drafts()
                        .into_iter()
                        .map(|d| d.id)
                        .collect();
                    if let Some(&target_id) = if mods.shift {
                        ordered_ids.last()
                    } else {
                        ordered_ids.first()
                    } && this.focus_composer_stack_stop(
                        crate::chat_selection::ComposerStackStop::ComposerInlineQuote(target_id),
                        !mods.shift,
                        None,
                        window,
                        cx,
                    ) {
                        cx.stop_propagation();
                        return;
                    }
                }
                if this.queue.pending_permission.is_some()
                    && this.focus_composer_stack_stop(
                        crate::chat_selection::ComposerStackStop::Permission,
                        true,
                        None,
                        window,
                        cx,
                    )
                {
                    cx.stop_propagation();
                }
            }))
            .child(crate::chat_view::MarkComposerMounted::new(
                self.scroll.composer_mounted.clone(),
                self.input_state.clone().into_any_element(),
            ))
            .into_any_element()
    }

    fn render_mirrored_subagent_approval(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.queue.pending_permission.is_some() || self.queue.pending_elicitation.is_some() {
            return None;
        }
        if let Some((cid, child_order, ctitle, child_chat)) =
            self.first_pending_subagent_permission(cx)
        {
            let weak_self = cx.weak_entity();
            return child_chat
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
                });
        }
        let (cid, ctitle, message, child_chat) = self.first_pending_subagent_elicitation(cx)?;
        Some(self.render_mirrored_subagent_elicitation_card(cid, &ctitle, message, child_chat, cx))
    }

    pub fn render_composer_row(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_idx = self.model.items.len();
        if let Some(ref role) = self.subagent_role {
            let footer = self.render_subagent_readonly_footer(role, window, cx);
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

        let has_inline_drafts = !self.queue.inline_quote_drafts.is_empty();
        let ordered_drafts = if has_inline_drafts {
            self.ordered_inline_quote_drafts()
        } else {
            Vec::new()
        };

        let mirrored_subagent_approval = self.render_mirrored_subagent_approval(cx);
        let running_subagents_strip = self.render_running_subagents_strip(cx);
        let session_notices_strip = self.render_session_notices_strip(cx);
        let wrap_slot = |child: AnyElement, pb: f32| {
            div().w_full().pl(px(text_pl)).pr(px(12.)).pb(px(pb)).child(
                div()
                    .w_full()
                    .min_w_0()
                    .when_some(text_max_width, |d, w| d.max_w(px(w)))
                    .child(child),
            )
        };

        let composer_div = div()
            .id("composer-row")
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .w_full()
            .px(px(18.))
            .when(row_idx == 0, |d| d.pt(px(14.)))
            .flex()
            .flex_col()
            .when_some(session_notices_strip, |d, notices| {
                d.child(wrap_slot(notices, 10.))
            })
            .when_some(self.queue.pending_permission.as_ref(), |d, perm| {
                let pb = if self.queue.queued_prompts.is_empty()
                    && self.queue.pending_elicitation.is_none()
                {
                    14.
                } else {
                    10.
                };
                d.child(wrap_slot(
                    self.render_permission_card(perm, window, cx)
                        .into_any_element(),
                    pb,
                ))
            })
            .when_some(self.queue.pending_elicitation.as_ref(), |d, elicit| {
                let pb = if self.queue.queued_prompts.is_empty() {
                    14.
                } else {
                    10.
                };
                d.child(wrap_slot(
                    self.render_elicitation_card(elicit, cx).into_any_element(),
                    pb,
                ))
            })
            .when_some(mirrored_subagent_approval, |d, card| {
                d.child(wrap_slot(card, 10.))
            })
            .when_some(running_subagents_strip, |d, strip| {
                d.child(wrap_slot(strip, 8.))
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
                    .mx(px(-18.))
                    .px(px(18.))
                    .pb(px(24.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.input_state.update(cx, |inp, cx| {
                                inp.on_mouse_down(ev, window, cx);
                            });
                        }),
                    )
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
                                            .children(ordered_drafts.into_iter().map(|draft| {
                                                self.render_composer_inline_quote_block(draft, cx)
                                            }))
                                            .child(self.render_composer_main_input_block(cx)),
                                    ),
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

    fn render_session_notices_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        const INFO_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M8 7.5V11"/><circle cx="8" cy="5.1" r="0.6" fill="currentColor"/></svg>"#;
        const WARN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M7.15 2.7a1 1 0 0 1 1.7 0l5.1 8.8a1 1 0 0 1-.86 1.5H2.91a1 1 0 0 1-.86-1.5l5.1-8.8Z"/><path d="M8 6.2V9.1"/><circle cx="8" cy="11.2" r="0.55" fill="currentColor"/></svg>"#;

        if self.queue.session_notices.is_empty() {
            return None;
        }

        let t = &self.theme;
        let hover_bg = t.hover;
        let cards = self.queue.session_notices.iter().map(|notice| {
            let notice_id = notice.id;
            let (accent, bg, icon_svg) = match notice.severity {
                crate::model::SessionNoticeSeverity::Info => (t.info, t.info_bg, Some(INFO_SVG)),
                crate::model::SessionNoticeSeverity::Warning => {
                    (t.accent, t.accent_tint_bg, Some(WARN_SVG))
                }
                crate::model::SessionNoticeSeverity::Error => {
                    (t.danger, t.danger_bg, Some(crate::theme::ALERT_SVG))
                }
                crate::model::SessionNoticeSeverity::Other(_) => (t.muted, t.surface, None),
            };
            let title: SharedString = notice.title.clone().into();
            let description: Option<SharedString> =
                notice.description.as_ref().map(|d| d.clone().into());

            div()
                .id(("session-notice", notice_id))
                .debug_selector(move || format!("session-notice-{notice_id}"))
                .w_full()
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(8.))
                .bg(bg)
                .flex()
                .items_start()
                .gap(px(8.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when_some(icon_svg, |d, icon| {
                    d.child(
                        div().pt(px(2.)).flex_shrink_0().child(
                            svg()
                                .data(icon)
                                .size(aera_ui::icon_px(13.))
                                .text_color(accent),
                        ),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .w_full()
                                .text_size(t.scaled_px(12.5))
                                .line_height(t.scaled_px(17.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.fg)
                                .child(title),
                        )
                        .when_some(description, |d, desc| {
                            d.child(
                                div()
                                    .w_full()
                                    .text_size(t.scaled_px(12.))
                                    .line_height(t.scaled_px(17.))
                                    .font_weight(t.font_weight)
                                    .text_color(t.muted)
                                    .child(desc),
                            )
                        }),
                )
                .child(
                    div()
                        .id(("session-notice-dismiss", notice_id))
                        .debug_selector(move || format!("session-notice-dismiss-{notice_id}"))
                        .flex_shrink_0()
                        .w(px(20.))
                        .h(px(20.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(|_, cx| {
                            crate::agent_panel::HeaderTooltip::new("Dismiss notice", cx)
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dismiss_session_notice(notice_id, cx);
                        }))
                        .child(
                            svg()
                                .data(crate::theme::CLOSE_SVG)
                                .size(aera_ui::icon_px(11.))
                                .text_color(t.muted)
                                .flex_shrink_0(),
                        ),
                )
        });

        Some(
            div()
                .id("session-notices")
                .debug_selector(|| "session-notices".to_string())
                .w_full()
                .max_h(px(192.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(cards)
                .into_any_element(),
        )
    }

    pub(super) fn render_composer_quote_badge(
        &self,
        draft: &InlineQuoteDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let hover_fg = t.fg;
        let draft_id = draft.id;
        let can_jump = self.can_jump_to_inline_quote_origin(draft);
        let is_external = draft.multibuffer.is_some()
            || draft.terminal.is_some()
            || draft.markdown.is_some()
            || draft.subagent.is_some();
        let snippet_raw = if draft.selected_text.trim().is_empty() {
            draft.context_text.as_str()
        } else {
            draft.selected_text.as_str()
        };
        let snippet_joined = snippet_raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let label: SharedString = if is_external {
            let source = compact_composer_source_label(draft);
            if snippet_joined.is_empty() {
                source
            } else {
                format!("{source} · {snippet_joined}").into()
            }
        } else if snippet_joined.is_empty() {
            "Selection".into()
        } else {
            snippet_joined.into()
        };

        div()
            .id(("composer-iq-badge", draft_id))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .id(("composer-iq-origin", draft_id))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_stretch()
                    .gap(px(6.))
                    .cursor_pointer()
                    .when(can_jump, |d| {
                        d.hover(move |s| s.text_color(hover_fg)).tooltip(|_, cx| {
                            crate::agent_panel::HeaderTooltip::new("Go to original quote", cx)
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.jump_to_inline_quote_origin(draft_id, window, cx);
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
                            .text_size(aera_ui::rem_px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted)
                            .when(can_jump, |d| d.hover(move |s| s.text_color(hover_fg)))
                            .whitespace_nowrap()
                            .truncate()
                            .child(label),
                    ),
            )
            .child(
                div()
                    .id(("composer-iq-remove", draft_id))
                    .flex_shrink_0()
                    .w(px(20.))
                    .h(px(20.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(|_, cx| crate::agent_panel::HeaderTooltip::new("Remove quote", cx))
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
                    .child(
                        svg()
                            .data(crate::theme::CLOSE_SVG)
                            .size(aera_ui::icon_px(11.))
                            .text_color(t.muted)
                            .flex_shrink_0(),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{basename_only, inline_quote_avatar_size};

    #[test]
    fn inline_quote_avatar_size_scales_and_clamps_cleanly() {
        assert_eq!(inline_quote_avatar_size(24.0, 1.0), 24.0);
        assert_eq!(inline_quote_avatar_size(46.0, 1.0), 38.0);
        assert_eq!(inline_quote_avatar_size(64.0, 1.0), 50.0);
        assert_eq!(inline_quote_avatar_size(46.0 * 1.5, 1.5), 57.0);
        assert_eq!(inline_quote_avatar_size(f32::NAN, f32::NAN), 38.0);
    }

    #[test]
    fn basename_only_strips_unix_and_windows_directories() {
        assert_eq!(
            basename_only(
                "/Users/max/dev/aera/crates/aera-agent-chat/src/chat_view/inline_quotes.rs"
            ),
            "inline_quotes.rs"
        );
        assert_eq!(basename_only(r"C:\repo\src\main.rs"), "main.rs");
        assert_eq!(basename_only("/Users/max/dev/aera/"), "aera");
        assert_eq!(basename_only("README.md"), "README.md");
    }
}
