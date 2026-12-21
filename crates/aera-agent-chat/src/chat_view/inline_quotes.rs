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
    imgs: Vec<crate::inline_image::InlineImage>,
    len: usize,
    img_count: usize,
    explicit_lines: usize,
    zoom_rev: u64,
}

impl QuoteInputSnapshot {
    fn read(ent: &Entity<PromptInput>, cx: &App) -> Self {
        let inp = ent.read(cx);
        let val = inp.value().to_string();
        let imgs = inp.images().to_vec();
        let len = val.len();
        let img_count = val.matches(INLINE_IMAGE_MARKER).count();
        let explicit_lines = val.matches('\n').count() + 1;
        Self {
            val,
            imgs,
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
                && peer.update(cx, |p, cx| p.sync_from_peer(&snap.val, &snap.imgs, cx));
            let mut size_changed = snap.zoom_rev != last_zoom_rev;
            last_zoom_rev = snap.zoom_rev;

            let mut explicit_lines_changed = false;
            let mut grew = false;
            let mut term_cb = None;
            let mut mb_ent = None;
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
                            this.pin_scroll_to_visual_top();
                            this.scroll.pending_reveal_inline_quote =
                                Some((chat_item_id, draft_id));
                            this.remeasure_item_by_id(chat_item_id);
                        }
                    }
                    QuoteInputRole::Composer => {
                        this.scroll.pending_reveal_composer = true;
                        if let Some(chat_item_id) = cur_item_id {
                            this.remeasure_item_by_id(chat_item_id);
                        }
                    }
                }
                this.remeasure_composer_row();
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
        let composer_input = cx.new(|cx| PromptInput::new("Write a comment…", cx));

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
        let sub_composer_img =
            cx.subscribe(&composer_input, |this, _, ev: &OpenImageRequested, cx| {
                this.open_prompt_image_viewer(ev, cx);
            });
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
                sub_composer_img,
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
        if let Some(ref mb) = d.multibuffer {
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
            || self.avatars.popover.is_some()
        {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        if mods.platform || mods.control || mods.function {
            return;
        }
        let Some(ch) = ev.keystroke.key_char.as_deref() else {
            return;
        };
        if ch.is_empty() || ch.chars().any(char::is_control) || ch.trim().is_empty() {
            return;
        }
        let Some(sel) = self.selection_state.selection.filter(|s| !s.is_empty()) else {
            return;
        };
        if sel.extract_text(&self.model.items).trim().is_empty() {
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

    pub(super) fn open_inline_quote_from_selection_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let sel = self.selection_state.selection?;
        let (start_ix, end_ix, start, end) = sel.ordered(&self.model.items)?;

        let (target_ix, selected_range, selected_text, context_text) = if start_ix == end_ix {
            let item = &self.model.items[start_ix];
            let plain = plain_text_for_item(item)?;
            let s = clamp_char_boundary(&plain, start.offset);
            let e = clamp_char_boundary(&plain, end.offset);
            if s >= e {
                return None;
            }
            let selected = plain[s..e].trim().to_string();
            if selected.is_empty() {
                return None;
            }
            let context = extract_context_for_selection(&plain, s..e);
            (start_ix, s..e, selected, context)
        } else {
            let full_selected = sel.extract_text(&self.model.items);
            let selected = full_selected.trim().to_string();
            if selected.is_empty() {
                return None;
            }
            let target_ix = (start_ix..=end_ix)
                .rev()
                .find(|&ix| plain_text_for_item(&self.model.items[ix]).is_some())?;
            let plain = plain_text_for_item(&self.model.items[target_ix]).unwrap_or_default();
            let s = if target_ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if target_ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            let range = if s < e { s..e } else { 0..plain.len() };
            (target_ix, range, selected.clone(), selected)
        };

        let item_id = self.model.items[target_ix].id;
        self.overlays.selection_menu = None;
        self.selection_state.selection = None;
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;

        if let Some(existing) = self
            .queue
            .inline_quote_drafts
            .iter()
            .find(|d| d.item_id == item_id && d.selected_range == selected_range)
        {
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
            _subscriptions: subscriptions,
        });

        window.focus(&focus, cx);
        self.pin_scroll_to_visual_top();
        self.scroll.pending_reveal_inline_quote = Some((item_id, draft_id));
        self.remeasure_item_by_id(item_id);
        self.remeasure_composer_row();
        if self.row_bounds(target_ix).is_none() {
            self.list_state.scroll_to_reveal_item(target_ix);
        }
        cx.notify();
        Some(return_input)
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
            .on_drop(move |paths: &gpui::ExternalPaths, window, cx| {
                cx.stop_propagation();
                input_for_drop.update(cx, |inp, cx| {
                    inp.insert_image_paths(paths, window, cx);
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
            "Reply to selection".into()
        } else {
            format!("Reply to \"{preview_raw}\"").into()
        };
        Arc::new(move |_window, app| {
            let t = ChatTheme::global(app);
            let danger_bg = t.danger_bg;
            let danger_fg = t.danger;
            let user_avatar = weak_chat
                .upgrade()
                .and_then(|c| c.read(app).avatars.user_avatar.clone());
            let input_for_drop = slot_input.clone();
            let weak_esc = weak_chat.clone();
            let weak_action = weak_chat.clone();
            let weak_close = weak_chat.clone();

            div()
                .id(("md-inline-quote-card", draft_id))
                .w_full()
                .pl(px(6.))
                .pr(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.surface)
                .flex()
                .flex_row()
                .gap(px(8.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drop(move |paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input_for_drop.update(cx, |inp, cx| {
                        inp.insert_image_paths(paths, window, cx);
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
                                        .child(match user_avatar {
                                            Some(img_src) => gpui::img(img_src)
                                                .w(px(16.))
                                                .h(px(16.))
                                                .rounded_full()
                                                .flex_shrink_0()
                                                .into_any_element(),
                                            None => {
                                                crate::avatar_settings::render_default_user_avatar(
                                                    16., &t,
                                                )
                                            }
                                        })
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
                                        .px(px(5.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .text_size(aera_ui::rem_px(12.))
                                        .text_color(t.dim)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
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
                                        .child("×"),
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
        }
        self.scroll.restore_tail_on_inline_quote_dismiss = false;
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
            _subscriptions: subscriptions,
        });

        self.scroll.pending_focus_handle = Some(focus);
        if let Some(chat_item_id) = item_id {
            self.pin_scroll_to_visual_top();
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
            if let Some(last) = self.queue.inline_quote_drafts.last() {
                let focus = if from_composer {
                    last.composer_input.focus_handle(cx)
                } else {
                    last.input.focus_handle(cx)
                };
                window.focus(&focus, cx);
            } else if from_composer {
                let focus = self.input_state.focus_handle(cx);
                window.focus(&focus, cx);
            } else if let Some(mb_ent) = removed_mb_view {
                let focus = mb_ent.focus_handle(cx);
                window.focus(&focus, cx);
            } else if let Some(focus_source) = removed_term_focus {
                focus_source(window, cx);
            } else if let Some(focus_source) = removed_md_focus {
                focus_source(window, cx);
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
        let mut images: Vec<InlineImage> = Vec::new();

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
                    PromptPart::Image(img) => images.push(img),
                }
            }
            let joined_user_text = draft_text_parts.join(
                "
",
            );
            let formatted = if let Some(ref mb) = draft.multibuffer {
                format_code_quote_prompt(
                    &mb.file_path,
                    mb.end_file_path.as_deref(),
                    mb.start_lineno,
                    mb.end_lineno,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else if let Some(ref term) = draft.terminal {
                format_terminal_quote_prompt(
                    &term.command,
                    &term.working_directory,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else if let Some(ref md) = draft.markdown {
                format_code_quote_prompt(
                    &md.file_path,
                    None,
                    md.start_lineno,
                    md.end_lineno,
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

        if text_blocks.is_empty() && images.is_empty() {
            return (Vec::new(), Vec::new());
        }

        if !images.is_empty() {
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
        self.clear_all_inline_quote_drafts(cx);
        self.scroll.pending_restore_focus = true;

        let mut parts = Vec::new();
        if !text_blocks.is_empty() {
            parts.push(PromptPart::Text(text_blocks.join(
                "

",
            )));
        }
        for img in images {
            parts.push(PromptPart::Image(img));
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
}
