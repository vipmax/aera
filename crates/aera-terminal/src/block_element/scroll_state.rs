use super::{
    BlockFontMetrics, BlockRangesCache, FONT_SIZE, HeaderButtonKind, Instant, Rc, RefCell,
    TerminalBlock, TerminalInlineQuoteSlot, TerminalQuoteSelection, TerminalScrollAxis,
    TerminalSelection, TerminalSelectionMode, TerminalShapeCache, clamp_char_boundary,
    clamp_finite_f64, compute_block_ranges_with_metrics, line_y_offset_in_block_with_metrics,
    slot_y_offset_in_block_with_metrics,
};

/// A single case-insensitive search match inside a [`TerminalBlock`] line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSearchMatch {
    pub block_idx: usize,
    pub line_idx: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// Persistent virtual scroll & interaction state for the block terminal viewport.
#[derive(Debug)]
pub struct TerminalScrollState {
    pub current_scroll_y: f64,
    pub target_scroll_y: f64,
    pub current_scroll_x: f64,
    pub target_scroll_x: f64,
    pub max_line_width: f64,
    pub last_viewport_height: f64,
    pub scroll_to_bottom_pending: bool,
    pub stick_to_bottom: bool,
    pub last_event_time: Option<Instant>,
    pub last_frame_time: Option<Instant>,
    pub locked_scroll_axis: Option<TerminalScrollAxis>,
    pub is_dragging_scrollbar: bool,
    pub scrollbar_drag_offset_y: f64,
    pub is_hovering_scrollbar: bool,
    pub last_scroll_activity: Option<Instant>,
    pub hovered_button: Option<(u64, HeaderButtonKind)>,
    pub selection: Option<TerminalSelection>,
    pub selection_mode: TerminalSelectionMode,
    pub is_selecting: bool,
    pub output_selection_armed: bool,
    pub search_open: bool,
    pub search_query: String,
    pub search_matches: Vec<TerminalSearchMatch>,
    pub active_search_match: usize,
    pub shape_cache: Rc<RefCell<TerminalShapeCache>>,
    pub cached_ranges: BlockRangesCache,
    pub font_size: f32,
    pub font_weight: gpui::FontWeight,
}

impl Default for TerminalScrollState {
    fn default() -> Self {
        Self {
            current_scroll_y: 0.0,
            target_scroll_y: 0.0,
            current_scroll_x: 0.0,
            target_scroll_x: 0.0,
            max_line_width: 0.0,
            last_viewport_height: 400.0,
            scroll_to_bottom_pending: false,
            stick_to_bottom: true,
            last_event_time: None,
            last_frame_time: None,
            locked_scroll_axis: None,
            is_dragging_scrollbar: false,
            scrollbar_drag_offset_y: 0.0,
            is_hovering_scrollbar: false,
            last_scroll_activity: None,
            hovered_button: None,
            selection: None,
            selection_mode: TerminalSelectionMode::Char,
            is_selecting: false,
            output_selection_armed: false,
            search_open: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            active_search_match: 0,
            shape_cache: Rc::new(RefCell::new(TerminalShapeCache::new())),
            cached_ranges: BlockRangesCache::default(),
            font_size: FONT_SIZE,
            font_weight: gpui::FontWeight::NORMAL,
        }
    }
}

impl TerminalScrollState {
    #[must_use]
    pub fn metrics(&self) -> BlockFontMetrics {
        BlockFontMetrics::from_font(self.font_size, self.font_weight)
    }
    pub fn scroll_to_bottom(&mut self) {
        self.scroll_to_bottom_pending = true;
        self.stick_to_bottom = true;
    }

    pub fn scroll_to_bottom_if_sticky(&mut self) {
        if self.stick_to_bottom {
            self.scroll_to_bottom_pending = true;
        }
    }

    pub fn reset_scroll(&mut self) {
        self.current_scroll_y = 0.0;
        self.target_scroll_y = 0.0;
        self.current_scroll_x = 0.0;
        self.target_scroll_x = 0.0;
        self.max_line_width = 0.0;
        self.scroll_to_bottom_pending = false;
        self.stick_to_bottom = true;
        self.search_matches.clear();
        if self.search_matches.capacity() > 1024 {
            self.search_matches.shrink_to(0);
        }
        self.active_search_match = 0;
        self.clear_selection();
    }

    pub fn update_search_matches(&mut self, blocks: &[TerminalBlock]) {
        self.search_matches.clear();
        let query = self.search_query.trim();
        if query.is_empty() {
            self.active_search_match = 0;
            return;
        }
        let query_lower = query.to_lowercase();
        let query_chars: Vec<char> = if query_lower.is_ascii() {
            Vec::new()
        } else {
            query_lower.chars().collect()
        };

        for (b_idx, block) in blocks.iter().enumerate() {
            if block.is_collapsed {
                continue;
            }
            for (l_idx, line) in block.lines.iter().enumerate() {
                aera_text::find_case_insensitive_ranges(
                    &line.raw_text,
                    &query_lower,
                    &query_chars,
                    |range| {
                        self.search_matches.push(TerminalSearchMatch {
                            block_idx: b_idx,
                            line_idx: l_idx,
                            start_col: range.start,
                            end_col: range.end,
                        });
                    },
                );
            }
        }
        if self.search_matches.is_empty() || self.active_search_match >= self.search_matches.len() {
            self.active_search_match = 0;
        }
    }

