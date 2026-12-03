use super::*;

impl MultiBufferView {
    pub fn with_inline_quote_enabled(mut self, enabled: bool) -> Self {
        self.inline_quote_enabled = enabled;
        self
    }

    pub fn set_inline_quote_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.inline_quote_enabled != enabled {
            self.inline_quote_enabled = enabled;
            cx.notify();
        }
    }

    pub fn inline_quote_total_lines(&self) -> usize {
        self.inline_quote_slots
            .iter()
            .map(|s| s.block.height_in_lines.max(1))
            .sum()
    }

    pub fn inline_quote_slot_height(&self, block_id: u64) -> Option<usize> {
        self.inline_quote_slots
            .iter()
            .find(|s| s.block.id == block_id)
            .map(|s| s.block.height_in_lines.max(1))
    }

    pub fn find_inline_quote_slot(
        &self,
        start_excerpt_index: usize,
        start_code_offset: usize,
        start_col: usize,
        end_excerpt_index: usize,
        end_code_offset: usize,
        end_col: usize,
    ) -> Option<u64> {
        self.inline_quote_slots
            .iter()
            .find(|s| {
                s.highlight.start_excerpt_index == start_excerpt_index
                    && s.highlight.start_code_offset == start_code_offset
                    && s.highlight.start_col == start_col
                    && s.highlight.end_excerpt_index == end_excerpt_index
                    && s.highlight.end_code_offset == end_code_offset
                    && s.highlight.end_col == end_col
            })
            .map(|s| s.block.id)
    }

    pub fn insert_inline_quote_slot(&mut self, slot: InlineQuoteSlot, cx: &mut Context<Self>) {
        let block_id = slot.block.id;
        self.selection = None;
        self.is_selecting = false;
        self.goal_char_col = None;
        if let Some(existing) = self
            .inline_quote_slots
            .iter_mut()
            .find(|s| s.block.id == block_id)
        {
            *existing = slot;
        } else {
            self.inline_quote_slots.push(slot);
        }
        self.rebuild_display_map_for_inline_blocks();
        if let Some(range) = self.display_map.inline_block_display_range(block_id) {
            self.ensure_display_line_visible(range.end.saturating_sub(1));
        }
        cx.notify();
    }

    pub fn set_inline_quote_height(
        &mut self,
        block_id: u64,
        height_in_lines: usize,
        cx: &mut Context<Self>,
    ) {
        let clamped = height_in_lines.max(1);
        let Some(slot) = self
            .inline_quote_slots
            .iter_mut()
            .find(|s| s.block.id == block_id)
        else {
            return;
        };
        if slot.block.height_in_lines == clamped {
            return;
        }
        let grew = clamped > slot.block.height_in_lines;
        slot.block.height_in_lines = clamped;
        self.rebuild_display_map_for_inline_blocks();
        if grew && let Some(range) = self.display_map.inline_block_display_range(block_id) {
            self.ensure_display_line_visible(range.end.saturating_sub(1));
        }
        cx.notify();
    }

    pub fn remove_inline_quote_slot(&mut self, block_id: u64, cx: &mut Context<Self>) {
        let before = self.inline_quote_slots.len();
        self.inline_quote_slots.retain(|s| s.block.id != block_id);
        if self.inline_quote_slots.len() != before {
            self.rebuild_display_map_for_inline_blocks();
            cx.notify();
        }
    }

    pub fn clear_inline_quote_slots(&mut self, cx: &mut Context<Self>) {
        if self.inline_quote_slots.is_empty() {
            return;
        }
        self.inline_quote_slots.clear();
        self.rebuild_display_map_for_inline_blocks();
        cx.notify();
    }

    pub(super) fn set_display_map_preserving_quotes(
        &mut self,
        display_map: Arc<DisplayMap>,
        cx: &mut Context<Self>,
    ) {
        let scroll_anchor = self.capture_scroll_anchor_for_view();
        let saved_sel = self.capture_selection_points();
        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = if blocks.is_empty() {
            display_map
        } else {
            Arc::new(display_map.with_inline_blocks(blocks))
        };
        self.cache.borrow_mut().clear();
        self.hovered_close_file = None;
        self.hovered_preview_file = None;
        self.hovered_expand_line = None;
        if self.selection.is_some() {
            self.selection = self.restore_selection_points(saved_sel);
            if self.selection.is_none() {
                self.is_selecting = false;
                self.goal_char_col = None;
            }
        }
        self.apply_scroll_anchor_restore(scroll_anchor.as_ref());
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.notify();
    }
}
