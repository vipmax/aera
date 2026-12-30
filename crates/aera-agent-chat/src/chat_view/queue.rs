use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{HighlightStyle, StyledText, pulsating_between};

use crate::aura::{AURA_BREATHE_DURATION_MS, synced_pulse_element};
use crate::inline_file::{
    InlineFile, disambiguated_file_labels, file_to_acp_content_block, render_file_pill,
};
use crate::inline_image::{compute_inline_zoom_bounds, sanitized_inline_zoom};
use crate::markdown::{
    ParsedBlockKind, parse_markdown_inline_with_links_streaming_themed, split_user_markdown_blocks,
};
use crate::quote::extract_focused_quote;

use super::*;

#[derive(Clone, Debug)]
pub(crate) enum QueuedPreviewBlock {
    Quote {
        plain: SharedString,
        highlights: Rc<[(Range<usize>, HighlightStyle)]>,
    },
    Paragraph {
        plain: SharedString,
        highlights: Rc<[(Range<usize>, HighlightStyle)]>,
    },
    Image {
        image: Arc<Image>,
        width: u16,
        height: u16,
        zoom: f32,
    },
    Files(Vec<InlineFile>),
}

fn parts_to_acp_blocks(
    parts: Vec<PromptPart>,
    supports_embedded_context: bool,
) -> Vec<ContentBlock> {
    parts
        .into_iter()
        .map(|part| match part {
            PromptPart::Text(text) => ContentBlock::Text(TextContent::new(text)),
            PromptPart::Image(img) => ContentBlock::Image(ImageContent::new(
                crate::model::encode_base64(&img.bytes),
                img.mime_type.to_string(),
            )),
            PromptPart::File(file) => file_to_acp_content_block(
                &file.path,
                file.name.as_ref(),
                file.is_dir,
                supports_embedded_context,
            ),
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct QueuedPreviewCache {
    pub content_revision: u64,
    pub zoom_revision: u64,
    pub text_color: Hsla,
    pub muted_color: Hsla,
    pub fg_color: Hsla,
    pub info_color: Hsla,
    pub success_color: Hsla,
    pub accent_color: Hsla,
    pub has_quotes: bool,
    pub blocks: Vec<QueuedPreviewBlock>,
}

impl QueuedPreviewCache {
    #[inline]
    fn matches(&self, input: &PromptInput, theme: &ChatTheme) -> bool {
        self.content_revision == input.content_revision()
            && self.zoom_revision == input.zoom_revision()
            && self.text_color == theme.text
            && self.muted_color == theme.muted
            && self.fg_color == theme.fg
            && self.info_color == theme.info
            && self.success_color == theme.success
            && self.accent_color == theme.accent
    }
}

fn build_queued_preview_cache(input: &PromptInput, theme: &ChatTheme) -> QueuedPreviewCache {
    let content_revision = input.content_revision();
    let zoom_revision = input.zoom_revision();
    let text_color = theme.text;
    let muted_color = theme.muted;
    let fg_color = theme.fg;
    let info_color = theme.info;
    let success_color = theme.success;
    let accent_color = theme.accent;

    if !input.has_quote_syntax() {
        return QueuedPreviewCache {
            content_revision,
            zoom_revision,
            text_color,
            muted_color,
            fg_color,
            info_color,
            success_color,
            accent_color,
            has_quotes: false,
            blocks: Vec::new(),
        };
    }

    let parts = input.parts();
    let mut blocks = Vec::new();
    let mut has_quotes = false;
    let focus_highlight_bg = accent_color.opacity(0.22);

    for part in parts {
        match part {
            PromptPart::Text(text) => {
                for parsed in split_user_markdown_blocks(&text) {
                    if parsed.kind == ParsedBlockKind::Quote {
                        has_quotes = true;
                        if let Some(focused) = extract_focused_quote(&parsed.raw_text) {
                            let plain_str = focused.context_text;
                            let mut hl = Vec::new();
                            if let Some(ref r) = focused.highlight_range {
                                if r.start > 0 {
                                    hl.push((
                                        0..r.start,
                                        HighlightStyle {
                                            color: Some(muted_color),
                                            ..Default::default()
                                        },
                                    ));
                                }
                                hl.push((
                                    r.clone(),
                                    HighlightStyle {
                                        color: Some(fg_color),
                                        font_weight: Some(FontWeight::MEDIUM),
                                        background_color: Some(focus_highlight_bg),
                                        ..Default::default()
                                    },
                                ));
                                if r.end < plain_str.len() {
                                    hl.push((
                                        r.end..plain_str.len(),
                                        HighlightStyle {
                                            color: Some(muted_color),
                                            ..Default::default()
                                        },
                                    ));
                                }
                            } else if !plain_str.is_empty() {
                                hl.push((
                                    0..plain_str.len(),
                                    HighlightStyle {
                                        color: Some(text_color),
                                        ..Default::default()
                                    },
                                ));
                            }
                            blocks.push(QueuedPreviewBlock::Quote {
                                plain: plain_str.into(),
                                highlights: Rc::from(hl),
                            });
                        } else {
                            let (plain_str, hl, _links) =
                                parse_markdown_inline_with_links_streaming_themed(
                                    &parsed.markdown,
                                    muted_color,
                                    text_color,
                                    info_color,
                                    success_color,
                                    None,
                                    false,
                                );
                            blocks.push(QueuedPreviewBlock::Quote {
                                plain: plain_str.into(),
                                highlights: Rc::from(hl),
                            });
                        }
                    } else {
                        let (plain_str, hl, _links) =
                            parse_markdown_inline_with_links_streaming_themed(
                                &parsed.markdown,
                                text_color,
                                fg_color,
                                info_color,
                                success_color,
                                None,
                                false,
                            );
                        blocks.push(QueuedPreviewBlock::Paragraph {
                            plain: plain_str.into(),
                            highlights: Rc::from(hl),
                        });
                    }
                }
            }
            PromptPart::Image(img) => {
                blocks.push(QueuedPreviewBlock::Image {
                    image: img.gpui_image,
                    width: img.width,
                    height: img.height,
                    zoom: img.zoom,
                });
            }
            PromptPart::File(file) => {
                if let Some(QueuedPreviewBlock::Files(prev)) = blocks.last_mut() {
                    prev.push(file);
                } else {
                    blocks.push(QueuedPreviewBlock::Files(vec![file]));
                }
            }
        }
    }

    if !has_quotes {
        blocks.clear();
    }

    QueuedPreviewCache {
        content_revision,
        zoom_revision,
        text_color,
        muted_color,
        fg_color,
        info_color,
        success_color,
        accent_color,
        has_quotes,
        blocks,
    }
}

impl ChatView {
    pub(crate) fn resolved_permission_selected_index(&self) -> Option<usize> {
        let perm = self.queue.pending_permission.as_ref()?;
        if perm.options.is_empty() {
            return None;
        }
        self.queue
            .permission_selected_idx
            .filter(|&i| i < perm.options.len())
            .or_else(|| primary_allow_option_index(&perm.options))
            .or(Some(0))
    }

    pub(crate) fn step_permission_option(
        &mut self,
        delta: isize,
        wrap: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(perm) = self.queue.pending_permission.as_ref() else {
            return false;
        };
        let len = perm.options.len();
        if len == 0 {
            return false;
        }
        let cur = self.resolved_permission_selected_index().unwrap_or(0);
        let next = if delta >= 0 {
            let step = delta.unsigned_abs();
            if cur + step < len {
                cur + step
            } else if wrap {
                (cur + step) % len
            } else {
                return false;
            }
        } else {
            let step = delta.unsigned_abs();
            if cur >= step {
                cur - step
            } else if wrap {
                (cur + len - (step % len)) % len
            } else {
                return false;
            }
        };
        self.queue.permission_selected_idx = Some(next);
        cx.notify();
        true
    }

    pub(crate) fn respond_permission_and_restore_focus(
        &mut self,
        option_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_card_focused = self.queue.permission_focus_handle.is_focused(window);
        self.respond_permission(option_id, cx);
        if was_card_focused {
            let focus = if self.is_subagent() {
                self.focus_handle.clone()
            } else {
                self.input_state.focus_handle(cx)
            };
            window.focus(&focus, cx);
        }
    }

    pub(crate) fn trigger_permission_option_by_index(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(option_id) = self
            .queue
            .pending_permission
            .as_ref()
            .and_then(|perm| perm.options.get(idx))
            .map(|opt| opt.option_id.clone())
        else {
            return false;
        };
        self.respond_permission_and_restore_focus(Some(option_id), window, cx);
        true
    }

    pub(crate) fn confirm_selected_permission_option(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(idx) = self.resolved_permission_selected_index() else {
            return false;
        };
        self.trigger_permission_option_by_index(idx, window, cx)
    }

    pub fn respond_permission(&mut self, option_id: Option<String>, cx: &mut Context<Self>) {
        self.queue.permission_selected_idx = None;
        if let Some(perm) = self.queue.pending_permission.take() {
            let _ = perm.reply.try_send(option_id);
            self.sync_input_placeholder(cx);
            self.remeasure_permission_rows();
            let _ = self.dispatch_next_queued_if_ready(cx);
            if let Some(ref role) = self.subagent_role {
                let sid = role.session_id.clone();
                let root = role.root_chat.clone();
                cx.defer(move |cx| {
                    let _ = root.update(cx, |root_view, cx| {
                        root_view.sync_subagent_approval_state(&sid, cx);
                    });
                });
            }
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
        let needs_reconnect =
            self.acp.is_acp && self.acp.cmd_tx.is_none() && !self.acp.is_auth_required();
        if needs_reconnect && self.acp.launch_config.is_none() {
            self.show_toast("Agent disconnected", cx);
            let subagent_children: Vec<Entity<Self>> = self
                .queue
                .inline_quote_drafts
                .iter()
                .filter_map(|d| {
                    let sub = d.subagent.as_ref()?;
                    (!sub.detached).then(|| sub.child_chat.upgrade()).flatten()
                })
                .collect();
            for child in subagent_children {
                child.update(cx, |cv, cx| cv.show_toast("Agent disconnected", cx));
            }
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
            let inline_cache = Rc::clone(&self.render_cache.inline_images);
            self.input_state.update(cx, |state, cx| {
                state.transfer_cached_images_into(&inline_cache, cx);
                state.set_value("", cx);
            });
        }

        let waiting_for_connection =
            needs_reconnect || self.acp.is_connecting || self.acp.is_auth_required();
        let queue_was_empty = self.queue.queued_prompts.is_empty();

        if needs_reconnect
            || self.acp.is_connecting
            || self.acp.is_auth_required()
            || self.model.is_streaming
            || self.turn_diff.finalizing
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
            || self.queue.pending_elicitation.is_some()
        {
            self.enqueue_parts(combined_parts, cx);
            if waiting_for_connection
                && !self.model.is_streaming
                && !self.turn_diff.finalizing
                && self.queue.pending_permission.is_none()
                && self.queue.pending_elicitation.is_none()
                && queue_was_empty
            {
                self.queue.dispatch_on_connect = true;
            }
            if needs_reconnect {
                self.retry_connection(cx);
            }
            return;
        }

        let _ = self.dispatch_prompt_parts(combined_parts, true, cx);
    }

    pub(super) fn bump_queue_revision(&mut self) {
        self.queue.queue_revision = self.queue.queue_revision.wrapping_add(1);
    }

    fn build_queued_prompt(
        &mut self,
        parts: Vec<PromptPart>,
        cx: &mut Context<Self>,
    ) -> QueuedPrompt {
        let input = cx.new(|cx| {
            let mut inp = PromptInput::new("Queued message…", cx);
            inp.set_parts(parts, cx);
            inp
        });
        self.build_queued_prompt_from_input(input, cx)
    }

    fn build_queued_prompt_from_input(
        &mut self,
        input: Entity<PromptInput>,
        cx: &mut Context<Self>,
    ) -> QueuedPrompt {
        let id = self.queue.next_queued_id;
        self.queue.next_queued_id += 1;
        let sub_submit = cx.subscribe(&input, move |this, ent, _: &SubmitPrompt, cx| {
            if !ent.read(cx).has_sendable_content() {
                this.remove_queued_prompt(id, cx);
            }
            this.scroll.pending_restore_focus = true;
            cx.notify();
        });
        let sub_img = cx.subscribe(&input, |this, _, ev: &OpenImageRequested, cx| {
            this.open_prompt_image_viewer(ev, cx);
        });
        let sub_file_act = cx.subscribe(
            &input,
            |_, _, ev: &crate::chat_view::PromptFileActionRequested, cx| {
                Self::handle_prompt_file_action(ev, cx);
            },
        );
        let mut last_layout_rev = input.read(cx).layout_revision();
        let mut last_draft_rev = input.read(cx).draft_revision();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let inp = ent.read(cx);
            let layout_rev = inp.layout_revision();
            let draft_rev = inp.draft_revision();
            let layout_changed = layout_rev != last_layout_rev;
            let draft_changed = draft_rev != last_draft_rev;
            if layout_changed || draft_changed {
                last_layout_rev = layout_rev;
                last_draft_rev = draft_rev;
                if layout_changed {
                    this.remeasure_composer_row();
                }
                if draft_changed {
                    this.bump_queue_revision();
                }
                cx.notify();
            }
        });

        let preview_cache = RefCell::new(Some(build_queued_preview_cache(
            input.read(cx),
            &self.theme,
        )));
        QueuedPrompt {
            id,
            input,
            preview_cache,
            focus_subscribed: false,
            subscriptions: vec![sub_submit, sub_img, sub_file_act, sub_obs],
        }
    }

    pub(super) fn restore_persisted_queued_prompts(
        &mut self,
        drafts: &[crate::model::PersistedComposerDraft],
        cx: &mut Context<Self>,
    ) {
        let mut restored_any = false;
        for draft in drafts {
            let input = cx.new(|cx| {
                let mut inp = PromptInput::new("Queued message…", cx);
                inp.restore_persisted_draft(draft, cx);
                inp
            });
            if !input.read(cx).has_draft_content() {
                continue;
            }
            let queued = self.build_queued_prompt_from_input(input, cx);
            self.queue.queued_prompts.push(queued);
            restored_any = true;
        }
        if restored_any {
            self.bump_queue_revision();
        }
        self.queue.dispatch_on_connect = false;
    }

    pub(crate) fn enqueue_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        if parts.is_empty() {
            return;
        }
        let queued = self.build_queued_prompt(parts, cx);
        let at_bottom = self.is_at_bottom();
        self.queue.queued_prompts.push(queued);
        self.bump_queue_revision();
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

    pub(crate) fn enqueue_parts_at_front(
        &mut self,
        parts: Vec<PromptPart>,
        cx: &mut Context<Self>,
    ) {
        if parts.is_empty() {
            return;
        }
        let queued = self.build_queued_prompt(parts, cx);
        let at_bottom = self.is_at_bottom();
        self.queue.queued_prompts.insert(0, queued);
        self.bump_queue_revision();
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
        if (self.acp.is_acp || !cfg!(debug_assertions))
            && self
                .acp
                .cmd_tx
                .as_ref()
                .is_none_or(async_channel::Sender::is_closed)
        {
            if self.acp.cmd_tx.take().is_some() {
                self.acp.is_connecting = false;
                self.model.status_text = "Disconnected".to_string();
                self.sync_input_placeholder(cx);
                if !self.queue.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
            self.show_toast("Agent disconnected", cx);
            return false;
        }

        self.acp.cancel_cleanup_task = None;
        self.acp.pending_concurrent_prompt = None;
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
        if let Some(tx) = self.acp.cmd_tx.clone() {
            let supports_embedded_context = self.acp.supports_embedded_context;
            let needs_bg_file_read = supports_embedded_context
                && parts
                    .iter()
                    .any(|part| matches!(part, PromptPart::File(f) if !f.is_dir));
            let backend_opt = self.turn_diff.backend.clone();
            let dir_opt = backend_opt.as_ref().and_then(|b| {
                self.turn_diff
                    .working_dir
                    .clone()
                    .filter(|d| !b.requires_local_working_dir() || d.exists())
            });
            if let (Some(backend), Some(dir)) = (backend_opt, dir_opt) {
                self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
                let diff_gen = self.turn_diff.generation;
                self.turn_diff.live_in_flight = false;
                self.turn_diff.live_pending = false;
                self.turn_diff.saw_fs_change_in_turn = false;
                self.turn_diff.active_snapshot = None;
                let dir_bg = dir.clone();
                self.acp.active_prompt_task = Some(cx.spawn(async move |this, cx| {
                    let (snapshot, cp_value, blocks) = cx
                        .background_executor()
                        .spawn(async move {
                            let snap = backend.capture_snapshot(&dir_bg);
                            let cp = snap
                                .as_ref()
                                .and_then(|s| backend.snapshot_to_checkpoint(s));
                            let blocks = parts_to_acp_blocks(parts, supports_embedded_context);
                            (snap, cp, blocks)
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
                            view.handle_failed_prompt_send(Some(turn_id), cx);
                        }
                    });
                }));
            } else if needs_bg_file_read {
                self.acp.active_prompt_task = Some(cx.spawn(async move |this, cx| {
                    let blocks = cx
                        .background_executor()
                        .spawn(async move { parts_to_acp_blocks(parts, supports_embedded_context) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.acp.active_prompt_task = None;
                        if !view.model.is_streaming
                            || view.model.active_streaming_turn_id() != Some(turn_id)
                        {
                            return;
                        }
                        if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
                            view.handle_failed_prompt_send(Some(turn_id), cx);
                        }
                    });
                }));
            } else {
                let blocks = parts_to_acp_blocks(parts, supports_embedded_context);
                if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
                    self.handle_failed_prompt_send(Some(turn_id), cx);
                }
            }
        } else {
            #[cfg(debug_assertions)]
            {
                let sid = self.model.session_id.clone();
                let text_summary: String = parts
                    .into_iter()
                    .map(|p| match p {
                        PromptPart::Text(t) => t,
                        PromptPart::Image(_) => "[image]".to_string(),
                        PromptPart::File(f) => format!("[file: {}]", f.name),
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                self.model.bump_mock_context_usage();
                let backend_opt = self.turn_diff.backend.clone();
                let dir_opt = backend_opt.as_ref().and_then(|b| {
                    self.turn_diff
                        .working_dir
                        .clone()
                        .filter(|d| !b.requires_local_working_dir() || d.exists())
                });
                if let (Some(backend), Some(dir)) = (backend_opt, dir_opt) {
                    self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
                    let diff_gen = self.turn_diff.generation;
                    self.turn_diff.live_in_flight = false;
                    self.turn_diff.live_pending = false;
                    self.turn_diff.saw_fs_change_in_turn = false;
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
            #[cfg(not(debug_assertions))]
            {
                let _ = (seq, parts, user_turn_id);
                self.handle_failed_prompt_send(Some(turn_id), cx);
            }
        }
        true
    }

    fn handle_failed_prompt_send(&mut self, prev_turn: Option<i32>, cx: &mut Context<Self>) {
        self.acp.active_prompt_task = None;
        self.acp.pending_concurrent_prompt = None;
        let closed = self
            .acp
            .cmd_tx
            .as_ref()
            .is_none_or(async_channel::Sender::is_closed);
        if closed {
            self.acp.cmd_tx = None;
            self.acp.is_connecting = false;
        }
        let err_msg = if closed {
            "Agent disconnected before prompt could be sent."
        } else {
            "Agent command queue is full; prompt could not be sent."
        };
        let ops = self.model.push_system_error(err_msg);
        self.apply_ops(ops);
        if closed {
            self.model.status_text = "Disconnected".to_string();
        }
        self.start_aura_fade_if_needed(prev_turn, cx);
        self.finalize_turn_diff(prev_turn, false, cx);
        self.sync_input_placeholder(cx);
        if !self.queue.queued_prompts.is_empty() {
            self.remeasure_composer_row();
        }
        self.show_toast("Failed to send message", cx);
        cx.notify();
    }

    pub fn dispatch_next_queued_if_ready(&mut self, cx: &mut Context<Self>) -> bool {
        if self.acp.is_connecting
            || self.acp.is_auth_required()
            || self.model.is_streaming
            || self.turn_diff.finalizing
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
            || self.queue.pending_elicitation.is_some()
            || (self.acp.is_acp && self.acp.cmd_tx.is_none())
        {
            return false;
        }
        let was_at_bottom = self.is_at_bottom();
        while !self.queue.queued_prompts.is_empty() {
            let next = self.queue.queued_prompts.remove(0);
            let inline_cache = Rc::clone(&self.render_cache.inline_images);
            next.input.update(cx, |state, cx| {
                state.transfer_cached_images_into(&inline_cache, cx);
            });
            let next_focus = next.input.focus_handle(cx);
            let parts = next.parts(cx);
            if parts.is_empty() {
                self.bump_queue_revision();
                if self.queue.queued_prompts.is_empty() {
                    self.queue.dispatch_on_connect = false;
                }
                self.scroll.pending_restore_focus_from.push(next_focus);
                self.remeasure_composer_row();
                cx.notify();
                continue;
            }
            let prev_queue_rev = self.queue.queue_revision;
            self.bump_queue_revision();
            if !self.dispatch_prompt_parts(parts, was_at_bottom, cx) {
                self.queue.queued_prompts.insert(0, next);
                self.queue.queue_revision = prev_queue_rev;
                self.remeasure_composer_row();
                cx.notify();
                return false;
            }
            if self.queue.queued_prompts.is_empty() {
                self.queue.dispatch_on_connect = false;
            }
            self.scroll.pending_restore_focus_from.push(next_focus);
            return true;
        }
        false
    }

    pub fn send_queued_prompt_now(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.acp.is_connecting
            || self.acp.is_auth_required()
            || self.acp.pending_replay_clear
            || self.queue.pending_permission.is_some()
            || self.queue.pending_elicitation.is_some()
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
            self.bump_queue_revision();
            if self.queue.queued_prompts.is_empty() {
                self.queue.dispatch_on_connect = false;
            }
            self.scroll
                .pending_restore_focus_from
                .push(item.input.focus_handle(cx));
            self.remeasure_composer_row();
            cx.notify();
            return;
        }
        if self.turn_diff.finalizing || self.acp.pending_concurrent_prompt.is_some() {
            if ix > 0 {
                let item = self.queue.queued_prompts.remove(ix);
                self.queue.queued_prompts.insert(0, item);
                self.bump_queue_revision();
                self.remeasure_composer_row();
                cx.notify();
            }
            return;
        }
        let was_streaming = self.model.is_streaming;
        let prev_turn = self.model.active_streaming_turn_id();
        let prev_cursors =
            (was_streaming && self.acp.is_acp).then(|| self.model.snapshot_streaming_cursors());
        let prev_turn_diff_snapshot = (was_streaming && self.acp.is_acp)
            .then(|| self.turn_diff.active_snapshot.clone())
            .flatten();
        let prev_saw_fs_change = self.turn_diff.saw_fs_change_in_turn;
        let fallback_parts = (was_streaming && self.acp.is_acp).then(|| parts.clone());
        let item = self.queue.queued_prompts.remove(ix);
        let prev_queue_rev = self.queue.queue_revision;
        self.bump_queue_revision();
        let inline_cache = Rc::clone(&self.render_cache.inline_images);
        item.input.update(cx, |state, cx| {
            state.transfer_cached_images_into(&inline_cache, cx);
        });
        let item_focus = item.input.focus_handle(cx);
        if was_streaming {
            self.start_aura_fade_if_needed(prev_turn, cx);
        }
        if self.dispatch_prompt_parts(parts, true, cx) {
            if self.queue.queued_prompts.is_empty() {
                self.queue.dispatch_on_connect = false;
            }
            if let Some(parts) = fallback_parts
                && self.model.is_streaming
            {
                self.acp.pending_concurrent_prompt = Some(PendingConcurrentPrompt {
                    parts,
                    user_turn_id: self.model.last_user_turn_id(),
                    agent_turn_id: self.model.active_streaming_turn_id().unwrap_or(0),
                    prev_turn_id: prev_turn,
                    prev_cursors,
                    prev_turn_diff_snapshot,
                    prev_saw_fs_change,
                });
            }
            self.scroll.pending_restore_focus_from.push(item_focus);
        } else {
            self.queue.queued_prompts.insert(ix, item);
            self.queue.queue_revision = prev_queue_rev;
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
            self.bump_queue_revision();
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
            self.bump_queue_revision();
            if self.queue.queued_prompts.is_empty() {
                self.queue.dispatch_on_connect = false;
            }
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
        self.bump_queue_revision();
        self.queue.dispatch_on_connect = false;
        self.remeasure_composer_row();
        cx.notify();
    }

    #[cfg(debug_assertions)]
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
                    if let SessionUpdate::Notice(ref notice) = notif.update {
                        view.push_session_notice(notice, cx);
                        return;
                    }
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
                if view.model.is_streaming {
                    let prev_turn = view.model.active_streaming_turn_id();
                    view.model.is_streaming = false;
                    view.model.status_text = "Ready".to_string();
                    view.start_aura_fade_if_needed(prev_turn, cx);
                    view.finalize_turn_diff(prev_turn, true, cx);
                    cx.notify();
                }
                let _ = view.dispatch_next_queued_if_ready(cx);
                view.sync_input_placeholder(cx);
            });
        }));
    }

    fn permission_index_label(ix: usize) -> SharedString {
        const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
        if let Some(&digit) = DIGITS.get(ix) {
            SharedString::new_static(digit)
        } else {
            SharedString::from(format!("{}", ix + 1))
        }
    }

    fn render_permission_options_stacked(
        &self,
        perm: &PendingPermission,
        primary_ix: Option<usize>,
        selected_ix: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let hover_bg = t.hover;

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(5.))
            .children(perm.options.iter().enumerate().map(|(ix, opt)| {
                let option_id = opt.option_id.clone();
                let label = SharedString::from(opt.name.clone());
                let is_primary = primary_ix == Some(ix);
                let is_selected = selected_ix == Some(ix);
                let is_reject = matches!(
                    opt.kind,
                    PermissionKind::RejectOnce | PermissionKind::RejectAlways
                );
                let (badge_bg, badge_fg) = if is_primary || is_selected {
                    (t.accent_tint_bg, t.accent)
                } else if is_reject {
                    (t.surface, t.danger)
                } else {
                    (t.surface, t.muted)
                };
                let row_bg = if is_selected {
                    if is_reject { danger_bg } else { hover_bg }
                } else {
                    t.control
                };
                let row_border = if is_selected {
                    if is_reject { danger_fg } else { t.accent }
                } else {
                    Hsla::transparent_black()
                };
                div()
                    .id(("perm-opt", ix))
                    .debug_selector(move || format!("perm-opt-{ix}"))
                    .w_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(row_border)
                    .bg(row_bg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(if is_reject { danger_bg } else { hover_bg }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.respond_permission_and_restore_focus(
                                Some(option_id.clone()),
                                window,
                                cx,
                            );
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
                            .text_size(aera_ui::rem_px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_fg)
                            .child(Self::permission_index_label(ix)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(12.5))
                            .line_height(aera_ui::rem_px(17.5))
                            .text_color(if is_reject { t.muted } else { t.text })
                            .child(label),
                    )
            }))
            .into_any_element()
    }

    fn render_permission_options_inline(
        &self,
        perm: &PendingPermission,
        primary_ix: Option<usize>,
        selected_ix: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let hover_bg = t.hover;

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
                let is_selected = selected_ix == Some(ix);
                let is_reject = matches!(
                    opt.kind,
                    PermissionKind::RejectOnce | PermissionKind::RejectAlways
                );
                let (bg, fg, btn_hover_bg, btn_hover_fg) = if is_primary {
                    (
                        if is_selected {
                            t.accent_hover
                        } else {
                            t.accent
                        },
                        t.accent_fg,
                        t.accent_hover,
                        t.accent_fg,
                    )
                } else if is_reject {
                    (
                        if is_selected { danger_bg } else { t.control },
                        if is_selected { danger_fg } else { t.muted },
                        t.danger_bg,
                        t.danger,
                    )
                } else {
                    (
                        if is_selected { hover_bg } else { t.control },
                        t.fg,
                        t.hover,
                        t.fg,
                    )
                };
                let btn_border = if is_selected {
                    if is_primary {
                        t.fg
                    } else if is_reject {
                        danger_fg
                    } else {
                        t.accent
                    }
                } else {
                    Hsla::transparent_black()
                };
                let key_hint_fg = if is_primary {
                    t.accent_fg.opacity(0.72)
                } else if is_reject && is_selected {
                    danger_fg.opacity(0.85)
                } else {
                    t.dim
                };
                div()
                    .id(("perm-opt", ix))
                    .debug_selector(move || format!("perm-opt-{ix}"))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(btn_border)
                    .bg(bg)
                    .text_color(fg)
                    .text_size(aera_ui::rem_px(12.))
                    .font_weight(if is_primary || is_selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(btn_hover_bg).text_color(btn_hover_fg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.respond_permission_and_restore_focus(
                                Some(option_id.clone()),
                                window,
                                cx,
                            );
                        }),
                    )
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .when(ix < 9, |d| {
                        d.child(
                            div()
                                .text_size(aera_ui::rem_px(10.5))
                                .text_color(key_hint_fg)
                                .child(Self::permission_index_label(ix)),
                        )
                    })
                    .child(label)
            }))
            .into_any_element()
    }

    fn handle_permission_card_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &ev.keystroke.modifiers;
        if mods.platform || mods.control || mods.alt || mods.function {
            return;
        }
        match ev.keystroke.key.as_str() {
            "tab" => {
                let delta = if mods.shift { -1 } else { 1 };
                if self.step_permission_option(delta, true, cx) {
                    cx.stop_propagation();
                }
            }
            "escape" => {
                self.respond_permission_and_restore_focus(None, window, cx);
                cx.stop_propagation();
            }
            "enter" | "space" => {
                if self.confirm_selected_permission_option(window, cx) {
                    cx.stop_propagation();
                }
            }
            _ => {
                if !mods.shift
                    && let Some(ch) = ev.keystroke.key_char.as_deref()
                    && ch.len() == 1
                    && let Some(b) = ch.bytes().next()
                    && (b'1'..=b'9').contains(&b)
                {
                    let idx = usize::from(b - b'1');
                    if self.trigger_permission_option_by_index(idx, window, cx) {
                        cx.stop_propagation();
                    }
                }
            }
        }
    }

    pub(crate) fn render_permission_card(
        &self,
        perm: &PendingPermission,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let title = SharedString::from(perm.title.clone());
        let stacked = should_stack_permission_options(&perm.options);
        let primary_ix = primary_allow_option_index(&perm.options);
        let card_focused = self.queue.permission_focus_handle.is_focused(window);
        let selected_ix = card_focused
            .then(|| self.resolved_permission_selected_index())
            .flatten();
        let has_reject_option = perm.options.iter().any(|opt| {
            matches!(
                opt.kind,
                PermissionKind::RejectOnce | PermissionKind::RejectAlways
            )
        });
        let dismiss_label = if has_reject_option { "Dismiss" } else { "Deny" };
        let options_el = if stacked {
            self.render_permission_options_stacked(perm, primary_ix, selected_ix, cx)
        } else {
            self.render_permission_options_inline(perm, primary_ix, selected_ix, cx)
        };

        div()
            .id("permission-card")
            .debug_selector(|| "permission-card".to_string())
            .track_focus(&self.queue.permission_focus_handle)
            .capture_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                this.step_permission_option(-1, true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveRight, _, cx| {
                this.step_permission_option(1, true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(move |this, _: &MoveUp, window, cx| {
                if stacked && this.step_permission_option(-1, false, cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.step_composer_stack(
                    crate::chat_selection::ComposerStackStop::Permission,
                    false,
                    false,
                    None,
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(move |this, _: &MoveDown, window, cx| {
                if stacked && this.step_permission_option(1, false, cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.step_composer_stack(
                    crate::chat_selection::ComposerStackStop::Permission,
                    true,
                    false,
                    None,
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &QuoteSelection, window, cx| {
                if this.confirm_selected_permission_option(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                this.respond_permission_and_restore_focus(None, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveToPrevTurn, window, cx| {
                this.jump_to_turn_from_composer(false, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveToNextTurn, window, cx| {
                this.jump_to_turn_from_composer(true, window, cx);
                cx.stop_propagation();
            }))
            .capture_key_down(cx.listener(Self::handle_permission_card_key_down))
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(if card_focused {
                t.accent.opacity(0.65)
            } else {
                Hsla::transparent_black()
            })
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
                                    .text_size(aera_ui::rem_px(11.5))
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
                                        .text_size(aera_ui::rem_px(10.5))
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
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(t.dim)
                            .cursor_pointer()
                            .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.respond_permission_and_restore_focus(None, window, cx);
                                }),
                            )
                            .child(dismiss_label),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(13.))
                    .line_height(aera_ui::rem_px(18.5))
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
                        .text_size(aera_ui::rem_px(11.5))
                        .line_height(aera_ui::rem_px(16.))
                        .text_color(t.muted)
                        .child(detail.clone()),
                )
            })
            .child(options_el)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    let focus = this.queue.permission_focus_handle.clone();
                    window.focus(&focus, cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
    }

    pub(crate) fn render_queued_prompts(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let av = self.effective_avatar_size();
        let text_pl = av + 14.0;
        let text_top = (av * 0.5 - 10.0 * t.zoom()).max(0.0).round();
        let composer_pl = text_pl - 6.0;
        let composer_pt = (text_top - 6.0).max(0.0);
        let text_max_width = self.layout_widths.text_max_width;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let dim = t.dim;
        let hover_bg = t.hover;
        let fg = t.fg;
        let muted = t.muted;
        let accent = t.accent;
        let accent_fg = t.accent_fg;
        let accent_hover = t.accent_hover;
        let zoom = t.zoom();
        let icon_scale = aera_ui::icon_scale();
        let row_h = px((16.0 * zoom).max(11.0 * icon_scale + 4.0));
        let icon_btn_w = px((18.0 * zoom).max(11.0 * icon_scale + 6.0));
        let is_paused = !self.model.is_streaming
            && !self.turn_diff.finalizing
            && !self.acp.is_connecting
            && !self.acp.pending_replay_clear
            && self.queue.pending_permission.is_none()
            && self.queue.pending_elicitation.is_none();
        let can_dispatch_now = !self.turn_diff.finalizing
            && self.acp.pending_concurrent_prompt.is_none()
            && !self.acp.is_connecting
            && !self.acp.pending_replay_clear
            && self.queue.pending_permission.is_none()
            && self.queue.pending_elicitation.is_none()
            && !self.acp.is_auth_required()
            && (!self.acp.is_acp || self.acp.cmd_tx.is_some());
        let count = self.queue.queued_prompts.len();

        div().w_full().flex().flex_col().gap(px(10.)).children(
            self.queue
                .queued_prompts
                .iter()
                .enumerate()
                .map(|(ix, item)| {
                    let item_id = item.id;
                    let is_next = ix == 0 && !is_paused;
                    let input_entity = item.input.clone();
                    let status_tooltip: SharedString = if is_paused {
                        if ix == 0 {
                            "Paused".into()
                        } else {
                            format!("Queued #{}", ix + 1).into()
                        }
                    } else if is_next {
                        if count == 1 {
                            "Queued".into()
                        } else {
                            "Next".into()
                        }
                    } else {
                        format!("Queued #{}", ix + 1).into()
                    };
                    let queue_index_label: Option<SharedString> =
                        (ix > 0).then(|| format!("#{}", ix + 1).into());
                    let status_color = if is_next { t.accent } else { t.dim };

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
                                        .child({
                                            let is_focused =
                                                input_entity.focus_handle(cx).is_focused(window);
                                            let show_preview = if is_focused {
                                                false
                                            } else {
                                                let mut cache_ref = item.preview_cache.borrow_mut();
                                                let input_read = input_entity.read(cx);
                                                let needs_rebuild = cache_ref
                                                    .as_ref()
                                                    .is_none_or(|c| !c.matches(input_read, t));
                                                if needs_rebuild {
                                                    *cache_ref = Some(build_queued_preview_cache(
                                                        input_read, t,
                                                    ));
                                                }
                                                cache_ref.as_ref().is_some_and(|c| c.has_quotes)
                                            };

                                            if show_preview {
                                                let cache_ref = item.preview_cache.borrow();
                                                let blocks = cache_ref
                                                    .as_ref()
                                                    .map_or(&[][..], |c| c.blocks.as_slice());
                                                let starts_with_quote = matches!(
                                                    blocks.first(),
                                                    Some(QueuedPreviewBlock::Quote { .. })
                                                );
                                                let preview_children: Vec<AnyElement> = blocks
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(block_idx, block)| match block {
                                                        QueuedPreviewBlock::Quote {
                                                            plain,
                                                            highlights,
                                                        } => div()
                                                            .w_full()
                                                            .pl(px(6.))
                                                            .pr(px(10.))
                                                            .py(px(6.))
                                                            .rounded(px(7.))
                                                            .bg(t.surface)
                                                            .flex()
                                                            .flex_row()
                                                            .gap(px(8.))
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
                                                                    .text_size(aera_ui::rem_px(13.))
                                                                    .line_height(aera_ui::rem_px(19.5))
                                                                    .text_color(t.muted)
                                                                    .child(
                                                                        StyledText::new(
                                                                            plain.clone(),
                                                                        )
                                                                        .with_highlights(
                                                                            highlights
                                                                                .iter()
                                                                                .cloned(),
                                                                        ),
                                                                    ),
                                                            )
                                                            .into_any_element(),
                                                        QueuedPreviewBlock::Paragraph {
                                                            plain,
                                                            highlights,
                                                        } => div()
                                                            .w_full()
                                                            .min_w_0()
                                                            .text_size(aera_ui::rem_px(13.5))
                                                            .line_height(aera_ui::rem_px(20.))
                                                            .text_color(t.text)
                                                            .child(
                                                                StyledText::new(plain.clone())
                                                                    .with_highlights(
                                                                        highlights.iter().cloned(),
                                                                    ),
                                                            )
                                                            .into_any_element(),
                                                        QueuedPreviewBlock::Image {
                                                            image,
                                                            width,
                                                            height,
                                                            zoom,
                                                        } => {
                                                            let nat_w = u32::from(*width);
                                                            let nat_h = u32::from(*height);
                                                            let (base_w, base_h) =
                                                                fit_inline_image_size(nat_w, nat_h);
                                                            let (min_z, max_z) =
                                                                compute_inline_zoom_bounds(
                                                                    base_w,
                                                                    base_h,
                                                                    nat_w,
                                                                    nat_h,
                                                                    text_max_width,
                                                                );
                                                            let clamped_zoom =
                                                                sanitized_inline_zoom(*zoom)
                                                                    .clamp(min_z, max_z);
                                                            let aspect = (base_w / base_h.max(1.0))
                                                                .max(0.01);
                                                            let mut disp_w = (base_w
                                                                * clamped_zoom)
                                                                .round()
                                                                .max(1.0);
                                                            let mut disp_h = (base_h
                                                                * clamped_zoom)
                                                                .round()
                                                                .max(1.0);
                                                            if let Some(aw) =
                                                                text_max_width.filter(|w| {
                                                                    w.is_finite() && *w > 1.0
                                                                })
                                                                && disp_w > aw
                                                            {
                                                                disp_w = aw.floor().max(1.0);
                                                                disp_h = (disp_w / aspect)
                                                                    .round()
                                                                    .max(1.0);
                                                            }
                                                            let image_source = crate::inline_image::BoundedInlineImageCache::image_source(
                                                                Rc::clone(&self.render_cache.inline_images),
                                                                image.clone(),
                                                                crate::inline_image::InlineImageQuality::for_inline_zoom(clamped_zoom),
                                                            );
                                                            crate::inline_image::build_inline_image_container_with_source(
                                                                ("queued-img-el", block_idx),
                                                                image_source,
                                                                disp_w,
                                                                disp_h,
                                                            )
                                                            .into_any_element()
                                                        }
                                                        QueuedPreviewBlock::Files(files) => {
                                                            let labels: Option<Vec<SharedString>> =
                                                                if files.len() > 1 {
                                                                    let pairs: Vec<(
                                                                        &std::path::Path,
                                                                        &str,
                                                                    )> = files
                                                                        .iter()
                                                                        .map(|f| {
                                                                            (
                                                                                f.path.as_ref(),
                                                                                f.name.as_ref(),
                                                                            )
                                                                        })
                                                                        .collect();
                                                                    Some(disambiguated_file_labels(
                                                                        &pairs,
                                                                    ))
                                                                } else {
                                                                    None
                                                                };
                                                            let mut blocks: Vec<AnyElement> =
                                                                Vec::new();
                                                            let mut pending_pills: Vec<AnyElement> =
                                                                Vec::new();
                                                            let mut has_inline_video = false;
                                                            let flush_pills =
                                                                |pills: &mut Vec<AnyElement>,
                                                                 out: &mut Vec<AnyElement>| {
                                                                    if !pills.is_empty() {
                                                                        let row =
                                                                            std::mem::take(pills);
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
                                                            for (ix, f) in files.iter().enumerate()
                                                            {
                                                                let label = labels
                                                                    .as_ref()
                                                                    .and_then(|ls| ls.get(ix))
                                                                    .cloned()
                                                                    .unwrap_or_else(|| {
                                                                        f.name.clone()
                                                                    });
                                                                let tip: SharedString = f
                                                                    .path
                                                                    .to_string_lossy()
                                                                    .into_owned()
                                                                    .into();
                                                                let ctx_path = tip.to_string();
                                                                let tooltip_path =
                                                                    (!self.has_open_context_menu())
                                                                        .then_some(tip);
                                                                let slot_id = item_id
                                                                    .wrapping_mul(1024)
                                                                    .wrapping_add(ix as u64);

                                                                if !f.is_dir
                                                                    && let Some(video_entity) = self
                                                                        .ensure_inline_video_for_slot(
                                                                            crate::inline_video::InlineVideoSlotKey::Queued {
                                                                                queue_id: item_id,
                                                                                file_ix: ix,
                                                                            },
                                                                            slot_id,
                                                                            f.path.as_ref(),
                                                                            label.clone(),
                                                                            tooltip_path.clone(),
                                                                            text_max_width,
                                                                            f.zoom,
                                                                            false,
                                                                            false,
                                                                            "queued-video",
                                                                            cx,
                                                                        )
                                                                {
                                                                    has_inline_video = true;
                                                                    flush_pills(
                                                                        &mut pending_pills,
                                                                        &mut blocks,
                                                                    );
                                                                    blocks.push(
                                                                        video_entity
                                                                            .into_any_element(),
                                                                    );
                                                                    continue;
                                                                }

                                                                let ctx_is_dir = f.is_dir;
                                                                let open_handler: Option<crate::inline_file::FilePillClickHandler> = (!ctx_is_dir)
                                                                    .then(|| {
                                                                        let open_path =
                                                                            ctx_path.clone();
                                                                        Box::new(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                this.close_link_context_menu(cx);
                                                                                cx.emit(OpenFileRequested {
                                                                                    path: open_path.clone(),
                                                                                    line: None,
                                                                                });
                                                                            },
                                                                        )) as crate::inline_file::FilePillClickHandler
                                                                    });
                                                                pending_pills.push(
                                                                    render_file_pill(
                                                                        ("queued-file", slot_id),
                                                                        label,
                                                                        f.name.as_ref(),
                                                                        f.is_dir,
                                                                        tooltip_path,
                                                                        false,
                                                                        t,
                                                                        open_handler,
                                                                        None,
                                                                    )
                                                                    .debug_selector(move || {
                                                                        format!(
                                                                            "queued-file-pill-{ix}"
                                                                        )
                                                                    })
                                                                    .on_mouse_down(
                                                                        MouseButton::Right,
                                                                        cx.listener(
                                                                            move |this,
                                                                                  ev: &gpui::MouseDownEvent,
                                                                                  window,
                                                                                  cx| {
                                                                                window.focus(
                                                                                    &this.focus_handle,
                                                                                    cx,
                                                                                );
                                                                                cx.stop_propagation();
                                                                                this.open_file_attachment_context_menu(
                                                                                    ctx_path.clone(),
                                                                                    ctx_is_dir,
                                                                                    ev.position,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        ),
                                                                    )
                                                                    .into_any_element(),
                                                                );
                                                            }
                                                            if has_inline_video {
                                                                flush_pills(
                                                                    &mut pending_pills,
                                                                    &mut blocks,
                                                                );
                                                                div()
                                                                    .w_full()
                                                                    .flex()
                                                                    .flex_col()
                                                                    .gap(px(6.))
                                                                    .children(blocks)
                                                                    .into_any_element()
                                                            } else {
                                                                div()
                                                                    .w_full()
                                                                    .flex()
                                                                    .flex_wrap()
                                                                    .items_center()
                                                                    .gap(px(5.))
                                                                    .children(pending_pills)
                                                                    .into_any_element()
                                                            }
                                                        }
                                                    })
                                                    .collect();
                                                let input_for_preview = input_entity.clone();
                                                div()
                                                    .id(("queued-preview-wrap", item_id))
                                                    .w_full()
                                                    .min_w_0()
                                                    .px(px(6.))
                                                    .pt(px(if starts_with_quote { 0. } else { 6. }))
                                                    .pb(px(4.))
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(6.))
                                                    .cursor(CursorStyle::IBeam)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            let focus =
                                                                input_for_preview.focus_handle(cx);
                                                            window.focus(&focus, cx);
                                                            this.remeasure_composer_row();
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .children(preview_children)
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .id(("queued-input-wrap", item_id))
                                                    .w_full()
                                                    .min_w_0()
                                                    .capture_action(cx.listener(
                                                        move |this,
                                                              _: &crate::text_input::Up,
                                                              window,
                                                              cx| {
                                                            if this.try_step_composer_input_up(
                                                                crate::chat_selection::ComposerStackStop::QueuedPrompt(item_id),
                                                                window,
                                                                cx,
                                                            ) {
                                                                cx.stop_propagation();
                                                            }
                                                        },
                                                    ))
                                                    .capture_action(cx.listener(
                                                        move |this,
                                                              _: &crate::text_input::Down,
                                                              window,
                                                              cx| {
                                                            if this.try_step_composer_input_down(
                                                                crate::chat_selection::ComposerStackStop::QueuedPrompt(item_id),
                                                                window,
                                                                cx,
                                                            ) {
                                                                cx.stop_propagation();
                                                            }
                                                        },
                                                    ))
                                                    .capture_action(cx.listener(
                                                        move |this,
                                                              _: &crate::text_input::Left,
                                                              window,
                                                              cx| {
                                                            if this.try_step_composer_input_left(
                                                                crate::chat_selection::ComposerStackStop::QueuedPrompt(item_id),
                                                                window,
                                                                cx,
                                                            ) {
                                                                cx.stop_propagation();
                                                            }
                                                        },
                                                    ))
                                                    .capture_action(cx.listener(
                                                        move |this,
                                                              _: &crate::text_input::Right,
                                                              window,
                                                              cx| {
                                                            if this.try_step_composer_input_right(
                                                                crate::chat_selection::ComposerStackStop::QueuedPrompt(item_id),
                                                                window,
                                                                cx,
                                                            ) {
                                                                cx.stop_propagation();
                                                            }
                                                        },
                                                    ))
                                                    .capture_action(cx.listener(
                                                        |this, _: &ClearSelection, window, cx| {
                                                            let focus =
                                                                this.input_state.focus_handle(cx);
                                                            window.focus(&focus, cx);
                                                            this.remeasure_composer_row();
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
                                                                this.remeasure_composer_row();
                                                                cx.stop_propagation();
                                                                cx.notify();
                                                            }
                                                        },
                                                    ))
                                                    .child(input_entity.clone())
                                                    .into_any_element()
                                            }
                                        })
                                        .child(
                                            div()
                                                .w_full()
                                                .px(px(6.))
                                                .pt(px(1.))
                                                .flex()
                                                .items_center()
                                                .gap(aera_ui::rem_px(4.))
                                                .child(
                                                    div()
                                                        .id(("queued-status", item_id))
                                                        .debug_selector(move || {
                                                            format!("queued-status-{ix}")
                                                        })
                                                        .h(row_h)
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(aera_ui::rem_px(4.))
                                                        .tooltip(move |_, cx| {
                                                            crate::agent_panel::HeaderTooltip::new(
                                                                status_tooltip.clone(),
                                                                cx,
                                                            )
                                                        })
                                                        .child({
                                                            let icon = svg()
                                                                .data(crate::theme::QUEUED_SVG)
                                                                .w(aera_ui::icon_px(15.))
                                                                .h(aera_ui::icon_px(12.))
                                                                .flex_shrink_0()
                                                                .text_color(status_color);
                                                            if is_next {
                                                                synced_pulse_element(
                                                                    ("queued-icon-pulse", item_id),
                                                                    icon,
                                                                    Duration::from_millis(
                                                                        AURA_BREATHE_DURATION_MS,
                                                                    ),
                                                                    |el, delta| {
                                                                        let p = pulsating_between(
                                                                            0.0, 1.0,
                                                                        )(
                                                                            delta
                                                                        );
                                                                        el.opacity(0.55 + 0.45 * p)
                                                                    },
                                                                )
                                                                .into_any_element()
                                                            } else {
                                                                icon.into_any_element()
                                                            }
                                                        })
                                                        .when_some(
                                                            queue_index_label,
                                                            |d, label| {
                                                                d.child(
                                                                    div()
                                                                        .text_size(aera_ui::rem_px(
                                                                            11.,
                                                                        ))
                                                                        .line_height(row_h)
                                                                        .text_color(status_color)
                                                                        .child(label),
                                                                )
                                                            },
                                                        ),
                                                )
                                                .when(ix > 0, |d| {
                                                    let up_group: SharedString =
                                                        format!("queued-up-{item_id}").into();
                                                    d.child(
                                                        div()
                                                            .id(("queued-up", item_id))
                                                            .group(up_group.clone())
                                                            .w(icon_btn_w)
                                                            .h(row_h)
                                                            .rounded(px(4.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .cursor_pointer()
                                                            .hover(move |s| s.bg(hover_bg))
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.move_queued_prompt_up(
                                                                            item_id, cx,
                                                                        );
                                                                    },
                                                                ),
                                                            )
                                                            .child(
                                                                svg()
                                                                    .data(crate::theme::ARROW_UP_SVG)
                                                                    .size(aera_ui::icon_px(10.5))
                                                                    .flex_shrink_0()
                                                                    .text_color(muted)
                                                                    .group_hover(
                                                                        up_group,
                                                                        move |s| s.text_color(fg),
                                                                    ),
                                                            ),
                                                    )
                                                })
                                                .when(can_dispatch_now, |d| {
                                                    let input_for_send = input_entity.clone();
                                                    let send_group: SharedString =
                                                        format!("queued-send-{item_id}").into();
                                                    d.child(
                                                        div()
                                                            .id(("queued-send", item_id))
                                                            .debug_selector(move || {
                                                                format!("queued-send-{ix}")
                                                            })
                                                            .group(send_group.clone())
                                                            .w(icon_btn_w)
                                                            .h(row_h)
                                                            .rounded(px(4.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .cursor_pointer()
                                                            .tooltip(|_, cx| {
                                                                crate::agent_panel::HeaderTooltip::new(
                                                                    "Send now",
                                                                    cx,
                                                                )
                                                            })
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        cx.stop_propagation();
                                                                        if input_for_send
                                                                            .focus_handle(cx)
                                                                            .is_focused(window)
                                                                        {
                                                                            let focus = this
                                                                                .input_state
                                                                                .focus_handle(cx);
                                                                            window
                                                                                .focus(&focus, cx);
                                                                        }
                                                                        this.send_queued_prompt_now(
                                                                                item_id, cx,
                                                                            );
                                                                    },
                                                                ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .size(aera_ui::icon_px(14.))
                                                                    .rounded_full()
                                                                    .bg(accent)
                                                                    .group_hover(
                                                                        send_group,
                                                                        move |s| s.bg(accent_hover),
                                                                    )
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .child(
                                                                        svg()
                                                                            .data(crate::theme::ARROW_UP_SVG)
                                                                            .size(aera_ui::icon_px(9.5))
                                                                            .flex_shrink_0()
                                                                            .text_color(accent_fg),
                                                                    ),
                                                            ),
                                                    )
                                                })
                                                .child({
                                                    let input_for_rm = input_entity.clone();
                                                    let rm_group: SharedString =
                                                        format!("queued-remove-{item_id}").into();
                                                    div()
                                                        .id(("queued-remove", item_id))
                                                        .debug_selector(move || {
                                                            format!("queued-remove-{ix}")
                                                        })
                                                        .group(rm_group.clone())
                                                        .w(icon_btn_w)
                                                        .h(row_h)
                                                        .rounded(px(4.))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .cursor_pointer()
                                                        .hover(move |s| s.bg(danger_bg))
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
                                                                        window.focus(&focus, cx);
                                                                    }
                                                                    this.remove_queued_prompt(
                                                                        item_id, cx,
                                                                    );
                                                                },
                                                            ),
                                                        )
                                                        .child(
                                                            svg()
                                                                .data(crate::theme::CLOSE_SVG)
                                                                .size(aera_ui::icon_px(11.))
                                                                .flex_shrink_0()
                                                                .text_color(dim)
                                                                .group_hover(rm_group, move |s| {
                                                                    s.text_color(danger_fg)
                                                                }),
                                                        )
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