    pub fn scroll_to_line(&mut self, block_idx: usize, line_idx: usize, blocks: &[TerminalBlock]) {
        self.scroll_to_line_with_slots(block_idx, line_idx, blocks, &[]);
    }

    pub fn scroll_to_line_with_slots(
        &mut self,
        block_idx: usize,
        line_idx: usize,
        blocks: &[TerminalBlock],
        slots: &[TerminalInlineQuoteSlot],
    ) {
        let metrics = self.metrics();
        let (ranges, total_h) = compute_block_ranges_with_metrics(blocks, slots, metrics);
        let Some(range) = ranges.get(block_idx) else {
            return;
        };
        let Some(block) = blocks.get(block_idx) else {
            return;
        };
        let line_y =
            range.y_start + line_y_offset_in_block_with_metrics(block, line_idx, slots, metrics);
        let max_scroll = if total_h.is_finite() && self.last_viewport_height.is_finite() {
            (total_h - self.last_viewport_height).max(0.0)
        } else {
            0.0
        };
        let centered = clamp_finite_f64(line_y - self.last_viewport_height * 0.4, 0.0, max_scroll);
        self.target_scroll_y = centered;
        self.current_scroll_y = centered;
        self.stick_to_bottom = centered >= max_scroll - 2.0;
    }

    pub fn ensure_slot_visible(
        &mut self,
        slot_id: u64,
        blocks: &[TerminalBlock],
        slots: &[TerminalInlineQuoteSlot],
    ) {
        if self.last_viewport_height <= 0.0 {
            return;
        }
        let metrics = self.metrics();
        let Some(slot_index) = slots.iter().position(|s| s.block.id == slot_id) else {
            return;
        };
        let slot = &slots[slot_index];
        let Some(block_idx) = blocks.iter().position(|b| b.id == slot.block.block_id) else {
            return;
        };
        let block = &blocks[block_idx];
        let Some(y_rel) = slot_y_offset_in_block_with_metrics(block, slot_index, slots, metrics)
        else {
            return;
        };
        let (ranges, total_h) = compute_block_ranges_with_metrics(blocks, slots, metrics);
        let Some(range) = ranges.get(block_idx) else {
            return;
        };
        let slot_top = range.y_start + y_rel;
        let slot_bottom =
            slot_top + slot.block.height_in_lines.max(1) as f64 * f64::from(metrics.line_height);
        let vp_h = self.last_viewport_height;
        let max_scroll = if total_h.is_finite() && vp_h.is_finite() {
            (total_h - vp_h).max(0.0)
        } else {
            0.0
        };
        let top_clearance = f64::from(metrics.header_height);
        let mut next_scroll = clamp_finite_f64(self.current_scroll_y, 0.0, max_scroll);
        if slot_top < next_scroll + top_clearance {
            next_scroll = (slot_top - top_clearance).max(0.0);
        } else if slot_bottom > next_scroll + vp_h {
            next_scroll = (slot_bottom - vp_h).min(max_scroll);
        }
        if (next_scroll - self.current_scroll_y).abs() > 0.5
            || slot_bottom > self.current_scroll_y + vp_h
        {
            self.current_scroll_y = next_scroll;
            self.target_scroll_y = next_scroll;
            self.last_frame_time = None;
            self.scroll_to_bottom_pending = false;
            self.stick_to_bottom = next_scroll >= max_scroll - 2.0;
        }
    }

    pub fn next_search_match(&mut self, blocks: &[TerminalBlock]) {
        if self.search_matches.is_empty() {
            return;
        }
        self.active_search_match = (self.active_search_match + 1) % self.search_matches.len();
        let m = self.search_matches[self.active_search_match];
        self.scroll_to_line(m.block_idx, m.line_idx, blocks);
    }

    pub fn prev_search_match(&mut self, blocks: &[TerminalBlock]) {
        if self.search_matches.is_empty() {
            return;
        }
        self.active_search_match = if self.active_search_match == 0 {
            self.search_matches.len() - 1
        } else {
            self.active_search_match - 1
        };
        let m = self.search_matches[self.active_search_match];
        self.scroll_to_line(m.block_idx, m.line_idx, blocks);
    }

    pub fn close_search(&mut self) {
        self.search_open = false;
        self.search_query.clear();
        self.search_matches.clear();
        if self.search_matches.capacity() > 1024 {
            self.search_matches.shrink_to(0);
        }
        self.active_search_match = 0;
    }

