use super::*;

#[derive(Clone, Copy)]
enum QuoteInputRole {
    Inline,
    Composer,
}

#[derive(Clone, Copy)]
enum InlineQuoteStyle {
    Compact,
    LineHeight(f32),
}

struct QuoteInputSnapshot {
    val: String,
    attachments: Vec<crate::text_input::InlineAttachment>,
    len: usize,
    img_count: usize,
    explicit_lines: usize,
    zoom_rev: u64,
}

impl QuoteInputSnapshot {
    fn read(ent: &Entity<PromptInput>, cx: &App) -> Self {
        let inp = ent.read(cx);
        let val = inp.value().to_string();
        let attachments = inp.attachments().to_vec();
        let len = val.len();
        let img_count = val.matches(INLINE_IMAGE_MARKER).count();
        let explicit_lines = val.matches('\n').count() + 1;
        Self {
            val,
            attachments,
            len,
            img_count,
            explicit_lines,
            zoom_rev: inp.zoom_revision(),
        }
    }
}

impl ChatView {
    fn observe_quote_peer(
        draft_id: u64,
        role: QuoteInputRole,
        source: &Entity<PromptInput>,
        peer: Entity<PromptInput>,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let (mut last_content_rev, mut last_zoom_rev) = {
            let inp = source.read(cx);
            (inp.content_revision(), inp.zoom_revision())
        };
        cx.observe(source, move |this, ent, cx| {
            let (content_rev, zoom_rev) = {
                let inp = ent.read(cx);
                (inp.content_revision(), inp.zoom_revision())
            };
            if content_rev == last_content_rev && zoom_rev == last_zoom_rev {
                return;
            }
            let content_changed = content_rev != last_content_rev;
            let zoom_changed = zoom_rev != last_zoom_rev;
            last_content_rev = content_rev;
            let snap = QuoteInputSnapshot::read(&ent, cx);
            let synced = (content_changed || zoom_changed)
                && peer.update(cx, |p, cx| {
                    p.sync_from_peer_attachments(&snap.val, &snap.attachments, cx)
                });
            let mut size_changed = snap.zoom_rev != last_zoom_rev;
            last_zoom_rev = snap.zoom_rev;

            let mut explicit_lines_changed = false;
            let mut grew = false;
            let mut term_cb = None;
            let mut mb_ent = None;
            let mut subagent_target = None;
            let mut cur_item_id = None;

            if let Some(d) = this
                .queue
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                if d.last_explicit_lines != snap.explicit_lines {
                    grew = snap.explicit_lines > d.last_explicit_lines;
                    d.last_explicit_lines = snap.explicit_lines;
                    explicit_lines_changed = true;
                }
                if d.last_content_len != snap.len || d.last_image_count != snap.img_count {
                    d.last_content_len = snap.len;
                    d.last_image_count = snap.img_count;
                    size_changed = true;
                }
                if explicit_lines_changed
                    && (grew || snap.img_count == 0)
                    && let Some(ref term) = d.terminal
                    && !term.detached
                {
                    term_cb = Some((term.slot_id, term.callbacks.set_height.clone()));
                }
                mb_ent = d
                    .multibuffer
                    .as_ref()
                    .filter(|mb| !mb.detached)
                    .and_then(|mb| mb.mb_view.upgrade());
                subagent_target = d
                    .subagent
                    .as_ref()
                    .filter(|sub| !sub.detached)
                    .and_then(|sub| sub.child_chat.upgrade().map(|c| (c, sub.child_item_id)));
                cur_item_id = (d.item_id != u64::MAX).then_some(d.item_id);
            }

            if let Some((slot_id, set_height)) = term_cb {
                set_height(slot_id, snap.explicit_lines, cx);
            }
            if size_changed {
                if explicit_lines_changed && let Some(mb_ent) = mb_ent {
                    mb_ent.update(cx, |v, cx| {
                        let cur_h = v.inline_quote_slot_height(draft_id).unwrap_or(1);
                        if snap.explicit_lines > cur_h || snap.img_count == 0 {
                            v.set_inline_quote_height(draft_id, snap.explicit_lines, cx);
                        }
                    });
                }
                match role {
                    QuoteInputRole::Inline => {
                        if let Some(chat_item_id) = cur_item_id {
                            this.pin_scroll_to_visual_top(cx);
                            this.scroll.pending_reveal_inline_quote =
                                Some((chat_item_id, draft_id));
                            this.remeasure_item_by_id(chat_item_id);
                        } else if let Some((ref child, child_item_id)) = subagent_target {
                            child.update(cx, |cv, cx| {
                                cv.pin_scroll_to_visual_top(cx);
                                cv.scroll.pending_reveal_inline_quote =
                                    Some((child_item_id, draft_id));
                                cv.remeasure_item_by_id(child_item_id);
                                cx.notify();
                            });
                        }
                    }
                    QuoteInputRole::Composer => {
                        this.scroll.pending_reveal_composer = true;
                        if let Some(chat_item_id) = cur_item_id {
                            this.remeasure_item_by_id(chat_item_id);
                        } else if let Some((ref child, child_item_id)) = subagent_target {
                            child.update(cx, |cv, cx| {
                                cv.remeasure_item_by_id(child_item_id);
                                cx.notify();
                            });
                        }
                    }
                }
                this.remeasure_composer_row();
            } else if synced && let Some((ref child, _)) = subagent_target {
                child.update(cx, |_, cx| cx.notify());
            }
            if synced || size_changed {
                cx.notify();
            }
        })
    }

    fn create_inline_quote_inputs(
        draft_id: u64,
        style: InlineQuoteStyle,
        initial_char: &str,
        cx: &mut Context<Self>,
    ) -> (
        Entity<PromptInput>,
        Entity<PromptInput>,
        Vec<Subscription>,
        usize,
        usize,
    ) {
        let input = cx.new(|cx| {
            let inp = PromptInput::new("Write a comment…", cx);
            match style {
                InlineQuoteStyle::Compact => inp.with_compact(true),
                InlineQuoteStyle::LineHeight(line_h) => inp.with_inline_line_height(line_h),
            }
        });
        let composer_input =
            cx.new(|cx| PromptInput::new("Write a comment…", cx).with_compact(true));

        if !initial_char.is_empty() {
            input.update(cx, |inp, cx| inp.insert_text_at_cursor(initial_char, cx));
            composer_input.update(cx, |peer, cx| peer.sync_from_peer(initial_char, &[], cx));
        }
        let initial_len = initial_char.len();
        let initial_lines = initial_char.matches('\n').count() + 1;

        let sub_submit = cx.subscribe(&input, move |this, _, _: &SubmitPrompt, cx| {
            this.submit_inline_quotes(cx);
        });
        let sub_composer_submit =
            cx.subscribe(&composer_input, move |this, _, _: &SubmitPrompt, cx| {
                this.submit_inline_quotes(cx);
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
        let sub_composer_img =
            cx.subscribe(&composer_input, |this, _, ev: &OpenImageRequested, cx| {
                this.open_prompt_image_viewer(ev, cx);
            });
        let sub_composer_file_act = cx.subscribe(
            &composer_input,
            |_, _, ev: &crate::chat_view::PromptFileActionRequested, cx| {
                Self::handle_prompt_file_action(ev, cx);
            },
        );
        let sub_obs = Self::observe_quote_peer(
            draft_id,
            QuoteInputRole::Inline,
            &input,
            composer_input.clone(),
            cx,
        );
        let sub_composer_obs = Self::observe_quote_peer(
            draft_id,
            QuoteInputRole::Composer,
            &composer_input,
            input.clone(),
            cx,
        );

        (
            input,
            composer_input,
            vec![
                sub_submit,
                sub_composer_submit,
                sub_img,
                sub_file_act,
                sub_composer_img,
                sub_composer_file_act,
                sub_obs,
                sub_composer_obs,
            ],
            initial_len,
            initial_lines,
        )
    }

    pub fn has_sendable_inline_quotes(&self, cx: &App) -> bool {
        self.queue.inline_quote_drafts.iter().any(|d| {
            d.input.read(cx).has_sendable_content()
                || d.composer_input.read(cx).has_sendable_content()
        })
    }

    pub(crate) fn has_active_inline_quote_for_item(&self, item_id: u64, cx: &App) -> bool {
        if let Some(ref role) = self.subagent_role {
            return role.root_chat.upgrade().is_some_and(|root| {
                root.read(cx).queue.inline_quote_drafts.iter().any(|d| {
                    d.subagent.as_ref().is_some_and(|sub| {
                        !sub.detached
                            && sub.subagent_session_id == role.session_id
                            && (sub.child_item_id == item_id
                                || d.extra_highlights.iter().any(|(id, _)| *id == item_id))
                    })
                })
            });
        }
        self.queue.inline_quote_drafts.iter().any(|d| {
            d.multibuffer.is_none()
                && d.terminal.is_none()
                && d.markdown.is_none()
                && d.subagent.is_none()
                && (d.item_id == item_id || d.extra_highlights.iter().any(|(id, _)| *id == item_id))
        })
    }

    pub(crate) fn has_any_inline_quote_for_view(&self, cx: &App) -> bool {
        if let Some(ref role) = self.subagent_role {
            return role.root_chat.upgrade().is_some_and(|root| {
                root.read(cx).queue.inline_quote_drafts.iter().any(|d| {
                    d.subagent.as_ref().is_some_and(|sub| {
                        !sub.detached && sub.subagent_session_id == role.session_id
                    })
                })
            });
        }
        !self.queue.inline_quote_drafts.is_empty()
    }

    pub(super) fn inline_quote_sort_key(
        &self,
        d: &InlineQuoteDraft,
    ) -> (usize, usize, usize, usize, usize, u64) {
        let item_ix = if d.item_id == u64::MAX {
            usize::MAX
        } else {
            self.model
                .items
                .iter()
                .position(|b| b.id == d.item_id)
                .unwrap_or(usize::MAX)
        };
        if let Some(ref sub) = d.subagent {
            let sub_order = self
                .subagents
                .tree
                .get(&sub.subagent_session_id)
                .map_or(usize::MAX, |r| r.order);
            let inner = if let Some(ref mb) = d.multibuffer {
                mb.start_code_offset
            } else {
                d.selected_range.start
            };
            (
                usize::MAX,
                4,
                sub_order,
                usize::try_from(sub.child_item_id).unwrap_or(usize::MAX),
                inner,
                d.id,
            )
        } else if let Some(ref mb) = d.multibuffer {
            (
                item_ix,
                1,
                mb.start_excerpt_index,
                mb.start_code_offset,
                mb.start_col,
                d.id,
            )
        } else if let Some(ref term) = d.terminal {
            (
                usize::MAX,
                2,
                usize::try_from(term.tab_id).unwrap_or(usize::MAX),
                term.start_line_idx,
                term.start_col,
                d.id,
            )
        } else if let Some(ref md) = d.markdown {
            (usize::MAX, 3, md.start_block_id, md.start_offset, 0, d.id)
        } else {
            (item_ix, 0, d.selected_range.start, 0, 0, d.id)
        }
    }

    pub(crate) fn ordered_inline_quote_drafts(&self) -> Vec<&InlineQuoteDraft> {
        let mut drafts: Vec<&InlineQuoteDraft> = self.queue.inline_quote_drafts.iter().collect();
        drafts.sort_by_key(|d| self.inline_quote_sort_key(d));
        drafts
    }

    pub fn open_inline_quote_from_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.open_inline_quote_from_selection_inner(window, cx);
    }

    pub(crate) fn on_chat_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus_handle.is_focused(window)
            || self.selection_state.is_selecting
            || self.overlays.config_menu.is_some()
            || self.overlays.checkpoint_menu.is_some()
            || self.overlays.selection_menu.is_some()
            || self.overlays.link_menu.is_some()
            || self.overlays.image_viewer.is_some()
            || self.avatars.popover.is_some()
        {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        if mods.platform || mods.control || mods.function {
            return;
        }
        if !mods.alt && ev.keystroke.key == "tab" {
            if self.step_edited_files_focus_tab(!mods.shift, cx) {
                cx.stop_propagation();
                return;
            }
            if !self.queue.inline_quote_drafts.is_empty() {
                let ordered_ids: Vec<u64> = self
                    .ordered_inline_quote_drafts()
                    .into_iter()
                    .map(|d| d.id)
                    .collect();
                if let Some(&target_id) = if mods.shift {
                    ordered_ids.last()
                } else {
                    ordered_ids.first()
                } {
                    self.jump_to_inline_quote_origin(target_id, window, cx);
                    cx.stop_propagation();
                    return;
                }
            }
            if self.queue.pending_permission.is_some()
                && self.focus_composer_stack_stop(
                    crate::chat_selection::ComposerStackStop::Permission,
                    true,
                    None,
                    window,
                    cx,
                )
            {
                cx.stop_propagation();
                return;
            }
        }
        let Some(ch) = ev.keystroke.key_char.as_deref() else {
            return;
        };
        if ch == " "
            && let Some(sel) = self
                .selection_state
                .selection
                .filter(ChatSelection::is_empty)
            && self.activate_interactive_at_anchor(sel.focus, true, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if ch.eq_ignore_ascii_case("u")
            && !mods.alt
            && self
                .selection_state
                .selection
                .as_ref()
                .is_some_and(ChatSelection::is_empty)
            && self.try_revert_focused_edited_files(cx)
        {
            cx.stop_propagation();
            return;
        }
        if ch.is_empty() || ch.chars().any(char::is_control) || ch.trim().is_empty() {
            return;
        }
        if self.selection_state.selection.is_none() {
            if !mods.alt
                && !mods.shift
                && self.queue.pending_permission.is_some()
                && ch.len() == 1
                && let Some(b) = ch.bytes().next()
                && (b'1'..=b'9').contains(&b)
            {
                let idx = usize::from(b - b'1');
                if self.trigger_permission_option_by_index(idx, window, cx) {
                    cx.stop_propagation();
                }
            }
            return;
        }
        let Some(input) = self.open_inline_quote_from_selection_inner(window, cx) else {
            return;
        };
        input.update(cx, |inp, cx| {
            inp.replace_text_in_range(None, ch, window, cx);
        });
        cx.stop_propagation();
    }

    pub(crate) fn open_inline_quote_from_selection_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let sel = self.selection_state.selection?;
        let (start_ix, end_ix, start, end) = sel.ordered(&self.model.items)?;

        let (target_ix, selected_range, extra_highlights, selected_text, context_text) =
            if start_ix == end_ix {
                let item = &self.model.items[start_ix];
                if self.is_interactive_block_nav_item(item) {
                    return None;
                }
                let plain = plain_text_for_item(item)?;
                let (s, e) = if sel.is_empty() {
                    let off = clamp_char_boundary(&plain, start.offset);
                    let line_start = plain[..off].rfind('\n').map_or(0, |i| i + 1);
                    let line_end = plain[off..].find('\n').map_or(plain.len(), |rel| off + rel);
                    let adjusted_start = if item.kind() == BlockKind::ListItem && line_start == 0 {
                        crate::markdown::split_list_marker_prefix(&plain)
                            .map_or(0, |(_, body_off)| body_off.min(line_end))
                    } else {
                        line_start
                    };
                    (adjusted_start, line_end)
                } else {
                    (
                        clamp_char_boundary(&plain, start.offset),
                        clamp_char_boundary(&plain, end.offset),
                    )
                };
                if s >= e {
                    return None;
                }
                let selected = plain[s..e].trim().to_string();
                if selected.is_empty() {
                    return None;
                }
                let context = if sel.is_empty() {
                    selected.clone()
                } else {
                    extract_context_for_selection(&plain, s..e)
                };
                (start_ix, s..e, Vec::new(), selected, context)
            } else {
                let full_selected = sel.extract_text(&self.model.items);
                let selected = full_selected.trim().to_string();
                if selected.is_empty() {
                    return None;
                }
                let mut spanned: Vec<(usize, u64, std::ops::Range<usize>)> = Vec::new();
                for (ix, item) in self
                    .model
                    .items
                    .iter()
                    .enumerate()
                    .take(end_ix + 1)
                    .skip(start_ix)
                {
                    let Some(plain) = plain_text_for_item(item) else {
                        continue;
                    };
                    let s = if ix == start_ix {
                        clamp_char_boundary(&plain, start.offset)
                    } else {
                        0
                    };
                    let e = if ix == end_ix {
                        clamp_char_boundary(&plain, end.offset)
                    } else {
                        plain.len()
                    };
                    if s < e {
                        spanned.push((ix, item.id, s..e));
                    }
                }
                let (target_ix, _, range) = spanned.pop()?;
                let extra_highlights: Vec<(u64, std::ops::Range<usize>)> =
                    spanned.into_iter().map(|(_, id, r)| (id, r)).collect();
                (
                    target_ix,
                    range,
                    extra_highlights,
                    selected.clone(),
                    selected,
                )
            };

        let item_id = self.model.items[target_ix].id;
        self.overlays.selection_menu = None;
        self.selection_state.selection = None;
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;
        self.selection_state.goal_x = None;
        self.pause_caret_blink_if_active();

        if let Some(role) = self.subagent_role.clone() {
            let root = role.root_chat.upgrade()?;
            let child_weak = cx.weak_entity();
            let (draft_id, input) = root.update(cx, |root_view, cx| {
                root_view.open_inline_quote_from_subagent(
                    child_weak,
                    role.session_id,
                    role.title,
                    item_id,
                    selected_range,
                    extra_highlights,
                    selected_text,
                    context_text,
                    window,
                    cx,
                )
            });
            self.pin_scroll_to_visual_top(cx);
            self.scroll.pending_reveal_inline_quote = Some((item_id, draft_id));
            self.remeasure_item_by_id(item_id);
            if self.row_bounds(target_ix).is_none() {
                self.list_state.scroll_to_reveal_item(target_ix);
            }
            cx.notify();
            return Some(input);
        }

        if let Some(existing) = self.queue.inline_quote_drafts.iter().find(|d| {
            d.item_id == item_id
                && d.selected_range == selected_range
                && d.extra_highlights == extra_highlights
        }) {
            let focus = existing.input.focus_handle(cx);
            let input = existing.input.clone();
            window.focus(&focus, cx);
            cx.notify();
            return Some(input);
        }

        let draft_id = self.queue.next_inline_quote_id;
        self.queue.next_inline_quote_id += 1;

        let source_label: SharedString = match self.model.items[target_ix].author {
            AuthorRole::Agent => "Agent response".into(),
            AuthorRole::User => "User message".into(),
        };

        let (input, composer_input, subscriptions, initial_len, initial_lines) =
            Self::create_inline_quote_inputs(draft_id, InlineQuoteStyle::Compact, "", cx);
        let focus = input.focus_handle(cx);
        let return_input = input.clone();
        self.queue.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id,
            source_label,
            selected_range,
            extra_highlights,
            selected_text,
            context_text,
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: None,
            terminal: None,
            markdown: None,
            subagent: None,
            _subscriptions: subscriptions,
        });

        window.focus(&focus, cx);
        self.pin_scroll_to_visual_top(cx);
        self.scroll.pending_reveal_inline_quote = Some((item_id, draft_id));
        self.remeasure_item_by_id(item_id);
        self.remeasure_composer_row();
        if self.row_bounds(target_ix).is_none() {
            self.list_state.scroll_to_reveal_item(target_ix);
        }
        cx.notify();
        Some(return_input)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_inline_quote_from_subagent(
        &mut self,
        child_chat: WeakEntity<Self>,
        subagent_session_id: String,
        subagent_title: String,
        child_item_id: u64,
        selected_range: std::ops::Range<usize>,
        extra_highlights: Vec<(u64, std::ops::Range<usize>)>,
        selected_text: String,
        context_text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (u64, Entity<PromptInput>) {
        if let Some(existing) = self.queue.inline_quote_drafts.iter().find(|d| {
            d.subagent.as_ref().is_some_and(|sub| {
                !sub.detached
                    && sub.subagent_session_id == subagent_session_id
                    && sub.child_item_id == child_item_id
            }) && d.selected_range == selected_range
                && d.extra_highlights == extra_highlights
        }) {
            let focus = existing.input.focus_handle(cx);
            let id = existing.id;
            let input = existing.input.clone();
            window.focus(&focus, cx);
            cx.notify();
            return (id, input);
        }

        let draft_id = self.queue.next_inline_quote_id;
        self.queue.next_inline_quote_id += 1;

        let source_label: SharedString = if subagent_title.trim().is_empty() {
            "Subagent".into()
        } else {
            subagent_title.clone().into()
        };

        let (input, composer_input, subscriptions, initial_len, initial_lines) =
            Self::create_inline_quote_inputs(draft_id, InlineQuoteStyle::Compact, "", cx);
        let focus = input.focus_handle(cx);
        let return_input = input.clone();
        self.queue.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id: u64::MAX,
            source_label,
            selected_range,
            extra_highlights,
            selected_text,
            context_text,
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: None,
            terminal: None,
            markdown: None,
            subagent: Some(SubagentQuoteTarget {
                child_chat,
                subagent_session_id,
                subagent_title,
                child_item_id,
                detached: false,
            }),
            _subscriptions: subscriptions,
        });

        window.focus(&focus, cx);
        self.scroll.pending_reveal_composer = true;
        self.remeasure_composer_row();
        cx.notify();
        (draft_id, return_input)
    }

    pub(crate) fn update_inline_quote_mb_view(
        &mut self,
        draft_id: u64,
        mb_view: WeakEntity<aera_multibuffer::MultiBufferView>,
    ) {
        if let Some(d) = self
            .queue
            .inline_quote_drafts
            .iter_mut()
            .find(|d| d.id == draft_id)
            && let Some(ref mut mb) = d.multibuffer
        {
            mb.mb_view = mb_view;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_external_inline_quote_slot(
        id_prefix: &'static str,
        cancel_prefix: &'static str,
        weak_chat: WeakEntity<Self>,
        draft_id: u64,
        slot_input: Entity<PromptInput>,
        line_h: f32,
        capture_mb_clear: bool,
        app: &App,
    ) -> AnyElement {
        let theme = ChatTheme::global(app);
        let danger_fg = theme.danger;
        let input_for_drop = slot_input.clone();
        let weak_esc = weak_chat.clone();
        let weak_action = weak_chat.clone();
        let weak_close = weak_chat;
        div()
            .id((id_prefix, draft_id))
            .w_full()
            .rounded(px(4.))
            .bg(theme.surface)
            .flex()
            .flex_row()
            .items_stretch()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drop({
                let input_for_drop = input_for_drop.clone();
                move |paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input_for_drop.update(cx, |inp, cx| {
                        inp.insert_external_paths(paths, window, cx);
                    });
                }
            })
            .on_drop(move |dragged: &aera_ui::DraggedFileEntry, window, cx| {
                cx.stop_propagation();
                input_for_drop.update(cx, |inp, cx| {
                    inp.insert_dragged_file(dragged, window, cx);
                });
            })
            .when(capture_mb_clear, |d| {
                let weak_action_mb = weak_action.clone();
                d.capture_action(move |_: &aera_multibuffer::ClearSelection, window, cx| {
                    cx.stop_propagation();
                    let _ = weak_action_mb.update(cx, |this, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                    });
                })
            })
            .capture_action(move |_: &ClearSelection, window, cx| {
                cx.stop_propagation();
                let _ = weak_action.update(cx, |this, cx| {
                    this.dismiss_inline_quote(draft_id, Some(window), cx);
                });
            })
            .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                let mods = &ev.keystroke.modifiers;
                if ev.keystroke.key == "escape"
                    && !mods.platform
                    && !mods.control
                    && !mods.alt
                    && !mods.shift
                {
                    cx.stop_propagation();
                    let _ = weak_esc.update(cx, |this, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                    });
                }
            })
            .child(
                div()
                    .w(px(3.))
                    .self_stretch()
                    .my(px(2.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(theme.accent),
            )
            .child(div().flex_1().min_w_0().child(slot_input))
            .child(
                div()
                    .id((cancel_prefix, draft_id))
                    .w(px(line_h))
                    .h(px(line_h))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(aera_ui::rem_px(11.))
                    .text_color(theme.dim)
                    .hover(move |s| s.text_color(danger_fg))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = weak_close.update(cx, |this, cx| {
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    })
                    .child("×"),
            )
            .into_any_element()
    }

    pub(crate) fn make_multibuffer_inline_quote_render(
        weak_chat: WeakEntity<Self>,
        draft_id: u64,
        slot_input: Entity<PromptInput>,
        line_h: f32,
    ) -> aera_multibuffer::RenderInlineQuoteFn {
        Arc::new(move |_window, app| {
            Self::render_external_inline_quote_slot(
                "mb-inline-quote",
                "mb-iq-cancel",
                weak_chat.clone(),
                draft_id,
                slot_input.clone(),
                line_h,
                true,
                app,
            )
        })
    }

    pub(crate) fn make_terminal_inline_quote_render(
        weak_chat: WeakEntity<Self>,
        draft_id: u64,
        slot_input: Entity<PromptInput>,
        line_h: f32,
    ) -> RenderTerminalInlineQuoteSlotFn {
        Arc::new(move |_window, app| {
            Self::render_external_inline_quote_slot(
                "term-inline-quote",
                "term-iq-cancel",
                weak_chat.clone(),
                draft_id,
                slot_input.clone(),
                line_h,
                false,
                app,
            )
        })
    }

    pub(crate) fn make_markdown_inline_quote_render(
        weak_chat: WeakEntity<Self>,
        draft_id: u64,
        slot_input: Entity<PromptInput>,
        selected_text: &str,
    ) -> RenderMarkdownInlineQuoteSlotFn {
        let preview_raw = selected_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let hint_text: SharedString = if preview_raw.is_empty() {
            "Selection".into()
        } else {
            preview_raw.into()
        };
        Arc::new(move |_window, app| {
            let t = ChatTheme::global(app);
            let hover_bg = t.hover;
            let (user_avatar, eff_avatar) = weak_chat
                .upgrade()
                .map(|c| {
                    let chat = c.read(app);
                    (
                        chat.avatars.user_avatar.clone(),
                        chat.effective_avatar_size(),
                    )
                })
                .unwrap_or((None, crate::avatar_settings::DEFAULT_AVATAR_SIZE * t.zoom()));
            let quote_av =
                crate::blocks_ui::composer::inline_quote_avatar_size(eff_avatar, t.zoom());
            let input_for_drop = slot_input.clone();
            let weak_esc = weak_chat.clone();
            let weak_action = weak_chat.clone();
            let weak_close = weak_chat.clone();

            div()
                .id(("md-inline-quote-card", draft_id))
                .w_full()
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
                    let input_for_drop = input_for_drop.clone();
                    move |paths: &gpui::ExternalPaths, window, cx| {
                        cx.stop_propagation();
                        input_for_drop.update(cx, |inp, cx| {
                            inp.insert_external_paths(paths, window, cx);
                        });
                    }
                })
                .on_drop(move |dragged: &aera_ui::DraggedFileEntry, window, cx| {
                    cx.stop_propagation();
                    input_for_drop.update(cx, |inp, cx| {
                        inp.insert_dragged_file(dragged, window, cx);
                    });
                })
                .capture_action(move |_: &ClearSelection, window, cx| {
                    cx.stop_propagation();
                    let _ = weak_action.update(cx, |this, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                    });
                })
                .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let mods = &ev.keystroke.modifiers;
                    if ev.keystroke.key == "escape"
                        && !mods.platform
                        && !mods.control
                        && !mods.alt
                        && !mods.shift
                    {
                        cx.stop_propagation();
                        let _ = weak_esc.update(cx, |this, cx| {
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    }
                })
                .child(crate::blocks_ui::composer::render_inline_quote_user_avatar(
                    user_avatar.as_ref(),
                    quote_av,
                    &t,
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
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(t.muted)
                                                .whitespace_nowrap()
                                                .truncate()
                                                .child(hint_text.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("md-iq-cancel", draft_id))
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
                                            crate::agent_panel::HeaderTooltip::new(
                                                "Remove quote",
                                                cx,
                                            )
                                        })
                                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                            cx.stop_propagation();
                                            let _ = weak_close.update(cx, |this, cx| {
                                                this.dismiss_inline_quote(
                                                    draft_id,
                                                    Some(window),
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(
                                            gpui::svg()
                                                .data(crate::theme::CLOSE_SVG)
                                                .size(aera_ui::icon_px(11.))
                                                .text_color(t.muted)
                                                .flex_shrink_0(),
                                        ),
                                ),
                        )
                        .child(div().w_full().min_w_0().child(slot_input.clone())),
                )
                .into_any_element()
        })
    }

    pub fn focus_inline_quote_slot(
        &mut self,
        slot_id: u64,
        initial_char: &str,
        cx: &mut Context<Self>,
    ) -> Option<FocusHandle> {
        let input = self
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| {
                d.id == slot_id
                    && (d.terminal.as_ref().is_some_and(|t| !t.detached)
                        || d.markdown.as_ref().is_some_and(|m| !m.detached))
            })
            .map(|d| d.input.clone())?;
        if !initial_char.is_empty() {
            input.update(cx, |inp, cx| inp.insert_text_at_cursor(initial_char, cx));
        }
        let focus = input.focus_handle(cx);
        self.scroll.pending_focus_handle = Some(focus.clone());
        cx.notify();
        Some(focus)
    }

    pub fn open_inline_quote_from_markdown(
        &mut self,
        req: MarkdownInlineQuoteRequest,
        callbacks: MarkdownQuoteCallbacks,
        cx: &mut Context<Self>,
    ) -> OpenedMarkdownInlineQuote {
        let draft_id = self.queue.next_inline_quote_id;
        self.queue.next_inline_quote_id += 1;

        let (input, composer_input, subscriptions, initial_len, initial_lines) =
            Self::create_inline_quote_inputs(
                draft_id,
                InlineQuoteStyle::Compact,
                &req.initial_char,
                cx,
            );

        let render_fn = Self::make_markdown_inline_quote_render(
            cx.weak_entity(),
            draft_id,
            input.clone(),
            &req.selected_text,
        );
        let focus = input.focus_handle(cx);
        let location = format_code_location(&req.file_path, req.start_lineno, req.end_lineno);
        let source_label: SharedString = if location.is_empty() {
            "Markdown preview".into()
        } else {
            location.into()
        };

        self.queue.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id: u64::MAX,
            source_label,
            selected_range: req.start_offset..req.end_offset,
            extra_highlights: Vec::new(),
            selected_text: req.selected_text,
            context_text: req.context_text,
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: None,
            terminal: None,
            markdown: Some(MarkdownQuoteTarget {
                slot_id: draft_id,
                file_path: req.file_path,
                start_block_id: req.start_block_id,
                start_offset: req.start_offset,
                start_lineno: req.start_lineno,
                end_lineno: req.end_lineno,
                detached: false,
                callbacks,
            }),
            subagent: None,
            _subscriptions: subscriptions,
        });

        let weak_dismiss = cx.weak_entity();
        let dismiss = Arc::new(move |window: &mut Window, cx: &mut App| {
            let _ = weak_dismiss.update(cx, |this, cx| {
                this.dismiss_inline_quote(draft_id, Some(window), cx);
            });
        });

        self.scroll.pending_focus_handle = Some(focus.clone());
        self.remeasure_composer_row();
        cx.notify();

        OpenedMarkdownInlineQuote {
            slot_id: draft_id,
            focus_handle: focus,
            render: render_fn,
            dismiss,
        }
    }

    pub fn open_inline_quote_from_terminal(
        &mut self,
        req: TerminalInlineQuoteRequest,
        callbacks: TerminalQuoteCallbacks,
        cx: &mut Context<Self>,
    ) -> OpenedTerminalInlineQuote {
        let draft_id = self.queue.next_inline_quote_id;
        self.queue.next_inline_quote_id += 1;

        let line_h = req.line_height.max(12.0);
        let (input, composer_input, subscriptions, initial_len, initial_lines) =
            Self::create_inline_quote_inputs(
                draft_id,
                InlineQuoteStyle::LineHeight(line_h),
                &req.initial_char,
                cx,
            );

        let render_fn = Self::make_terminal_inline_quote_render(
            cx.weak_entity(),
            draft_id,
            input.clone(),
            line_h,
        );
        let focus = input.focus_handle(cx);
        let source_label: SharedString =
            terminal_source_label(&req.command, &req.working_directory).into();

        self.queue.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id: u64::MAX,
            source_label,
            selected_range: req.start_col..req.end_col,
            extra_highlights: Vec::new(),
            selected_text: req.selected_text,
            context_text: req.context_text,
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: None,
            terminal: Some(TerminalQuoteTarget {
                slot_id: draft_id,
                tab_id: req.tab_id,
                start_line_idx: req.start_line_idx,
                start_col: req.start_col,
                command: req.command,
                working_directory: req.working_directory,
                detached: false,
                callbacks,
            }),
            markdown: None,
            subagent: None,
            _subscriptions: subscriptions,
        });

        self.scroll.pending_focus_handle = Some(focus.clone());
        self.remeasure_composer_row();
        cx.notify();

        OpenedTerminalInlineQuote {
            slot_id: draft_id,
            focus_handle: focus,
            render: render_fn,
        }
    }

    pub(super) fn clear_all_inline_quote_drafts(&mut self, cx: &mut Context<Self>) {
        let drained = std::mem::take(&mut self.queue.inline_quote_drafts);
        for draft in drained {
            if let Some(mb) = draft.multibuffer
                && !mb.detached
                && let Some(mb_ent) = mb.mb_view.upgrade()
            {
                mb_ent.update(cx, |v, cx| v.remove_inline_quote_slot(mb.block_id, cx));
            }
            if let Some(term) = draft.terminal
                && !term.detached
            {
                (term.callbacks.remove_slot)(term.slot_id, cx);
            }
            if let Some(md) = draft.markdown
                && !md.detached
            {
                (md.callbacks.remove_slot)(md.slot_id, cx);
            }
            if let Some(sub) = draft.subagent
                && !sub.detached
                && let Some(child) = sub.child_chat.upgrade()
            {
                child.update(cx, |cv, cx| {
                    cv.remeasure_item_by_id(sub.child_item_id);
                    cx.notify();
                });
            }
        }
        self.scroll.restore_tail_on_inline_quote_dismiss = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_inline_quote_from_subagent_multibuffer_event(
        &mut self,
        child_chat: WeakEntity<Self>,
        subagent_session_id: String,
        subagent_title: String,
        mb_view: &Entity<aera_multibuffer::MultiBufferView>,
        child_item_id: u64,
        ev: &aera_multibuffer::MultiBufferEvent,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let input = self.open_inline_quote_from_multibuffer_event(mb_view, None, ev, cx)?;
        if let Some(draft) = self
            .queue
            .inline_quote_drafts
            .iter_mut()
            .rev()
            .find(|d| d.input == input)
        {
            if let Some(ref mut mb) = draft.multibuffer {
                mb.item_id = Some(child_item_id);
            }
            draft.subagent = Some(SubagentQuoteTarget {
                child_chat,
                subagent_session_id,
                subagent_title,
                child_item_id,
                detached: false,
            });
        }
        Some(input)
    }

    pub fn open_inline_quote_from_multibuffer_event(
        &mut self,
        mb_view: &Entity<aera_multibuffer::MultiBufferView>,
        item_id: Option<u64>,
        ev: &aera_multibuffer::MultiBufferEvent,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let aera_multibuffer::MultiBufferEvent::InlineQuoteRequested {
            start_excerpt_index,
            start_code_offset,
            start_col,
            end_excerpt_index,
            end_code_offset,
            end_col,
            file_path,
            end_file_path,
            language: _,
            start_lineno,
            end_lineno,
            selected_text,
            context_text,
            initial_char,
        } = ev
        else {
            return None;
        };

        if let Some(existing_block_id) = mb_view.read(cx).find_inline_quote_slot(
            *start_excerpt_index,
            *start_code_offset,
            *start_col,
            *end_excerpt_index,
            *end_code_offset,
            *end_col,
        ) && let Some(existing) = self
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.id == existing_block_id)
        {
            let input = existing.input.clone();
            if !initial_char.is_empty() {
                input.update(cx, |inp, cx| inp.insert_text_at_cursor(initial_char, cx));
            }
            let focus = input.focus_handle(cx);
            mb_view.update(cx, |v, cx| v.set_pending_inline_focus(focus.clone(), cx));
            self.scroll.pending_focus_handle = Some(focus);
            cx.notify();
            return Some(input);
        }

        let draft_id = self.queue.next_inline_quote_id;
        self.queue.next_inline_quote_id += 1;

        let line_h = mb_view.read(cx).theme.line_height;
        let (input, composer_input, subscriptions, initial_len, initial_lines) =
            Self::create_inline_quote_inputs(
                draft_id,
                InlineQuoteStyle::LineHeight(line_h),
                initial_char,
                cx,
            );

        let render_fn = Self::make_multibuffer_inline_quote_render(
            cx.weak_entity(),
            draft_id,
            input.clone(),
            line_h,
        );

        let slot = aera_multibuffer::InlineQuoteSlot {
            block: aera_multibuffer::InlineQuoteBlock {
                id: draft_id,
                excerpt_index: *end_excerpt_index,
                after_code_offset: *end_code_offset,
                height_in_lines: initial_lines,
            },
            highlight: aera_multibuffer::QuoteHighlightRange {
                block_id: draft_id,
                start_excerpt_index: *start_excerpt_index,
                start_code_offset: *start_code_offset,
                start_col: *start_col,
                end_excerpt_index: *end_excerpt_index,
                end_code_offset: *end_code_offset,
                end_col: *end_col,
            },
            render: render_fn,
        };

        let focus = input.focus_handle(cx);
        mb_view.update(cx, |v, cx| {
            v.insert_inline_quote_slot(slot, cx);
            v.set_pending_inline_focus(focus.clone(), cx);
        });

        let location = format_code_location_range(
            file_path,
            end_file_path.as_deref(),
            *start_lineno,
            *end_lineno,
        );
        let source_label: SharedString = if location.is_empty() {
            "Code selection".into()
        } else {
            location.into()
        };

        let return_input = input.clone();
        self.queue.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id: item_id.unwrap_or(u64::MAX),
            source_label,
            selected_range: *start_col..*end_col,
            extra_highlights: Vec::new(),
            selected_text: selected_text.clone(),
            context_text: context_text.clone(),
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: Some(MultibufferQuoteTarget {
                item_id,
                mb_view: mb_view.downgrade(),
                block_id: draft_id,
                start_excerpt_index: *start_excerpt_index,
                start_code_offset: *start_code_offset,
                start_col: *start_col,
                end_excerpt_index: *end_excerpt_index,
                end_code_offset: *end_code_offset,
                end_col: *end_col,
                file_path: file_path.clone(),
                end_file_path: end_file_path.clone(),
                start_lineno: *start_lineno,
                end_lineno: *end_lineno,
                detached: false,
            }),
            terminal: None,
            markdown: None,
            subagent: None,
            _subscriptions: subscriptions,
        });

        self.scroll.pending_focus_handle = Some(focus);
        if let Some(chat_item_id) = item_id {
            self.pin_scroll_to_visual_top(cx);
            self.scroll.pending_reveal_inline_quote = Some((chat_item_id, draft_id));
            self.remeasure_item_by_id(chat_item_id);
            if let Some(target_ix) = self.model.items.iter().position(|b| b.id == chat_item_id)
                && self.row_bounds(target_ix).is_none()
            {
                self.list_state.scroll_to_reveal_item(target_ix);
            }
        }
        self.remeasure_composer_row();
        cx.notify();
        Some(return_input)
    }

    pub fn remap_inline_quotes(
        &mut self,
        remapped: &[aera_multibuffer::RemappedInlineQuoteSlot],
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for r in remapped {
            let Some(d) = self
                .queue
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == r.block_id)
            else {
                continue;
            };
            let Some(ref mut mb) = d.multibuffer else {
                continue;
            };
            if mb.start_excerpt_index != r.start_excerpt_index
                || mb.start_code_offset != r.start_code_offset
                || mb.start_col != r.start_col
                || mb.end_excerpt_index != r.end_excerpt_index
                || mb.end_code_offset != r.end_code_offset
                || mb.end_col != r.end_col
                || mb.start_lineno != r.start_lineno
                || mb.end_lineno != r.end_lineno
            {
                mb.start_excerpt_index = r.start_excerpt_index;
                mb.start_code_offset = r.start_code_offset;
                mb.start_col = r.start_col;
                mb.end_excerpt_index = r.end_excerpt_index;
                mb.end_code_offset = r.end_code_offset;
                mb.end_col = r.end_col;
                mb.start_lineno = r.start_lineno;
                mb.end_lineno = r.end_lineno;
                let loc = format_code_location_range(
                    &mb.file_path,
                    mb.end_file_path.as_deref(),
                    mb.start_lineno,
                    mb.end_lineno,
                );
                if !loc.is_empty() {
                    d.source_label = loc.into();
                }
                changed = true;
            }
        }
        if changed {
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn detach_or_dismiss_inline_quote(&mut self, draft_id: u64, cx: &mut Context<Self>) {
        let Some(pos) = self
            .queue
            .inline_quote_drafts
            .iter()
            .position(|d| d.id == draft_id)
        else {
            return;
        };
        let has_content = {
            let d = &self.queue.inline_quote_drafts[pos];
            d.input.read(cx).has_sendable_content()
                || d.composer_input.read(cx).has_sendable_content()
        };
        if !has_content {
            self.dismiss_inline_quote(draft_id, None, cx);
            return;
        }
        let d = &mut self.queue.inline_quote_drafts[pos];
        let old_item_id = d.item_id;
        d.item_id = u64::MAX;
        d.extra_highlights.clear();
        if let Some(ref mut mb) = d.multibuffer {
            mb.detached = true;
            mb.item_id = None;
        }
        if let Some(ref mut term) = d.terminal {
            term.detached = true;
        }
        if let Some(ref mut md) = d.markdown {
            md.detached = true;
        }
        let detached_subagent = d
            .subagent
            .as_mut()
            .filter(|sub| !sub.detached)
            .and_then(|sub| {
                sub.detached = true;
                sub.child_chat.upgrade().map(|c| (c, sub.child_item_id))
            });
        if let Some((child, child_item_id)) = detached_subagent {
            child.update(cx, |cv, cx| {
                cv.remeasure_item_by_id(child_item_id);
                cx.notify();
            });
        }
        if old_item_id != u64::MAX {
            self.remeasure_item_by_id(old_item_id);
        }
        self.scroll.pending_reveal_composer = true;
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn dismiss_inline_quote(
        &mut self,
        draft_id: u64,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(pos) = self
            .queue
            .inline_quote_drafts
            .iter()
            .position(|d| d.id == draft_id)
        else {
            return;
        };
        let removed = self.queue.inline_quote_drafts.remove(pos);
        let removed_mb_view = removed
            .multibuffer
            .as_ref()
            .filter(|mb| !mb.detached)
            .and_then(|mb| mb.mb_view.upgrade());
        if let Some(ref mb) = removed.multibuffer
            && let Some(ref mb_ent) = removed_mb_view
        {
            mb_ent.update(cx, |v, cx| v.remove_inline_quote_slot(mb.block_id, cx));
        }
        let removed_term_focus = removed.terminal.as_ref().filter(|t| !t.detached).map(|t| {
            (t.callbacks.remove_slot)(t.slot_id, cx);
            t.callbacks.focus_source.clone()
        });
        let removed_md_focus = removed.markdown.as_ref().filter(|m| !m.detached).map(|m| {
            (m.callbacks.remove_slot)(m.slot_id, cx);
            m.callbacks.focus_source.clone()
        });
        let removed_subagent_sid = removed
            .subagent
            .as_ref()
            .filter(|s| !s.detached)
            .map(|s| s.subagent_session_id.clone());
        let removed_subagent_child = removed
            .subagent
            .as_ref()
            .filter(|s| !s.detached)
            .and_then(|s| s.child_chat.upgrade().map(|c| (c, s.child_item_id)));
        if let Some((ref child, child_item_id)) = removed_subagent_child {
            let child_has_remaining = removed_subagent_sid.as_deref().is_some_and(|sid| {
                self.queue.inline_quote_drafts.iter().any(|d| {
                    d.subagent
                        .as_ref()
                        .is_some_and(|s| !s.detached && s.subagent_session_id == sid)
                })
            });
            child.update(cx, |cv, cx| {
                cv.remeasure_item_by_id(child_item_id);
                if !child_has_remaining
                    && std::mem::take(&mut cv.scroll.restore_tail_on_inline_quote_dismiss)
                {
                    cv.scroll_to_end();
                }
                cx.notify();
            });
        }
        if removed.item_id != u64::MAX {
            self.remeasure_item_by_id(removed.item_id);
        }
        self.remeasure_composer_row();
        if self.queue.inline_quote_drafts.is_empty()
            && std::mem::take(&mut self.scroll.restore_tail_on_inline_quote_dismiss)
        {
            self.scroll_to_end();
        }
        if let Some(window) = window {
            let from_composer = removed.composer_input.focus_handle(cx).is_focused(window);
            if from_composer {
                if let Some(last) = self.queue.inline_quote_drafts.last() {
                    let focus = last.composer_input.focus_handle(cx);
                    window.focus(&focus, cx);
                } else {
                    let focus = self.input_state.focus_handle(cx);
                    window.focus(&focus, cx);
                }
            } else if let Some((child, _)) = removed_subagent_child {
                let next_same_subagent = removed_subagent_sid.as_deref().and_then(|sid| {
                    self.queue.inline_quote_drafts.iter().rev().find(|d| {
                        d.subagent
                            .as_ref()
                            .is_some_and(|s| !s.detached && s.subagent_session_id == sid)
                    })
                });
                if let Some(next_d) = next_same_subagent {
                    let focus = next_d.input.focus_handle(cx);
                    window.focus(&focus, cx);
                } else if let Some(mb_ent) = removed_mb_view {
                    let focus = mb_ent.focus_handle(cx);
                    window.focus(&focus, cx);
                } else {
                    let focus = child.read(cx).focus_handle.clone();
                    window.focus(&focus, cx);
                }
            } else if let Some(mb_ent) = removed_mb_view {
                let focus = mb_ent.focus_handle(cx);
                window.focus(&focus, cx);
            } else if let Some(focus_source) = removed_term_focus {
                focus_source(window, cx);
            } else if let Some(focus_source) = removed_md_focus {
                focus_source(window, cx);
            } else if let Some(last) = self.queue.inline_quote_drafts.iter().rev().find(|d| {
                d.subagent.is_none()
                    && d.multibuffer.is_none()
                    && d.terminal.is_none()
                    && d.markdown.is_none()
            }) {
                let focus = last.input.focus_handle(cx);
                window.focus(&focus, cx);
            } else {
                window.focus(&self.focus_handle, cx);
            }
        }
        cx.notify();
    }

    pub fn submit_inline_quotes(&mut self, cx: &mut Context<Self>) {
        self.submit_all_pending_inputs(cx);
    }

    pub(super) fn collect_sendable_inline_quote_parts(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Vec<PromptPart>, Vec<u64>) {
        if self.queue.inline_quote_drafts.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let mut ordered_indices: Vec<usize> = (0..self.queue.inline_quote_drafts.len()).collect();
        ordered_indices
            .sort_by_key(|&i| self.inline_quote_sort_key(&self.queue.inline_quote_drafts[i]));

        let mut text_blocks: Vec<String> = Vec::new();
        let mut attachments: Vec<crate::text_input::InlineAttachment> = Vec::new();

        for i in ordered_indices {
            let draft = &self.queue.inline_quote_drafts[i];
            let mut draft_parts = draft.input.read(cx).parts();
            if draft_parts.is_empty() {
                draft_parts = draft.composer_input.read(cx).parts();
            }
            if draft_parts.is_empty() {
                continue;
            }
            let mut draft_text_parts = Vec::new();
            for part in draft_parts {
                match part {
                    PromptPart::Text(t) => draft_text_parts.push(t),
                    PromptPart::Image(img) => {
                        attachments.push(crate::text_input::InlineAttachment::Image(img));
                    }
                    PromptPart::File(file) => {
                        attachments.push(crate::text_input::InlineAttachment::File(file));
                    }
                }
            }
            let joined_user_text = draft_text_parts.join(
                "
",
            );
            let working_dir = self.turn_diff.working_dir.as_deref();
            let formatted = if let Some(ref mb) = draft.multibuffer {
                let rel_start = crate::turn_diff::normalize_rel_path(&mb.file_path, working_dir);
                let rel_end = mb
                    .end_file_path
                    .as_deref()
                    .map(|p| crate::turn_diff::normalize_rel_path(p, working_dir));
                let code_body = format_code_quote_prompt(
                    &rel_start,
                    rel_end.as_deref(),
                    mb.start_lineno,
                    mb.end_lineno,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                );
                if let Some(ref sub) = draft.subagent {
                    let title = sub.subagent_title.trim();
                    if title.is_empty() || code_body.is_empty() {
                        code_body
                    } else {
                        format!("From subagent \"{title}\":\n{code_body}")
                    }
                } else {
                    code_body
                }
            } else if let Some(ref term) = draft.terminal {
                format_terminal_quote_prompt(
                    &term.command,
                    &term.working_directory,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else if let Some(ref md) = draft.markdown {
                let rel_path = crate::turn_diff::normalize_rel_path(&md.file_path, working_dir);
                format_code_quote_prompt(
                    &rel_path,
                    None,
                    md.start_lineno,
                    md.end_lineno,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else if let Some(ref sub) = draft.subagent {
                format_subagent_quote_prompt(
                    &sub.subagent_title,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else {
                format_inline_quote_prompt(
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            };
            if !formatted.is_empty() {
                text_blocks.push(formatted);
            }
        }

        if text_blocks.is_empty() && attachments.is_empty() {
            return (Vec::new(), Vec::new());
        }

        if attachments
            .iter()
            .any(|a| matches!(a, crate::text_input::InlineAttachment::Image(_)))
        {
            let inline_cache = Rc::clone(&self.render_cache.inline_images);
            let draft_inputs: Vec<_> = self
                .queue
                .inline_quote_drafts
                .iter()
                .flat_map(|d| [d.input.clone(), d.composer_input.clone()])
                .collect();
            for input in draft_inputs {
                input.update(cx, |state, cx| {
                    state.transfer_cached_images_into(&inline_cache, cx);
                });
            }
        }
        let affected_item_ids: Vec<u64> = self
            .queue
            .inline_quote_drafts
            .iter()
            .filter_map(|d| (d.item_id != u64::MAX).then_some(d.item_id))
            .collect();
        let subagent_children_to_restore: Vec<Entity<Self>> = self
            .queue
            .inline_quote_drafts
            .iter()
            .filter_map(|d| {
                let sub = d.subagent.as_ref()?;
                (!sub.detached).then(|| sub.child_chat.upgrade()).flatten()
            })
            .collect();
        self.clear_all_inline_quote_drafts(cx);
        for child in subagent_children_to_restore {
            child.update(cx, |cv, cx| {
                cv.scroll.pending_focus_handle = Some(cv.focus_handle.clone());
                if std::mem::take(&mut cv.scroll.restore_tail_on_inline_quote_dismiss) {
                    cv.scroll_to_end();
                }
                cx.notify();
            });
        }
        self.scroll.pending_restore_focus = true;

        let mut parts = Vec::new();
        if !text_blocks.is_empty() {
            parts.push(PromptPart::Text(text_blocks.join(
                "

",
            )));
        }
        for att in attachments {
            match att {
                crate::text_input::InlineAttachment::Image(img) => {
                    parts.push(PromptPart::Image(img));
                }
                crate::text_input::InlineAttachment::File(file) => {
                    parts.push(PromptPart::File(file));
                }
            }
        }
        (parts, affected_item_ids)
    }

    pub fn inline_quote_bounds(&self, draft_id: u64) -> Option<Bounds<Pixels>> {
        self.selection_state
            .rendered_inline_quote_bounds
            .borrow()
            .iter()
            .find(|(id, _)| *id == draft_id)
            .map(|(_, bounds)| *bounds)
    }

    pub(crate) fn can_jump_to_inline_quote_origin(&self, draft: &InlineQuoteDraft) -> bool {
        if let Some(ref mb) = draft.multibuffer {
            !mb.detached && mb.mb_view.upgrade().is_some()
        } else if let Some(ref term) = draft.terminal {
            !term.detached
        } else if let Some(ref md) = draft.markdown {
            !md.detached
        } else if let Some(ref sub) = draft.subagent {
            !sub.detached && sub.child_chat.upgrade().is_some()
        } else {
            self.model.items.iter().any(|b| b.id == draft.item_id)
        }
    }

    pub fn jump_to_inline_quote_origin(
        &mut self,
        draft_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.jump_to_inline_quote_origin_focus_input(draft_id, window, cx);
    }

    fn jump_to_inline_quote_origin_focus_input(
        &mut self,
        draft_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let draft = self
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.id == draft_id)?;

        let inline_input = draft.input.clone();
        let composer_input = draft.composer_input.clone();
        let item_id = draft.item_id;
        let mb_target = draft.multibuffer.clone();
        let term_detached = draft.terminal.as_ref().map(|t| t.detached);
        let md_detached = draft.markdown.as_ref().map(|m| m.detached);
        let sub_target = draft.subagent.clone();

        if let Some(mb) = mb_target {
            if mb.detached {
                let focus = composer_input.focus_handle(cx);
                window.focus(&focus, cx);
                return Some(composer_input);
            }
            if let Some(chat_item_id) = mb.item_id {
                self.scroll.pending_reveal_inline_quote = Some((chat_item_id, draft_id));
                if let Some(ix) = self.model.items.iter().position(|b| b.id == chat_item_id) {
                    self.list_state.scroll_to_reveal_item(ix);
                }
            }
            if let Some(mb_ent) = mb.mb_view.upgrade() {
                mb_ent.update(cx, |v, cx| {
                    if let Some(line) = mb.start_lineno {
                        v.scroll_to_file_line(&mb.file_path, line, cx);
                    } else {
                        v.scroll_to_excerpt(mb.start_excerpt_index, cx);
                    }
                });
            }
            let focus = inline_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return Some(inline_input);
        }

        if let Some(detached) = term_detached {
            let target_input = if detached {
                composer_input
            } else {
                inline_input
            };
            let focus = target_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return Some(target_input);
        }

        if let Some(detached) = md_detached {
            let target_input = if detached {
                composer_input
            } else {
                inline_input
            };
            let focus = target_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return Some(target_input);
        }

        if let Some(sub) = sub_target {
            if !sub.detached
                && let Some(child_ent) = sub.child_chat.upgrade()
            {
                child_ent.update(cx, |child, cx| {
                    child.scroll.pending_reveal_inline_quote = Some((sub.child_item_id, draft_id));
                    if let Some(ix) = child
                        .model
                        .items
                        .iter()
                        .position(|b| b.id == sub.child_item_id)
                    {
                        child.list_state.scroll_to_reveal_item(ix);
                    }
                    cx.notify();
                });
                let focus = inline_input.focus_handle(cx);
                window.focus(&focus, cx);
                cx.notify();
                return Some(inline_input);
            }
            let focus = composer_input.focus_handle(cx);
            window.focus(&focus, cx);
            return Some(composer_input);
        }

        if let Some(ix) = self.model.items.iter().position(|b| b.id == item_id) {
            let vp = self.list_state.viewport_bounds();
            let card_already_visible = self
                .inline_quote_bounds(draft_id)
                .is_some_and(|card| card.top() >= vp.top() && card.bottom() <= vp.bottom());
            if !card_already_visible {
                self.scroll.pending_reveal_inline_quote = Some((item_id, draft_id));
                self.list_state.scroll_to_reveal_item(ix);
            }
            let focus = inline_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            Some(inline_input)
        } else {
            let focus = composer_input.focus_handle(cx);
            window.focus(&focus, cx);
            Some(composer_input)
        }
    }

    pub(crate) fn cycle_inline_quote_draft(
        &mut self,
        current_draft_id: u64,
        forward: bool,
        in_composer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ordered_ids: Vec<u64> = self
            .ordered_inline_quote_drafts()
            .into_iter()
            .map(|d| d.id)
            .collect();
        if ordered_ids.len() <= 1 {
            return false;
        }
        let Some(pos) = ordered_ids.iter().position(|&id| id == current_draft_id) else {
            return false;
        };
        let next_pos = if forward {
            (pos + 1) % ordered_ids.len()
        } else {
            (pos + ordered_ids.len() - 1) % ordered_ids.len()
        };
        let next_id = ordered_ids[next_pos];
        if in_composer {
            let Some(input) = self
                .queue
                .inline_quote_drafts
                .iter()
                .find(|d| d.id == next_id)
                .map(|d| d.composer_input.clone())
            else {
                return false;
            };
            input.update(cx, PromptInput::move_to_end);
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
            self.scroll.pending_reveal_composer = true;
            cx.notify();
            return true;
        }
        if let Some(input) = self.jump_to_inline_quote_origin_focus_input(next_id, window, cx) {
            input.update(cx, PromptInput::move_to_end);
        }
        true
    }
}
