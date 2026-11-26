use super::display_line::{
    CodeLineInfo, DisplayLine, ExcerptHeaderInfo, FoldGapInfo, InlineQuoteBlock, InlineQuoteInfo,
};
use crate::multibuffer::{DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer, MultiBufferRow};
use std::ops::Range;
use std::sync::Arc;

/// Range index representing an excerpt inside the virtual display space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcerptSliceRange {
    pub display_range: Range<usize>,
    pub code_range: Range<usize>,
    pub excerpt_index: usize,
    pub is_file_start: bool,
    pub is_collapsed: bool,
    pub top_hidden: usize,
    pub bottom_hidden: usize,
    pub has_header: bool,
    pub has_top_gap: bool,
    pub has_bottom_gap: bool,
    pub code_line_count: usize,
    pub inline_line_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayLineItem {
    pub display_line_index: usize,
    pub multi_buffer_row: Option<MultiBufferRow>,
    pub line: DisplayLine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedDisplayLine<'a> {
    Header {
        file_path: &'a str,
        file_status: FileDiffStatus,
        additions: usize,
        deletions: usize,
        is_collapsed: bool,
    },
    FoldGap {
        hidden_count: usize,
    },
    Code {
        diff_kind: DiffLineKind,
        text: &'a str,
        old_lineno: Option<usize>,
        new_lineno: Option<usize>,
        word_diff_ranges: &'a [Range<usize>],
        language: &'static str,
    },
    InlineQuote {
        block_id: u64,
        excerpt_index: usize,
        line_in_block: usize,
        total_lines: usize,
    },
}

enum BodySlot {
    Code(usize),
    InlineQuote {
        block_id: u64,
        line_in_block: usize,
        total_lines: usize,
    },
}

/// Transforms logical [`MultiBuffer`] rows into visual [`DisplayLine`]s using a virtual range index.
#[derive(Debug, Clone)]
pub struct DisplayMap {
    pub multi_buffer: Arc<MultiBuffer>,
    pub excerpt_locations: Arc<Vec<ExcerptSliceRange>>,
    pub header_display_lines: Arc<Vec<usize>>,
    pub inline_blocks: Arc<Vec<InlineQuoteBlock>>,
    pub show_headers: bool,
}

impl DisplayMap {
    pub fn new(multi_buffer: MultiBuffer) -> Self {
        Self::from_shared_with_options(Arc::new(multi_buffer), Vec::new(), true)
    }

    pub fn from_shared(multi_buffer: Arc<MultiBuffer>) -> Self {
        Self::from_shared_with_options(multi_buffer, Vec::new(), true)
    }

    pub fn new_headless(multi_buffer: MultiBuffer) -> Self {
        Self::from_shared_with_options(Arc::new(multi_buffer), Vec::new(), false)
    }

    pub fn from_shared_with_options(
        multi_buffer: Arc<MultiBuffer>,
        mut inline_blocks: Vec<InlineQuoteBlock>,
        show_headers: bool,
    ) -> Self {
        for b in &mut inline_blocks {
            b.height_in_lines = b.height_in_lines.max(1);
        }
        inline_blocks.sort_by_key(|b| (b.excerpt_index, b.after_code_offset, b.id));
        let locations = Self::build_locations_inner(&multi_buffer, &inline_blocks, show_headers);
        let header_display_lines = Self::collect_header_lines(&locations);
        Self {
            multi_buffer,
            excerpt_locations: Arc::new(locations),
            header_display_lines: Arc::new(header_display_lines),
            inline_blocks: Arc::new(inline_blocks),
            show_headers,
        }
    }

    pub fn with_inline_blocks(&self, inline_blocks: Vec<InlineQuoteBlock>) -> Self {
        Self::from_shared_with_options(self.multi_buffer.clone(), inline_blocks, self.show_headers)
    }

