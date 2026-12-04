use gpui::{Animation, AnimationExt as _, pulsating_between};

use crate::aura::AURA_BREATHE_DURATION_MS;

use super::*;

impl ChatView {
    pub fn respond_permission(&mut self, option_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(perm) = self.queue.pending_permission.take() {
            let _ = perm.reply.try_send(option_id);
            self.sync_input_placeholder(cx);
            self.remeasure_permission_rows();
            let _ = self.dispatch_next_queued_if_ready(cx);
            cx.notify();
        }
    }

    pub fn submit_input(&mut self, cx: &mut Context<Self>) {
        self.submit_all_pending_inputs(cx);
    }

    pub(super) fn submit_all_pending_inputs(&mut self, cx: &mut Context<Self>) {
        let main_parts = self.input_state.read(cx).parts();
        let has_inline_sendable = self.has_sendable_inline_quotes(cx);
        if main_parts.is_empty() && !has_inline_sendable {
            return;
        }
        if self.acp.is_acp && self.acp.cmd_tx.is_none() && !self.acp.is_auth_required() {
            self.show_toast("Agent disconnected", cx);
            return;
        }

        let (inline_parts, affected_item_ids) = self.collect_sendable_inline_quote_parts(cx);
        let mut combined_parts = Vec::new();
        for part in inline_parts.into_iter().chain(main_parts.iter().cloned()) {
            match (combined_parts.last_mut(), part) {
                (Some(PromptPart::Text(prev)), PromptPart::Text(next)) => {
                    if !prev.is_empty() && !next.is_empty() {
                        prev.push_str(
                            "

",
                        );
                    }
                    prev.push_str(&next);
                }
                (_, other) => combined_parts.push(other),
            }
        }

        if combined_parts.is_empty() {
            return;
        }

        if !affected_item_ids.is_empty() {
            for item_id in affected_item_ids {
                self.remeasure_item_by_id(item_id);
            }
            self.remeasure_composer_row();
        }

        if !main_parts.is_empty() {
            self.input_state.update(cx, |state, cx| {
                state.set_value("", cx);
            });
        }

        if self.acp.is_connecting
            || self.acp.is_auth_required()
            || self.model.is_streaming
            || self.turn_diff.finalizing
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
        {
            self.enqueue_parts(combined_parts, cx);
            return;
        }

        let _ = self.dispatch_prompt_parts(combined_parts, true, cx);
    }

