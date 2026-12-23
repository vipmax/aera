use super::*;

impl MultiBufferView {
    pub fn reset_cursor_blink(&mut self) {
        self.cursor_visible = true;
        self.last_cursor_activity = Instant::now();
    }

    /// Expands an excerpt via clicking a gutter expand button on `line_idx`.
    pub fn expand_from_gutter(
        &mut self,
        line_idx: usize,
        expand_info: ExpandInfo,
        is_up_half: bool,
        full_expand: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if line_idx >= self.display_map.total_display_lines() {
            return false;
        }
        let original_screen_y = self.display_map.y_for_line(
            line_idx,
            self.theme.line_height,
            self.theme.header_height(),
        ) - self.current_scroll_y;
        let line_h = f64::from(self.theme.line_height);
        let is_line_visible = original_screen_y > -line_h
            && (self.last_viewport_height <= 0.0 || original_screen_y < self.last_viewport_height);
        let scroll_anchor = is_line_visible
            .then(|| self.display_map.code_line_anchor(line_idx))
            .flatten();

        self.apply_expand(
            scroll_anchor,
            original_screen_y,
            move |mb| {
                if full_expand {
                    mb.expand_excerpt_all(expand_info.excerpt_index);
                } else {
                    match expand_info.direction {
                        ExpandDirection::Up => {
                            mb.expand_excerpt(expand_info.excerpt_index, 5, 0);
                        }
                        ExpandDirection::Down => {
                            mb.expand_excerpt(expand_info.excerpt_index, 0, 5);
                        }
                        ExpandDirection::UpAndDown => {
                            if is_up_half {
                                mb.expand_excerpt(expand_info.excerpt_index, 5, 0);
                            } else {
                                mb.expand_excerpt(expand_info.excerpt_index, 0, 5);
                            }
                        }
                    }
                }
            },
            cx,
        )
    }