    fn blocks_for_excerpt_slice(
        inline_blocks: &[InlineQuoteBlock],
        excerpt_index: usize,
    ) -> &[InlineQuoteBlock] {
        if inline_blocks.is_empty() {
            return &[];
        }
        let start = inline_blocks.partition_point(|b| b.excerpt_index < excerpt_index);
        let end = inline_blocks.partition_point(|b| b.excerpt_index <= excerpt_index);
        &inline_blocks[start..end]
    }

    fn resolve_body_rel(
        blocks: &[InlineQuoteBlock],
        code_count: usize,
        rel_idx: usize,
    ) -> Option<BodySlot> {
        let mut prev_inline = 0usize;
        for b in blocks {
            if b.after_code_offset >= code_count {
                break;
            }
            let h = b.height_in_lines.max(1);
            let block_start = b.after_code_offset + 1 + prev_inline;
            if rel_idx < block_start {
                return Some(BodySlot::Code(rel_idx - prev_inline));
            }
            let block_end = block_start + h;
            if rel_idx < block_end {
                return Some(BodySlot::InlineQuote {
                    block_id: b.id,
                    line_in_block: rel_idx - block_start,
                    total_lines: h,
                });
            }
            prev_inline += h;
        }
        let code_offset = rel_idx.checked_sub(prev_inline)?;
        (code_offset < code_count).then_some(BodySlot::Code(code_offset))
    }

    fn collect_header_lines(locations: &[ExcerptSliceRange]) -> Vec<usize> {
        locations
            .iter()
            .filter(|loc| loc.has_header)
            .map(|loc| loc.display_range.start)
            .collect()
    }

    pub fn is_header_line(&self, line_idx: usize) -> bool {
        self.header_display_lines.binary_search(&line_idx).is_ok()
    }

    pub fn height_for_line(&self, line_idx: usize, line_height: f32, header_height: f32) -> f32 {
        if self.is_header_line(line_idx) {
            header_height
        } else {
            line_height
        }
    }

    pub fn y_for_line(&self, line_idx: usize, line_height: f32, header_height: f32) -> f64 {
        let headers_before = self.header_display_lines.partition_point(|&h| h < line_idx);
        let extra = f64::from((header_height - line_height).max(0.0));
        line_idx as f64 * f64::from(line_height) + headers_before as f64 * extra
    }

    pub fn total_height(&self, line_height: f32, header_height: f32) -> f64 {
        self.y_for_line(self.total_display_lines(), line_height, header_height)
    }

    pub fn line_at_y(&self, y: f64, line_height: f32, header_height: f32) -> usize {
        let total = self.total_display_lines();
        if total == 0 || y <= 0.0 {
            return 0;
        }
        let mut lo = 0usize;
        let mut hi = total;
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if self.y_for_line(mid, line_height, header_height) <= y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo.min(total - 1)
    }

    pub fn total_display_lines(&self) -> usize {
        self.excerpt_locations
            .last()
            .map_or(0, |loc| loc.display_range.end)
    }

    pub fn excerpt_code_line_count(&self, excerpt_index: usize) -> usize {
        let Some(excerpt) = self.multi_buffer.excerpts.get(excerpt_index) else {
            return 0;
        };
        if let Some(ref hunk) = excerpt.hunk {
            hunk.lines.len()
        } else {
            excerpt.buffer_range.len()
        }
    }

    pub fn code_text_for_anchor(&self, excerpt_index: usize, code_offset: usize) -> Option<&str> {
        let excerpt = self.multi_buffer.excerpts.get(excerpt_index)?;
        if let Some(ref hunk) = excerpt.hunk {
            hunk.lines.get(code_offset).map(|hl| hl.text.as_str())
        } else {
            let buffer = self.multi_buffer.buffer(excerpt.buffer_id)?;
            let buf_row = excerpt.buffer_range.start + code_offset;
            (buf_row < excerpt.buffer_range.end)
                .then(|| buffer.line(buf_row))
                .flatten()
        }
    }

    pub fn total_code_lines(&self) -> usize {
        self.excerpt_locations
            .last()
            .map_or(0, |loc| loc.code_range.end)
    }

