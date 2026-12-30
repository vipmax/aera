use super::*;

impl ChatView {
    pub(super) fn init_search(cx: &mut Context<Self>) -> (ChatSearchState, Subscription) {
        let search_input = cx.new(|cx| aera_ui::TextInput::new("Find in chat...", cx));
        let sub_search = cx.observe(&search_input, |this, _, cx| {
            if this.search.open {
                let query = this.search.input.read(cx).value();
                if query != this.search.last_query {
                    this.recompute_search_matches(true, cx);
                    cx.notify();
                }
            }
        });
        (ChatSearchState::new(search_input), sub_search)
    }

    pub(crate) fn active_search_results(&self) -> Option<ChatSearchResults> {
        if self.search.open {
            self.search.results.clone()
        } else {
            None
        }
    }

    pub(crate) fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.search.open;
        self.overlays.selection_menu = None;
        self.search.open = true;
        let mut query_replaced = false;
        if let Some(sel) = self.selection_state.selection {
            let text = sel.extract_text(&self.model.items);
            if !text.is_empty() && !text.contains('\n') && text.len() <= 200 {
                if self.search.input.read(cx).value() == text {
                    self.search.input.update(cx, |input, cx| {
                        input.select_all_text(cx);
                    });
                } else {
                    query_replaced = true;
                    self.search.input.update(cx, |input, cx| {
                        input.set_value(text, cx);
                        input.select_all_text(cx);
                    });
                }
            } else {
                self.search.input.update(cx, |input, cx| {
                    input.select_all_text(cx);
                });
            }
        } else {
            self.search.input.update(cx, |input, cx| {
                input.select_all_text(cx);
            });
        }
        if !was_open || query_replaced || self.search.results.is_none() {
            self.recompute_search_matches(true, cx);
        }
        let input_focus = self.search.input.focus_handle(cx);
        window.focus(&input_focus, cx);
        cx.notify();
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_match = self.search.results.as_ref().and_then(|results| {
            let m = *results.matches.get(results.current?)?;
            let item = self.model.items.get(m.item_idx)?;
            if let Some((plain, min_off)) = self.selectable_item_text(item) {
                let start = clamp_char_boundary(&plain, m.start_col).clamp(min_off, plain.len());
                let end = clamp_char_boundary(&plain, m.end_col).clamp(start, plain.len());
                Some(ChatSelection {
                    anchor: TextAnchor {
                        item_id: item.id,
                        offset: start,
                    },
                    focus: TextAnchor {
                        item_id: item.id,
                        offset: end,
                    },
                })
            } else if self.is_interactive_block_nav_item(item) {
                Some(ChatSelection::caret(TextAnchor {
                    item_id: item.id,
                    offset: 0,
                }))
            } else {
                None
            }
        });
        self.search.open = false;
        self.search.results = None;
        self.search.last_query.clear();
        self.search.has_cached_scan = false;
        self.search.last_current_anchor = None;
        self.search.pending_reveal_match = None;
        self.search.pending_reveal_retries = 0;
        self.search.clear_dirty();
        if let Some(sel) = active_match {
            self.overlays.selection_menu = None;
            self.selection_state.selection = Some(sel);
            self.selection_state.is_selecting = false;
            self.selection_state.drag_pos = None;
            self.selection_state.goal_x = None;
            self.selection_state.resolved_index_hint.set(None);
            self.ensure_caret_visible(sel.focus);
            self.reset_caret_blink();
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.search.open {
            self.step_match(true, cx);
        }
    }