    pub fn has_non_empty_selection(&self) -> bool {
        self.selection.is_some_and(|s| !s.is_empty())
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.is_selecting = false;
        self.output_selection_armed = false;
    }

    pub fn extract_quote_selection(
        &self,
        blocks: &[TerminalBlock],
    ) -> Option<TerminalQuoteSelection> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.range();
        if start.block_idx >= blocks.len() {
            return None;
        }
        let end_block = end.block_idx.min(blocks.len().saturating_sub(1));

        let mut first_pos: Option<(usize, usize)> = None;
        let mut last_pos: Option<(usize, usize)> = None;
        let mut context_lines: Vec<&str> = Vec::new();
        let mut selected_buf = String::new();
        let mut first_line = true;

        for (b_idx, block) in blocks
            .iter()
            .enumerate()
            .take(end_block + 1)
            .skip(start.block_idx)
        {
            if block.is_collapsed || block.lines.is_empty() {
                continue;
            }
            let l_start = if b_idx == start.block_idx {
                start.line_idx.min(block.lines.len() - 1)
            } else {
                0
            };
            let l_end = if b_idx == end.block_idx {
                end.line_idx.min(block.lines.len() - 1)
            } else {
                block.lines.len() - 1
            };
            for (l_idx, line) in block.lines.iter().enumerate().take(l_end + 1).skip(l_start) {
                if first_pos.is_none() {
                    first_pos = Some((b_idx, l_idx));
                }
                last_pos = Some((b_idx, l_idx));
                context_lines.push(line.raw_text.as_str());

                if !first_line {
                    selected_buf.push('\n');
                }
                first_line = false;
                let text = &line.raw_text;
                let from = if b_idx == start.block_idx && l_idx == start.line_idx {
                    clamp_char_boundary(text, start.col)
                } else {
                    0
                };
                let to = if b_idx == end.block_idx && l_idx == end.line_idx {
                    clamp_char_boundary(text, end.col)
                } else {
                    text.len()
                };
                if from <= to && to <= text.len() {
                    selected_buf.push_str(&text[from..to]);
                }
            }
        }

        if selected_buf.trim().is_empty() {
            return None;
        }
        let ((sb_idx, sl_idx), (eb_idx, el_idx)) = (first_pos?, last_pos?);
        let s_block = blocks.get(sb_idx)?;
        let e_block = blocks.get(eb_idx)?;
        let s_line = s_block.lines.get(sl_idx)?;
        let e_line = e_block.lines.get(el_idx)?;

        let start_col = if sb_idx == start.block_idx && sl_idx == start.line_idx {
            clamp_char_boundary(&s_line.raw_text, start.col)
        } else {
            0
        };
        let end_col = if eb_idx == end.block_idx && el_idx == end.line_idx {
            clamp_char_boundary(&e_line.raw_text, end.col)
        } else {
            e_line.raw_text.len()
        };

        let command = if e_block.command.trim().is_empty() {
            e_block.header_display_command()
        } else {
            e_block.command.clone()
        };
        let working_directory = e_block.working_directory.to_string_lossy().into_owned();

        Some(TerminalQuoteSelection {
            start_block_id: s_block.id,
            start_line_idx: sl_idx,
            start_col,
            end_block_id: e_block.id,
            end_line_idx: el_idx,
            end_col,
            command,
            working_directory,
            selected_text: selected_buf,
            context_text: context_lines.join("\n"),
        })
    }

    pub fn selected_text(&self, blocks: &[TerminalBlock]) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.range();
        if start.block_idx >= blocks.len() {
            return None;
        }
        let end_block = end.block_idx.min(blocks.len().saturating_sub(1));
        let mut out = String::new();
        let mut first_line = true;

        for (b_idx, block) in blocks
            .iter()
            .enumerate()
            .take(end_block + 1)
            .skip(start.block_idx)
        {
            if block.is_collapsed || block.lines.is_empty() {
                continue;
            }
            let l_start = if b_idx == start.block_idx {
                start.line_idx.min(block.lines.len() - 1)
            } else {
                0
            };
            let l_end = if b_idx == end.block_idx {
                end.line_idx.min(block.lines.len() - 1)
            } else {
                block.lines.len() - 1
            };
            for (l_idx, line) in block.lines.iter().enumerate().take(l_end + 1).skip(l_start) {
                if !first_line {
                    out.push('\n');
                }
                first_line = false;
                let text = &line.raw_text;
                let from = if b_idx == start.block_idx && l_idx == start.line_idx {
                    clamp_char_boundary(text, start.col)
                } else {
                    0
                };
                let to = if b_idx == end.block_idx && l_idx == end.line_idx {
                    clamp_char_boundary(text, end.col)
                } else {
                    text.len()
                };
                if from <= to && to <= text.len() {
                    out.push_str(&text[from..to]);
                }
            }
        }

        if out.is_empty() { None } else { Some(out) }
    }
}
