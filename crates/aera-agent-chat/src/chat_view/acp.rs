use super::*;

impl ChatView {
    pub fn new_acp(config: AcpLaunchConfig, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.status_text = "Connecting…".to_string();

        let working_dir = (!config.cwd.as_os_str().is_empty()).then(|| config.cwd.clone());
        let is_resuming = config.resume_session_id.is_some();

        let mut view = Self::init_common(
            ChatViewInit {
                model,
                list_alignment: ListAlignment::Top,
                placeholder: "Queue a follow-up… (Enter)",
                show_titlebar: false,
                working_dir,
                acp: AcpRuntimeState {
                    cmd_tx: None,
                    launch_config: Some(config.clone()),
                    auth: None,
                    is_acp: true,
                    is_connecting: true,
                    connecting_tick: 0,
                    pending_replay_clear: is_resuming,
                    replay_buffer: Vec::new(),
                    active_prompt_task: None,
                    mock_stream_task: None,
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
        self.acp.is_connecting = true;
        self.acp.connecting_tick = 0;
        self.acp.pending_replay_clear = config.resume_session_id.is_some();
        self.model.status_text = "Connecting…".to_string();

        let bg_task = cx
            .background_executor()
            .spawn(run_acp_connection(config, cmd_rx, event_tx));

        let ui_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv().await {
                let updated = this.update(cx, |view, cx| {
                    view.handle_acp_event(event, cx);
                });
                if updated.is_err() {
                    break;
                }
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

    fn drain_pending_snapshot_ops(&mut self, cx: &mut Context<Self>) {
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
                        view.schedule_live_turn_diff(cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(crate) fn handle_acp_event(&mut self, event: AcpEvent, cx: &mut Context<Self>) {
        match event {
            AcpEvent::AuthRequired {
                agent_name,
                methods,
                error,
            } => {
                self.acp.is_connecting = false;
                self.acp.pending_replay_clear = false;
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
            } => {
                self.acp.is_connecting = false;
                self.acp.auth = None;
                self.acp.pending_replay_clear = false;
                self.model.session_id = session_id;
                self.model.config_options = config_options;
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
                if !self.acp.replay_buffer.is_empty() {
                    let has_replayed_history = self.acp.replay_buffer.iter().any(|n| {
                        matches!(
                            n.update,
                            SessionUpdate::UserMessageChunk(_)
                                | SessionUpdate::AgentMessageChunk(_)
                                | SessionUpdate::AgentThoughtChunk(_)
                                | SessionUpdate::ToolCall(_)
                                | SessionUpdate::ToolCallUpdate(_)
                                | SessionUpdate::Plan(_)
                        )
                    });
                    if has_replayed_history {
                        let was_scrolled_up = !self.is_at_bottom();
                        let saved_top =
                            was_scrolled_up.then(|| self.list_state.logical_scroll_top());
                        let (exp_groups, exp_tools) = self.model.expanded_state_snapshot();
                        let saved_diffs = self.model.tool_diffs_snapshot();
                        let saved_user_images = self.model.user_images_snapshot();
                        let saved_checkpoints = self.model.user_checkpoints_snapshot();
                        let saved_edited_files = self.model.edited_files_snapshot();
                        let saved_draft_keys: Vec<(
                            u64,
                            BlockKind,
                            AuthorRole,
                            String,
                            String,
                            String,
                            usize,
                        )> = self
                            .queue
                            .inline_quote_drafts
                            .iter()
                            .filter(|d| d.item_id != u64::MAX)
                            .filter_map(|d| {
                                let idx =
                                    self.model.items.iter().position(|b| b.id == d.item_id)?;
                                let item = &self.model.items[idx];
                                let occ = self.model.items[..idx]
                                    .iter()
                                    .filter(|b| {
                                        b.kind() == item.kind()
                                            && b.author == item.author
                                            && b.raw_text() == item.raw_text()
                                            && b.tool_id() == item.tool_id()
                                            && b.tool_title() == item.tool_title()
                                    })
                                    .count();
                                Some((
                                    d.id,
                                    item.kind(),
                                    item.author,
                                    item.raw_text().to_string(),
                                    item.tool_id().to_string(),
                                    item.tool_title().to_string(),
                                    occ,
                                ))
                            })
                            .collect();
                        self.render_cache.tool_multibuffers.borrow_mut().clear();
                        self.render_cache.tool_multibuffer_subs.borrow_mut().clear();
                        self.render_cache.table_scrolls.borrow_mut().clear();
                        self.render_cache.mermaid.borrow_mut().clear(cx);
                        self.render_cache.mermaid_states.borrow_mut().clear();
                        self.render_cache.pending_mermaid_retain.set(false);
                        self.render_cache.pressed_tool_row.set(None);
                        self.overlays.inline_image_zooms.clear();
                        self.overlays.zoom_pill.clear();
                        let _ = self.model.clear_for_replay();
                        for notif in std::mem::take(&mut self.acp.replay_buffer) {
                            let _ = self.model.apply_acp_notification(notif);
                        }
                        let _ = self.model.take_pending_snapshot_ops();
                        self.model.restore_tool_diffs(&saved_diffs);
                        self.model.restore_user_images(&saved_user_images);
                        let prev_rev = self.model.metadata_revision;
                        self.model.restore_user_checkpoints(&saved_checkpoints);
                        self.model.restore_edited_files(&saved_edited_files);
                        self.model.metadata_revision = prev_rev;
                        let _ = self.model.restore_expanded_state(&exp_groups, &exp_tools);
                        if !saved_draft_keys.is_empty()
                            || self
                                .queue
                                .inline_quote_drafts
                                .iter()
                                .any(|d| d.item_id != u64::MAX)
                        {
                            let mut remapped_ids: HashMap<u64, u64> = HashMap::new();
                            for (draft_id, kind, author, raw_text, tool_id, tool_title, occ) in
                                saved_draft_keys
                            {
                                let matched = if tool_id.is_empty() {
                                    None
                                } else {
                                    self.model
                                        .items
                                        .iter()
                                        .find(|b| b.kind() == kind && b.tool_id() == tool_id)
                                }
                                .or_else(|| {
                                    let mut matches = self.model.items.iter().filter(|b| {
                                        b.kind() == kind
                                            && b.author == author
                                            && b.raw_text() == raw_text
                                            && b.tool_title() == tool_title
                                    });
                                    matches.clone().nth(occ).or_else(|| matches.next())
                                });
                                if let Some(item) = matched {
                                    remapped_ids.insert(draft_id, item.id);
                                }
                            }
                            let mut keep_flags =
                                Vec::with_capacity(self.queue.inline_quote_drafts.len());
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
                                    if let Some(ref mut mb) = d.multibuffer {
                                        mb.item_id = Some(new_id);
                                    }
                                } else {
                                    d.item_id = u64::MAX;
                                    if let Some(ref mut mb) = d.multibuffer {
                                        mb.detached = true;
                                        mb.item_id = None;
                                    }
                                }
                                true
                            });
                            if let Some((old_item_id, draft_id)) =
                                self.scroll.pending_reveal_inline_quote
                            {
                                if let Some(&new_id) = remapped_ids.get(&draft_id) {
                                    self.scroll.pending_reveal_inline_quote =
                                        Some((new_id, draft_id));
                                } else if old_item_id != u64::MAX {
                                    self.scroll.pending_reveal_inline_quote = None;
                                }
                            }
                        }
                        let count = self.model.items.len();
                        self.apply_ops(vec![ListOp::Reset(count)]);
                        if let Some(mut top) = saved_top {
                            if top.item_ix > count {
                                top.item_ix = count;
                                top.offset_in_item = px(0.);
                            }
                            self.list_state.scroll_to(top);
                        } else {
                            self.scroll_to_end();
                            if self.scroll.is_top_aligned {
                                self.scroll.pending_reveal_composer = true;
                            }
                        }
                    } else {
                        for notif in std::mem::take(&mut self.acp.replay_buffer) {
                            let ops = self.model.apply_acp_notification(notif);
                            self.apply_ops(ops);
                        }
                        self.drain_pending_snapshot_ops(cx);
                    }
                }
                self.sync_input_placeholder(cx);
                let _ = self.dispatch_next_queued_if_ready(cx);
            }
            AcpEvent::Notification(notif) => {
                self.acp.is_connecting = false;
                if self.acp.pending_replay_clear {
                    self.acp.replay_buffer.push(notif);
                    return;
                }
                let is_tool_event = matches!(
                    notif.update,
                    SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)
                );
                let ops = self.model.apply_acp_notification(notif);
                self.apply_ops(ops);
                self.drain_pending_snapshot_ops(cx);
                if is_tool_event {
                    self.schedule_live_turn_diff(cx);
                }
            }
            AcpEvent::FsWrite {
                path,
                old_text,
                new_text,
            } => {
                let ops = self.model.apply_fs_write(&path, old_text, new_text);
                self.apply_ops(ops);
                self.schedule_live_turn_diff(cx);
            }
            AcpEvent::PermissionPrompt {
                title,
                tool_kind,
                detail,
                options,
                reply,
            } => {
                let at_bottom = self.is_at_bottom();
                self.queue.pending_permission = Some(PendingPermission {
                    title,
                    tool_kind,
                    detail,
                    options,
                    reply,
                });
                if at_bottom {
                    self.scroll.follow_tail_on_overflow = true;
                }
                self.sync_input_placeholder(cx);
                self.remeasure_permission_rows();
                cx.emit(AgentAttentionRequested {
                    reason: AgentAttentionReason::PermissionRequested,
                    sound_enabled: self.notifications_enabled,
                });
            }
            AcpEvent::ConfigOptionsUpdated(opts) => {
                self.model.config_options = opts;
            }
            AcpEvent::TurnFinished { stop_reason } => {
                let prev_turn = self.model.active_streaming_turn_id();
                let notify_on_idle = !stop_reason.eq_ignore_ascii_case("cancelled");
                let ops = self.model.finish_acp_turn(format!("Ready · {stop_reason}"));
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.finalize_turn_diff_with_attention(prev_turn, true, notify_on_idle, cx);
                self.sync_input_placeholder(cx);
            }
            AcpEvent::Error(err) => {
                if let Some(auth) = self.acp.auth.as_mut() {
                    self.acp.is_connecting = false;
                    auth.is_authenticating = false;
                    auth.auth_url = None;
                    auth.pending_method_id = None;
                    auth.error = Some(err);
                    self.model.status_text = "Authentication error".to_string();
                    self.sync_input_placeholder(cx);
                    cx.notify();
                    return;
                }
                let prev_turn = self.model.active_streaming_turn_id();
                self.acp.is_connecting = false;
                let ops = self.model.push_system_error(&err);
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                self.sync_input_placeholder(cx);
                if !self.queue.queued_prompts.is_empty() {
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
                    cx.notify();
                    return;
                }
                let prev_turn = self.model.active_streaming_turn_id();
                let ops = self.model.finish_acp_turn("Disconnected");
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                self.sync_input_placeholder(cx);
                let had_perm = self.queue.pending_permission.take().is_some();
                if had_perm {
                    self.remeasure_permission_rows();
                } else if !self.queue.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
        }
        cx.notify();
    }

    pub fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        if self.acp.is_authenticating() {
            self.cancel_authentication(cx);
            return;
        }
        self.overlays.last_escape_at = None;
        let had_perm = if let Some(perm) = self.queue.pending_permission.take() {
            let _ = perm.reply.try_send(None);
            true
        } else {
            false
        };
        if let Some(tx) = &self.acp.cmd_tx {
            let _ = tx.try_send(AcpCommand::Cancel);
        }
        self.acp.mock_stream_task.take();
        self.acp.active_prompt_task.take();
        let was_streaming = self.model.is_streaming;
        if was_streaming {
            let prev_turn = self.model.active_streaming_turn_id();
            let ops = self.model.finish_acp_turn("Cancelled");
            self.apply_ops(ops);
            self.start_aura_fade_if_needed(prev_turn, cx);
            self.finalize_turn_diff(prev_turn, false, cx);
        }
        self.sync_input_placeholder(cx);
        if had_perm {
            self.remeasure_permission_rows();
        } else if was_streaming && !self.queue.queued_prompts.is_empty() {
            self.remeasure_composer_row();
        }
        if had_perm || was_streaming {
            cx.notify();
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.acp.cmd_tx.take() {
            let _ = tx.try_send(AcpCommand::Shutdown);
        }
        self.acp.auth = None;
        self.acp.launch_config = None;
        self.acp.mock_stream_task = None;
        self.acp.active_prompt_task = None;
        self.turn_diff.turn_diff_task = None;
        self.turn_diff.live_diff_task = None;
        self.turn_diff.active_snapshot = None;
        self.turn_diff.live_in_flight = false;
        self.turn_diff.live_pending = false;
        self.turn_diff.finalizing = false;
        self.turn_diff.generation = self.turn_diff.generation.wrapping_add(1);
        self.queue.pending_permission = None;
        self.queue.queued_prompts.clear();
        self.queue.inline_quote_drafts.clear();
        self.scroll.restore_tail_on_inline_quote_dismiss = false;
        self.render_cache.tool_multibuffers.borrow_mut().clear();
        self.render_cache.tool_multibuffer_subs.borrow_mut().clear();
        self.render_cache.table_scrolls.borrow_mut().clear();
        self.render_cache.mermaid_states.borrow_mut().clear();
        self.render_cache.pending_mermaid_retain.set(false);
        self.render_cache.tool_headers.borrow_mut().clear();
        self.render_cache.edited_files.borrow_mut().clear();
        self.render_cache.pressed_tool_row.set(None);
        self.acp.tasks.clear();
    }
}