    pub(super) fn apply_expand(
        &mut self,
        scroll_anchor: Option<CodeLineAnchor>,
        original_screen_y: f64,
        mutate_mb: impl FnOnce(&mut MultiBuffer),
        cx: &mut Context<Self>,
    ) -> bool {
        let saved_anchor = self.selection.and_then(|sel| {
            self.display_map
                .code_line_anchor(sel.anchor.row)
                .map(|code| (code, sel.anchor.col))
        });
        let saved_head = self.selection.and_then(|sel| {
            self.display_map
                .code_line_anchor(sel.head.row)
                .map(|code| (code, sel.head.col))
        });

        #[allow(clippy::items_after_statements)]
        struct SavedQuoteAnchors {
            block_anchor: Option<CodeLineAnchor>,
            start_anchor: Option<CodeLineAnchor>,
            end_anchor: Option<CodeLineAnchor>,
        }
        let viewport_scroll_anchor = self.capture_scroll_anchor_for_view();
        let old_dm = self.display_map.clone();
        let saved_quotes: Vec<SavedQuoteAnchors> = self
            .inline_quote_slots
            .iter()
            .map(|slot| {
                let anchor_for = |ex_idx: usize, off: usize| {
                    old_dm
                        .display_line_for_code_anchor(ex_idx, off)
                        .and_then(|r| old_dm.code_line_anchor(r))
                };
                SavedQuoteAnchors {
                    block_anchor: anchor_for(
                        slot.block.excerpt_index,
                        slot.block.after_code_offset,
                    ),
                    start_anchor: anchor_for(
                        slot.highlight.start_excerpt_index,
                        slot.highlight.start_code_offset,
                    ),
                    end_anchor: anchor_for(
                        slot.highlight.end_excerpt_index,
                        slot.highlight.end_code_offset,
                    ),
                }
            })
            .collect();

        let old_version = self.display_map.multi_buffer.version;
        let mut mb = (*self.display_map.multi_buffer).clone();
        mutate_mb(&mut mb);
        if mb.version == old_version {
            return false;
        }

        let show_headers = self.display_map.show_headers;
        let base_dm = DisplayMap::from_shared_with_options(Arc::new(mb), Vec::new(), show_headers);

        let mut remapped_quotes = Vec::new();
        if !self.inline_quote_slots.is_empty() {
            for (slot, anchors) in self.inline_quote_slots.iter_mut().zip(saved_quotes) {
                let mut changed = false;
                if let Some(ref b_anchor) = anchors.block_anchor
                    && let Some((_, b_ex, b_off)) = base_dm.resolve_code_line_anchor(b_anchor)
                    && (slot.block.excerpt_index != b_ex || slot.block.after_code_offset != b_off)
                {
                    slot.block.excerpt_index = b_ex;
                    slot.block.after_code_offset = b_off;
                    changed = true;
                }
                if let Some(ref s_anchor) = anchors.start_anchor
                    && let Some((_, s_ex, s_off)) = base_dm.resolve_code_line_anchor(s_anchor)
                {
                    let max_col = base_dm
                        .code_text_for_anchor(s_ex, s_off)
                        .map_or(0, str::len);
                    let next_col = slot.highlight.start_col.min(max_col);
                    if slot.highlight.start_excerpt_index != s_ex
                        || slot.highlight.start_code_offset != s_off
                        || slot.highlight.start_col != next_col
                    {
                        slot.highlight.start_excerpt_index = s_ex;
                        slot.highlight.start_code_offset = s_off;
                        slot.highlight.start_col = next_col;
                        changed = true;
                    }
                }
                if let Some(ref e_anchor) = anchors.end_anchor
                    && let Some((_, e_ex, e_off)) = base_dm.resolve_code_line_anchor(e_anchor)
                {
                    let max_col = base_dm
                        .code_text_for_anchor(e_ex, e_off)
                        .map_or(0, str::len);
                    let next_col = slot.highlight.end_col.min(max_col);
                    if slot.highlight.end_excerpt_index != e_ex
                        || slot.highlight.end_code_offset != e_off
                        || slot.highlight.end_col != next_col
                    {
                        slot.highlight.end_excerpt_index = e_ex;
                        slot.highlight.end_code_offset = e_off;
                        slot.highlight.end_col = next_col;
                        changed = true;
                    }
                }
                if changed {
                    remapped_quotes.push(RemappedInlineQuoteSlot {
                        block_id: slot.block.id,
                        start_excerpt_index: slot.highlight.start_excerpt_index,
                        start_code_offset: slot.highlight.start_code_offset,
                        start_col: slot.highlight.start_col,
                        end_excerpt_index: slot.highlight.end_excerpt_index,
                        end_code_offset: slot.highlight.end_code_offset,
                        end_col: slot.highlight.end_col,
                        start_lineno: base_dm.line_number_for_code_anchor(
                            slot.highlight.start_excerpt_index,
                            slot.highlight.start_code_offset,
                        ),
                        end_lineno: base_dm.line_number_for_code_anchor(
                            slot.highlight.end_excerpt_index,
                            slot.highlight.end_code_offset,
                        ),
                    });
                }
            }
        }

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = if blocks.is_empty() {
            Arc::new(base_dm)
        } else {
            Arc::new(base_dm.with_inline_blocks(blocks))
        };
        self.cache.borrow_mut().clear();
        self.hovered_expand_line = None;

        if self.selection.is_some() {
            let resolve_pt = |saved: Option<(CodeLineAnchor, usize)>| {
                let (anchor, col) = saved?;
                let (row, _, _) = self.display_map.resolve_code_line_anchor(&anchor)?;
                let text = self.code_line_text(row).unwrap_or("");
                Some(DisplayPoint::new(row, clamp_char_boundary(text, col)))
            };
            self.selection = match (resolve_pt(saved_anchor), resolve_pt(saved_head)) {
                (Some(a), Some(h)) => Some(Selection { anchor: a, head: h }),
                (_, Some(h)) => Some(Selection::caret(h)),
                (Some(a), _) => Some(Selection::caret(a)),
                (None, None) => None,
            };
        }

        if let Some(code_anchor) = scroll_anchor
            && let Some((row, _, _)) = self.display_map.resolve_code_line_anchor(&code_anchor)
        {
            let header_h = self.theme.header_height();
            let abs_y = self
                .display_map
                .y_for_line(row, self.theme.line_height, header_h);
            let total_h = self
                .display_map
                .total_height(self.theme.line_height, header_h);
            let max_scroll = if self.last_viewport_height > 0.0 {
                (total_h - self.last_viewport_height).max(0.0)
            } else {
                total_h.max(0.0)
            };
            let pending_delta =
                if self.target_scroll_y.is_finite() && self.current_scroll_y.is_finite() {
                    self.target_scroll_y - self.current_scroll_y
                } else {
                    0.0
                };
            let next_scroll = clamp_finite_f64(abs_y - original_screen_y, 0.0, max_scroll);
            self.current_scroll_y = next_scroll;
            self.target_scroll_y = clamp_finite_f64(next_scroll + pending_delta, 0.0, max_scroll);
            self.last_frame_time = None;
        } else {
            self.apply_scroll_anchor_restore(viewport_scroll_anchor.as_ref());
        }

        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        if !remapped_quotes.is_empty() {
            cx.emit(MultiBufferEvent::InlineQuoteSlotsRemapped(remapped_quotes));
        }
        cx.emit(MultiBufferEvent::ExcerptExpanded);
        cx.notify();
        true
    }

