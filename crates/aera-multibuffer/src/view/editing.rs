use super::*;

impl MultiBufferView {
    pub fn with_editable(mut self, editable: bool) -> Self {
        self.is_editable = editable;
        self
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.is_editable != editable {
            self.is_editable = editable;
            cx.notify();
        }
    }

    pub fn is_editing_enabled(&self) -> bool {
        self.is_editable
    }

    pub(super) fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.selection else {
            return;
        };
        if sel.is_empty() {
            return;
        }
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_string(text),
            );
        }
        if self.is_editing_enabled() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
        }
    }

    pub(super) fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(text) = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text())
        else {
            return;
        };
        if !text.is_empty() {
            self.insert_text_at_selection(&text, false, cx);
        }
    }

    pub(super) fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.delete_backward_char(cx);
    }

    pub(super) fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.delete_forward_char(cx);
    }

    pub(super) fn delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col > 0 {
            let prev = prev_word_boundary(text, col);
            self.replace_display_range(
                DisplayPoint::new(head.row, prev),
                DisplayPoint::new(head.row, col),
                "",
                false,
                cx,
            );
        } else {
            self.delete_backward_char(cx);
        }
    }

    pub(super) fn delete_word_forward(
        &mut self,
        _: &DeleteWordForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col < text.len() {
            let next = next_word_boundary(text, col);
            self.replace_display_range(
                DisplayPoint::new(head.row, col),
                DisplayPoint::new(head.row, next),
                "",
                false,
                cx,
            );
        } else {
            self.delete_forward_char(cx);
        }
    }

    pub(super) fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col > 0 {
            self.replace_display_range(
                DisplayPoint::new(head.row, 0),
                DisplayPoint::new(head.row, col),
                "",
                false,
                cx,
            );
        } else {
            self.delete_backward_char(cx);
        }
    }

    pub(super) fn delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col < text.len() {
            self.replace_display_range(
                DisplayPoint::new(head.row, col),
                DisplayPoint::new(head.row, text.len()),
                "",
                false,
                cx,
            );
        } else {
            self.delete_forward_char(cx);
        }
    }

    pub(super) fn insert_newline(
        &mut self,
        _: &InsertNewline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            if self.inline_quote_enabled
                && self.focus_handle.is_focused(window)
                && !self.is_selecting
                && !(self.search.open && self.search.show_bar)
                && self.emit_inline_quote_for_selection(String::new(), cx)
            {
                cx.stop_propagation();
            }
            return;
        }
        self.insert_text_at_selection(
            "
", false, cx,
        );
    }

    pub(super) fn insert_tab(&mut self, _: &InsertTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.insert_text_at_selection("    ", false, cx);
    }

    pub(super) fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_undo_redo(false, cx);
    }

    pub(super) fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_undo_redo(true, cx);
    }

    pub fn insert_text_at_selection(
        &mut self,
        text: &str,
        is_typing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_editing_enabled() {
            return false;
        }
        let Some(sel) = self.selection else {
            return false;
        };
        let (s, e) = sel.range();
        self.replace_display_range(s, e, text, is_typing, cx)
    }

    pub fn delete_backward_char(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            return self.replace_display_range(s, e, "", false, cx);
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return false;
        };
        let col = clamp_char_boundary(text, head.col);
        if col > 0 {
            let prev = prev_char_boundary(text, col);
            return self.replace_display_range(
                DisplayPoint::new(head.row, prev),
                DisplayPoint::new(head.row, col),
                "",
                false,
                cx,
            );
        }
        let Some(loc) = self.display_map.display_point_to_buffer(head.row, 0) else {
            return false;
        };
        if loc.is_deleted {
            return false;
        }
        let Some(buf) = self.display_map.multi_buffer.buffer(loc.buffer_id) else {
            return false;
        };
        let mut mb = (*self.display_map.multi_buffer).clone();
        let (target_buf_row, target_col) = if buf.is_full_file {
            if loc.point.row == 0 {
                return false;
            }
            (loc.point.row, loc.point.col)
        } else {
            if !mb.promote_buffer_to_full_file(loc.buffer_id) {
                return false;
            }
            let promoted_dm = self.display_map.rebuild_for_edited_buffer(
                Arc::new(mb),
                loc.buffer_id,
                self.display_map.inline_blocks.as_ref().clone(),
            );
            let Some(promoted_loc) = promoted_dm.display_point_to_buffer(head.row, 0) else {
                return false;
            };
            mb = Arc::unwrap_or_clone(promoted_dm.multi_buffer);
            if promoted_loc.is_deleted || promoted_loc.point.row == 0 {
                return false;
            }
            (promoted_loc.point.row, promoted_loc.point.col)
        };
        let Some(prev_len) = mb
            .buffer(loc.buffer_id)
            .and_then(|b| b.line(target_buf_row - 1))
            .map(str::len)
        else {
            return false;
        };
        self.apply_buffer_edit_on_mb(
            mb,
            loc.buffer_id,
            BufferPoint::new(target_buf_row - 1, prev_len),
            BufferPoint::new(target_buf_row, target_col),
            "",
            false,
            cx,
        )
    }

    pub fn delete_forward_char(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            return self.replace_display_range(s, e, "", false, cx);
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return false;
        };
        let col = clamp_char_boundary(text, head.col);
        if col < text.len() {
            let next = next_char_boundary(text, col);
            return self.replace_display_range(
                DisplayPoint::new(head.row, col),
                DisplayPoint::new(head.row, next),
                "",
                false,
                cx,
            );
        }
        let Some(loc) = self.display_map.display_point_to_buffer(head.row, col) else {
            return false;
        };
        if loc.is_deleted {
            return false;
        }
        let Some(buf) = self.display_map.multi_buffer.buffer(loc.buffer_id) else {
            return false;
        };
        let mut mb = (*self.display_map.multi_buffer).clone();
        let (target_buf_row, target_col) = if buf.is_full_file {
            (loc.point.row, loc.point.col)
        } else {
            if !mb.promote_buffer_to_full_file(loc.buffer_id) {
                return false;
            }
            let promoted_dm = self.display_map.rebuild_for_edited_buffer(
                Arc::new(mb),
                loc.buffer_id,
                self.display_map.inline_blocks.as_ref().clone(),
            );
            let Some(promoted_loc) = promoted_dm.display_point_to_buffer(head.row, col) else {
                return false;
            };
            mb = Arc::unwrap_or_clone(promoted_dm.multi_buffer);
            if promoted_loc.is_deleted {
                return false;
            }
            (promoted_loc.point.row, promoted_loc.point.col)
        };
        let total_rows = mb
            .buffer(loc.buffer_id)
            .map_or(0, super::super::multibuffer::buffer::Buffer::line_count);
        if target_buf_row + 1 >= total_rows {
            return false;
        }
        self.apply_buffer_edit_on_mb(
            mb,
            loc.buffer_id,
            BufferPoint::new(target_buf_row, target_col),
            BufferPoint::new(target_buf_row + 1, 0),
            "",
            false,
            cx,
        )
    }

    pub(super) fn replace_display_range(
        &mut self,
        start: DisplayPoint,
        end: DisplayPoint,
        replacement: &str,
        is_typing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_editing_enabled() || self.display_map.multi_buffer.excerpts.is_empty() {
            return false;
        }
        let (s, e) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if self.display_map.range_has_deleted_lines(s.row, e.row) {
            return false;
        }

        let Some(loc_s) = self.display_map.display_point_to_buffer(s.row, s.col) else {
            return false;
        };
        let Some(loc_e) = self.display_map.display_point_to_buffer(e.row, e.col) else {
            return false;
        };
        if loc_s.is_deleted || loc_e.is_deleted || loc_s.buffer_id != loc_e.buffer_id {
            return false;
        }

        let mut mb = (*self.display_map.multi_buffer).clone();
        let buffer_id = loc_s.buffer_id;
        let is_full = mb.buffer(buffer_id).is_some_and(|b| b.is_full_file);
        let (buf_start, buf_end) = if is_full {
            (loc_s.point, loc_e.point)
        } else {
            if !mb.promote_buffer_to_full_file(buffer_id) {
                return false;
            }
            let promoted_dm = self.display_map.rebuild_for_edited_buffer(
                Arc::new(mb),
                buffer_id,
                self.display_map.inline_blocks.as_ref().clone(),
            );
            let Some(ps) = promoted_dm.display_point_to_buffer(s.row, s.col) else {
                return false;
            };
            let Some(pe) = promoted_dm.display_point_to_buffer(e.row, e.col) else {
                return false;
            };
            mb = Arc::unwrap_or_clone(promoted_dm.multi_buffer);
            if ps.is_deleted || pe.is_deleted || ps.buffer_id != pe.buffer_id {
                return false;
            }
            (ps.point, pe.point)
        };

        self.apply_buffer_edit_on_mb(
            mb,
            buffer_id,
            buf_start,
            buf_end,
            replacement,
            is_typing,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_buffer_edit_on_mb(
        &mut self,
        mut mb: MultiBuffer,
        buffer_id: crate::multibuffer::BufferId,
        buf_start: BufferPoint,
        buf_end: BufferPoint,
        replacement: &str,
        is_typing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let sel_before = self.selection;
        let cursor_before_mb = sel_before.and_then(|s| {
            self.display_map
                .display_point_to_mb_point(s.head.row, s.head.col)
        });
        let anchor_before_mb = sel_before.and_then(|s| {
            (!s.is_empty())
                .then(|| {
                    self.display_map
                        .display_point_to_mb_point(s.anchor.row, s.anchor.col)
                })
                .flatten()
        });

        let Some(edit) = mb.replace_buffer_range(buffer_id, buf_start, buf_end, replacement) else {
            return false;
        };
        let next_buf_cursor = edit.range.end;
        let edited_paths = mb
            .buffer(edit.buffer_id)
            .map_or_default(|b| vec![b.file_path.to_string()]);

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        let mut dm =
            self.display_map
                .rebuild_for_edited_buffer(Arc::new(mb), edit.buffer_id, blocks);

        let next_disp_pt = dm
            .buffer_point_to_display(edit.buffer_id, next_buf_cursor)
            .map(|(r, c)| DisplayPoint::new(r, c))
            .or_else(|| self.first_code_line().map(|r| DisplayPoint::new(r, 0)));
        let cursor_after_mb =
            next_disp_pt.and_then(|pt| dm.display_point_to_mb_point(pt.row, pt.col));

        let mut tx = EditTransaction::new(vec![edit]);
        tx.cursor_before = cursor_before_mb;
        tx.anchor_before = anchor_before_mb;
        tx.cursor_after = cursor_after_mb;
        tx.anchor_after = None;
        tx.is_typing = is_typing;
        Arc::make_mut(&mut dm.multi_buffer).undo_manager.push(tx);

        let dirty_files = dm.multi_buffer.dirty_file_paths();
        self.display_map = Arc::new(dm);
        self.cache.borrow_mut().clear();
        if let Some(pt) = next_disp_pt {
            self.selection = Some(Selection::caret(pt));
            self.goal_char_col = None;
            self.ensure_cursor_visible();
            self.reset_cursor_blink();
        }
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.emit(MultiBufferEvent::Edited {
            dirty_files,
            edited_paths,
        });
        cx.notify();
        true
    }

    pub fn apply_undo_redo(&mut self, is_redo: bool, cx: &mut Context<Self>) -> bool {
        if !self.is_editing_enabled() {
            return false;
        }
        let mut mb = (*self.display_map.multi_buffer).clone();
        let tx = if is_redo { mb.redo() } else { mb.undo() };
        let Some(tx) = tx else {
            return false;
        };

        let mut edited_paths = Vec::new();
        let mut single_buffer_id: Option<crate::multibuffer::BufferId> = None;
        let mut multi_buffer_touched = false;
        for edit in &tx.edits {
            match single_buffer_id {
                None => single_buffer_id = Some(edit.buffer_id),
                Some(prev) if prev != edit.buffer_id => multi_buffer_touched = true,
                _ => {}
            }
            if let Some(buf) = mb.buffer(edit.buffer_id)
                && !edited_paths.iter().any(|p| p == buf.file_path.as_ref())
            {
                edited_paths.push(buf.file_path.to_string());
            }
        }

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        let dm = Arc::new(match (single_buffer_id, multi_buffer_touched) {
            (Some(buf_id), false) => {
                self.display_map
                    .rebuild_for_edited_buffer(Arc::new(mb), buf_id, blocks)
            }
            _ => DisplayMap::from_shared_with_options(
                Arc::new(mb),
                blocks,
                self.display_map.show_headers,
            ),
        });

        let restored_sel = if is_redo {
            let head = tx
                .cursor_after
                .and_then(|pt| dm.mb_point_to_display_point(pt))
                .or_else(|| {
                    tx.edits
                        .last()
                        .and_then(|e| dm.buffer_point_to_display(e.buffer_id, e.range.end))
                });
            let anchor = tx
                .anchor_after
                .and_then(|pt| dm.mb_point_to_display_point(pt));
            head.map(|(hr, hc)| {
                let hp = DisplayPoint::new(hr, hc);
                match anchor {
                    Some((ar, ac)) => Selection {
                        anchor: DisplayPoint::new(ar, ac),
                        head: hp,
                    },
                    None => Selection::caret(hp),
                }
            })
        } else {
            let head = tx
                .cursor_before
                .and_then(|pt| dm.mb_point_to_display_point(pt))
                .or_else(|| {
                    tx.edits.first().and_then(|e| {
                        let pt = e.old_range.as_ref().map_or(e.range.start, |r| r.start);
                        dm.buffer_point_to_display(e.buffer_id, pt)
                    })
                });
            let anchor = tx
                .anchor_before
                .and_then(|pt| dm.mb_point_to_display_point(pt));
            head.map(|(hr, hc)| {
                let hp = DisplayPoint::new(hr, hc);
                match anchor {
                    Some((ar, ac)) => Selection {
                        anchor: DisplayPoint::new(ar, ac),
                        head: hp,
                    },
                    None => Selection::caret(hp),
                }
            })
        };

        let dirty_files = dm.multi_buffer.dirty_file_paths();
        self.display_map = dm;
        self.cache.borrow_mut().clear();
        if let Some(sel) = restored_sel {
            self.selection = Some(sel);
            self.goal_char_col = None;
            self.ensure_cursor_visible();
            self.reset_cursor_blink();
        }
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.emit(MultiBufferEvent::Edited {
            dirty_files,
            edited_paths,
        });
        cx.notify();
        true
    }
}
