use super::*;

impl MultiBufferView {
    pub(super) fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = true;
        self.search.show_bar = true;
        if let Some(sel) = self.selection
            && !sel.is_empty()
        {
            let (start, end) = sel.range();
            if start.row == end.row {
                let text = self.selected_text();
                if !text.is_empty() && !text.contains('\n') {
                    self.search.push_undo();
                    self.search.query = text;
                }
            }
        }
        self.search.cursor = self.search.query.len();
        self.search.anchor = if self.search.query.is_empty() {
            None
        } else {
            Some(0)
        };
        self.recompute_search_matches(true);
        self.reset_cursor_blink();
        window.focus(&self.search_focus_handle, cx);
        cx.notify();
    }

    pub(super) fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step_match(true, cx);
    }

    pub(super) fn find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.step_match(false, cx);
    }

    pub fn set_external_search_results(
        &mut self,
        matches: Vec<SearchMatch>,
        jump_to_first: bool,
        cx: &mut Context<Self>,
    ) {
        let matches = if !self.inline_quote_slots.is_empty() && !matches.is_empty() {
            let base_dm = self.display_map.with_inline_blocks(Vec::new());
            matches
                .into_iter()
                .filter_map(|m| {
                    let (ex_idx, code_off) = base_dm.code_anchor_for_display_line(m.row)?;
                    let row = self
                        .display_map
                        .display_line_for_code_anchor(ex_idx, code_off)?;
                    Some(SearchMatch {
                        row,
                        start_col: m.start_col,
                        end_col: m.end_col,
                    })
                })
                .collect()
        } else {
            matches
        };
        self.search.open = !matches.is_empty();
        self.search.show_bar = false;
        if matches.is_empty() {
            self.search.results = None;
        } else {
            self.search.results = Some(SearchResults {
                matches: Arc::from(matches),
                current: Some(0),
            });
            if jump_to_first {
                self.scroll_to_current_match();
            }
        }
        cx.notify();
    }

    pub fn step_search_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.step_match(forward, cx);
    }

    pub fn search_match_status(&self) -> (usize, Option<usize>) {
        match self.search.results {
            Some(ref r) => (r.matches.len(), r.current),
            None => (0, None),
        }
    }

    pub(super) fn recompute_search_matches(&mut self, jump_to_nearest: bool) {
        self.search.results = None;
        if self.search.query.is_empty() {
            return;
        }
        let query_lower = self.search.query.to_lowercase();
        let query_is_ascii = query_lower.is_ascii();
        let query_chars: Vec<char> = if query_is_ascii {
            Vec::new()
        } else {
            query_lower.chars().collect()
        };
        let mut found = Vec::new();
        let total = self.display_map.total_display_lines();
        for row in 0..total {
            if let Some(ResolvedDisplayLine::Code { text, .. }) =
                self.display_map.resolve_display_line(row)
            {
                find_case_insensitive_ascii_or_utf8(
                    text,
                    &query_lower,
                    &query_chars,
                    row,
                    &mut found,
                );
            }
        }
        if found.is_empty() {
            return;
        }
        let anchor_row = if jump_to_nearest {
            Some(self.selection.map_or_else(
                || {
                    self.display_map.line_at_y(
                        self.current_scroll_y,
                        self.theme.line_height,
                        self.theme.header_height(),
                    )
                },
                |s| s.head.row,
            ))
        } else {
            None
        };
        let idx = anchor_row
            .and_then(|ar| found.iter().position(|m| m.row >= ar))
            .unwrap_or(0);
        self.search.results = Some(SearchResults {
            matches: Arc::from(found),
            current: Some(idx),
        });
        if jump_to_nearest {
            self.scroll_to_current_match();
        }
    }

    pub(super) fn handle_search_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = parse_search_command(&ev.keystroke) else {
            return;
        };

        let mut text_changed = false;
        match cmd {
            SearchCommand::Consume => {}
            SearchCommand::Close => self.close_find(window, cx),
            SearchCommand::Step { forward } => self.step_match(forward, cx),
            SearchCommand::Move {
                forward,
                unit,
                extend,
            } => {
                let target = match (forward, unit) {
                    (false, SearchMoveUnit::Line) => 0,
                    (true, SearchMoveUnit::Line) => self.search.query.len(),
                    (false, SearchMoveUnit::Word) => {
                        prev_word_boundary(&self.search.query, self.search.cursor)
                    }
                    (true, SearchMoveUnit::Word) => {
                        next_word_boundary(&self.search.query, self.search.cursor)
                    }
                    (false, SearchMoveUnit::Char) => {
                        if !extend && let Some(r) = self.search.selection_range() {
                            r.start
                        } else {
                            prev_char_boundary(&self.search.query, self.search.cursor)
                        }
                    }
                    (true, SearchMoveUnit::Char) => {
                        if !extend && let Some(r) = self.search.selection_range() {
                            r.end
                        } else {
                            next_char_boundary(&self.search.query, self.search.cursor)
                        }
                    }
                };
                self.search.move_cursor(target, extend);
                self.reset_cursor_blink();
                cx.notify();
            }
            SearchCommand::SelectAll => {
                self.search.anchor = Some(0);
                self.search.cursor = self.search.query.len();
                self.reset_cursor_blink();
                cx.notify();
            }
            SearchCommand::Copy => {
                if let Some(r) = self.search.selection_range() {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        ClipboardItem::new_string(self.search.query[r].to_string()),
                    );
                }
            }
            SearchCommand::Cut => {
                if let Some(r) = self.search.selection_range() {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        ClipboardItem::new_string(self.search.query[r].to_string()),
                    );
                    self.search.replace_selection_or_insert("");
                    text_changed = true;
                }
            }
            SearchCommand::Paste => {
                if let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|c| c.text())
                {
                    let clean: String = text.chars().filter(|&c| c != '\n' && c != '\r').collect();
                    if !clean.is_empty() {
                        self.search.replace_selection_or_insert(&clean);
                        text_changed = true;
                    }
                }
            }
            SearchCommand::Undo => {
                text_changed = self.search.apply_history(false);
            }
            SearchCommand::Redo => {
                text_changed = self.search.apply_history(true);
            }
            SearchCommand::Backspace(unit) => {
                text_changed = self.search.backspace(unit);
            }
            SearchCommand::Delete(unit) => {
                text_changed = self.search.delete_forward(unit);
            }
            SearchCommand::Insert(ch) => {
                self.search.replace_selection_or_insert(ch);
                text_changed = true;
            }
        }

        if text_changed {
            self.recompute_search_matches(true);
            self.reset_cursor_blink();
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn render_search_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = &self.theme;
        let count_text = if self.search.query.is_empty() {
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
        let is_placeholder = self.search.query.is_empty();
        let display_text: SharedString = if is_placeholder {
            "Find in diff...".into()
        } else {
            self.search.query.clone().into()
        };
        let text_color = if is_placeholder {
            theme.fg_muted
        } else {
            theme.fg_primary
        };
        let sel_range = self.search.selection_range();
        let cursor_pos = self.search.cursor.min(self.search.query.len());
        let search_focus_handle = self.search_focus_handle.clone();
        let search_focused = search_focus_handle.is_focused(window);
        let view_entity = cx.entity().clone();
        let show_cursor = search_focused && self.cursor_visible;
        let sel_bg = theme.selection_bg;
        let cursor_color = theme.cursor;
        let font_size = px(theme.font_size);
        let ui_font = aera_ui::monospace_font();

        let shaped_line = window.text_system().shape_line(
            display_text,
            font_size,
            &[TextRun {
                len: if is_placeholder {
                    "Find in diff...".len()
                } else {
                    self.search.query.len()
                },
                font: ui_font,
                color: text_color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        let bounds_cell = Rc::clone(&self.search.input_bounds);
        let shaped_cell = Rc::clone(&self.search.shaped);
        let shaped_for_paint = shaped_line.clone();
        *shaped_cell.borrow_mut() = Some(shaped_line);

        let input_canvas = canvas(
            move |bounds, _, _| {
                bounds_cell.set(bounds);
            },
            move |bounds: Bounds<_>, (), window, cx| {
                let line_h = bounds.size.height;
                let text_y = bounds.origin.y + ((line_h - px(16.0)) * 0.5).max(px(0.0));
                if let Some(ref r) = sel_range
                    && !is_placeholder
                {
                    let sx = bounds.origin.x + shaped_for_paint.x_for_index(r.start);
                    let ex = bounds.origin.x + shaped_for_paint.x_for_index(r.end);
                    let cs = sx.max(bounds.origin.x).min(bounds.right());
                    let ce = ex.max(bounds.origin.x).min(bounds.right());
                    if ce > cs {
                        window.paint_quad(fill(
                            Bounds::new(point(cs, text_y), size(ce - cs, px(16.0))),
                            sel_bg,
                        ));
                    }
                }
                let _ = shaped_for_paint.paint(
                    point(bounds.origin.x, text_y),
                    px(16.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                let cx_pos = if is_placeholder {
                    bounds.origin.x
                } else {
                    bounds.origin.x + shaped_for_paint.x_for_index(cursor_pos)
                };
                let caret_bounds =
                    Bounds::new(point(cx_pos, text_y + px(1.0)), size(px(1.5), px(14.0)));
                let caret_in_input = f32::from(bounds.origin.x).is_finite()
                    && f32::from(bounds.size.width).is_finite()
                    && f32::from(bounds.size.height).is_finite()
                    && bounds.size.width > px(0.0)
                    && bounds.size.height > px(0.0)
                    && cx_pos >= bounds.origin.x
                    && cx_pos <= bounds.right();
                let caret_in_mask = caret_in_input
                    && aera_ui::text_input::bounds_visible_in_mask(caret_bounds, window);
                if search_focus_handle.is_focused(window) && window.is_window_active() {
                    let (was_visible, has_task) = {
                        let v = view_entity.read(cx);
                        let was_visible = v.is_caret_painted_visible();
                        v.set_blink_visible(caret_in_mask);
                        (was_visible, v.has_blink_task())
                    };
                    if caret_in_mask {
                        if !was_visible || !has_task {
                            view_entity
                                .update(cx, |this, cx| this.resume_blink_from_paint(window, cx));
                        }
                    } else if has_task {
                        view_entity.update(cx, |this, _| this.pause_blink_if_active());
                    }
                }
                if show_cursor && caret_in_input {
                    window.paint_quad(fill(caret_bounds, cursor_color));
                }
            },
        )
        .w(px(170.))
        .h(px(22.));

        div()
            .id("multibuffer-search-bar")
            .track_focus(&self.search_focus_handle)
            .key_context("MultiBufferSearch")
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_prev))
            .on_key_down(cx.listener(Self::handle_search_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .top(px(8.))
            .right(px(14.))
            .h(px(30.))
            .px(px(10.))
            .rounded(px(8.))
            .bg(theme.bg_file_header)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("mb-search-input-area")
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            window.focus(&this.search_focus_handle, cx);
                            let col = this.search.col_for_x(ev.position.x);
                            if ev.click_count >= 3 {
                                this.search.anchor = Some(0);
                                this.search.cursor = this.search.query.len();
                                this.search.is_selecting = false;
                            } else if ev.click_count == 2 && !this.search.query.is_empty() {
                                let r = word_range_at(&this.search.query, col);
                                this.search.anchor = Some(r.start);
                                this.search.cursor = r.end;
                                this.search.is_selecting = false;
                            } else if ev.modifiers.shift {
                                if this.search.anchor.is_none() {
                                    this.search.anchor = Some(this.search.cursor);
                                }
                                this.search.cursor = col;
                                this.search.is_selecting = true;
                            } else {
                                this.search.anchor = Some(col);
                                this.search.cursor = col;
                                this.search.is_selecting = true;
                            }
                            this.reset_cursor_blink();
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if this.search.is_selecting {
                            let col = this.search.col_for_x(ev.position.x);
                            if col != this.search.cursor {
                                this.search.cursor = col;
                                this.reset_cursor_blink();
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, _| {
                            this.search.is_selecting = false;
                            if this.search.anchor == Some(this.search.cursor) {
                                this.search.anchor = None;
                            }
                        }),
                    )
                    .child(input_canvas),
            )
            .when(!count_text.is_empty(), |d| {
                d.child(
                    div()
                        .w(px(48.))
                        .flex()
                        .justify_end()
                        .flex_shrink_0()
                        .text_size(aera_ui::rem_px(11.))
                        .text_color(theme.fg_muted)
                        .child(count_text),
                )
            })
            .child(
                div()
                    .id("mb-search-prev")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .text_color(theme.fg_secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(false, cx)))
                    .child("↑"),
            )
            .child(
                div()
                    .id("mb-search-next")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .text_color(theme.fg_secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(true, cx)))
                    .child("↓"),
            )
            .child(
                div()
                    .id("mb-search-close")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .text_color(theme.fg_secondary)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_find(window, cx);
                    }))
                    .child("×"),
            )
    }
}