    pub fn toggle_collapse(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        if excerpt_idx >= self.display_map.multi_buffer.excerpts.len() {
            return;
        }
        let mut mb = (*self.display_map.multi_buffer).clone();
        mb.toggle_collapse(excerpt_idx);
        let dm = Arc::new(DisplayMap::from_shared_with_options(
            Arc::new(mb),
            Vec::new(),
            self.display_map.show_headers,
        ));
        self.set_display_map_preserving_quotes(dm, cx);
        cx.emit(MultiBufferEvent::ExcerptExpanded);
    }

    pub fn are_all_collapsed(&self) -> bool {
        let excerpts = &self.display_map.multi_buffer.excerpts;
        !excerpts.is_empty() && excerpts.iter().all(|ex| ex.is_collapsed)
    }

    pub fn toggle_collapse_all(&mut self, cx: &mut Context<Self>) {
        if self.display_map.multi_buffer.excerpts.is_empty() {
            return;
        }
        let mut mb = (*self.display_map.multi_buffer).clone();
        if self.are_all_collapsed() {
            mb.expand_all();
        } else {
            mb.collapse_all();
        }
        let dm = Arc::new(DisplayMap::from_shared_with_options(
            Arc::new(mb),
            Vec::new(),
            self.display_map.show_headers,
        ));
        self.set_display_map_preserving_quotes(dm, cx);
        cx.emit(MultiBufferEvent::ExcerptExpanded);
    }

