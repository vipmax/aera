use super::*;

impl ChatView {
    pub fn respond_permission(&mut self, option_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(perm) = self.queue.pending_permission.take() {
            let _ = perm.reply.try_send(option_id);
            self.sync_input_placeholder(cx);
            self.remeasure_composer_row();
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
        if self.acp.is_acp && self.acp.cmd_tx.is_none() {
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
            if let Some(draft) = self.queue.stashed_input_draft.take() {
                self.input_state.update(cx, |state, cx| {
                    state.set_parts(draft, cx);
                });
                self.remeasure_composer_row();
            } else {
                self.input_state.update(cx, |state, cx| {
                    state.set_value("", cx);
                });
            }
        }

        if self.acp.is_connecting
            || self.model.is_streaming
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
        {
            self.enqueue_parts(combined_parts, cx);
            return;
        }

        let _ = self.dispatch_prompt_parts(combined_parts, cx);
    }

    pub(super) fn enqueue_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        if parts.is_empty() {
            return;
        }
        let id = self.queue.next_queued_id;
        self.queue.next_queued_id += 1;
        let at_bottom = self.is_at_bottom();
        self.queue.queued_prompts.push(QueuedPrompt { id, parts });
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
        self.scroll_to_end();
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
                        img.mime_type,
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
            || self.model.is_streaming
            || self.turn_diff.finalizing
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
            || (self.acp.is_acp && self.acp.cmd_tx.is_none())
            || self.queue.queued_prompts.is_empty()
        {
            return false;
        }
        let next = self.queue.queued_prompts.remove(0);
        if !self.dispatch_prompt_parts(next.parts.clone(), cx) {
            self.queue.queued_prompts.insert(0, next);
            self.remeasure_composer_row();
            cx.notify();
            return false;
        }
        true
    }