    /// Rebuilds the prefix-sum virtual range index across excerpts in `O(Excerpts)`.
    pub fn build_locations(multi_buffer: &MultiBuffer) -> Vec<ExcerptSliceRange> {
        Self::build_locations_inner(multi_buffer, &[], true)
    }

    fn build_locations_inner(
        multi_buffer: &MultiBuffer,
        inline_blocks: &[InlineQuoteBlock],
        show_headers: bool,
    ) -> Vec<ExcerptSliceRange> {
        let mut locations = Vec::with_capacity(multi_buffer.excerpts.len());
        let mut running_display_idx = 0;
        let mut running_mb_row = 0;
        let valid_excerpts: Vec<(usize, &Excerpt)> = multi_buffer
            .excerpts
            .iter()
            .enumerate()
            .filter(|(_, ex)| multi_buffer.buffer(ex.buffer_id).is_some())
            .collect();
        let total_valid = valid_excerpts.len();

        for (pos, &(excerpt_idx, excerpt)) in valid_excerpts.iter().enumerate() {
            let is_first_excerpt_of_file = excerpt.is_file_start
                || pos == 0
                || valid_excerpts[pos - 1].1.file_path != excerpt.file_path;

            let is_last_excerpt_of_file = (pos + 1 == total_valid)
                || valid_excerpts[pos + 1].1.file_path != excerpt.file_path;

            let top_hidden = 0;

            let bottom_hidden = if is_last_excerpt_of_file {
                0
            } else {
                let next_excerpt = valid_excerpts[pos + 1].1;
                next_excerpt
                    .buffer_range
                    .start
                    .saturating_sub(excerpt.buffer_range.end)
            };

            let has_header = show_headers && is_first_excerpt_of_file;
            let has_top_gap = false;
            let has_bottom_gap = !excerpt.is_collapsed
                && !is_last_excerpt_of_file
                && (excerpt.hunk.is_some() || bottom_hidden > 0);

            let code_count = if excerpt.is_collapsed {
                0
            } else if let Some(ref hunk) = excerpt.hunk {
                hunk.lines.len()
            } else {
                excerpt.buffer_range.len()
            };

            let inline_line_count: usize = if excerpt.is_collapsed || code_count == 0 {
                0
            } else {
                Self::blocks_for_excerpt_slice(inline_blocks, excerpt_idx)
                    .iter()
                    .filter(|b| b.after_code_offset < code_count)
                    .map(|b| b.height_in_lines.max(1))
                    .sum()
            };

            let total_display_count = usize::from(has_header)
                + usize::from(has_top_gap)
                + code_count
                + inline_line_count
                + usize::from(has_bottom_gap);

            let display_range = running_display_idx..(running_display_idx + total_display_count);
            let code_range = running_mb_row..(running_mb_row + code_count);

            locations.push(ExcerptSliceRange {
                display_range,
                code_range,
                excerpt_index: excerpt_idx,
                is_file_start: is_first_excerpt_of_file,
                is_collapsed: excerpt.is_collapsed,
                top_hidden,
                bottom_hidden,
                has_header,
                has_top_gap,
                has_bottom_gap,
                code_line_count: code_count,
                inline_line_count,
            });

            running_display_idx += total_display_count;
            running_mb_row += code_count;
        }

        locations
    }

    /// Binary search to find which excerpt slice contains the given display line index.
    pub fn excerpt_index_for_display_line(&self, line_idx: usize) -> Option<usize> {
        if self.excerpt_locations.is_empty() {
            return None;
        }
        let mut low = 0;
        let mut high = self.excerpt_locations.len() - 1;
        while low <= high {
            let mid = (low + high) / 2;
            let range = &self.excerpt_locations[mid].display_range;
            if line_idx < range.start {
                if mid == 0 {
                    break;
                }
                high = mid - 1;
            } else if line_idx >= range.end {
                low = mid + 1;
            } else {
                return Some(mid);
            }
        }
        None
    }