    pub fn scroll_to_file_line(&mut self, file_path: &str, line: usize, cx: &mut Context<Self>) {
        for (excerpt_idx, ex) in self.display_map.multi_buffer.excerpts.iter().enumerate() {
            if ex.file_path.as_ref() != file_path {
                continue;
            }
            if let Some(loc) = self.display_map.excerpt_locations.get(excerpt_idx) {
                for row in loc.display_range.clone() {
                    if let Some(ResolvedDisplayLine::Code {
                        new_lineno,
                        old_lineno,
                        ..
                    }) = self.display_map.resolve_display_line(row)
                        && (new_lineno == Some(line) || old_lineno == Some(line))
                    {
                        self.ensure_display_line_visible(row);
                        cx.notify();
                        return;
                    }
                }
            }
        }
        if let Some(excerpt_idx) = self
            .display_map
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == file_path)
        {
            self.scroll_to_excerpt(excerpt_idx, cx);
        }
    }

    pub fn scroll_to_excerpt(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        if let Some(loc) = self.display_map.excerpt_locations.get(excerpt_idx) {
            self.pending_reveal_row = None;
            let target = self.display_map.y_for_line(
                loc.display_range.start,
                self.theme.line_height,
                self.theme.header_height(),
            );
            self.target_scroll_y = target;
            self.current_scroll_y = target;
            self.last_frame_time = None;
            self.last_scroll_activity = Some(Instant::now());
            cx.notify();
        }
    }

    pub fn ensure_cursor_visible(&mut self) {
        let Some(sel) = self.selection else {
            return;
        };
        if self.last_viewport_height <= 0.0 {
            return;
        }
        let line_h = f64::from(self.theme.line_height);
        let header_h = self.theme.header_height();
        let total_h = self
            .display_map
            .total_height(self.theme.line_height, header_h)
            .max(1.0);
        let max_scroll = (total_h - self.last_viewport_height).max(0.0);

        let cursor_top =
            self.display_map
                .y_for_line(sel.head.row, self.theme.line_height, header_h);
        let cursor_bottom = cursor_top + line_h;

        // Leave clearance for the sticky header when scrolling up
        let top_clearance = if sel.head.row > 0 {
            f64::from(header_h)
        } else {
            0.0
        };
        let mut next_scroll = self.current_scroll_y;
        if cursor_top < next_scroll + top_clearance {
            next_scroll = (cursor_top - top_clearance).max(0.0);
        } else if cursor_bottom > next_scroll + self.last_viewport_height {
            next_scroll = (cursor_bottom - self.last_viewport_height).min(max_scroll);
        }

        if (next_scroll - self.current_scroll_y).abs() > 0.5 {
            self.current_scroll_y = next_scroll;
            self.target_scroll_y = next_scroll;
            self.last_frame_time = None;
            self.last_scroll_activity = Some(Instant::now());
        }
    }

    pub(super) fn set_cursor(&mut self, point: DisplayPoint, extend: bool, clear_goal: bool) {
        if clear_goal {
            self.goal_char_col = None;
        }
        self.selection = Some(match (extend, self.selection) {
            (true, Some(prev)) => Selection {
                anchor: prev.anchor,
                head: point,
            },
            _ => Selection::caret(point),
        });
        self.ensure_cursor_visible();
        self.reset_cursor_blink();
    }

    pub(super) fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let Some(first_row) = self.first_code_line() else {
            return;
        };
        let Some(last_row) = self.last_code_line() else {
            return;
        };
        let last_len = self.code_line_text(last_row).map_or(0, str::len);
        self.selection = Some(Selection {
            anchor: DisplayPoint::new(first_row, 0),
            head: DisplayPoint::new(last_row, last_len),
        });
        self.goal_char_col = None;
        cx.notify();
    }

    pub(super) fn move_left_impl(&mut self, extend: bool, cx: &mut Context<Self>) {
        if !extend
            && let Some(sel) = self.selection
            && !sel.is_empty()
        {
            let (start, _) = sel.range();
            self.set_cursor(start, false, true);
            cx.notify();
            return;
        }
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        let next = if col > 0 {
            DisplayPoint::new(head.row, prev_char_boundary(text, col))
        } else if let Some(prev_row) = self.prev_code_line(head.row) {
            let prev_len = self.code_line_text(prev_row).map_or(0, str::len);
            DisplayPoint::new(prev_row, prev_len)
        } else {
            DisplayPoint::new(head.row, 0)
        };
        self.set_cursor(next, extend, true);
        cx.notify();
    }

    pub(super) fn move_right_impl(&mut self, extend: bool, cx: &mut Context<Self>) {
        if !extend
            && let Some(sel) = self.selection
            && !sel.is_empty()
        {
            let (_, end) = sel.range();
            self.set_cursor(end, false, true);
            cx.notify();
            return;
        }
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        let next = if col < text.len() {
            DisplayPoint::new(head.row, next_char_boundary(text, col))
        } else if let Some(next_row) = self.next_code_line(head.row) {
            DisplayPoint::new(next_row, 0)
        } else {
            DisplayPoint::new(head.row, text.len())
        };
        self.set_cursor(next, extend, true);
        cx.notify();
    }

    pub(super) fn move_vertical_impl(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(cur_text) = self.code_line_text(head.row) else {
            return;
        };
        let cur_len = cur_text.len();
        let cur_char_col = byte_to_char_col(cur_text, head.col);
        let goal = *self.goal_char_col.get_or_insert(cur_char_col);

        let target_row = if down {
            self.next_code_line(head.row)
        } else {
            self.prev_code_line(head.row)
        };

        let next = if let Some(row) = target_row {
            let target_text = self.code_line_text(row).unwrap_or("");
            DisplayPoint::new(row, char_col_to_byte(target_text, goal))
        } else if down {
            DisplayPoint::new(head.row, cur_len)
        } else {
            DisplayPoint::new(head.row, 0)
        };

        self.set_cursor(next, extend, false);
        cx.notify();
    }

    pub(super) fn move_word_impl(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        let next = if forward {
            if col < text.len() {
                DisplayPoint::new(head.row, next_word_boundary(text, col))
            } else if let Some(next_row) = self.next_code_line(head.row) {
                DisplayPoint::new(next_row, 0)
            } else {
                head
            }
        } else if col > 0 {
            DisplayPoint::new(head.row, prev_word_boundary(text, col))
        } else if let Some(prev_row) = self.prev_code_line(head.row) {
            let prev_len = self.code_line_text(prev_row).map_or(0, str::len);
            DisplayPoint::new(prev_row, prev_len)
        } else {
            head
        };
        self.set_cursor(next, extend, true);
        cx.notify();
    }

    pub(super) fn move_line_edge_impl(
        &mut self,
        to_end: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = if to_end { text.len() } else { 0 };
        self.set_cursor(DisplayPoint::new(head.row, col), extend, true);
        cx.notify();
    }

    pub(super) fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_left_impl(false, cx);
    }
    pub(super) fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_right_impl(false, cx);
    }
    pub(super) fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(false, false, cx);
    }
    pub(super) fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(true, false, cx);
    }
    pub(super) fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_left_impl(true, cx);
    }
    pub(super) fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_right_impl(true, cx);
    }
    pub(super) fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(false, true, cx);
    }
    pub(super) fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(true, true, cx);
    }
    pub(super) fn move_to_prev_word(
        &mut self,
        _: &MoveToPrevWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(false, false, cx);
    }
    pub(super) fn move_to_next_word(
        &mut self,
        _: &MoveToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(true, false, cx);
    }
    pub(super) fn select_to_prev_word(
        &mut self,
        _: &SelectToPrevWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(false, true, cx);
    }
    pub(super) fn select_to_next_word(
        &mut self,
        _: &SelectToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(true, true, cx);
    }
    pub(super) fn move_to_line_start(
        &mut self,
        _: &MoveToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(false, false, cx);
    }
    pub(super) fn move_to_line_end(
        &mut self,
        _: &MoveToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(true, false, cx);
    }
    pub(super) fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(false, true, cx);
    }
    pub(super) fn select_to_line_end(
        &mut self,
        _: &SelectToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(true, true, cx);
    }

    pub(super) fn move_doc_edge_impl(
        &mut self,
        to_end: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let target = if to_end {
            let Some(row) = self.last_code_line() else {
                return;
            };
            let len = self.code_line_text(row).map_or(0, str::len);
            DisplayPoint::new(row, len)
        } else {
            let Some(row) = self.first_code_line() else {
                return;
            };
            DisplayPoint::new(row, 0)
        };
        self.set_cursor(target, extend, true);
        cx.notify();
    }

    fn page_step_lines(&self) -> usize {
        let line_h = f64::from(self.theme.line_height).max(1.0);
        if self.last_viewport_height.is_finite() && self.last_viewport_height > 0.0 {
            ((self.last_viewport_height / line_h).floor() as usize).max(1)
        } else {
            20
        }
    }

    pub(super) fn move_page_impl(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(cur_text) = self.code_line_text(head.row) else {
            return;
        };
        let cur_len = cur_text.len();
        let cur_char_col = byte_to_char_col(cur_text, head.col);
        let goal = *self.goal_char_col.get_or_insert(cur_char_col);
        let steps = self.page_step_lines();
        let mut row = head.row;
        for _ in 0..steps {
            let next_row = if down {
                self.next_code_line(row)
            } else {
                self.prev_code_line(row)
            };
            let Some(next_row) = next_row else {
                break;
            };
            row = next_row;
        }
        let target = if row == head.row {
            let col = if down { cur_len } else { 0 };
            DisplayPoint::new(row, col)
        } else {
            let target_text = self.code_line_text(row).unwrap_or("");
            DisplayPoint::new(row, char_col_to_byte(target_text, goal))
        };
        self.set_cursor(target, extend, false);
        cx.notify();
    }

    pub(super) fn move_to_doc_start(
        &mut self,
        _: &MoveToDocStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(false, false, cx);
    }
    pub(super) fn move_to_doc_end(
        &mut self,
        _: &MoveToDocEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(true, false, cx);
    }
    pub(super) fn select_to_doc_start(
        &mut self,
        _: &SelectToDocStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(false, true, cx);
    }
    pub(super) fn select_to_doc_end(
        &mut self,
        _: &SelectToDocEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(true, true, cx);
    }
    pub(super) fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_page_impl(false, false, cx);
    }
    pub(super) fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_page_impl(true, false, cx);
    }
    pub(super) fn select_page_up(
        &mut self,
        _: &SelectPageUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_page_impl(false, true, cx);
    }
    pub(super) fn select_page_down(
        &mut self,
        _: &SelectPageDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_page_impl(true, true, cx);
    }

    pub(super) fn scroll_to_current_match(&mut self) {
        let Some(ref results) = self.search.results else {
            return;
        };
        let Some(idx) = results.current else {
            return;
        };
        let Some(&m) = results.matches.get(idx) else {
            return;
        };
        self.selection = Some(Selection::caret(DisplayPoint::new(m.row, m.start_col)));
        self.ensure_cursor_visible();
        self.reset_cursor_blink();
    }
}