    pub(super) fn enqueue_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        if parts.is_empty() {
            return;
        }
        let id = self.queue.next_queued_id;
        self.queue.next_queued_id += 1;
        let input = cx.new(|cx| {
            let mut inp = PromptInput::new("Queued message…", cx);
            inp.set_parts(parts, cx);
            inp
        });
        let sub_submit = cx.subscribe(&input, move |this, ent, _: &SubmitPrompt, cx| {
            if !ent.read(cx).has_sendable_content() {
                this.remove_queued_prompt(id, cx);
            }
            this.scroll.pending_restore_focus = true;
            cx.notify();
        });
        let sub_img = cx.subscribe(&input, |this, _, ev: &OpenImageRequested, cx| {
            this.open_image_viewer(
                OpenImageViewerRequested {
                    image: ev.image.clone(),
                    width: ev.width,
                    height: ev.height,
                    title: ev.label.clone(),
                },
                None,
                cx,
            );
        });
        let mut last_layout_rev = input.read(cx).layout_revision();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let rev = ent.read(cx).layout_revision();
            if rev != last_layout_rev {
                last_layout_rev = rev;
                this.remeasure_composer_row();
                cx.notify();
            }
        });

        let at_bottom = self.is_at_bottom();
        self.queue.queued_prompts.push(QueuedPrompt {
            id,
            input,
            _subscriptions: vec![sub_submit, sub_img, sub_obs],
        });
        if at_bottom {
            self.scroll.follow_tail_on_overflow = true;
        }
        self.remeasure_composer_row();
        if at_bottom {
            self.scroll_to_end();
        }
        self.sync_input_placeholder(cx);
        cx.notify();
    }

    pub(super) fn dispatch_prompt_parts(
        &mut self,
        parts: Vec<PromptPart>,
        scroll_to_bottom: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if parts.is_empty() {
            return false;
        }
        if self.acp.is_acp && self.acp.cmd_tx.is_none() {
            self.show_toast("Agent disconnected", cx);
            return false;
        }

        let (seq, ops) = self.model.begin_user_parts_and_agent_turn(&parts);
        let user_turn_id = self.model.last_user_turn_id();
        self.apply_ops(ops);
        self.remeasure_composer_row();
        if scroll_to_bottom {
            self.scroll_to_end();
        }
        self.sync_input_placeholder(cx);
        cx.notify();

        let turn_id = self.model.active_streaming_turn_id().unwrap_or(0);
        let sid = self.model.session_id.clone();
        if let Some(tx) = self.acp.cmd_tx.clone() {
            let blocks: Vec<ContentBlock> = parts
                .into_iter()
                .map(|part| match part {
                    PromptPart::Text(text) => ContentBlock::Text(TextContent::new(text)),
                    PromptPart::Image(img) => ContentBlock::Image(ImageContent::new(
                        crate::model::encode_base64(&img.bytes),
                        img.mime_type.to_string(),
                    )),
                })
                .collect();
            if let (Some(backend), Some(dir)) = (
                self.turn_diff.backend.clone(),
                self.turn_diff.working_dir.clone().filter(|d| d.exists()),
            ) {
                self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
                let diff_gen = self.turn_diff.generation;
                self.turn_diff.live_in_flight = false;
                self.turn_diff.live_pending = false;
                self.turn_diff.active_snapshot = None;
                let dir_bg = dir.clone();
                self.acp.active_prompt_task = Some(cx.spawn(async move |this, cx| {
                    let (snapshot, cp_value) = cx
                        .background_executor()
                        .spawn(async move {
                            let snap = backend.capture_snapshot(&dir_bg);
                            let cp = snap
                                .as_ref()
                                .and_then(|s| backend.snapshot_to_checkpoint(s));
                            (snap, cp)
                        })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.acp.active_prompt_task = None;
                        if view.turn_diff.generation != diff_gen
                            || !view.model.is_streaming
                            || view.model.active_streaming_turn_id() != Some(turn_id)
                        {
                            return;
                        }
                        if let Some(cp_val) = cp_value
                            && let Some(u_turn_id) = user_turn_id
                        {
                            let ops = view.model.set_checkpoint_for_turn(
                                u_turn_id,
                                TurnCheckpoint {
                                    snapshot: cp_val,
                                    undo_restore_snapshot: None,
                                },
                            );
                            view.apply_ops(ops);
                        }
                        if let Some(snap) = snapshot {
                            view.turn_diff.active_snapshot = Some((turn_id, dir, snap));
                        }
                        if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
                            view.show_toast("Failed to send message", cx);
                        }
                    });
                }));
            } else if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
                self.show_toast("Failed to send message", cx);
            }
        } else {
            let text_summary: String = parts
                .into_iter()
                .map(|p| match p {
                    PromptPart::Text(t) => t,
                    PromptPart::Image(_) => "[image]".to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.model.bump_mock_context_usage();
            if let (Some(backend), Some(dir)) = (
                self.turn_diff.backend.clone(),
                self.turn_diff.working_dir.clone().filter(|d| d.exists()),
            ) {
                self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
                let diff_gen = self.turn_diff.generation;
                self.turn_diff.live_in_flight = false;
                self.turn_diff.live_pending = false;
                self.turn_diff.active_snapshot = None;
                let dir_bg = dir.clone();
                self.acp.active_prompt_task = Some(cx.spawn(async move |this, cx| {
                    let (snapshot, cp_value) = cx
                        .background_executor()
                        .spawn(async move {
                            let snap = backend.capture_snapshot(&dir_bg);
                            let cp = snap
                                .as_ref()
                                .and_then(|s| backend.snapshot_to_checkpoint(s));
                            (snap, cp)
                        })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.acp.active_prompt_task = None;
                        if view.turn_diff.generation != diff_gen
                            || !view.model.is_streaming
                            || view.model.active_streaming_turn_id() != Some(turn_id)
                        {
                            return;
                        }
                        if let Some(cp_val) = cp_value
                            && let Some(u_turn_id) = user_turn_id
                        {
                            let ops = view.model.set_checkpoint_for_turn(
                                u_turn_id,
                                TurnCheckpoint {
                                    snapshot: cp_val,
                                    undo_restore_snapshot: None,
                                },
                            );
                            view.apply_ops(ops);
                        }
                        if let Some(snap) = snapshot {
                            view.turn_diff.active_snapshot = Some((turn_id, dir, snap));
                        }
                        view.spawn_stream_task(sid, text_summary, seq, cx);
                    });
                }));
            } else {
                self.spawn_stream_task(sid, text_summary, seq, cx);
            }
        }
        true
    }

    pub fn dispatch_next_queued_if_ready(&mut self, cx: &mut Context<Self>) -> bool {
        if self.acp.is_connecting
            || self.acp.is_auth_required()
            || self.model.is_streaming
            || self.turn_diff.finalizing
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
            || (self.acp.is_acp && self.acp.cmd_tx.is_none())
        {
            return false;
        }
        let was_at_bottom = self.is_at_bottom();
        while !self.queue.queued_prompts.is_empty() {
            let next = self.queue.queued_prompts.remove(0);
            let next_focus = next.input.focus_handle(cx);
            let parts = next.parts(cx);
            if parts.is_empty() {
                self.scroll.pending_restore_focus_from.push(next_focus);
                self.remeasure_composer_row();
                cx.notify();
                continue;
            }
            if !self.dispatch_prompt_parts(parts, was_at_bottom, cx) {
                self.queue.queued_prompts.insert(0, next);
                self.remeasure_composer_row();
                cx.notify();
                return false;
            }
            self.scroll.pending_restore_focus_from.push(next_focus);
            return true;
        }
        false
    }

    pub fn send_queued_prompt_now(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.acp.is_connecting
            || self.acp.is_auth_required()
            || self.model.is_streaming
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
            || (self.acp.is_acp && self.acp.cmd_tx.is_none())
        {
            return;
        }
        let Some(ix) = self
            .queue
            .queued_prompts
            .iter()
            .position(|item| item.id == id)
        else {
            return;
        };
        let parts = self.queue.queued_prompts[ix].parts(cx);
        if parts.is_empty() {
            let item = self.queue.queued_prompts.remove(ix);
            self.scroll
                .pending_restore_focus_from
                .push(item.input.focus_handle(cx));
            self.remeasure_composer_row();
            cx.notify();
            return;
        }
        if self.turn_diff.finalizing {
            if ix > 0 {
                let item = self.queue.queued_prompts.remove(ix);
                self.queue.queued_prompts.insert(0, item);
                self.remeasure_composer_row();
                cx.notify();
            }
            return;
        }
        let item = self.queue.queued_prompts.remove(ix);
        let item_focus = item.input.focus_handle(cx);
        if self.dispatch_prompt_parts(parts, true, cx) {
            self.scroll.pending_restore_focus_from.push(item_focus);
        } else {
            self.queue.queued_prompts.insert(ix, item);
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn move_queued_prompt_up(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(ix) = self
            .queue
            .queued_prompts
            .iter()
            .position(|item| item.id == id)
            && ix > 0
        {
            self.queue.queued_prompts.swap(ix, ix - 1);
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn remove_queued_prompt(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(ix) = self
            .queue
            .queued_prompts
            .iter()
            .position(|item| item.id == id)
        {
            let item = self.queue.queued_prompts.remove(ix);
            self.scroll
                .pending_restore_focus_from
                .push(item.input.focus_handle(cx));
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn clear_queued_prompts(&mut self, cx: &mut Context<Self>) {
        if self.queue.queued_prompts.is_empty() {
            return;
        }
        for item in self.queue.queued_prompts.drain(..) {
            self.scroll
                .pending_restore_focus_from
                .push(item.input.focus_handle(cx));
        }
        self.remeasure_composer_row();
        cx.notify();
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(super) fn spawn_stream_task(
        &mut self,
        sid: SessionId,
        prompt: String,
        turn_seq: u32,
        cx: &mut Context<Self>,
    ) {
        let steps = acp_mock::mock_stream_steps(sid, &prompt, turn_seq);
        self.acp.mock_stream_task = Some(cx.spawn(async move |this, cx| {
            for (delay, notif) in steps {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |view, cx| {
                    let prev_turn = view.model.active_streaming_turn_id();
                    let was_streaming = view.model.is_streaming;
                    let ops = view.model.apply_acp_notification(notif);
                    view.apply_ops(ops);
                    view.start_aura_fade_if_needed(prev_turn, cx);
                    if was_streaming && !view.model.is_streaming {
                        view.finalize_turn_diff(prev_turn, true, cx);
                        view.sync_input_placeholder(cx);
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |view, cx| {
                if !view.model.is_streaming {
                    let _ = view.dispatch_next_queued_if_ready(cx);
                    view.sync_input_placeholder(cx);
                }
            });
        }));
    }

    pub(crate) fn render_permission_card(
        &self,
        perm: &PendingPermission,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let hover_bg = t.hover;
        let title = SharedString::from(perm.title.clone());
        let stacked = should_stack_permission_options(&perm.options);
        let primary_ix = primary_allow_option_index(&perm.options);
        let has_reject_option = perm.options.iter().any(|opt| {
            matches!(
                opt.kind,
                PermissionKind::RejectOnce | PermissionKind::RejectAlways
            )
        });
        let dismiss_label = if has_reject_option { "Dismiss" } else { "Deny" };

        let options_el = if stacked {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(perm.options.iter().enumerate().map(|(ix, opt)| {
                    let option_id = opt.option_id.clone();
                    let label = SharedString::from(opt.name.clone());
                    let is_primary = primary_ix == Some(ix);
                    let is_reject = matches!(
                        opt.kind,
                        PermissionKind::RejectOnce | PermissionKind::RejectAlways
                    );
                    let (badge_bg, badge_fg) = if is_primary {
                        (t.accent_tint_bg, t.accent)
                    } else if is_reject {
                        (t.surface, t.danger)
                    } else {
                        (t.surface, t.muted)
                    };
                    div()
                        .id(("perm-opt", ix))
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(7.))
                        .bg(t.control)
                        .cursor_pointer()
                        .hover(move |s| s.bg(if is_reject { danger_bg } else { hover_bg }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.respond_permission(Some(option_id.clone()), cx);
                            }),
                        )
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .mt(px(1.))
                                .w(px(18.))
                                .h(px(18.))
                                .flex_shrink_0()
                                .rounded(px(5.))
                                .bg(badge_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(badge_fg)
                                .child(format!("{}", ix + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .line_height(px(17.5))
                                .text_color(if is_reject { t.muted } else { t.text })
                                .child(label),
                        )
                }))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .children(perm.options.iter().enumerate().map(|(ix, opt)| {
                    let option_id = opt.option_id.clone();
                    let label = SharedString::from(opt.name.clone());
                    let is_primary = primary_ix == Some(ix);
                    let is_reject = matches!(
                        opt.kind,
                        PermissionKind::RejectOnce | PermissionKind::RejectAlways
                    );
                    let (bg, fg, btn_hover_bg, btn_hover_fg) = if is_primary {
                        (t.accent, t.accent_fg, t.accent_hover, t.accent_fg)
                    } else if is_reject {
                        (t.control, t.muted, t.danger_bg, t.danger)
                    } else {
                        (t.control, t.fg, t.hover, t.fg)
                    };
                    div()
                        .id(("perm-opt", ix))
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .bg(bg)
                        .text_color(fg)
                        .text_size(px(12.))
                        .font_weight(if is_primary {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .cursor_pointer()
                        .hover(move |s| s.bg(btn_hover_bg).text_color(btn_hover_fg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.respond_permission(Some(option_id.clone()), cx);
                            }),
                        )
                        .child(label)
                }))
                .into_any_element()
        };

        div()
            .w_full()
            .rounded(px(10.))
            .bg(t.surface)
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(t.accent))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.muted)
                                    .child("Permission Required"),
                            )
                            .when_some(perm.tool_kind.as_ref(), |d, kind| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(t.control)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.dim)
                                        .child(kind.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("perm-cancel")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .cursor_pointer()
                            .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.respond_permission(None, cx);
                                }),
                            )
                            .child(dismiss_label),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(px(18.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.fg)
                    .child(title),
            )
            .when_some(perm.detail.as_ref(), |d, detail| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(9.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(t.bg)
                        .font(aera_ui::monospace_font())
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.muted)
                        .child(detail.clone()),
                )
            })
            .child(options_el)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
    }

    pub(crate) fn render_queued_prompts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let av = self.avatars.size;
        let text_pl = av + 14.0;
        let text_top = (av * 0.5 - 10.0).max(0.0).round();
        let composer_pl = text_pl - 6.0;
        let composer_pt = (text_top - 6.0).max(0.0);
        let text_max_width = self.layout_widths.text_max_width;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let hover_bg = t.hover;
        let fg = t.fg;
        let is_paused = !self.model.is_streaming
            && !self.turn_diff.finalizing
            && !self.acp.is_connecting
            && !self.acp.pending_replay_clear
            && self.queue.pending_permission.is_none();
        let can_dispatch_now = is_paused
            && !self.acp.is_auth_required()
            && (!self.acp.is_acp || self.acp.cmd_tx.is_some());
        let count = self.queue.queued_prompts.len();
        let status_col_w = if is_paused {
            if count >= 1000 { px(56.) } else { px(52.) }
        } else if count == 1 {
            px(52.)
        } else if count >= 1000 {
            px(54.)
        } else if count >= 100 {
            px(46.)
        } else {
            px(40.)
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(
                self.queue
                    .queued_prompts
                    .iter()
                    .enumerate()
                    .map(|(ix, item)| {
                        let item_id = item.id;
                        let is_next = ix == 0 && !is_paused;
                        let input_entity = item.input.clone();
                        let status_label: SharedString = if is_paused {
                            if ix == 0 {
                                "Paused".into()
                            } else {
                                format!("#{}", ix + 1).into()
                            }
                        } else if is_next {
                            if count == 1 {
                                "Queued".into()
                            } else {
                                "Next".into()
                            }
                        } else {
                            format!("#{}", ix + 1).into()
                        };
                        let status_dot_color = if is_next { t.accent } else { t.dim };
                        let status_text_color = if is_next { t.accent } else { t.dim };

                        div()
                            .id(("queued-item", item_id))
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
                                    .pt(px(composer_pt))
                                    .flex()
                                    .flex_col()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .when_some(text_max_width, |d, w| d.max_w(px(w + 12.0)))
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .id(("queued-input-wrap", item_id))
                                                    .w_full()
                                                    .min_w_0()
                                                    .capture_action(cx.listener(
                                                        |this, _: &ClearSelection, window, cx| {
                                                            let focus =
                                                                this.input_state.focus_handle(cx);
                                                            window.focus(&focus, cx);
                                                            cx.stop_propagation();
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .capture_key_down(cx.listener(
                                                        |this,
                                                         ev: &gpui::KeyDownEvent,
                                                         window,
                                                         cx| {
                                                            if ev.keystroke.key == "escape" {
                                                                let focus = this
                                                                    .input_state
                                                                    .focus_handle(cx);
                                                                window.focus(&focus, cx);
                                                                cx.stop_propagation();
                                                                cx.notify();
                                                            }
                                                        },
                                                    ))
                                                    .child(input_entity.clone()),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .px(px(6.))
                                                    .pt(px(1.))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .child(
                                                        div()
                                                            .min_w(status_col_w)
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(5.))
                                                            .child({
                                                                let dot = div()
                                                                    .w(px(5.))
                                                                    .h(px(5.))
                                                                    .rounded_full()
                                                                    .bg(status_dot_color);
                                                                if is_next {
                                                                    dot.with_animation(
                                                                        ("queued-dot-pulse", item_id),
                                                                        Animation::new(
                                                                            Duration::from_millis(
                                                                                AURA_BREATHE_DURATION_MS,
                                                                            ),
                                                                        )
                                                                        .repeat_synced()
                                                                        .with_easing(
                                                                            pulsating_between(
                                                                                0.0, 1.0,
                                                                            ),
                                                                        ),
                                                                        |el, p| {
                                                                            el.opacity(
                                                                                0.45 + 0.55 * p,
                                                                            )
                                                                        },
                                                                    )
                                                                    .into_any_element()
                                                                } else {
                                                                    dot.into_any_element()
                                                                }
                                                            })
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.))
                                                                    .text_color(status_text_color)
                                                                    .child(status_label),
                                                            ),
                                                    )
                                                    .when(ix > 0, |d| {
                                                        d.child(
                                                            div()
                                                                .id(("queued-up", item_id))
                                                                .px(px(5.))
                                                                .py(px(1.))
                                                                .rounded(px(4.))
                                                                .text_size(px(11.5))
                                                                .text_color(t.muted)
                                                                .cursor_pointer()
                                                                .hover(move |s| {
                                                                    s.bg(hover_bg).text_color(fg)
                                                                })
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.move_queued_prompt_up(
                                                                                item_id,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ),
                                                                )
                                                                .child("↑"),
                                                        )
                                                    })
                                                    .when(can_dispatch_now, |d| {
                                                        let input_for_send = input_entity.clone();
                                                        d.child(
                                                            div()
                                                                .id(("queued-send", item_id))
                                                                .px(px(6.))
                                                                .py(px(1.))
                                                                .rounded(px(4.))
                                                                .bg(t.surface)
                                                                .border_1()
                                                                .border_color(t.border)
                                                                .text_size(px(11.))
                                                                .text_color(t.muted)
                                                                .cursor_pointer()
                                                                .hover(move |s| {
                                                                    s.bg(hover_bg).text_color(fg)
                                                                })
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    cx.listener(
                                                                        move |this,
                                                                              _,
                                                                              window,
                                                                              cx| {
                                                                            cx.stop_propagation();
                                                                            if input_for_send
                                                                                .focus_handle(cx)
                                                                                .is_focused(window)
                                                                            {
                                                                                let focus = this
                                                                                    .input_state
                                                                                    .focus_handle(
                                                                                        cx,
                                                                                    );
                                                                                window.focus(
                                                                                    &focus, cx,
                                                                                );
                                                                            }
                                                                            this.send_queued_prompt_now(
                                                                                item_id, cx,
                                                                            );
                                                                        },
                                                                    ),
                                                                )
                                                                .child("Send"),
                                                        )
                                                    })
                                                    .child({
                                                        let input_for_rm = input_entity.clone();
                                                        div()
                                                            .id(("queued-remove", item_id))
                                                            .px(px(5.))
                                                            .py(px(1.))
                                                            .rounded(px(4.))
                                                            .text_size(px(12.))
                                                            .text_color(t.dim)
                                                            .cursor_pointer()
                                                            .hover(move |s| {
                                                                s.bg(danger_bg)
                                                                    .text_color(danger_fg)
                                                            })
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        cx.stop_propagation();
                                                                        if input_for_rm
                                                                            .focus_handle(cx)
                                                                            .is_focused(window)
                                                                        {
                                                                            let focus = this
                                                                                .input_state
                                                                                .focus_handle(cx);
                                                                            window
                                                                                .focus(&focus, cx);
                                                                        }
                                                                        this.remove_queued_prompt(
                                                                            item_id, cx,
                                                                        );
                                                                    },
                                                                ),
                                                            )
                                                            .child("×")
                                                    }),
                                            ),
                                    ),
                            )
                    }),
            )
    }
}

pub(crate) fn should_stack_permission_options(options: &[PermissionOptionChoice]) -> bool {
    if options.len() > 3 {
        return true;
    }
    let total_chars: usize = options.iter().map(|opt| opt.name.chars().count()).sum();
    total_chars > 64 || options.iter().any(|opt| opt.name.chars().count() > 26)
}

pub(crate) fn primary_allow_option_index(options: &[PermissionOptionChoice]) -> Option<usize> {
    options
        .iter()
        .position(|opt| opt.kind == PermissionKind::AllowOnce)
        .or_else(|| {
            options
                .iter()
                .position(|opt| opt.kind == PermissionKind::AllowAlways)
        })
        .or_else(|| {
            options
                .iter()
                .position(|opt| opt.kind == PermissionKind::Other)
        })
}