    pub(super) fn find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        if self.search.open {
            self.step_match(false, cx);
        }
    }

    pub(crate) fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(ref mut results) = self.search.results else {
            return;
        };
        if results.matches.is_empty() {
            return;
        }
        let len = results.matches.len();
        let next = match results.current {
            Some(cur) => {
                if forward {
                    (cur + 1) % len
                } else {
                    (cur + len - 1) % len
                }
            }
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
        };
        results.current = Some(next);
        self.search.last_current_anchor = results.matches.get(next).and_then(|m| {
            self.model
                .items
                .get(m.item_idx)
                .map(|b| (b.id, m.start_col))
        });
        self.scroll_to_current_match();
        cx.notify();
    }

    pub(super) fn recompute_search_matches(&mut self, jump_to_nearest: bool, cx: &App) {
        self.recompute_search_matches_from(0, jump_to_nearest, cx);
    }

    pub(super) fn recompute_search_matches_from(
        &mut self,
        dirty_from: usize,
        jump_to_nearest: bool,
        cx: &App,
    ) {
        let query = self.search.input.read(cx).value();
        let can_reuse_prefix = dirty_from > 0
            && !jump_to_nearest
            && self.search.has_cached_scan
            && self.search.last_query == query;
        let scan_from = if can_reuse_prefix { dirty_from } else { 0 };
        if self.search.last_query != query {
            self.search.last_query = query.to_string();
        }
        self.search.has_cached_scan = !query.is_empty();
        self.search.last_is_streaming = self.model.is_streaming;
        self.search.clear_dirty();
        let prev_anchor = if jump_to_nearest {
            None
        } else {
            self.search.last_current_anchor
        };
        let prev_idx = self.search.results.as_ref().and_then(|r| r.current);
        let anchor_item_idx = if jump_to_nearest {
            let scroll_top = self.list_state.logical_scroll_top();
            if scroll_top.item_ix < self.model.items.len() {
                Some(scroll_top.item_ix)
            } else {
                let vp = self.list_state.viewport_bounds();
                self.selection_state
                    .rendered_row_bounds
                    .borrow()
                    .iter()
                    .filter(|(ix, b)| *ix < self.model.items.len() && b.bottom() > vp.top())
                    .map(|(ix, _)| *ix)
                    .min()
            }
        } else {
            None
        };
        let prev_matches = can_reuse_prefix
            .then(|| self.search.results.as_ref().map(|r| Arc::clone(&r.matches)))
            .flatten();
        self.search.results = recompute_matches_incremental_with_cache(
            &self.model.items,
            query,
            anchor_item_idx,
            self.model.is_streaming,
            Some(&self.render_cache),
            prev_matches.as_deref(),
            scan_from,
        );
        if jump_to_nearest && let Some(ref results) = self.search.results {
            let vp = self.list_state.viewport_bounds();
            if vp.size.height > px(1.) {
                let visible_idx = results.matches.iter().position(|m| {
                    self.search_match_y_range(*m)
                        .is_some_and(|(m_top, m_bottom)| {
                            m_bottom > vp.top() + px(2.) && m_top < vp.bottom() - px(2.)
                        })
                });
                if let Some(visible_idx) = visible_idx
                    && let Some(ref mut res_mut) = self.search.results
                {
                    res_mut.current = Some(visible_idx);
                }
            }
        }
        if !jump_to_nearest && let Some(ref mut results) = self.search.results {
            let preserved = prev_anchor.and_then(|(item_id, start_col)| {
                results.matches.iter().position(|m| {
                    self.model
                        .items
                        .get(m.item_idx)
                        .is_some_and(|b| b.id == item_id)
                        && m.start_col == start_col
                })
            });
            let idx = preserved
                .or_else(|| prev_idx.map(|i| i.min(results.matches.len().saturating_sub(1))))
                .unwrap_or(0);
            results.current = Some(idx);
        }
        self.search.last_current_anchor = self.search.results.as_ref().and_then(|res| {
            let m = res.matches.get(res.current?)?;
            self.model
                .items
                .get(m.item_idx)
                .map(|b| (b.id, m.start_col))
        });
        if jump_to_nearest {
            self.scroll_to_current_match();
        }
    }

    pub(crate) fn search_match_y_range(&self, m: ChatSearchMatch) -> Option<(Pixels, Pixels)> {
        let texts = self.selection_state.rendered_texts.borrow();
        let mut min_top: Option<Pixels> = None;
        let mut max_bottom: Option<Pixels> = None;
        for b in texts.iter() {
            if b.idx != m.item_idx {
                continue;
            }
            let seg_start = b.base_offset;
            let seg_end = seg_start + b.plain.len();
            let local_s = m.start_col.max(seg_start);
            let local_e = m.end_col.min(seg_end);
            if local_s >= local_e {
                continue;
            }
            let rel_s = local_s - seg_start;
            let rel_e = local_e - seg_start;
            crate::selection::for_each_text_range_rect(
                &b.layout,
                b.bounds,
                &(rel_s..rel_e),
                |rect| {
                    let t = rect.top();
                    let bot = rect.bottom();
                    min_top = Some(min_top.map_or(t, |prev| prev.min(t)));
                    max_bottom = Some(max_bottom.map_or(bot, |prev| prev.max(bot)));
                },
            );
        }
        match (min_top, max_bottom) {
            (Some(t), Some(b)) => Some((t, b)),
            _ => None,
        }
    }

    pub(super) fn scroll_to_current_match(&mut self) {
        let Some(ref results) = self.search.results else {
            self.search.pending_reveal_match = None;
            self.search.pending_reveal_retries = 0;
            return;
        };
        let Some(idx) = results.current else {
            self.search.pending_reveal_match = None;
            self.search.pending_reveal_retries = 0;
            return;
        };
        let Some(&m) = results.matches.get(idx) else {
            self.search.pending_reveal_match = None;
            self.search.pending_reveal_retries = 0;
            return;
        };
        self.scroll.autoscroll_active = false;
        self.search.pending_reveal_match = Some(m);
        self.search.pending_reveal_retries = 6;
        let vp = self.list_state.viewport_bounds();
        let in_viewport = vp.size.height > px(1.)
            && self
                .selection_state
                .rendered_row_bounds
                .borrow()
                .iter()
                .any(|&(ix, b)| ix == m.item_idx && b.bottom() > vp.top() && b.top() < vp.bottom());
        if !in_viewport {
            self.list_state.scroll_to_reveal_item(m.item_idx);
        }
    }

    pub(super) fn render_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let text_fg = t.text;
        let query_empty = self.search.input.read(cx).value().is_empty();
        let count_text = if query_empty {
            String::new()
        } else if let Some(ref results) = self.search.results {
            format!(
                "{}/{}",
                results.current.map_or(0, |i| i + 1),
                results.matches.len()
            )
        } else {
            "0/0".to_string()
        };

        div()
            .id("chat-search-bar")
            .absolute()
            .top(px(10.))
            .right(px(16.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(t.surface)
            .shadow_md()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                this.close_find(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Up, _, cx| {
                this.step_match(false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Down, _, cx| {
                this.step_match(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Submit, _, cx| {
                this.step_match(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Newline, _, cx| {
                this.step_match(false, cx);
                cx.stop_propagation();
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                let no_non_shift =
                    !ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt;
                let no_mods = no_non_shift && !ks.modifiers.shift;
                if no_mods && ks.key == "escape" {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                } else if no_non_shift && ks.key == "enter" {
                    this.step_match(!ks.modifiers.shift, cx);
                    cx.stop_propagation();
                } else if no_mods && ks.key == "up" {
                    this.step_match(false, cx);
                    cx.stop_propagation();
                } else if no_mods && ks.key == "down" {
                    this.step_match(true, cx);
                    cx.stop_propagation();
                } else if aera_ui::is_primary_modifier_only(&ks.modifiers) && ks.key == "f" {
                    this.search.input.update(cx, |input, cx| {
                        input.select_all_text(cx);
                    });
                    cx.stop_propagation();
                } else if (aera_ui::is_primary_modifier(&ks.modifiers)
                    && !ks.modifiers.alt
                    && ks.key == "g")
                    || (no_non_shift && ks.key == "f3")
                {
                    this.step_match(!ks.modifiers.shift, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().w(px(190.)).min_w_0().child(self.search.input.clone()))
            .child(
                div()
                    .w(px(52.))
                    .text_size(aera_ui::rem_px(11.))
                    .text_color(t.muted)
                    .text_right()
                    .child(count_text),
            )
            .child(
                div()
                    .id("chat-search-prev")
                    .debug_selector(|| "chat-search-prev".to_string())
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(aera_ui::rem_px(12.))
                    .text_color(t.text)
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.step_match(false, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("↑"),
            )
            .child(
                div()
                    .id("chat-search-next")
                    .debug_selector(|| "chat-search-next".to_string())
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(aera_ui::rem_px(12.))
                    .text_color(t.text)
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.step_match(true, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("↓"),
            )
            .child(
                div()
                    .id("chat-search-close")
                    .debug_selector(|| "chat-search-close".to_string())
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(aera_ui::rem_px(12.))
                    .text_color(t.muted)
                    .hover(move |s| s.bg(hover_bg).text_color(text_fg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.close_find(window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("✕"),
            )
    }
}