    pub fn code_anchor_for_display_line(&self, line_idx: usize) -> Option<(usize, usize)> {
        let loc_idx = self.excerpt_index_for_display_line(line_idx)?;
        let loc = &self.excerpt_locations[loc_idx];
        if loc.is_collapsed || loc.code_line_count == 0 {
            return None;
        }
        let body_start =
            loc.display_range.start + usize::from(loc.has_header) + usize::from(loc.has_top_gap);
        let body_len = loc.code_line_count + loc.inline_line_count;
        if line_idx < body_start || line_idx >= body_start + body_len {
            return None;
        }
        let blocks = Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);
        match Self::resolve_body_rel(blocks, loc.code_line_count, line_idx - body_start)? {
            BodySlot::Code(offset) => Some((loc.excerpt_index, offset)),
            BodySlot::InlineQuote { .. } => None,
        }
    }

    pub fn display_line_for_code_anchor(
        &self,
        excerpt_index: usize,
        code_offset: usize,
    ) -> Option<usize> {
        let loc = self
            .excerpt_locations
            .iter()
            .find(|l| l.excerpt_index == excerpt_index)?;
        if loc.is_collapsed || code_offset >= loc.code_line_count {
            return None;
        }
        let body_start =
            loc.display_range.start + usize::from(loc.has_header) + usize::from(loc.has_top_gap);
        let extra: usize = Self::blocks_for_excerpt_slice(&self.inline_blocks, excerpt_index)
            .iter()
            .filter(|b| b.after_code_offset < code_offset)
            .map(|b| b.height_in_lines.max(1))
            .sum();
        Some(body_start + code_offset + extra)
    }

    pub fn inline_block_display_range(&self, block_id: u64) -> Option<Range<usize>> {
        let target = self.inline_blocks.iter().find(|b| b.id == block_id)?;
        let loc = self
            .excerpt_locations
            .iter()
            .find(|l| l.excerpt_index == target.excerpt_index)?;
        if loc.is_collapsed || target.after_code_offset >= loc.code_line_count {
            return None;
        }
        let body_start =
            loc.display_range.start + usize::from(loc.has_header) + usize::from(loc.has_top_gap);
        let blocks = Self::blocks_for_excerpt_slice(&self.inline_blocks, target.excerpt_index);
        let mut prev_inline = 0usize;
        for b in blocks {
            if b.after_code_offset >= loc.code_line_count {
                break;
            }
            let h = b.height_in_lines.max(1);
            let block_start = body_start + b.after_code_offset + 1 + prev_inline;
            if b.id == block_id {
                return Some(block_start..(block_start + h));
            }
            prev_inline += h;
        }
        None
    }

    pub fn line_number_for_code_anchor(
        &self,
        excerpt_index: usize,
        code_offset: usize,
    ) -> Option<usize> {
        let excerpt = self.multi_buffer.excerpts.get(excerpt_index)?;
        if let Some(ref hunk) = excerpt.hunk {
            let hl = hunk.lines.get(code_offset)?;
            hl.new_lineno.or(hl.old_lineno)
        } else if code_offset < excerpt.buffer_range.len() {
            Some(excerpt.buffer_range.start + code_offset + 1)
        } else {
            None
        }
    }

    /// Zero-copy `O(1)` resolution of a single visual display line.
    pub fn resolve_display_line(&self, line_idx: usize) -> Option<ResolvedDisplayLine<'_>> {
        let loc_idx = self.excerpt_index_for_display_line(line_idx)?;
        let loc = &self.excerpt_locations[loc_idx];
        let excerpt = &self.multi_buffer.excerpts[loc.excerpt_index];
        let buffer = self.multi_buffer.buffer(excerpt.buffer_id)?;

        let mut cur = loc.display_range.start;
        if loc.has_header {
            if line_idx == cur {
                return Some(ResolvedDisplayLine::Header {
                    file_path: &excerpt.file_path,
                    file_status: excerpt.file_status,
                    additions: buffer.total_additions,
                    deletions: buffer.total_deletions,
                    is_collapsed: excerpt.is_collapsed,
                });
            }
            cur += 1;
        }

        if !loc.is_collapsed {
            if loc.has_top_gap {
                if line_idx == cur {
                    return Some(ResolvedDisplayLine::FoldGap {
                        hidden_count: loc.top_hidden,
                    });
                }
                cur += 1;
            }

            let body_len = loc.code_line_count + loc.inline_line_count;
            if body_len > 0 && line_idx >= cur && line_idx < (cur + body_len) {
                let rel_idx = line_idx - cur;
                let blocks =
                    Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);
                match Self::resolve_body_rel(blocks, loc.code_line_count, rel_idx)? {
                    BodySlot::InlineQuote {
                        block_id,
                        line_in_block,
                        total_lines,
                    } => {
                        return Some(ResolvedDisplayLine::InlineQuote {
                            block_id,
                            excerpt_index: loc.excerpt_index,
                            line_in_block,
                            total_lines,
                        });
                    }
                    BodySlot::Code(offset) => {
                        let (diff_kind, text, old_lineno, new_lineno, word_diff_ranges) =
                            if let Some(ref hunk) = excerpt.hunk {
                                if offset < hunk.lines.len() {
                                    let hl = &hunk.lines[offset];
                                    (
                                        hl.kind,
                                        hl.text.as_str(),
                                        hl.old_lineno,
                                        hl.new_lineno,
                                        hl.word_diff_ranges.as_deref().unwrap_or(&[]),
                                    )
                                } else {
                                    (DiffLineKind::Unchanged, "", None, None, &[][..])
                                }
                            } else {
                                let buf_row = excerpt.buffer_range.start + offset;
                                let line_text = buffer.line(buf_row).unwrap_or("");
                                (
                                    DiffLineKind::Unchanged,
                                    line_text,
                                    Some(buf_row + 1),
                                    Some(buf_row + 1),
                                    &[][..],
                                )
                            };
                        return Some(ResolvedDisplayLine::Code {
                            diff_kind,
                            text,
                            old_lineno,
                            new_lineno,
                            word_diff_ranges,
                            language: buffer.language,
                        });
                    }
                }
            }
            cur += body_len;

            if loc.has_bottom_gap && line_idx == cur {
                return Some(ResolvedDisplayLine::FoldGap {
                    hidden_count: loc.bottom_hidden,
                });
            }
        }

        None
    }

    /// Visits every `Code` display line in `start_row..=end_row` in `O(log E + K)` without
    /// per-line binary searches, skipping headers, fold gaps, inline quote rows, and collapsed excerpts.
    pub fn for_each_code_line(
        &self,
        start_row: usize,
        end_row: usize,
        mut f: impl FnMut(usize, &str),
    ) {
        if start_row > end_row || self.excerpt_locations.is_empty() {
            return;
        }
        let Some(start_loc_idx) = self.excerpt_index_for_display_line(start_row) else {
            return;
        };
        for loc in &self.excerpt_locations[start_loc_idx..] {
            if loc.display_range.start > end_row {
                break;
            }
            if loc.is_collapsed || loc.code_line_count == 0 {
                continue;
            }
            let excerpt = &self.multi_buffer.excerpts[loc.excerpt_index];
            let Some(buffer) = self.multi_buffer.buffer(excerpt.buffer_id) else {
                continue;
            };
            let body_start = loc.display_range.start
                + usize::from(loc.has_header)
                + usize::from(loc.has_top_gap);
            let body_end = body_start + loc.code_line_count + loc.inline_line_count;
            let from = start_row.max(body_start);
            let to = (end_row + 1).min(body_end);
            let blocks = Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);

            for row in from..to {
                let Some(BodySlot::Code(offset)) =
                    Self::resolve_body_rel(blocks, loc.code_line_count, row - body_start)
                else {
                    continue;
                };
                let text = if let Some(ref hunk) = excerpt.hunk {
                    hunk.lines.get(offset).map_or("", |hl| hl.text.as_str())
                } else {
                    buffer
                        .line(excerpt.buffer_range.start + offset)
                        .unwrap_or("")
                };
                f(row, text);
            }
        }
    }

    /// Returns only the visible lines falling within the requested display range.
    pub fn visible_lines(&self, range: Range<usize>) -> Vec<DisplayLineItem> {
        let total = self.total_display_lines();
        let clamped_start = range.start.min(total);
        let clamped_end = range.end.min(total);
        if clamped_start >= clamped_end {
            return Vec::new();
        }

        let Some(first_loc_idx) = self.excerpt_index_for_display_line(clamped_start) else {
            return Vec::new();
        };
        let last_loc_idx = self
            .excerpt_index_for_display_line(clamped_end - 1)
            .unwrap_or_else(|| self.excerpt_locations.len().saturating_sub(1));

        let mut items = Vec::with_capacity(clamped_end - clamped_start);
        for loc_idx in first_loc_idx..=last_loc_idx {
            if loc_idx >= self.excerpt_locations.len() {
                break;
            }
            let loc = &self.excerpt_locations[loc_idx];
            self.generate_visible_items_for_excerpt(loc, clamped_start..clamped_end, &mut items);
        }

        items
    }

    fn generate_visible_items_for_excerpt(
        &self,
        loc: &ExcerptSliceRange,
        requested_range: Range<usize>,
        items: &mut Vec<DisplayLineItem>,
    ) {
        let excerpt = &self.multi_buffer.excerpts[loc.excerpt_index];
        let Some(buffer) = self.multi_buffer.buffer(excerpt.buffer_id) else {
            return;
        };

        let mut cur_display_idx = loc.display_range.start;

        if loc.has_header {
            if requested_range.contains(&cur_display_idx) {
                let header = ExcerptHeaderInfo {
                    excerpt_index: loc.excerpt_index,
                    file_path: excerpt.file_path.clone(),
                    file_status: excerpt.file_status,
                    additions: buffer.total_additions,
                    deletions: buffer.total_deletions,
                    is_collapsed: excerpt.is_collapsed,
                };
                items.push(DisplayLineItem {
                    display_line_index: cur_display_idx,
                    multi_buffer_row: None,
                    line: DisplayLine::ExcerptHeader(header),
                });
            }
            cur_display_idx += 1;
        }

        if !loc.is_collapsed {
            if loc.has_top_gap {
                if requested_range.contains(&cur_display_idx) {
                    items.push(DisplayLineItem {
                        display_line_index: cur_display_idx,
                        multi_buffer_row: None,
                        line: DisplayLine::FoldGap(FoldGapInfo {
                            excerpt_index: loc.excerpt_index,
                            hidden_count: loc.top_hidden,
                            is_top: true,
                            is_bottom: false,
                        }),
                    });
                }
                cur_display_idx += 1;
            }

            let body_len = loc.code_line_count + loc.inline_line_count;
            if body_len > 0 {
                let body_start_idx = cur_display_idx;
                let start_rel = requested_range.start.saturating_sub(body_start_idx);
                let end_rel = (requested_range.end.saturating_sub(body_start_idx)).min(body_len);
                let blocks =
                    Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);

                for rel in start_rel..end_rel {
                    let line_display_idx = body_start_idx + rel;
                    let Some(slot) =
                        Self::resolve_body_rel(blocks, loc.code_line_count, rel)
                    else {
                        continue;
                    };
                    match slot {
                        BodySlot::InlineQuote {
                            block_id,
                            line_in_block,
                            total_lines,
                        } => {
                            items.push(DisplayLineItem {
                                display_line_index: line_display_idx,
                                multi_buffer_row: None,
                                line: DisplayLine::InlineQuote(InlineQuoteInfo {
                                    block_id,
                                    excerpt_index: loc.excerpt_index,
                                    line_in_block,
                                    total_lines,
                                }),
                            });
                        }
                        BodySlot::Code(offset) => {
                            let line_mb_row = loc.code_range.start + offset;
                            let (diff_kind, text, old_lineno, new_lineno, word_diff_ranges) =
                                if let Some(ref hunk) = excerpt.hunk {
                                    if offset < hunk.lines.len() {
                                        let hl = &hunk.lines[offset];
                                        (
                                            hl.kind,
                                            hl.text.clone(),
                                            hl.old_lineno,
                                            hl.new_lineno,
                                            hl.word_diff_ranges.clone(),
                                        )
                                    } else {
                                        (DiffLineKind::Unchanged, String::new(), None, None, None)
                                    }
                                } else {
                                    let buf_row = excerpt.buffer_range.start + offset;
                                    let line_text = buffer.line(buf_row).unwrap_or("").to_string();
                                    (
                                        DiffLineKind::Unchanged,
                                        line_text,
                                        Some(buf_row + 1),
                                        Some(buf_row + 1),
                                        None,
                                    )
                                };

                            items.push(DisplayLineItem {
                                display_line_index: line_display_idx,
                                multi_buffer_row: Some(line_mb_row),
                                line: DisplayLine::Code(CodeLineInfo {
                                    excerpt_index: loc.excerpt_index,
                                    multi_buffer_row: line_mb_row,
                                    buffer_row: excerpt.buffer_range.start + offset,
                                    display_line_index: line_display_idx,
                                    old_lineno,
                                    new_lineno,
                                    diff_kind,
                                    text,
                                    word_diff_ranges,
                                    language: buffer.language,
                                    can_expand_up: loc.top_hidden > 0,
                                    can_expand_down: loc.has_bottom_gap,
                                }),
                            });
                        }
                    }
                }
                cur_display_idx += body_len;
            }

            if loc.has_bottom_gap && requested_range.contains(&cur_display_idx) {
                items.push(DisplayLineItem {
                    display_line_index: cur_display_idx,
                    multi_buffer_row: None,
                    line: DisplayLine::FoldGap(FoldGapInfo {
                        excerpt_index: loc.excerpt_index,
                        hidden_count: loc.bottom_hidden,
                        is_top: false,
                        is_bottom: true,
                    }),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus};

    #[test]
    fn test_display_map_virtual_indexing() {
        let mut mb = MultiBuffer::new();
        let b1 = Buffer::new(
            "file1.rs",
            (0..10).map(|i| format!("line {i}")).collect(),
            1,
            5,
            2,
        );
        let b1_id = mb.add_buffer(b1);

        mb.add_excerpt(Excerpt::new(
            b1_id,
            "file1.rs",
            FileDiffStatus::Modified,
            0..3,
            None,
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            b1_id,
            "file1.rs",
            FileDiffStatus::Modified,
            6..8,
            None,
            false,
        ));

        let dm = DisplayMap::new(mb);
        assert_eq!(dm.excerpt_locations.len(), 2);
        let loc0 = &dm.excerpt_locations[0];
        assert!(loc0.has_header);
        assert!(!loc0.has_top_gap);
        assert_eq!(loc0.code_line_count, 3);
        assert!(loc0.has_bottom_gap);

        let loc1 = &dm.excerpt_locations[1];
        assert!(!loc1.has_header);
        assert!(!loc1.has_top_gap);
        assert_eq!(loc1.code_line_count, 2);
        assert!(!loc1.has_bottom_gap);

        assert_eq!(dm.total_display_lines(), 7);
        assert_eq!(dm.total_code_lines(), 5);

        assert!(matches!(
            dm.resolve_display_line(0),
            Some(ResolvedDisplayLine::Header {
                file_path: "file1.rs",
                ..
            })
        ));
        assert!(matches!(
            dm.resolve_display_line(1),
            Some(ResolvedDisplayLine::Code { text: "line 0", .. })
        ));
        assert!(matches!(
            dm.resolve_display_line(4),
            Some(ResolvedDisplayLine::FoldGap { .. })
        ));
        assert!(matches!(
            dm.resolve_display_line(5),
            Some(ResolvedDisplayLine::Code { text: "line 6", .. })
        ));

        let visible = dm.visible_lines(1..4);
        assert_eq!(visible.len(), 3);

        // Contiguous non-hunk excerpts (bottom_hidden == 0) must not emit a FoldGap.
        let mut mb_adj = MultiBuffer::new();
        let b_adj = Buffer::new(
            "adj.rs",
            (0..6).map(|i| format!("line {i}")).collect(),
            1,
            0,
            0,
        );
        let b_adj_id = mb_adj.add_buffer(b_adj);
        mb_adj.add_excerpt(Excerpt::new(
            b_adj_id,
            "adj.rs",
            FileDiffStatus::Unmodified,
            0..3,
            None,
            true,
        ));
        mb_adj.add_excerpt(Excerpt::new(
            b_adj_id,
            "adj.rs",
            FileDiffStatus::Unmodified,
            3..6,
            None,
            false,
        ));
        let dm_adj = DisplayMap::new(mb_adj);
        assert!(!dm_adj.excerpt_locations[0].has_bottom_gap);
        assert_eq!(dm_adj.total_display_lines(), 7);
    }

    #[test]
    fn test_display_map_inline_quote_blocks_and_multiline_growth() {
        let mut mb = MultiBuffer::new();
        let b = Buffer::new(
            "main.rs",
            vec![
                "fn main() {".into(),
                "    let x = 1;".into(),
                "    let y = 2;".into(),
                "}".into(),
            ],
            1,
            0,
            0,
        );
        let b_id = mb.add_buffer(b);
        mb.add_excerpt(Excerpt::new(
            b_id,
            "main.rs",
            FileDiffStatus::Modified,
            0..4,
            None,
            true,
        ));

        let base = DisplayMap::new(mb);
        assert_eq!(base.total_display_lines(), 5);

        // Insert 1-line inline quote after code offset 1 ("    let x = 1;").
        let dm1 = base.with_inline_blocks(vec![InlineQuoteBlock {
            id: 42,
            excerpt_index: 0,
            after_code_offset: 1,
            height_in_lines: 1,
        }]);
        assert_eq!(dm1.total_display_lines(), 6);
        assert_eq!(dm1.inline_block_display_range(42), Some(3..4));
        assert!(matches!(
            dm1.resolve_display_line(2),
            Some(ResolvedDisplayLine::Code {
                text: "    let x = 1;",
                ..
            })
        ));
        assert!(matches!(
            dm1.resolve_display_line(3),
            Some(ResolvedDisplayLine::InlineQuote {
                block_id: 42,
                line_in_block: 0,
                total_lines: 1,
                ..
            })
        ));
        assert!(matches!(
            dm1.resolve_display_line(4),
            Some(ResolvedDisplayLine::Code {
                text: "    let y = 2;",
                ..
            })
        ));
        assert_eq!(dm1.display_line_for_code_anchor(0, 2), Some(4));
        assert_eq!(dm1.code_anchor_for_display_line(4), Some((0, 2)));
        assert_eq!(dm1.code_anchor_for_display_line(3), None);

        // Grow to 3 lines (e.g. Shift+Enter twice).
        let dm3 = dm1.with_inline_blocks(vec![InlineQuoteBlock {
            id: 42,
            excerpt_index: 0,
            after_code_offset: 1,
            height_in_lines: 3,
        }]);
        assert_eq!(dm3.total_display_lines(), 8);
        assert_eq!(dm3.inline_block_display_range(42), Some(3..6));
        assert_eq!(dm3.display_line_for_code_anchor(0, 2), Some(6));

        let mut collected = Vec::new();
        dm3.for_each_code_line(0, 7, |row, text| collected.push((row, text.to_string())));
        assert_eq!(
            collected,
            vec![
                (1, "fn main() {".to_string()),
                (2, "    let x = 1;".to_string()),
                (6, "    let y = 2;".to_string()),
                (7, "}".to_string()),
            ]
        );
    }
}