    pub fn send_queued_prompt_now(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.acp.is_connecting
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
        if !self.dispatch_prompt_parts(item.parts.clone(), cx) {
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
        let before = self.queue.queued_prompts.len();
        self.queue.queued_prompts.retain(|item| item.id != id);
        if self.queue.queued_prompts.len() != before {
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn clear_queued_prompts(&mut self, cx: &mut Context<Self>) {
        if self.queue.queued_prompts.is_empty() {
            return;
        }
        self.queue.queued_prompts.clear();
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn edit_queued_prompt(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self
            .queue
            .queued_prompts
            .iter()
            .position(|item| item.id == id)
        else {
            return;
        };
        let existing = self.input_state.read(cx).parts();
        if !existing.is_empty() && self.queue.stashed_input_draft.is_none() {
            self.queue.stashed_input_draft = Some(existing);
        }
        let item = self.queue.queued_prompts.remove(ix);
        self.input_state.update(cx, |input, cx| {
            input.set_parts(item.parts, cx);
        });
        let focus = self.input_state.focus_handle(cx);
        window.focus(&focus, cx);
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn restore_stashed_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.queue.stashed_input_draft.take() else {
            return;
        };
        self.input_state.update(cx, |input, cx| {
            input.set_parts(draft, cx);
        });
        let focus = self.input_state.focus_handle(cx);
        window.focus(&focus, cx);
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
                        view.sync_input_placeholder(cx);
                        view.finalize_turn_diff(prev_turn, true, cx);
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |view, cx| {
                if !view.model.is_streaming {
                    view.sync_input_placeholder(cx);
                    let _ = view.dispatch_next_queued_if_ready(cx);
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
        let danger_border = t.danger_border;
        let hover_bg = t.hover;
        let border_strong = t.border_strong;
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
                    let (badge_bg, badge_border, badge_fg) = if is_primary {
                        (t.accent_tint_bg, t.accent_tint_border, t.accent)
                    } else if is_reject {
                        (t.surface, t.border, t.danger)
                    } else {
                        (t.surface, t.border, t.muted)
                    };
                    div()
                        .id(("perm-opt", ix))
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(7.))
                        .bg(t.control)
                        .border_1()
                        .border_color(if is_primary {
                            t.accent_tint_border
                        } else {
                            t.border
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if is_reject { danger_bg } else { hover_bg })
                                .border_color(if is_reject {
                                    danger_border
                                } else {
                                    border_strong
                                })
                        })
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
                                .border_1()
                                .border_color(badge_border)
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
                    let (bg, border, fg, btn_hover_bg, btn_hover_fg) = if is_primary {
                        (t.accent, t.accent, t.accent_fg, t.accent_hover, t.accent_fg)
                    } else if is_reject {
                        (t.control, t.border, t.muted, t.danger_bg, t.danger)
                    } else {
                        (t.control, t.border, t.fg, t.hover, t.fg)
                    };
                    div()
                        .id(("perm-opt", ix))
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .bg(bg)
                        .border_1()
                        .border_color(border)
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
            .border_1()
            .border_color(t.border)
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
                                        .border_1()
                                        .border_color(t.border)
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
                        .border_1()
                        .border_color(t.border)
                        .font(aera_ui::monospace_font())
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.muted)
                        .child(detail.clone()),
                )
            })
            .child(options_el)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    pub(crate) fn render_queued_prompts_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let accent_hover = t.accent_hover;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let hover_bg = t.hover;
        let fg = t.fg;
        let is_paused = !self.model.is_streaming
            && !self.acp.is_connecting
            && self.queue.pending_permission.is_none();
        let can_dispatch_now = is_paused && (!self.acp.is_acp || self.acp.cmd_tx.is_some());
        let count = self.queue.queued_prompts.len();

        div()
            .w_full()
            .rounded(px(10.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(if is_paused {
                                t.dim
                            } else {
                                t.accent
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.muted)
                                    .child(format!("Queued · {count}")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(t.control)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_paused { t.dim } else { t.accent })
                                    .child(if is_paused { "Paused" } else { "Sends next" }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(can_dispatch_now, |d| {
                                d.child(
                                    div()
                                        .id("queue-send-next")
                                        .px(px(8.))
                                        .py(px(2.))
                                        .rounded(px(5.))
                                        .bg(t.accent)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.accent_fg)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(accent_hover))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                let _ = this.dispatch_next_queued_if_ready(cx);
                                            }),
                                        )
                                        .child("Send next"),
                                )
                            })
                            .child(
                                div()
                                    .id("queue-clear")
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
                                            this.clear_queued_prompts(cx);
                                        }),
                                    )
                                    .child("Clear"),
                            ),
                    ),
            )
            .child(
                div().w_full().flex().flex_col().gap(px(5.)).children(
                    self.queue
                        .queued_prompts
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| {
                            let item_id = item.id;
                            let is_next = ix == 0 && !is_paused;
                            let (summary, images) = summarize_queued_parts(&item.parts);
                            let (badge_bg, badge_border, badge_fg) = if is_next {
                                (t.accent_tint_bg, t.accent_tint_border, t.accent)
                            } else {
                                (t.surface, t.border, t.muted)
                            };
                            let image_count = images.len();
                            let first_image = images.into_iter().next();
                            let display_text = if !summary.is_empty() {
                                summary
                            } else if image_count == 1 {
                                SharedString::from("Image attachment")
                            } else {
                                SharedString::from(format!("{image_count} images"))
                            };

                            div()
                                .id(("queued-item", item_id))
                                .w_full()
                                .min_w_0()
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(7.))
                                .bg(t.control)
                                .border_1()
                                .border_color(if is_next {
                                    t.accent_tint_border
                                } else {
                                    t.border
                                })
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .w(px(18.))
                                        .h(px(18.))
                                        .flex_shrink_0()
                                        .rounded(px(5.))
                                        .bg(badge_bg)
                                        .border_1()
                                        .border_color(badge_border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(badge_fg)
                                        .child(format!("{}", ix + 1)),
                                )
                                .when_some(first_image, |d, img_data| {
                                    d.child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .child({
                                                let click_img = img_data.gpui_image.clone();
                                                let click_w = img_data.width;
                                                let click_h = img_data.height;
                                                div()
                                                    .id(("queued-img", item_id))
                                                    .w(px(20.))
                                                    .h(px(20.))
                                                    .rounded(px(4.))
                                                    .overflow_hidden()
                                                    .border_1()
                                                    .border_color(t.border)
                                                    .bg(t.surface)
                                                    .cursor(CursorStyle::PointingHand)
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation();
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_image_viewer(
                                                                OpenImageViewerRequested {
                                                                    image: click_img.clone(),
                                                                    width: click_w,
                                                                    height: click_h,
                                                                    title: Some(
                                                                        "Queued image".to_string(),
                                                                    ),
                                                                },
                                                                Some(window),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(
                                                        gpui::img(img_data.gpui_image)
                                                            .w(px(20.))
                                                            .h(px(20.)),
                                                    )
                                            })
                                            .when(image_count > 1, |d| {
                                                d.child(
                                                    div()
                                                        .px(px(4.))
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(t.surface)
                                                        .border_1()
                                                        .border_color(t.border)
                                                        .text_size(px(10.))
                                                        .text_color(t.muted)
                                                        .child(format!("+{image_count}")),
                                                )
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .line_height(px(17.))
                                        .text_color(t.text)
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(display_text),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .when(ix > 0, |d| {
                                            d.child(
                                                div()
                                                    .id(("queued-up", item_id))
                                                    .px(px(6.))
                                                    .py(px(2.))
                                                    .rounded(px(4.))
                                                    .text_size(px(11.5))
                                                    .text_color(t.muted)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.move_queued_prompt_up(item_id, cx);
                                                        }),
                                                    )
                                                    .child("↑"),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id(("queued-edit", item_id))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded(px(4.))
                                                .bg(t.surface)
                                                .border_1()
                                                .border_color(t.border)
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.muted)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.edit_queued_prompt(
                                                            item_id, window, cx,
                                                        );
                                                    }),
                                                )
                                                .child("Edit"),
                                        )
                                        .child(
                                            div()
                                                .id(("queued-remove", item_id))
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded(px(4.))
                                                .text_size(px(12.))
                                                .text_color(t.dim)
                                                .cursor_pointer()
                                                .hover(move |s| {
                                                    s.bg(danger_bg).text_color(danger_fg)
                                                })
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.remove_queued_prompt(item_id, cx);
                                                    }),
                                                )
                                                .child("×"),
                                        ),
                                )
                        }),
                ),
            )
    }

    pub(crate) fn render_stashed_draft_bar(
        &self,
        draft: &[PromptPart],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let fg = t.fg;
        let (summary, images) = summarize_queued_parts(draft);
        let preview = if !summary.is_empty() {
            summary
        } else if images.len() == 1 {
            SharedString::from("Image attachment")
        } else {
            SharedString::from(format!("{} images", images.len()))
        };

        div()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted)
                            .child("Draft saved:"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .whitespace_nowrap()
                            .truncate()
                            .child(preview),
                    ),
            )
            .child(
                div()
                    .id("draft-restore")
                    .flex_shrink_0()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(t.control)
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.restore_stashed_draft(window, cx);
                        }),
                    )
                    .child("Restore"),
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

pub(crate) fn summarize_queued_parts(parts: &[PromptPart]) -> (SharedString, Vec<InlineImage>) {
    let mut text = String::new();
    let mut images = Vec::new();
    for part in parts {
        match part {
            PromptPart::Text(chunk) => {
                for word in chunk.split_whitespace() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(word);
                }
            }
            PromptPart::Image(img) => {
                images.push(img.clone());
            }
        }
    }
    (SharedString::from(text), images)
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
