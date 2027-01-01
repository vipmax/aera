use super::*;

const ASYNC_REPLAY_THRESHOLD: usize = 64;

#[derive(Clone, Debug)]
pub(super) struct ReplayItemKey {
    kind: BlockKind,
    author: AuthorRole,
    raw_text: String,
    tool_id: String,
    tool_title: String,
    occurrence: usize,
}

impl ReplayItemKey {
    pub(super) fn capture(items: &[crate::model::ChatBlockItem], item_id: u64) -> Option<Self> {
        let idx = items.iter().position(|b| b.id == item_id)?;
        let item = &items[idx];
        let occurrence = items[..idx]
            .iter()
            .filter(|b| {
                b.kind() == item.kind()
                    && b.author == item.author
                    && b.raw_text() == item.raw_text()
                    && b.tool_id() == item.tool_id()
                    && b.tool_title() == item.tool_title()
            })
            .count();
        Some(Self {
            kind: item.kind(),
            author: item.author,
            raw_text: item.raw_text().to_string(),
            tool_id: item.tool_id().to_string(),
            tool_title: item.tool_title().to_string(),
            occurrence,
        })
    }

    pub(super) fn resolve<'a>(
        &self,
        items: &'a [crate::model::ChatBlockItem],
    ) -> Option<&'a crate::model::ChatBlockItem> {
        if !self.tool_id.is_empty()
            && let Some(item) = items
                .iter()
                .find(|b| b.kind() == self.kind && b.tool_id() == self.tool_id)
        {
            return Some(item);
        }
        let mut matches = items.iter().filter(|b| {
            b.kind() == self.kind
                && b.author == self.author
                && b.raw_text() == self.raw_text
                && b.tool_title() == self.tool_title
        });
        matches
            .clone()
            .nth(self.occurrence)
            .or_else(|| matches.next())
    }
}

pub(super) struct ReplayAnchorSnapshot {
    key: ReplayItemKey,
    offset: usize,
}

impl ReplayAnchorSnapshot {
    fn capture(items: &[crate::model::ChatBlockItem], anchor: TextAnchor) -> Option<Self> {
        Some(Self {
            key: ReplayItemKey::capture(items, anchor.item_id)?,
            offset: anchor.offset,
        })
    }

    fn resolve(&self, items: &[crate::model::ChatBlockItem]) -> Option<TextAnchor> {
        let item = self.key.resolve(items)?;
        let offset = match plain_text_for_item(item) {
            Some(plain) => clamp_char_boundary(&plain, self.offset),
            None => self.offset,
        };
        Some(TextAnchor {
            item_id: item.id,
            offset,
        })
    }
}

pub(super) enum ReplaySelectionModeSnapshot {
    Char,
    Word {
        base_start: Option<ReplayAnchorSnapshot>,
        base_end: Option<ReplayAnchorSnapshot>,
    },
    Block {
        base_item: Option<ReplayItemKey>,
    },
}

pub(super) struct ReplaySelectionSnapshot {
    had_selection: bool,
    selection: Option<(ReplayAnchorSnapshot, ReplayAnchorSnapshot)>,
    mode: ReplaySelectionModeSnapshot,
    pending_reveal_caret: Option<(ReplayAnchorSnapshot, u8)>,
}

impl ChatView {
    pub(super) fn snapshot_selection_for_replay(&self) -> ReplaySelectionSnapshot {
        let items = &self.model.items;
        let had_selection = self.selection_state.selection.is_some();
        let selection = self.selection_state.selection.and_then(|sel| {
            Some((
                ReplayAnchorSnapshot::capture(items, sel.anchor)?,
                ReplayAnchorSnapshot::capture(items, sel.focus)?,
            ))
        });
        let mode = match self.selection_state.mode {
            SelectionMode::Char => ReplaySelectionModeSnapshot::Char,
            SelectionMode::Word {
                base_start,
                base_end,
            } => ReplaySelectionModeSnapshot::Word {
                base_start: ReplayAnchorSnapshot::capture(items, base_start),
                base_end: ReplayAnchorSnapshot::capture(items, base_end),
            },
            SelectionMode::Block { base_item_id } => ReplaySelectionModeSnapshot::Block {
                base_item: ReplayItemKey::capture(items, base_item_id),
            },
        };
        let pending_reveal_caret =
            self.scroll
                .pending_reveal_caret
                .and_then(|(anchor, retries)| {
                    Some((ReplayAnchorSnapshot::capture(items, anchor)?, retries))
                });
        ReplaySelectionSnapshot {
            had_selection,
            selection,
            mode,
            pending_reveal_caret,
        }
    }

    pub(super) fn restore_selection_after_replay(&mut self, snap: ReplaySelectionSnapshot) {
        self.selection_state.resolved_index_hint.set(None);
        if snap.had_selection {
            let remapped = snap.selection.and_then(|(anchor_snap, focus_snap)| {
                let anchor = anchor_snap.resolve(&self.model.items)?;
                let focus = focus_snap.resolve(&self.model.items)?;
                Some(ChatSelection { anchor, focus })
            });
            if let Some(sel) = remapped {
                self.selection_state.selection = Some(sel);
            } else {
                self.selection_state.clear();
                self.selection_state.mode = SelectionMode::Char;
                self.overlays.selection_menu = None;
                self.scroll.pending_reveal_caret = None;
                return;
            }
        }
        self.selection_state.mode = match snap.mode {
            ReplaySelectionModeSnapshot::Char => SelectionMode::Char,
            ReplaySelectionModeSnapshot::Word {
                base_start,
                base_end,
            } => {
                if let (Some(base_start), Some(base_end)) = (
                    base_start.and_then(|s| s.resolve(&self.model.items)),
                    base_end.and_then(|e| e.resolve(&self.model.items)),
                ) {
                    SelectionMode::Word {
                        base_start,
                        base_end,
                    }
                } else {
                    self.selection_state.is_selecting = false;
                    SelectionMode::Char
                }
            }
            ReplaySelectionModeSnapshot::Block { base_item } => {
                if let Some(item) = base_item.and_then(|k| k.resolve(&self.model.items)) {
                    SelectionMode::Block {
                        base_item_id: item.id,
                    }
                } else {
                    self.selection_state.is_selecting = false;
                    SelectionMode::Char
                }
            }
        };
        self.scroll.pending_reveal_caret =
            snap.pending_reveal_caret
                .and_then(|(anchor_snap, retries)| {
                    Some((anchor_snap.resolve(&self.model.items)?, retries))
                });
    }
    pub fn new_acp(config: AcpLaunchConfig, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.status_text = "Connecting…".to_string();

        let working_dir = if let Some(ref remote_cwd) = config.remote_cwd {
            (!remote_cwd.is_empty()).then(|| PathBuf::from(remote_cwd))
        } else {
            (!config.cwd.as_os_str().is_empty()).then(|| config.cwd.clone())
        };
        let is_resuming = config.resume_session_id.is_some();
        let is_attaching = config.attach_session_id.is_some();
        let initial_seq = config.attach_session_id.as_ref().map_or(0, |(_, seq)| *seq);

        let mut view = Self::init_common(
            ChatViewInit {
                model,
                list_alignment: ListAlignment::Top,
                placeholder: "Ask anything…",
                show_titlebar: false,
                working_dir,
                acp: AcpRuntimeState {
                    cmd_tx: None,
                    launch_config: Some(config.clone()),
                    auth: None,
                    disconnect_error: None,
                    is_acp: true,
                    is_connecting: true,
                    supports_embedded_context: false,
                    connecting_tick: 0,
                    last_seq: initial_seq,
                    reconnecting_attempt: None,
                    pending_replay_clear: is_resuming,
                    awaiting_attach_replay: is_attaching,
                    replay_buffer: Vec::new(),
                    replay_task: None,
                    replay_deferred: Vec::new(),
                    active_prompt_task: None,
                    pending_concurrent_prompt: None,
                    #[cfg(debug_assertions)]
                    mock_stream_task: None,
                    cancel_cleanup_seq: 0,
                    cancel_cleanup_task: None,
                    tasks: Vec::new(),
                },
            },
            cx,
        );
        view.spawn_acp_connection(config, cx);
        view
    }

