use super::*;

impl ChatView {
    pub fn new_acp(config: AcpLaunchConfig, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.config_options.clear();
        model.context_usage = None;
        model.status_text = "Connecting…".to_string();

        let list_state = ChatListState::new(1, ListAlignment::Top, CHAT_LIST_OVERDRAW)
            .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);

        let input_state = cx.new(|cx| PromptInput::new("Queue a follow-up… (Enter)", cx));
        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_img = cx.subscribe(&input_state, |this, _, ev: &OpenImageRequested, cx| {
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
        let mut last_input_layout_rev = input_state.read(cx).layout_revision();
        let sub_input = cx.observe(&input_state, move |this, ent, cx| {
            let rev = ent.read(cx).layout_revision();
            if rev != last_input_layout_rev {
                last_input_layout_rev = rev;
                this.remeasure_composer_row();
            }
            cx.notify();
        });
        let (search, sub_search) = Self::init_search(cx);

        let png_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));
        let theme = ChatTheme::global(cx);
        let tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (event_tx, event_rx) = async_channel::unbounded();

        let working_dir = (!config.cwd.as_os_str().is_empty()).then(|| config.cwd.clone());
        let is_resuming = config.resume_session_id.is_some();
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
                        if !view.is_connecting {
                            return false;
                        }
                        view.connecting_tick = (view.connecting_tick + 1) % 4;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });

        Self {
            model,
            list_state,
            focus_handle: cx.focus_handle(),
            input_state,
            search,
            selection: None,
            selection_mode: SelectionMode::Char,
            is_selecting: false,
            drag_pos: None,
            autoscroll_active: false,
            rendered_texts: Rc::new(RefCell::new(Vec::new())),
            rendered_row_bounds: Rc::new(RefCell::new(Vec::new())),
            rendered_inline_quote_bounds: Rc::new(RefCell::new(Vec::new())),
            last_render_sticky: StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: px(8.),
            },
            last_render_scrolled_up: false,
            agent_avatar: png_img(AGENT_AVATAR_PNG),
            user_avatar: png_img(USER_AVATAR_PNG),
            agent_avatar_bytes: Arc::new(AGENT_AVATAR_PNG.to_vec()),
            user_avatar_bytes: Arc::new(USER_AVATAR_PNG.to_vec()),
            avatar_size: DEFAULT_AVATAR_SIZE,
            layout_widths: ChatLayoutWidths::default(),
            agent_id: "mock".to_string(),
            agent_label: "Mock Agent".to_string(),
            available_agent_profiles: vec![("mock".to_string(), "Mock Agent".to_string())],
            saved_agent_avatar_paths: BTreeMap::new(),
            avatar_popover: None,
            inline_image_zooms: HashMap::new(),
            zoom_pill: crate::text_input::ZoomPillTimer::default(),
            image_viewer: None,
            external_image_viewer: false,
            image_viewer_sub: None,
            theme,
            toast: None,
            toast_seq: 0,
            last_escape_at: None,
            scrollbar_visible: false,
            scrollbar_seq: 0,
            fading_aura_turn: None,
            fading_aura_seq: 0,
            config_menu: None,
            checkpoint_menu: None,
            saved_config_options: BTreeMap::new(),
            tool_multibuffers: RefCell::new(BTreeMap::new()),
            tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
            tool_mb_theme,
            text_render_cache: RefCell::new(HashMap::new()),
            code_render_cache: RefCell::new(HashMap::new()),
            table_render_cache: RefCell::new(HashMap::new()),
            show_titlebar: false,
            is_top_aligned: true,
            follow_tail_on_overflow: false,
            scroll_handler_attached: false,
            is_connecting: true,
            connecting_tick: 0,
            pending_replay_clear: is_resuming,
            replay_buffer: Vec::new(),
            working_dir,
            turn_diff_backend: None,
            file_icon_renderer: None,
            file_icon_painter: None,
            active_turn_snapshot: None,
            live_diff_in_flight: false,
            live_diff_pending: false,
            finalizing_turn_diff: false,
            turn_diff_generation: 0,
            reverting_item_ids: HashSet::new(),
            restoring_checkpoint_turns: HashSet::new(),
            active_prompt_task: None,
            turn_diff_task: None,
            live_diff_task: None,
            acp_cmd_tx: Some(cmd_tx),
            is_acp_session: true,
            pending_permission: None,
            queued_prompts: Vec::new(),
            stashed_input_draft: None,
            next_queued_id: 1,
            inline_quote_drafts: Vec::new(),
            next_inline_quote_id: 1,
            pending_restore_focus: false,
            pending_focus_handle: None,
            pending_reveal_inline_quote: None,
            pending_reveal_composer: false,
            restore_tail_on_inline_quote_dismiss: false,
            mock_stream_task: None,
            acp_tasks: vec![bg_task, ui_task, tick_task],
            _subscriptions: vec![sub_submit, sub_img, sub_input, sub_search],
        }
    }

    pub(crate) fn handle_acp_event(&mut self, event: AcpEvent, cx: &mut Context<Self>) {
        match event {
            AcpEvent::Connected {
                session_id,
                agent_name,
                config_options,
            } => {
                self.is_connecting = false;
                self.pending_replay_clear = false;
                self.model.session_id = session_id;
                self.model.config_options = config_options;
                let overrides: Vec<(String, String)> = self
                    .model
                    .config_options
                    .iter()
                    .filter_map(|opt| {
                        let saved = self.saved_config_options.get(&opt.id)?;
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
                    if let Some(tx) = &self.acp_cmd_tx {
                        let _ = tx.try_send(AcpCommand::SetConfigOption {
                            config_id: option_id,
                            value,
                        });
                    }
                }
                let label = agent_name.unwrap_or_else(|| "ACP".to_string());
                self.model.status_text = format!("Connected · {label}");
                if !self.replay_buffer.is_empty() {
                    let has_replayed_history = self.replay_buffer.iter().any(|n| {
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
                                        b.kind == item.kind
                                            && b.author == item.author
                                            && b.raw_text == item.raw_text
                                            && b.tool_id == item.tool_id
                                            && b.tool_title == item.tool_title
                                    })
                                    .count();
                                Some((
                                    d.id,
                                    item.kind.clone(),
                                    item.author.clone(),
                                    item.raw_text.clone(),
                                    item.tool_id.clone(),
                                    item.tool_title.clone(),
                                    occ,
                                ))
                            })
                            .collect();
                        self.tool_multibuffers.borrow_mut().clear();
                        self.tool_multibuffer_subs.borrow_mut().clear();
                        self.inline_image_zooms.clear();
                        self.zoom_pill.clear();
                        let _ = self.model.clear_for_replay();
                        for notif in std::mem::take(&mut self.replay_buffer) {
                            let _ = self.model.apply_acp_notification(notif);
                        }
                        self.model.restore_tool_diffs(&saved_diffs);
                        self.model.restore_user_images(&saved_user_images);
                        self.model.restore_user_checkpoints(&saved_checkpoints);
                        self.model.restore_edited_files(&saved_edited_files);
                        let _ = self.model.restore_expanded_state(&exp_groups, &exp_tools);
                        if !saved_draft_keys.is_empty()
                            || self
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
                                        .find(|b| b.kind == kind && b.tool_id == tool_id)
                                }
                                .or_else(|| {
                                    let mut matches = self.model.items.iter().filter(|b| {
                                        b.kind == kind
                                            && b.author == author
                                            && b.raw_text == raw_text
                                            && b.tool_title == tool_title
                                    });
                                    matches.clone().nth(occ).or_else(|| matches.next())
                                });
                                if let Some(item) = matched {
                                    remapped_ids.insert(draft_id, item.id);
                                }
                            }
                            let mut keep_flags = Vec::with_capacity(self.inline_quote_drafts.len());
                            for d in &self.inline_quote_drafts {
                                let keep = d.item_id == u64::MAX
                                    || remapped_ids.contains_key(&d.id)
                                    || !d.input.read(cx).parts().is_empty()
                                    || !d.composer_input.read(cx).parts().is_empty();
                                keep_flags.push(keep);
                            }
                            let mut idx = 0usize;
                            self.inline_quote_drafts.retain_mut(|d| {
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
                            if let Some((old_item_id, draft_id)) = self.pending_reveal_inline_quote
                            {
                                if let Some(&new_id) = remapped_ids.get(&draft_id) {
                                    self.pending_reveal_inline_quote = Some((new_id, draft_id));
                                } else if old_item_id != u64::MAX {
                                    self.pending_reveal_inline_quote = None;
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
                            if self.is_top_aligned {
                                self.pending_reveal_composer = true;
                            }
                        }
                    } else {
                        for notif in std::mem::take(&mut self.replay_buffer) {
                            let ops = self.model.apply_acp_notification(notif);
                            self.apply_ops(ops);
                        }
                    }
                }
                self.sync_input_placeholder(cx);
                let _ = self.dispatch_next_queued_if_ready(cx);
            }
            AcpEvent::Notification(notif) => {
                self.is_connecting = false;
                if self.pending_replay_clear {
                    self.replay_buffer.push(notif);
                    return;
                }
                let is_tool_event = matches!(
                    notif.update,
                    SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)
                );
                let ops = self.model.apply_acp_notification(notif);
                self.apply_ops(ops);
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
                self.pending_permission = Some(PendingPermission {
                    title,
                    tool_kind,
                    detail,
                    options,
                    reply,
                });
                if at_bottom {
                    self.follow_tail_on_overflow = true;
                }
                self.sync_input_placeholder(cx);
                self.remeasure_composer_row();
            }
            AcpEvent::ConfigOptionsUpdated(opts) => {
                self.model.config_options = opts;
            }
            AcpEvent::TurnFinished { stop_reason } => {
                let prev_turn = self.model.active_streaming_turn_id();
                let ops = self.model.finish_acp_turn(format!("Ready · {stop_reason}"));
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.sync_input_placeholder(cx);
                self.finalize_turn_diff(prev_turn, true, cx);
            }
            AcpEvent::Error(err) => {
                let prev_turn = self.model.active_streaming_turn_id();
                self.is_connecting = false;
                let ops = self.model.push_system_error(&err);
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.sync_input_placeholder(cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                if !self.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
            AcpEvent::Disconnected => {
                let prev_turn = self.model.active_streaming_turn_id();
                self.is_connecting = false;
                let ops = self.model.finish_acp_turn("Disconnected");
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.acp_cmd_tx = None;
                self.sync_input_placeholder(cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                if self.pending_permission.take().is_some() || !self.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
        }
        cx.notify();
    }

    pub fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        self.last_escape_at = None;
        let had_perm = if let Some(perm) = self.pending_permission.take() {
            let _ = perm.reply.try_send(None);
            true
        } else {
            false
        };
        if let Some(tx) = &self.acp_cmd_tx {
            let _ = tx.try_send(AcpCommand::Cancel);
        }
        self.mock_stream_task.take();
        self.active_prompt_task.take();
        let was_streaming = self.model.is_streaming;
        if was_streaming {
            let prev_turn = self.model.active_streaming_turn_id();
            let ops = self.model.finish_acp_turn("Cancelled");
            self.apply_ops(ops);
            self.start_aura_fade_if_needed(prev_turn, cx);
            self.finalize_turn_diff(prev_turn, false, cx);
        }
        self.sync_input_placeholder(cx);
        if had_perm || (was_streaming && !self.queued_prompts.is_empty()) {
            self.remeasure_composer_row();
        }
        if had_perm || was_streaming {
            cx.notify();
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.acp_cmd_tx.take() {
            let _ = tx.try_send(AcpCommand::Shutdown);
        }
        self.mock_stream_task = None;
        self.active_prompt_task = None;
        self.turn_diff_task = None;
        self.live_diff_task = None;
        self.active_turn_snapshot = None;
        self.live_diff_in_flight = false;
        self.live_diff_pending = false;
        self.finalizing_turn_diff = false;
        self.turn_diff_generation = self.turn_diff_generation.wrapping_add(1);
        self.pending_permission = None;
        self.queued_prompts.clear();
        self.stashed_input_draft = None;
        self.inline_quote_drafts.clear();
        self.restore_tail_on_inline_quote_dismiss = false;
        self.tool_multibuffers.borrow_mut().clear();
        self.tool_multibuffer_subs.borrow_mut().clear();
        self.acp_tasks.clear();
    }
}