    pub(crate) fn spawn_acp_connection(&mut self, config: AcpLaunchConfig, cx: &mut Context<Self>) {
        if let Some(prev_tx) = self.acp.cmd_tx.take() {
            let _ = prev_tx.try_send(AcpCommand::Shutdown);
        }
        self.acp.tasks.clear();

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (event_tx, event_rx) = async_channel::unbounded();

        self.acp.cmd_tx = Some(cmd_tx);
        self.acp.disconnect_error = None;
        self.acp.pending_concurrent_prompt = None;
        self.acp.is_connecting = true;
        self.acp.supports_embedded_context = false;
        self.acp.connecting_tick = 0;
        self.acp.reconnecting_attempt = None;
        self.acp.last_seq = self
            .acp
            .last_seq
            .max(config.attach_session_id.as_ref().map_or(0, |(_, seq)| *seq));
        self.acp.pending_replay_clear = config.resume_session_id.is_some();
        self.acp.awaiting_attach_replay = config.attach_session_id.is_some();
        self.acp.replay_buffer.clear();
        self.acp.replay_task = None;
        self.acp.replay_deferred.clear();
        self.discard_subagents_live_state_for_reconnect(cx);
        self.model.status_text = "Connecting…".to_string();

        let bg_task = cx
            .background_executor()
            .spawn(run_acp_connection(config, cmd_rx, event_tx));

        let ui_task = cx.spawn(async move |this, cx| {
            let mut active = true;
            while let Ok(first) = event_rx.recv().await {
                let updated = this.update(cx, |view, cx| {
                    view.handle_acp_event_batch(
                        first,
                        std::iter::from_fn(|| event_rx.try_recv().ok()),
                        cx,
                    );
                });
                if updated.is_err() {
                    active = false;
                    break;
                }
            }
            if active {
                let _ = this.update(cx, |view, cx| {
                    if view.acp.is_connecting || view.acp.cmd_tx.is_some() {
                        if view.acp.is_connecting {
                            view.handle_acp_event(
                                AcpEvent::Error(
                                    "Agent connection closed before finishing startup.".to_string(),
                                ),
                                cx,
                            );
                        }
                        view.handle_acp_event(AcpEvent::Disconnected, cx);
                    }
                });
            }
        });

        let tick_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        if !view.acp.is_connecting {
                            return false;
                        }
                        view.acp.connecting_tick = (view.acp.connecting_tick + 1) % 4;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });

        self.acp.tasks = vec![bg_task, ui_task, tick_task];
        self.sync_input_placeholder(cx);
    }

    pub fn authenticate(&mut self, method_id: String, cx: &mut Context<Self>) {
        let Some(auth) = self.acp.auth.as_mut() else {
            return;
        };
        if let Some(method) = auth.methods.iter().find(|m| m.id == method_id)
            && matches!(method.kind, AcpAuthMethodKind::Terminal { .. })
        {
            auth.is_authenticating = false;
            auth.auth_url = None;
            auth.pending_method_id = None;
            auth.error = Some(format!(
                "Authentication method \"{}\" requires interactive terminal sign-in, which is not yet supported.",
                method.name
            ));
            cx.notify();
            return;
        }

        auth.is_authenticating = true;
        auth.auth_url = None;
        auth.error = None;
        self.model.status_text = "Authenticating…".to_string();

        if let Some(tx) = &self.acp.cmd_tx
            && tx
                .try_send(AcpCommand::Authenticate {
                    method_id: method_id.clone(),
                })
                .is_ok()
        {
            cx.notify();
            return;
        }

        if let Some(config) = self.acp.launch_config.clone() {
            if let Some(auth) = self.acp.auth.as_mut() {
                auth.pending_method_id = Some(method_id);
            }
            self.spawn_acp_connection(config, cx);
            self.acp.is_connecting = false;
            self.model.status_text = "Authenticating…".to_string();
        } else if let Some(auth) = self.acp.auth.as_mut() {
            auth.is_authenticating = false;
            auth.pending_method_id = None;
            auth.error = Some("Agent process disconnected. Unable to authenticate.".to_string());
        }
        cx.notify();
    }

    pub fn cancel_authentication(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = self.acp.auth.as_mut() else {
            return;
        };
        if !auth.is_authenticating && auth.pending_method_id.is_none() {
            return;
        }
        auth.is_authenticating = false;
        auth.auth_url = None;
        auth.pending_method_id = None;
        auth.error = None;
        self.acp.is_connecting = false;
        self.model.status_text = "Authentication required".to_string();
        if let Some(tx) = self.acp.cmd_tx.take() {
            let _ = tx.try_send(AcpCommand::Cancel);
        }
        self.sync_input_placeholder(cx);
        cx.notify();
    }

    pub fn retry_connection(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.acp.launch_config.clone() else {
            return;
        };
        if let Some(auth) = self.acp.auth.as_mut() {
            auth.is_authenticating = false;
            auth.auth_url = None;
            auth.pending_method_id = None;
            auth.error = None;
        }
        self.spawn_acp_connection(config, cx);
        cx.notify();
    }

    pub(super) fn cancel_pending_prompts(&mut self) -> bool {
        let mut had = false;
        if let Some(perm) = self.queue.pending_permission.take() {
            let _ = perm.reply.try_send(None);
            had = true;
        }
        if let Some(elicit) = self.queue.pending_elicitation.take() {
            let _ = elicit
                .reply
                .try_send(crate::elicitation::ElicitationDecision::Cancel);
            had = true;
        }
        had
    }

    fn reset_state_on_session_change(&mut self, cx: &mut Context<Self>) {
        self.tool_blobs.in_flight.clear();
        self.tool_blobs.pending_review.clear();
        self.tool_blobs.pending_prepared.clear();
        self.render_cache.clear_for_session_reset(&mut *cx);
        self.overlays.zoom_pill.clear();
        self.overlays.checkpoint_menu = None;
        self.overlays.selection_menu = None;
        self.overlays.config_menu = None;
        self.acp.cancel_cleanup_task = None;
        self.acp.active_prompt_task = None;
        self.acp.replay_task = None;
        self.acp.replay_deferred.clear();
        self.acp.pending_concurrent_prompt = None;
        self.acp.disconnect_error = None;
        let _ = self.cancel_pending_prompts();
        self.clear_session_notices();
        self.selection_state.clear();
        self.selection_state.mode = SelectionMode::Char;
        self.scroll.pending_reveal_caret = None;
        self.turn_diff.reset();
        self.shutdown_subagents(cx);
        self.subagents.tree.clear();
        self.subagents.root_wire_session_id = None;
        self.subagents.revision = self.subagents.revision.wrapping_add(1);
        self.queue.inline_quote_drafts.retain_mut(|d| {
            if d.subagent.is_some() {
                let has_content = d.input.read(cx).has_sendable_content()
                    || d.composer_input.read(cx).has_sendable_content();
                if !has_content {
                    return false;
                }
                if let Some(ref mut sub) = d.subagent {
                    sub.detached = true;
                }
                return true;
            }
            if d.item_id == u64::MAX {
                return true;
            }
            let has_content = d.input.read(cx).has_sendable_content()
                || d.composer_input.read(cx).has_sendable_content();
            if !has_content {
                return false;
            }
            d.item_id = u64::MAX;
            d.extra_highlights.clear();
            if let Some(ref mut mb) = d.multibuffer {
                mb.detached = true;
                mb.item_id = None;
            }
            true
        });
        if self
            .scroll
            .pending_reveal_inline_quote
            .is_some_and(|(item_id, _)| item_id != u64::MAX)
        {
            self.scroll.pending_reveal_inline_quote = None;
        }
        let replay_buffer = std::mem::take(&mut self.acp.replay_buffer);
        self.acp.replay_task = None;
        self.acp.replay_deferred.clear();
        self.tool_blobs.pending_prepared.clear();
        let subagent_replay_snaps = self.prepare_subagents_for_replay(&replay_buffer, cx);
        let _ = self.model.clear_for_replay();
        self.model.set_replaying(true);
        for notif in replay_buffer {
            self.route_acp_notification(notif, true, cx);
        }
        self.model.set_replaying(false);
        self.finish_subagents_after_replay(subagent_replay_snaps, cx);
        let _ = self.model.take_pending_snapshot_ops();
        let count = self.model.items.len();
        self.apply_ops(vec![ListOp::Reset(count)]);
        self.scroll_to_end();
        if self.scroll.is_top_aligned {
            self.scroll.pending_reveal_composer = true;
        }
    }

    fn clear_caches_for_replay(
        &mut self,
        prepared_blobs: Vec<crate::model::PreparedToolBlob>,
        cx: &mut Context<Self>,
    ) {
        self.tool_blobs.in_flight.clear();
        self.tool_blobs.pending_review.clear();
        self.tool_blobs.pending_prepared = prepared_blobs;
        self.tool_blobs.pending_prepared_gen = self.tool_blobs.pending_prepared_gen.wrapping_add(1);
        self.render_cache.tool_multibuffers.borrow_mut().clear();
        self.render_cache.tool_multibuffer_subs.borrow_mut().clear();
        self.render_cache
            .tool_multibuffer_last_used
            .borrow_mut()
            .clear();
        self.render_cache.tool_multibuffer_clock.set(0);
        self.render_cache.pending_tool_mb_prune.set(false);
        self.render_cache.last_pruned_tool_mb_vis.set((0, 0, 0, 0));
        self.render_cache.last_pruned_image_state.set((0, 0, 0, 0));
        self.render_cache.table_scrolls.borrow_mut().clear();
        self.render_cache.mermaid.borrow_mut().clear(cx);
        self.render_cache.mermaid_states.borrow_mut().clear();
        self.render_cache.pending_mermaid_retain.set(false);
        self.render_cache.pressed_tool_row.set(None);
        self.render_cache.hovered_tool_row.set(None);
        self.render_cache.hovered_review_item.set(None);
        self.render_cache.shaped_texts.borrow_mut().clear();
        self.overlays.zoom_pill.clear();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_replay_after_model_update(
        &mut self,
        saved_selection: ReplaySelectionSnapshot,
        saved_draft_keys: Vec<(
            u64,
            ReplayItemKey,
            Vec<(ReplayItemKey, std::ops::Range<usize>)>,
        )>,
        prev_signatures: &[u64],
        prev_heights: &[(gpui::Pixels, bool)],
        prev_bounds: Option<gpui::Bounds<gpui::Pixels>>,
        prev_gesture: crate::chat_list::SavedScrollGesture,
        saved_top: Option<gpui::ListOffset>,
        had_active_scroll: bool,
        cx: &mut Context<Self>,
    ) {
        let mut active_image_ids: std::collections::HashSet<u64> = self
            .model
            .items
            .iter()
            .filter_map(|item| item.as_image()?.image.as_ref().map(|img| img.id()))
            .collect();
        for queued in &self.queue.queued_prompts {
            for img in queued.input.read(cx).image_iter() {
                active_image_ids.insert(img.gpui_image.id());
            }
        }
        self.render_cache
            .inline_images
            .borrow_mut()
            .retain_ids(&active_image_ids, cx);
        self.rehydrate_expanded_offloaded_tools(cx);
        self.restore_selection_after_replay(saved_selection);
        if !saved_draft_keys.is_empty()
            || self
                .queue
                .inline_quote_drafts
                .iter()
                .any(|d| d.item_id != u64::MAX)
        {
            let mut remapped_ids: HashMap<u64, u64> = HashMap::new();
            let mut remapped_extras: HashMap<u64, Vec<(u64, std::ops::Range<usize>)>> =
                HashMap::new();
            for (draft_id, key, extra_keys) in saved_draft_keys {
                if let Some(item) = key.resolve(&self.model.items) {
                    remapped_ids.insert(draft_id, item.id);
                    if !extra_keys.is_empty() {
                        let resolved_extras = extra_keys
                            .into_iter()
                            .filter_map(|(ek, r)| Some((ek.resolve(&self.model.items)?.id, r)))
                            .collect();
                        remapped_extras.insert(draft_id, resolved_extras);
                    }
                }
            }
            let mut keep_flags = Vec::with_capacity(self.queue.inline_quote_drafts.len());
            for d in &self.queue.inline_quote_drafts {
                let keep = d.item_id == u64::MAX
                    || remapped_ids.contains_key(&d.id)
                    || d.input.read(cx).has_sendable_content()
                    || d.composer_input.read(cx).has_sendable_content();
                keep_flags.push(keep);
            }
            let mut idx = 0usize;
            self.queue.inline_quote_drafts.retain_mut(|d| {
                let keep = keep_flags[idx];
                idx += 1;
                if !keep {
                    return false;
                }
                if d.item_id == u64::MAX {
                    return true;
                }
                if let Some(&new_id) = remapped_ids.get(&d.id) {
                    d.item_id = new_id;
                    d.extra_highlights = remapped_extras.remove(&d.id).unwrap_or_default();
                    if let Some(ref mut mb) = d.multibuffer {
                        mb.item_id = Some(new_id);
                    }
                } else {
                    d.item_id = u64::MAX;
                    d.extra_highlights.clear();
                    if let Some(ref mut mb) = d.multibuffer {
                        mb.detached = true;
                        mb.item_id = None;
                    }
                }
                true
            });
            if let Some((old_item_id, draft_id)) = self.scroll.pending_reveal_inline_quote {
                if let Some(&new_id) = remapped_ids.get(&draft_id) {
                    self.scroll.pending_reveal_inline_quote = Some((new_id, draft_id));
                } else if old_item_id != u64::MAX {
                    self.scroll.pending_reveal_inline_quote = None;
                }
            }
        }
        let count = self.model.items.len();
        let mut matched_heights: Vec<(gpui::Pixels, bool)> = Vec::with_capacity(count + 1);
        for (ix, item) in self.model.items.iter().enumerate() {
            if prev_signatures
                .get(ix)
                .is_some_and(|&sig| sig == crate::chat_view::row_cache::item_replay_signature(item))
                && let Some(&(h, measured)) = prev_heights.get(ix)
                && measured
            {
                matched_heights.push((h, true));
            } else {
                matched_heights.push((gpui::px(0.), false));
            }
        }
        if count == prev_signatures.len()
            && let Some(&(h, measured)) = prev_heights.get(count)
            && measured
        {
            matched_heights.push((h, true));
        }
        self.apply_ops(vec![ListOp::Reset(count)]);
        self.list_state.restore_replay_state(
            saved_top,
            &matched_heights,
            prev_bounds,
            had_active_scroll.then_some(prev_gesture),
        );
        if !had_active_scroll {
            self.scroll_to_end();
            if self.scroll.is_top_aligned {
                self.scroll.pending_reveal_composer = true;
            }
        }
    }

    pub(super) fn drain_pending_snapshot_ops(&mut self, cx: &mut Context<Self>) {
        let pending = self.model.take_pending_snapshot_ops();
        for op in pending {
            cx.spawn(async move |this, cx| {
                let (is_after, tool_id, text) = match op {
                    crate::model::PendingSnapshotOp::CaptureBefore { tool_id, path } => {
                        let text = cx
                            .background_executor()
                            .spawn(async move { std::fs::read_to_string(&path).ok() })
                            .await;
                        (false, tool_id, text)
                    }
                    crate::model::PendingSnapshotOp::CaptureAfter { tool_id, path } => {
                        let text = cx
                            .background_executor()
                            .spawn(async move { std::fs::read_to_string(&path).ok() })
                            .await;
                        (true, tool_id, text)
                    }
                };
                let _ = this.update(cx, |view, cx| {
                    let ops = if is_after {
                        view.model.apply_snapshot_after(&tool_id, text)
                    } else {
                        view.model.apply_snapshot_before(&tool_id, text)
                    };
                    if !ops.is_empty() {
                        view.apply_ops(ops);
                        if is_after {
                            view.turn_diff.saw_fs_change_in_turn = true;
                            view.schedule_live_turn_diff(cx);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn should_trigger_live_diff(&self, update: &SessionUpdate) -> bool {
        match update {
            SessionUpdate::ToolCall(tc) => {
                ToolBadge::from_tool_kind(tc.kind).may_modify_files()
                    && (matches!(
                        tc.status,
                        ToolCallStatus::Completed | ToolCallStatus::Failed
                    ) || tc
                        .content
                        .iter()
                        .any(|c| matches!(c, ToolCallContent::Diff(_))))
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let is_terminal = matches!(
                    update.fields.status,
                    Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
                );
                let has_diff = update
                    .fields
                    .content
                    .as_deref()
                    .is_some_and(|cs| cs.iter().any(|c| matches!(c, ToolCallContent::Diff(_))));
                let tool_id = update.tool_call_id.0.as_ref();
                let may_modify = update.fields.kind.map_or_else(
                    || self.model.tool_may_modify_files(tool_id),
                    |k| ToolBadge::from_tool_kind(k).may_modify_files(),
                );
                may_modify && (is_terminal || has_diff)
            }
            _ => false,
        }
    }

    pub(crate) fn handle_acp_event(&mut self, event: AcpEvent, cx: &mut Context<Self>) {
        if self.handle_acp_event_inner(event, cx) {
            cx.notify();
        }
    }

    pub(crate) fn handle_acp_event_batch(
        &mut self,
        first: AcpEvent,
        rest: impl IntoIterator<Item = AcpEvent>,
        cx: &mut Context<Self>,
    ) {
        let mut needs_notify = false;
        let mut pending_notif: Option<agent_client_protocol::v1::schema::SessionNotification> =
            None;

        for event in std::iter::once(first).chain(rest) {
            match event {
                AcpEvent::SeqUpdated(seq) => {
                    self.acp.last_seq = self.acp.last_seq.max(seq);
                }
                AcpEvent::Notification(notif) => {
                    if let Some(ref mut pending) = pending_notif {
                        if try_coalesce_text_notification(pending, &notif) {
                            continue;
                        }
                        if let Some(prev) = pending_notif.replace(notif) {
                            needs_notify |=
                                self.handle_acp_event_inner(AcpEvent::Notification(prev), cx);
                        }
                    } else {
                        pending_notif = Some(notif);
                    }
                }
                other => {
                    if let Some(prev) = pending_notif.take() {
                        needs_notify |=
                            self.handle_acp_event_inner(AcpEvent::Notification(prev), cx);
                    }
                    needs_notify |= self.handle_acp_event_inner(other, cx);
                }
            }
        }
        if let Some(prev) = pending_notif.take() {
            needs_notify |= self.handle_acp_event_inner(AcpEvent::Notification(prev), cx);
        }
        if needs_notify {
            cx.notify();
        }
    }

    fn handle_acp_event_inner(&mut self, event: AcpEvent, cx: &mut Context<Self>) -> bool {
        if self.acp.replay_task.is_some()
            && !matches!(
                event,
                AcpEvent::AuthRequired { .. }
                    | AcpEvent::AuthUrl(_)
                    | AcpEvent::AuthFailed(_)
                    | AcpEvent::AuthSucceeded
                    | AcpEvent::Connected { .. }
                    | AcpEvent::Reconnecting { .. }
                    | AcpEvent::Error(_)
                    | AcpEvent::Disconnected
                    | AcpEvent::SeqUpdated(_)
            )
        {
            self.acp.replay_deferred.push(event);
            return false;
        }
        match event {
            AcpEvent::AuthRequired {
                agent_name,
                methods,
                error,
            } => {
                self.acp.is_connecting = false;
                self.acp.pending_replay_clear = false;
                self.acp.awaiting_attach_replay = false;
                self.acp.replay_buffer.clear();
                self.acp.replay_task = None;
                self.acp.replay_deferred.clear();
                self.model.status_text = "Authentication required".to_string();
                let pending = self
                    .acp
                    .auth
                    .as_mut()
                    .and_then(|prev| prev.pending_method_id.take());
                self.acp.auth = Some(AcpAuthState {
                    agent_name,
                    methods,
                    is_authenticating: false,
                    auth_url: None,
                    error,
                    pending_method_id: None,
                });
                self.sync_input_placeholder(cx);
                if let Some(method_id) = pending {
                    self.authenticate(method_id, cx);
                }
            }
            AcpEvent::AuthUrl(url) => {
                if let Some(auth) = self.acp.auth.as_mut()
                    && auth.is_authenticating
                {
                    auth.auth_url = Some(url);
                }
            }
            AcpEvent::AuthFailed(err) => {
                self.acp.is_connecting = false;
                self.model.status_text = "Authentication failed".to_string();
                if let Some(auth) = self.acp.auth.as_mut() {
                    auth.is_authenticating = false;
                    auth.auth_url = None;
                    auth.pending_method_id = None;
                    auth.error = Some(err);
                } else {
                    let ops = self.model.push_system_error(&err);
                    self.apply_ops(ops);
                }
                self.sync_input_placeholder(cx);
            }
            AcpEvent::AuthSucceeded => {
                self.acp.is_connecting = true;
                self.model.status_text = "Connecting…".to_string();
                if let Some(auth) = self.acp.auth.as_mut() {
                    auth.is_authenticating = true;
                    auth.auth_url = None;
                    auth.pending_method_id = None;
                    auth.error = None;
                }
                self.sync_input_placeholder(cx);
            }
            AcpEvent::Connected {
                session_id,
                agent_name,
                config_options,
                supports_embedded_context,
            } => {
                self.acp.is_connecting = false;
                self.acp.replay_task = None;
                self.acp.replay_deferred.clear();
                self.acp.supports_embedded_context = supports_embedded_context;
                self.acp.reconnecting_attempt = None;
                self.acp.auth = None;
                self.acp.disconnect_error = None;
                self.acp.pending_replay_clear = false;
                self.acp.awaiting_attach_replay = false;
                self.acp.pending_concurrent_prompt = None;
                if let Some(cfg) = self.acp.launch_config.as_mut() {
                    cfg.resume_session_id = Some(session_id.0.to_string());
                }
                let prev_sid = self.model.session_id.0.as_ref();
                let session_changed = !prev_sid.is_empty() && prev_sid != session_id.0.as_ref();
                self.model.session_id = session_id;
                if !config_options.is_empty() {
                    self.model.config_options = config_options;
                }
                let overrides: Vec<(String, String)> = self
                    .model
                    .config_options
                    .iter()
                    .filter_map(|opt| {
                        let saved = self.overlays.saved_config_options.get(&opt.id)?;
                        if saved != &opt.current_value
                            && opt.options.iter().any(|choice| choice.value == *saved)
                        {
                            Some((opt.id.clone(), saved.clone()))
                        } else {
                            None
                        }
                    })
                    .collect();
                for (option_id, value) in overrides {
                    let _ = self.model.set_config_option(&option_id, value.clone());
                    if let Some(tx) = &self.acp.cmd_tx {
                        let _ = tx.try_send(AcpCommand::SetConfigOption {
                            config_id: option_id,
                            value,
                        });
                    }
                }
                let label = agent_name.unwrap_or_else(|| "ACP".to_string());
                self.model.status_text = format!("Connected · {label}");
                if session_changed {
                    self.reset_state_on_session_change(cx);
                } else if !self.acp.replay_buffer.is_empty() {
                    let has_replayed_history = self.acp.replay_buffer.iter().any(|n| {
                        matches!(
                            n.update,
                            SessionUpdate::UserMessageChunk(_)
                                | SessionUpdate::AgentMessageChunk(_)
                                | SessionUpdate::AgentThoughtChunk(_)
                                | SessionUpdate::ToolCall(_)
                                | SessionUpdate::ToolCallUpdate(_)
                                | SessionUpdate::Plan(_)
                                | SessionUpdate::CompactionUpdate(_)
                                | SessionUpdate::CompactionSummaryChunk(_)
                                | SessionUpdate::SubagentUpdate(_)
                                | SessionUpdate::SessionMessage(_)
                                | SessionUpdate::SessionMessageChunk(_)
                        )
                    });
                    if has_replayed_history {
                        let was_scrolled_up = !self.is_at_bottom();
                        let saved_top =
                            was_scrolled_up.then(|| self.list_state.logical_scroll_top());
                        let had_active_scroll =
                            was_scrolled_up || self.list_state.has_active_scroll_gesture();
                        let prev_signatures: Vec<u64> = self
                            .model
                            .items
                            .iter()
                            .map(crate::chat_view::row_cache::item_replay_signature)
                            .collect();
                        let (prev_heights, prev_bounds, prev_gesture) =
                            self.list_state.snapshot_replay_state();
                        let (exp_groups, exp_tools) = self.model.expanded_state_snapshot();
                        let saved_group_elapsed = self.model.tool_group_elapsed_snapshot();
                        let saved_turn_timestamps = self.model.turn_timestamps_snapshot();
                        let saved_diffs = self.model.tool_diffs_snapshot();
                        let saved_user_images = self.model.user_images_snapshot();
                        let saved_checkpoints = self.model.user_checkpoints_snapshot();
                        let saved_edited_files = self.model.edited_files_snapshot();
                        let saved_selection = self.snapshot_selection_for_replay();
                        let saved_draft_keys: Vec<(
                            u64,
                            ReplayItemKey,
                            Vec<(ReplayItemKey, std::ops::Range<usize>)>,
                        )> = self
                            .queue
                            .inline_quote_drafts
                            .iter()
                            .filter(|d| d.item_id != u64::MAX)
                            .filter_map(|d| {
                                let main_key =
                                    ReplayItemKey::capture(&self.model.items, d.item_id)?;
                                let extra_keys = d
                                    .extra_highlights
                                    .iter()
                                    .filter_map(|(hl_id, r)| {
                                        Some((
                                            ReplayItemKey::capture(&self.model.items, *hl_id)?,
                                            r.clone(),
                                        ))
                                    })
                                    .collect();
                                Some((d.id, main_key, extra_keys))
                            })
                            .collect();
                        self.tool_blobs.in_flight.clear();
                        self.tool_blobs.pending_review.clear();
                        self.tool_blobs.pending_prepared.clear();
                        let replay_buffer = std::mem::take(&mut self.acp.replay_buffer);
                        let has_subagent_notifs = !self.subagents.tree.is_empty()
                            || replay_buffer.iter().any(|n| {
                                matches!(n.update, SessionUpdate::SubagentUpdate(_))
                                    || (!n.session_id.0.is_empty()
                                        && n.session_id.0.as_ref()
                                            != self.effective_root_session_id())
                            });
                        if !has_subagent_notifs && replay_buffer.len() >= ASYNC_REPLAY_THRESHOLD {
                            let mut bg_model = self.model.fresh_for_async_replay();
                            let prepare_blobs = self.tool_blobs.loader.is_some();
                            // Stay in connecting state until background replay swaps in the
                            // replayed model so user prompts queue safely instead of being wiped.
                            self.acp.is_connecting = true;
                            let replay_task = cx.spawn(async move |this, cx| {
                                let (replayed_model, prepared_blobs) = cx
                                    .background_executor()
                                    .spawn(async move {
                                        bg_model.set_replaying(true);
                                        for notif in replay_buffer {
                                            let _ = bg_model.apply_acp_notification(notif);
                                        }
                                        bg_model.set_replaying(false);
                                        let _ = bg_model.take_pending_snapshot_ops();
                                        bg_model.restore_tool_diffs(&saved_diffs);
                                        bg_model.restore_user_images(&saved_user_images);
                                        bg_model.restore_user_checkpoints(&saved_checkpoints);
                                        bg_model.restore_edited_files(&saved_edited_files);
                                        bg_model.restore_turn_timestamps(&saved_turn_timestamps);
                                        bg_model.restore_tool_group_elapsed(&saved_group_elapsed);
                                        let _ = bg_model
                                            .restore_expanded_state(&exp_groups, &exp_tools);
                                        let prepared = if prepare_blobs {
                                            bg_model.prepare_completed_tools_for_persistence(None)
                                        } else {
                                            Vec::new()
                                        };
                                        (bg_model, prepared)
                                    })
                                    .await;
                                let _ = this.update(cx, |view, cx| {
                                    view.acp.replay_task = None;
                                    view.acp.is_connecting = false;
                                    // Snapshot current scroll/heights so any scrolling performed
                                    // while background replay was running is preserved cleanly.
                                    let was_scrolled_up = !view.is_at_bottom();
                                    let saved_top = was_scrolled_up
                                        .then(|| view.list_state.logical_scroll_top());
                                    let had_active_scroll = was_scrolled_up
                                        || view.list_state.has_active_scroll_gesture();
                                    let prev_signatures: Vec<u64> = view
                                        .model
                                        .items
                                        .iter()
                                        .map(crate::chat_view::row_cache::item_replay_signature)
                                        .collect();
                                    let (prev_heights, prev_bounds, prev_gesture) =
                                        view.list_state.snapshot_replay_state();
                                    let prev_rev = view.model.metadata_revision;
                                    let prev_streaming = view.model.is_streaming;
                                    view.clear_caches_for_replay(prepared_blobs, cx);
                                    view.model = replayed_model;
                                    view.model.metadata_revision = prev_rev;
                                    view.model.is_streaming = prev_streaming;
                                    view.finish_replay_after_model_update(
                                        saved_selection,
                                        saved_draft_keys,
                                        &prev_signatures,
                                        &prev_heights,
                                        prev_bounds,
                                        prev_gesture,
                                        saved_top,
                                        had_active_scroll,
                                        cx,
                                    );
                                    let deferred = std::mem::take(&mut view.acp.replay_deferred);
                                    for ev in deferred {
                                        let _ = view.handle_acp_event_inner(ev, cx);
                                    }
                                    view.sync_input_placeholder(cx);
                                    if std::mem::take(&mut view.queue.dispatch_on_connect) {
                                        let _ = view.dispatch_next_queued_if_ready(cx);
                                    } else if !view.queue.queued_prompts.is_empty() {
                                        view.remeasure_composer_row();
                                    }
                                    cx.notify();
                                });
                            });
                            self.acp.replay_task = Some(replay_task);
                            self.sync_input_placeholder(cx);
                            return true;
                        }
                        self.clear_caches_for_replay(Vec::new(), cx);
                        let subagent_replay_snaps =
                            self.prepare_subagents_for_replay(&replay_buffer, cx);
                        let _ = self.model.clear_for_replay();
                        self.model.set_replaying(true);
                        for notif in replay_buffer {
                            self.route_acp_notification(notif, true, cx);
                        }
                        self.model.set_replaying(false);
                        self.finish_subagents_after_replay(subagent_replay_snaps, cx);
                        let _ = self.model.take_pending_snapshot_ops();
                        self.model.restore_tool_diffs(&saved_diffs);
                        self.model.restore_user_images(&saved_user_images);
                        let prev_rev = self.model.metadata_revision;
                        self.model.restore_user_checkpoints(&saved_checkpoints);
                        self.model.restore_edited_files(&saved_edited_files);
                        self.model.metadata_revision = prev_rev;
                        self.model.restore_turn_timestamps(&saved_turn_timestamps);
                        self.model.restore_tool_group_elapsed(&saved_group_elapsed);
                        let _ = self.model.restore_expanded_state(&exp_groups, &exp_tools);
                        self.finish_replay_after_model_update(
                            saved_selection,
                            saved_draft_keys,
                            &prev_signatures,
                            &prev_heights,
                            prev_bounds,
                            prev_gesture,
                            saved_top,
                            had_active_scroll,
                            cx,
                        );
                    } else {
                        for notif in std::mem::take(&mut self.acp.replay_buffer) {
                            let is_cfg =
                                matches!(notif.update, SessionUpdate::ConfigOptionUpdate(_));
                            self.route_acp_notification(notif, is_cfg, cx);
                        }
                        self.drain_pending_snapshot_ops(cx);
                    }
                }
                self.sync_input_placeholder(cx);
                if std::mem::take(&mut self.queue.dispatch_on_connect) {
                    let _ = self.dispatch_next_queued_if_ready(cx);
                } else if !self.queue.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
            AcpEvent::RootSessionAlias(wire_sid) => {
                let next = (!wire_sid.0.is_empty()).then(|| wire_sid.0.to_string());
                if self.subagents.root_wire_session_id != next {
                    self.subagents.root_wire_session_id = next;
                    if !self.subagents.tree.is_empty() {
                        let ids: Vec<String> = self
                            .subagents
                            .tree
                            .iter()
                            .map(|r| r.session_id.clone())
                            .collect();
                        for sid in &ids {
                            self.sync_child_role_state(sid, cx);
                        }
                        self.refresh_all_session_message_labels(cx);
                        self.subagents.revision = self.subagents.revision.wrapping_add(1);
                    }
                }
            }
            AcpEvent::Notification(notif) => {
                self.acp.is_connecting = false;
                self.acp.reconnecting_attempt = None;
                if self.acp.pending_replay_clear {
                    self.acp.replay_buffer.push(notif);
                    return false;
                }
                self.route_acp_notification(notif, false, cx);
            }
            AcpEvent::FsWrite {
                session_id,
                path,
                old_text,
                new_text,
            } => {
                self.route_fs_write(session_id.as_ref(), &path, old_text, new_text, cx);
            }
            AcpEvent::PermissionPrompt {
                session_id,
                title,
                tool_kind,
                detail,
                options,
                reply,
            } => {
                self.route_permission_prompt(
                    session_id.as_ref(),
                    title,
                    tool_kind,
                    detail,
                    options,
                    reply,
                    cx,
                );
            }
            AcpEvent::ElicitationPrompt {
                session_id,
                request,
                reply,
            } => {
                self.route_elicitation_prompt(session_id.as_ref(), request, reply, cx);
            }
            AcpEvent::ElicitationCompleted { elicitation_id } => {
                self.route_elicitation_completed(&elicitation_id, cx);
            }
            AcpEvent::ConfigOptionsUpdated(opts) => {
                self.model.config_options = opts;
            }
            AcpEvent::TurnFinished { stop_reason } => {
                self.acp.cancel_cleanup_task = None;
                self.acp.pending_concurrent_prompt = None;
                let prev_turn = self.model.active_streaming_turn_id();
                let is_cancelled = stop_reason.eq_ignore_ascii_case("cancelled");
                let notify_on_idle = !is_cancelled;
                let drain_queue = !is_cancelled;
                let ops = self.model.finish_acp_turn(format!("Ready · {stop_reason}"));
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.finalize_turn_diff_with_attention(prev_turn, drain_queue, notify_on_idle, cx);
                self.sync_input_placeholder(cx);
            }
            AcpEvent::ConcurrentPromptRejected { message } => {
                if self.acp.awaiting_attach_replay || self.acp.pending_replay_clear {
                    return false;
                }
                let pending = self.acp.pending_concurrent_prompt.take();
                let mut re_enqueued = false;
                if let Some(pending) = pending
                    && let Some(user_turn_id) = pending.user_turn_id
                {
                    let (rolled_back, ops) = self.model.rollback_rejected_concurrent_turn(
                        user_turn_id,
                        pending.agent_turn_id,
                        pending.prev_turn_id,
                        pending.prev_cursors,
                    );
                    if rolled_back {
                        self.acp.active_prompt_task = None;
                        self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
                        self.turn_diff.active_snapshot = pending.prev_turn_diff_snapshot;
                        self.turn_diff.saw_fs_change_in_turn = pending.prev_saw_fs_change;
                        self.turn_diff.live_in_flight = false;
                        self.turn_diff.live_pending = false;
                        self.apply_ops(ops);
                        self.enqueue_parts_at_front(pending.parts, cx);
                        re_enqueued = true;
                    }
                }
                if re_enqueued {
                    self.show_toast("Agent is busy — kept in queue", cx);
                } else {
                    self.show_toast(format!("Agent is busy: {message}"), cx);
                }
                self.sync_input_placeholder(cx);
            }
            AcpEvent::StreamingChanged(streaming) => {
                self.model.is_streaming = streaming;
                if streaming {
                    self.model.status_text = "Streaming…".to_string();
                }
                self.sync_input_placeholder(cx);
            }
            AcpEvent::SeqUpdated(seq) => {
                self.acp.last_seq = self.acp.last_seq.max(seq);
                return false;
            }
            AcpEvent::Reconnecting { attempt } => {
                self.acp.reconnecting_attempt = Some(attempt);
                self.model.status_text = format!("Reconnecting… ({attempt})");
            }
            AcpEvent::Error(err) => {
                let was_connecting = self.acp.is_connecting;
                let was_resuming_saved = was_connecting && self.acp.pending_replay_clear;
                self.acp.pending_replay_clear = false;
                self.acp.awaiting_attach_replay = false;
                self.acp.replay_buffer.clear();
                self.acp.replay_task = None;
                self.acp.replay_deferred.clear();
                if let Some(auth) = self.acp.auth.as_mut() {
                    self.acp.is_connecting = false;
                    auth.is_authenticating = false;
                    auth.auth_url = None;
                    auth.pending_method_id = None;
                    auth.error = Some(err);
                    self.model.status_text = "Authentication error".to_string();
                    self.sync_input_placeholder(cx);
                    return true;
                }
                self.queue.dispatch_on_connect = false;
                let prev_turn = self.model.active_streaming_turn_id();
                self.acp.is_connecting = false;
                self.acp.active_prompt_task = None;
                self.acp.pending_concurrent_prompt = None;
                self.acp.cancel_cleanup_task = None;
                if was_resuming_saved {
                    self.acp.disconnect_error = Some(err);
                    self.model.status_text = "Failed to resume session".to_string();
                } else {
                    if was_connecting {
                        self.acp.disconnect_error = Some(err.clone());
                        self.model.status_text = "Failed to connect".to_string();
                    }
                    let ops = self.model.push_system_error(&err);
                    self.apply_ops(ops);
                }
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                let had_perm = self.cancel_pending_prompts();
                self.sync_input_placeholder(cx);
                if had_perm {
                    self.remeasure_permission_rows();
                } else if !self.queue.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
                cx.emit(AgentAttentionRequested {
                    reason: AgentAttentionReason::TurnFailed,
                    sound_enabled: self.notifications_enabled,
                });
            }
            AcpEvent::Disconnected => {
                let had_tx = self.acp.cmd_tx.take().is_some();
                self.acp.is_connecting = false;
                self.acp.pending_replay_clear = false;
                self.acp.awaiting_attach_replay = false;
                self.acp.replay_buffer.clear();
                self.acp.replay_task = None;
                self.acp.replay_deferred.clear();
                if let Some(auth) = self.acp.auth.as_mut() {
                    let was_authenticating = auth.is_authenticating;
                    auth.is_authenticating = false;
                    auth.auth_url = None;
                    auth.pending_method_id = None;
                    if was_authenticating {
                        auth.error = Some(
                            "Connection closed during authentication. Choose a sign-in method to retry."
                                .to_string(),
                        );
                        self.model.status_text = "Authentication required".to_string();
                    } else if had_tx && auth.error.is_none() {
                        self.model.status_text = "Disconnected".to_string();
                    }
                    self.sync_input_placeholder(cx);
                    return true;
                }
                self.queue.dispatch_on_connect = false;
                self.acp.active_prompt_task = None;
                self.acp.pending_concurrent_prompt = None;
                self.acp.cancel_cleanup_task = None;
                let prev_turn = self.model.active_streaming_turn_id();
                let ops = self.model.finish_acp_turn("Disconnected");
                self.apply_ops(ops);
                self.handle_subagents_disconnected(cx);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                let had_perm = self.cancel_pending_prompts();
                self.sync_input_placeholder(cx);
                if had_perm {
                    self.remeasure_permission_rows();
                } else if !self.queue.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
        }
        true
    }

    pub fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        if self.acp.is_authenticating() {
            self.cancel_authentication(cx);
            return;
        }
        self.queue.dispatch_on_connect = false;
        self.overlays.last_escape_at = None;
        let had_perm = self.cancel_pending_prompts();
        let cancel_sent = self
            .acp
            .cmd_tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(AcpCommand::Cancel).is_ok());
        #[cfg(debug_assertions)]
        let was_mock = self.acp.mock_stream_task.take().is_some();
        #[cfg(not(debug_assertions))]
        let was_mock = false;
        self.acp.active_prompt_task.take();
        self.acp.pending_concurrent_prompt = None;
        self.acp.cancel_cleanup_task = None;
        let was_streaming = self.model.is_streaming;
        let mut cleared_loading = false;
        if was_streaming {
            let prev_turn = self.model.active_streaming_turn_id();
            let preserve_loading =
                self.acp.is_acp && cancel_sent && !was_mock && self.model.has_loading_placeholder();
            let ops = if preserve_loading {
                self.model.finish_acp_turn_preserving_loading("Cancelled")
            } else {
                self.model.finish_acp_turn("Cancelled")
            };
            self.apply_ops(ops);
            if preserve_loading && self.model.has_loading_placeholder() {
                self.schedule_cancel_loading_cleanup(cx);
            }
            self.start_aura_fade_if_needed(prev_turn, cx);
            self.finalize_turn_diff(prev_turn, false, cx);
        } else if self.model.has_loading_placeholder() {
            let ops = self.model.clear_loading_placeholders();
            if !ops.is_empty() {
                self.apply_ops(ops);
                cleared_loading = true;
            }
        }
        self.sync_input_placeholder(cx);
        if had_perm {
            self.remeasure_permission_rows();
        } else if was_streaming && !self.queue.queued_prompts.is_empty() {
            self.remeasure_composer_row();
        }
        if had_perm || was_streaming || cleared_loading {
            cx.notify();
        }
    }

    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        if let Some(tx) = self.acp.cmd_tx.take() {
            let _ = tx.try_send(AcpCommand::Shutdown);
        }
        self.acp.auth = None;
        self.acp.disconnect_error = None;
        self.acp.launch_config = None;
        #[cfg(debug_assertions)]
        {
            self.acp.mock_stream_task = None;
        }
        self.acp.active_prompt_task = None;
        self.acp.replay_task = None;
        self.acp.replay_deferred.clear();
        self.acp.pending_concurrent_prompt = None;
        self.acp.cancel_cleanup_task = None;
        self.turn_diff.reset();
        self.queue.pending_permission = None;
        if let Some(elicit) = self.queue.pending_elicitation.take() {
            let _ = elicit
                .reply
                .try_send(crate::elicitation::ElicitationDecision::Cancel);
        }
        self.queue.queued_prompts.clear();
        self.queue.dispatch_on_connect = false;
        self.clear_all_inline_quote_drafts(cx);
        self.shutdown_subagents(cx);
        self.tool_blobs.in_flight.clear();
        self.tool_blobs.pending_review.clear();
        self.tool_blobs.pending_prepared.clear();
        self.scroll.restore_tail_on_inline_quote_dismiss = false;
        self.render_cache.clear_for_session_reset(&mut *cx);
        self.acp.tasks.clear();
    }

    fn schedule_cancel_loading_cleanup(&mut self, cx: &mut Context<Self>) {
        self.acp.cancel_cleanup_seq = self.acp.cancel_cleanup_seq.wrapping_add(1);
        let seq = self.acp.cancel_cleanup_seq;
        self.acp.cancel_cleanup_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.acp.cancel_cleanup_seq == seq {
                    this.acp.cancel_cleanup_task = None;
                    let ops = this.model.clear_loading_placeholders();
                    if !ops.is_empty() {
                        this.apply_ops(ops);
                        cx.notify();
                    }
                }
            });
        }));
    }
}

pub(super) fn try_coalesce_text_notification(
    target: &mut agent_client_protocol::v1::schema::SessionNotification,
    next: &agent_client_protocol::v1::schema::SessionNotification,
) -> bool {
    use agent_client_protocol::v1::schema::ContentBlock;

    if target.session_id != next.session_id {
        return false;
    }
    let ((
        SessionUpdate::AgentMessageChunk(dst_chunk),
        SessionUpdate::AgentMessageChunk(src_chunk),
    )
    | (
        SessionUpdate::AgentThoughtChunk(dst_chunk),
        SessionUpdate::AgentThoughtChunk(src_chunk),
    )) = (&mut target.update, &next.update)
    else {
        return false;
    };
    if dst_chunk.message_id != src_chunk.message_id {
        return false;
    }
    let (ContentBlock::Text(dst_text), ContentBlock::Text(src_text)) =
        (&mut dst_chunk.content, &src_chunk.content)
    else {
        return false;
    };
    if dst_text.annotations.is_some()
        || src_text.annotations.is_some()
        || dst_text.meta.is_some()
        || src_text.meta.is_some()
        || !dst_text.text.chars().any(|c| !c.is_whitespace())
    {
        return false;
    }
    dst_text.text.push_str(&src_text.text);
    true
}

pub(super) fn is_streaming_session_update(update: &SessionUpdate) -> bool {
    match update {
        SessionUpdate::AgentMessageChunk(_)
        | SessionUpdate::AgentThoughtChunk(_)
        | SessionUpdate::ToolCall(_)
        | SessionUpdate::ToolCallUpdate(_)
        | SessionUpdate::CompactionSummaryChunk(_) => true,
        SessionUpdate::CompactionUpdate(upd) => matches!(
            upd.status,
            agent_client_protocol::v1::schema::CompactionStatus::InProgress
        ),
        SessionUpdate::Plan(plan) => {
            plan.entries.is_empty()
                || !plan.entries.iter().all(|e| {
                    matches!(
                        e.status,
                        agent_client_protocol::v1::schema::PlanEntryStatus::Completed
                    )
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, MessageId, SessionId, SessionNotification, SessionUpdate,
        TextContent,
    };
    use gpui::TestAppContext;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Instant;

    fn make_text_chunk(sid: &str, msg_id: Option<&str>, text: &str) -> SessionNotification {
        let mut chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
        if let Some(id) = msg_id {
            chunk = chunk.message_id(MessageId::new(id));
        }
        SessionNotification::new(SessionId::new(sid), SessionUpdate::AgentMessageChunk(chunk))
    }

    #[test]
    fn coalesces_compatible_text_chunks_and_respects_boundaries() {
        let mut base = make_text_chunk("s1", Some("m1"), "Hello");
        assert!(try_coalesce_text_notification(
            &mut base,
            &make_text_chunk("s1", Some("m1"), " world")
        ));
        assert!(!try_coalesce_text_notification(
            &mut base,
            &make_text_chunk("s2", Some("m1"), "!")
        ));
        assert!(!try_coalesce_text_notification(
            &mut base,
            &make_text_chunk("s1", Some("m2"), "!")
        ));

        let mut ws_only = make_text_chunk("s1", Some("m1"), "    ");
        assert!(
            !try_coalesce_text_notification(
                &mut ws_only,
                &make_text_chunk("s1", Some("m1"), "code")
            ),
            "must not coalesce into whitespace-only leading chunk"
        );
    }

    #[gpui::test]
    fn batch_coalescing_reduces_notifications_and_matches_per_chunk_output(
        cx: &mut TestAppContext,
    ) {
        let tokens: Vec<String> = (0..60)
            .map(|i| match i % 10 {
                0 => "\n\n**Section** ".to_string(),
                5 => "`code_ident` ".to_string(),
                _ => format!("word{i} "),
            })
            .collect();

        let run = |cx: &mut TestAppContext, use_batch: bool| -> (String, usize, u64) {
            let notifies = Rc::new(Cell::new(0usize));
            let notifies_obs = Rc::clone(&notifies);
            let (view, mut cx) = cx.add_window_view(ChatView::new_empty);
            let _sub = cx.update(|_, cx| {
                cx.observe(&view, move |_, _| {
                    notifies_obs.set(notifies_obs.get() + 1);
                })
            });

            let mut events = Vec::with_capacity(tokens.len() * 2);
            for (i, tok) in tokens.iter().enumerate() {
                events.push(AcpEvent::SeqUpdated((i + 1) as u64));
                events.push(AcpEvent::Notification(make_text_chunk(
                    "s1",
                    Some("m1"),
                    tok,
                )));
            }

            cx.update(|_, cx| {
                view.update(cx, |v, cx| {
                    if use_batch {
                        let mut iter = events.into_iter();
                        if let Some(first) = iter.next() {
                            v.handle_acp_event_batch(first, iter, cx);
                        }
                    } else {
                        for ev in events {
                            v.handle_acp_event(ev, cx);
                        }
                    }
                });
            });

            let (joined, seq) = cx.update(|_, cx| {
                let v = view.read(cx);
                let text = v
                    .model
                    .items
                    .iter()
                    .map(|b| b.raw_text().to_string())
                    .collect::<Vec<_>>()
                    .join("\n---\n");
                (text, v.acp.last_seq)
            });
            (joined, notifies.get(), seq)
        };

        let (text_single, notifies_single, seq_single) = run(cx, false);
        let (text_batch, notifies_batch, seq_batch) = run(cx, true);
        assert_eq!(text_batch, text_single);
        assert_eq!(seq_batch, seq_single);
        assert_eq!(notifies_single, 1);
        assert_eq!(notifies_batch, 1);
    }

    #[gpui::test]
    #[ignore = "benchmark comparing per-chunk vs coalesced batch processing"]
    fn bench_acp_batch_coalescing(cx: &mut TestAppContext) {
        let make_prose_burst = |n: usize| -> Vec<AcpEvent> {
            let mut out = Vec::with_capacity(n * 2);
            for i in 0..n {
                let tok = match i % 12 {
                    0 => "Here is a **streaming** ".to_string(),
                    6 => "`inline_code` and [link](https://example.com) ".to_string(),
                    11 => "end.\n\n".to_string(),
                    _ => format!("token{i} "),
                };
                out.push(AcpEvent::SeqUpdated((i + 1) as u64));
                out.push(AcpEvent::Notification(make_text_chunk(
                    "s1",
                    Some("m1"),
                    &tok,
                )));
            }
            out
        };

        for burst_size in [10usize, 30, 100] {
            let rounds = 40usize;
            for (label, use_batch) in [("single", false), ("batch ", true)] {
                let (view, mut cx) = cx.add_window_view(ChatView::new_empty);
                let mut total_process = std::time::Duration::ZERO;
                let mut total_draw = std::time::Duration::ZERO;

                for _ in 0..rounds {
                    let events = make_prose_burst(burst_size);
                    let t0 = Instant::now();
                    cx.update(|_, cx| {
                        view.update(cx, |v, cx| {
                            if use_batch {
                                let mut iter = events.into_iter();
                                if let Some(first) = iter.next() {
                                    v.handle_acp_event_batch(first, iter, cx);
                                }
                            } else {
                                for ev in events {
                                    v.handle_acp_event(ev, cx);
                                }
                            }
                        });
                    });
                    total_process += t0.elapsed();

                    let t1 = Instant::now();
                    cx.update(|window, cx| {
                        window.draw(cx).clear(cx);
                    });
                    total_draw += t1.elapsed();
                }

                eprintln!(
                    "prose burst={burst_size:3} {label}: process={:?} ({:.1} us/burst)  draw={:?} ({:.1} us/frame)",
                    total_process,
                    total_process.as_secs_f64() * 1e6 / rounds as f64,
                    total_draw,
                    total_draw.as_secs_f64() * 1e6 / rounds as f64,
                );
            }
        }

        // Also benchmark streaming a 120-line Rust code block token by token (1 token/frame vs 10 tokens/frame)
        let code_lines: Vec<String> = std::iter::once("```rust\n".to_string())
            .chain((0..120).map(|i| {
                format!("fn compute_step_{i}(input: &[u64]) -> u64 {{ input.iter().sum::<u64>() + {i} }}\n")
            }))
            .collect();
        for lines_per_frame in [1usize, 4, 12] {
            let (view, mut cx) = cx.add_window_view(ChatView::new_empty);
            let mut total_process = std::time::Duration::ZERO;
            let mut total_draw = std::time::Duration::ZERO;
            let mut frames = 0usize;
            for chunk in code_lines.chunks(lines_per_frame) {
                let events: Vec<AcpEvent> = chunk
                    .iter()
                    .map(|line| AcpEvent::Notification(make_text_chunk("s1", Some("c1"), line)))
                    .collect();
                let t0 = Instant::now();
                cx.update(|_, cx| {
                    view.update(cx, |v, cx| {
                        let mut iter = events.into_iter();
                        if let Some(first) = iter.next() {
                            v.handle_acp_event_batch(first, iter, cx);
                        }
                    });
                });
                total_process += t0.elapsed();
                let t1 = Instant::now();
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                });
                total_draw += t1.elapsed();
                frames += 1;
            }
            eprintln!(
                "code 120L ({lines_per_frame:2}L/frame, {frames:3} frames): process={:?}  draw={:?} ({:.1} us/frame)",
                total_process,
                total_draw,
                total_draw.as_secs_f64() * 1e6 / frames as f64,
            );
        }
    }
}
