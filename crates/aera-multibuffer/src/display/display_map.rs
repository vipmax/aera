use super::display_line::{
    CodeLineInfo, DisplayLine, ExcerptHeaderInfo, ExpandDirection, ExpandInfo, FoldGapInfo,
    InlineQuoteBlock, InlineQuoteInfo,
};
use crate::multibuffer::{
    Buffer, BufferId, BufferPoint, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
    MultiBufferPoint, MultiBufferRow,
};
use std::ops::{ControlFlow, Range};
use std::sync::Arc;

fn clamp_utf8(s: &str, col: usize) -> usize {
    aera_text::clamp_char_boundary(s, col)
}

/// Resolved buffer coordinate corresponding to a visual display point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferLocation {
    pub buffer_id: BufferId,
    pub excerpt_index: usize,
    pub file_path: Arc<str>,
    pub point: BufferPoint,
    pub is_deleted: bool,
}

/// Logical file-and-line anchor invariant across lazy buffer promotion and excerpt merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeLineAnchor {
    pub file_path: Arc<str>,
    pub is_deleted: bool,
    pub line_number: usize,
}

/// Logical viewport scroll anchor invariant across [`DisplayMap`] rebuilds and file edits.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollAnchor {
    pub file_path: Arc<str>,
    pub line_number: Option<usize>,
    pub is_header: bool,
    pub is_deleted: bool,
    pub inline_block: Option<(u64, usize)>,
    pub pixel_offset_in_line: f64,
}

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
    pub bottom_is_count_known: bool,
    pub can_expand_up: bool,
    pub can_expand_down: bool,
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
        is_dirty: bool,
    },
    FoldGap {
        excerpt_index: usize,
        hidden_count: usize,
        is_count_known: bool,
        is_top: bool,
        is_bottom: bool,
        is_expandable: bool,
    },
    Code {
        diff_kind: DiffLineKind,
        text: &'a str,
        old_lineno: Option<usize>,
        new_lineno: Option<usize>,
        word_diff_ranges: &'a [Range<usize>],
        language: &'static str,
        expand_info: Option<ExpandInfo>,
    },
    InlineQuote {
        block_id: u64,
        excerpt_index: usize,
        line_in_block: usize,
        total_lines: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExcerptGapInfo {
    top_hidden: usize,
    bottom_hidden: usize,
    has_top_gap: bool,
    has_bottom_gap: bool,
    bottom_is_count_known: bool,
    can_expand_up: bool,
    can_expand_down: bool,
}

fn excerpt_file_row_range(excerpt: &Excerpt, buffer: &Buffer) -> Range<usize> {
    if buffer.is_full_file {
        let base = buffer.start_line_number.saturating_sub(1);
        (base + excerpt.buffer_range.start)..(base + excerpt.buffer_range.end)
    } else if let Some(ref hunk) = excerpt.hunk {
        let start = hunk.new_range.start.saturating_sub(1);
        let end = start + hunk.editable_line_count();
        start..end
    } else {
        let base = buffer.start_line_number.saturating_sub(1);
        (base + excerpt.buffer_range.start)..(base + excerpt.buffer_range.end)
    }
}

fn compute_excerpt_gaps(
    multi_buffer: &MultiBuffer,
    excerpt: &Excerpt,
    buffer: &Buffer,
    prev_same_file: Option<(&Excerpt, &Buffer)>,
    next_same_file: Option<(&Excerpt, &Buffer)>,
) -> ExcerptGapInfo {
    let row_range = excerpt_file_row_range(excerpt, buffer);
    let is_expandable = excerpt.file_status != FileDiffStatus::Deleted
        && (buffer.is_full_file
            || buffer
                .resolve_disk_path(multi_buffer.base_directory.as_deref())
                .is_some());

    let (top_hidden, has_top_gap, can_expand_up) = if let Some((prev_ex, prev_buf)) = prev_same_file
    {
        let prev_range = excerpt_file_row_range(prev_ex, prev_buf);
        (0, false, is_expandable && row_range.start > prev_range.end)
    } else {
        let top = if is_expandable { row_range.start } else { 0 };
        (
            top,
            !excerpt.is_collapsed && top > 0,
            is_expandable && top > 0,
        )
    };

    let (bottom_hidden, bottom_is_count_known, has_bottom_gap, can_expand_down) =
        if let Some((next_ex, next_buf)) = next_same_file {
            let next_range = excerpt_file_row_range(next_ex, next_buf);
            let hidden = next_range.start.saturating_sub(row_range.end);
            (
                hidden,
                true,
                !excerpt.is_collapsed && hidden > 0,
                is_expandable && hidden > 0,
            )
        } else if !is_expandable {
            (0, true, false, false)
        } else if buffer.is_full_file {
            let total = buffer.start_line_number.saturating_sub(1) + buffer.line_count();
            let hidden = total.saturating_sub(row_range.end);
            (
                hidden,
                true,
                !excerpt.is_collapsed && hidden > 0,
                hidden > 0,
            )
        } else if let Some(total) = buffer.disk_file_line_count {
            let hidden = total.saturating_sub(row_range.end);
            (
                hidden,
                true,
                !excerpt.is_collapsed && hidden > 0,
                hidden > 0,
            )
        } else if excerpt.file_status == FileDiffStatus::Added {
            (0, true, false, false)
        } else {
            (0, false, !excerpt.is_collapsed, true)
        };

    ExcerptGapInfo {
        top_hidden,
        bottom_hidden,
        has_top_gap,
        has_bottom_gap,
        bottom_is_count_known,
        can_expand_up,
        can_expand_down,
    }
}

fn expand_info_for_code_offset(loc: &ExcerptSliceRange, code_offset: usize) -> Option<ExpandInfo> {
    if loc.code_line_count == 0 {
        return None;
    }
    let direction = if loc.code_line_count == 1 {
        match (loc.can_expand_up, loc.can_expand_down) {
            (true, true) => Some(ExpandDirection::UpAndDown),
            (true, false) => Some(ExpandDirection::Up),
            (false, true) => Some(ExpandDirection::Down),
            (false, false) => None,
        }
    } else if code_offset == 0 && loc.can_expand_up {
        Some(ExpandDirection::Up)
    } else if code_offset + 1 == loc.code_line_count && loc.can_expand_down {
        Some(ExpandDirection::Down)
    } else {
        None
    };
    direction.map(|direction| ExpandInfo {
        direction,
        excerpt_index: loc.excerpt_index,
    })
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

    /// Incrementally updates `excerpt_locations` for edits confined to `edited_buffer_id`,
    /// avoiding a full `build_locations_inner` pass when the excerpt topology and inline blocks are unchanged.
    pub fn rebuild_for_edited_buffer(
        &self,
        multi_buffer: Arc<MultiBuffer>,
        edited_buffer_id: BufferId,
        mut inline_blocks: Vec<InlineQuoteBlock>,
    ) -> Self {
        for b in &mut inline_blocks {
            b.height_in_lines = b.height_in_lines.max(1);
        }
        inline_blocks.sort_by_key(|b| (b.excerpt_index, b.after_code_offset, b.id));

        if self.excerpt_locations.len() != multi_buffer.excerpts.len()
            || self.inline_blocks.as_slice() != inline_blocks.as_slice()
        {
            return Self::from_shared_with_options(multi_buffer, inline_blocks, self.show_headers);
        }

        let gaps_for_pos = |pos: usize, loc: &ExcerptSliceRange| -> Option<ExcerptGapInfo> {
            let excerpt = multi_buffer.excerpts.get(loc.excerpt_index)?;
            let buffer = multi_buffer.buffer(excerpt.buffer_id)?;
            let prev_same_file = if !loc.is_file_start && pos > 0 {
                let prev_ex = multi_buffer
                    .excerpts
                    .get(self.excerpt_locations[pos - 1].excerpt_index)?;
                let prev_buf = multi_buffer.buffer(prev_ex.buffer_id)?;
                Some((prev_ex, prev_buf))
            } else {
                None
            };
            let next_same_file = if pos + 1 < self.excerpt_locations.len()
                && !self.excerpt_locations[pos + 1].is_file_start
            {
                let next_ex = multi_buffer
                    .excerpts
                    .get(self.excerpt_locations[pos + 1].excerpt_index)?;
                let next_buf = multi_buffer.buffer(next_ex.buffer_id)?;
                Some((next_ex, next_buf))
            } else {
                None
            };
            Some(compute_excerpt_gaps(
                &multi_buffer,
                excerpt,
                buffer,
                prev_same_file,
                next_same_file,
            ))
        };

        let mut any_geometry_change = false;
        for pos in 0..self.excerpt_locations.len() {
            let loc = &self.excerpt_locations[pos];
            let Some(excerpt) = multi_buffer.excerpts.get(loc.excerpt_index) else {
                return Self::from_shared_with_options(
                    multi_buffer,
                    inline_blocks,
                    self.show_headers,
                );
            };
            let prev_bottom_affected = pos + 1 < self.excerpt_locations.len()
                && !self.excerpt_locations[pos + 1].is_file_start
                && multi_buffer
                    .excerpts
                    .get(self.excerpt_locations[pos + 1].excerpt_index)
                    .is_some_and(|next_ex| next_ex.buffer_id == edited_buffer_id);
            let next_top_affected = !loc.is_file_start
                && pos > 0
                && multi_buffer
                    .excerpts
                    .get(self.excerpt_locations[pos - 1].excerpt_index)
                    .is_some_and(|prev_ex| prev_ex.buffer_id == edited_buffer_id);
            if excerpt.buffer_id != edited_buffer_id && !prev_bottom_affected && !next_top_affected
            {
                continue;
            }
            let Some(gaps) = gaps_for_pos(pos, loc) else {
                return Self::from_shared_with_options(
                    multi_buffer,
                    inline_blocks,
                    self.show_headers,
                );
            };
            let code_count = if excerpt.is_collapsed {
                0
            } else if let Some(ref hunk) = excerpt.hunk {
                hunk.line_count()
            } else {
                excerpt.buffer_range.len()
            };
            let inline_line_count: usize = if excerpt.is_collapsed || code_count == 0 {
                0
            } else {
                Self::blocks_for_excerpt_slice(&inline_blocks, loc.excerpt_index)
                    .iter()
                    .filter(|b| b.after_code_offset < code_count)
                    .map(|b| b.height_in_lines.max(1))
                    .sum()
            };
            if gaps.top_hidden != loc.top_hidden
                || gaps.has_top_gap != loc.has_top_gap
                || gaps.bottom_hidden != loc.bottom_hidden
                || gaps.has_bottom_gap != loc.has_bottom_gap
                || gaps.bottom_is_count_known != loc.bottom_is_count_known
                || gaps.can_expand_up != loc.can_expand_up
                || gaps.can_expand_down != loc.can_expand_down
                || excerpt.is_collapsed != loc.is_collapsed
                || code_count != loc.code_line_count
                || inline_line_count != loc.inline_line_count
            {
                any_geometry_change = true;
                break;
            }
        }
        if !any_geometry_change {
            return Self {
                multi_buffer,
                excerpt_locations: self.excerpt_locations.clone(),
                header_display_lines: self.header_display_lines.clone(),
                inline_blocks: self.inline_blocks.clone(),
                show_headers: self.show_headers,
            };
        }

        let mut locations = (*self.excerpt_locations).clone();
        let mut display_delta: isize = 0;
        let mut code_delta: isize = 0;
        let mut any_display_delta = false;

        for pos in 0..locations.len() {
            let excerpt_idx = locations[pos].excerpt_index;
            let Some(excerpt) = multi_buffer.excerpts.get(excerpt_idx) else {
                return Self::from_shared_with_options(
                    multi_buffer,
                    inline_blocks,
                    self.show_headers,
                );
            };
            if display_delta != 0 {
                locations[pos].display_range.start =
                    (locations[pos].display_range.start as isize + display_delta).max(0) as usize;
                locations[pos].display_range.end =
                    (locations[pos].display_range.end as isize + display_delta).max(0) as usize;
            }
            if code_delta != 0 {
                locations[pos].code_range.start =
                    (locations[pos].code_range.start as isize + code_delta).max(0) as usize;
                locations[pos].code_range.end =
                    (locations[pos].code_range.end as isize + code_delta).max(0) as usize;
            }

            let prev_bottom_affected = pos + 1 < locations.len()
                && !locations[pos + 1].is_file_start
                && multi_buffer
                    .excerpts
                    .get(locations[pos + 1].excerpt_index)
                    .is_some_and(|next_ex| next_ex.buffer_id == edited_buffer_id);
            let next_top_affected = !locations[pos].is_file_start
                && pos > 0
                && multi_buffer
                    .excerpts
                    .get(locations[pos - 1].excerpt_index)
                    .is_some_and(|prev_ex| prev_ex.buffer_id == edited_buffer_id);

            if excerpt.buffer_id != edited_buffer_id && !prev_bottom_affected && !next_top_affected
            {
                continue;
            }

            let old_display_len = locations[pos].display_range.len();
            let old_code_len = locations[pos].code_line_count;

            let Some(gaps) = gaps_for_pos(pos, &self.excerpt_locations[pos]) else {
                return Self::from_shared_with_options(
                    multi_buffer,
                    inline_blocks,
                    self.show_headers,
                );
            };
            let code_count = if excerpt.is_collapsed {
                0
            } else if let Some(ref hunk) = excerpt.hunk {
                hunk.line_count()
            } else {
                excerpt.buffer_range.len()
            };
            let inline_line_count: usize = if excerpt.is_collapsed || code_count == 0 {
                0
            } else {
                Self::blocks_for_excerpt_slice(&inline_blocks, excerpt_idx)
                    .iter()
                    .filter(|b| b.after_code_offset < code_count)
                    .map(|b| b.height_in_lines.max(1))
                    .sum()
            };
            let total_display_count = usize::from(locations[pos].has_header)
                + usize::from(gaps.has_top_gap)
                + code_count
                + inline_line_count
                + usize::from(gaps.has_bottom_gap);

            let d_delta = total_display_count as isize - old_display_len as isize;
            let c_delta = code_count as isize - old_code_len as isize;
            if d_delta != 0 {
                any_display_delta = true;
            }

            locations[pos].top_hidden = gaps.top_hidden;
            locations[pos].has_top_gap = gaps.has_top_gap;
            locations[pos].bottom_hidden = gaps.bottom_hidden;
            locations[pos].has_bottom_gap = gaps.has_bottom_gap;
            locations[pos].bottom_is_count_known = gaps.bottom_is_count_known;
            locations[pos].can_expand_up = gaps.can_expand_up;
            locations[pos].can_expand_down = gaps.can_expand_down;
            locations[pos].is_collapsed = excerpt.is_collapsed;
            locations[pos].code_line_count = code_count;
            locations[pos].inline_line_count = inline_line_count;
            locations[pos].display_range.end =
                locations[pos].display_range.start + total_display_count;
            locations[pos].code_range.end = locations[pos].code_range.start + code_count;

            display_delta += d_delta;
            code_delta += c_delta;
        }

        let header_display_lines = if any_display_delta {
            Arc::new(Self::collect_header_lines(&locations))
        } else {
            self.header_display_lines.clone()
        };

        Self {
            multi_buffer,
            excerpt_locations: Arc::new(locations),
            header_display_lines,
            inline_blocks: Arc::new(inline_blocks),
            show_headers: self.show_headers,
        }
    }

    fn excerpt_location_by_index(&self, excerpt_index: usize) -> Option<&ExcerptSliceRange> {
        let pos = self
            .excerpt_locations
            .binary_search_by_key(&excerpt_index, |l| l.excerpt_index)
            .ok()?;
        self.excerpt_locations.get(pos)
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
            hunk.line_count()
        } else {
            excerpt.buffer_range.len()
        }
    }

    pub fn code_text_for_anchor(&self, excerpt_index: usize, code_offset: usize) -> Option<&str> {
        let excerpt = self.multi_buffer.excerpts.get(excerpt_index)?;
        if let Some(ref hunk) = excerpt.hunk {
            hunk.line_text(code_offset)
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

    /// Maps a visual code display coordinate to its underlying [`BufferLocation`].
    pub fn display_point_to_buffer(
        &self,
        display_row: usize,
        display_col: usize,
    ) -> Option<BufferLocation> {
        let (excerpt_index, code_offset) = self.code_anchor_for_display_line(display_row)?;
        let excerpt = self.multi_buffer.excerpts.get(excerpt_index)?;
        let buffer = self.multi_buffer.buffer(excerpt.buffer_id)?;

        if let Some(ref hunk) = excerpt.hunk {
            let dl = hunk.line(code_offset)?;
            if dl.kind == DiffLineKind::Deleted {
                let editable_before = hunk.editable_lines_before(code_offset);
                let max_row = buffer.line_count().saturating_sub(1);
                let buffer_row = (excerpt.buffer_range.start + editable_before).min(max_row);
                let col = clamp_utf8(dl.text, display_col);
                return Some(BufferLocation {
                    buffer_id: excerpt.buffer_id,
                    excerpt_index,
                    file_path: Arc::clone(&excerpt.file_path),
                    point: BufferPoint::new(buffer_row, col),
                    is_deleted: true,
                });
            }

            let buffer_row = if buffer.is_full_file {
                excerpt.buffer_range.start + hunk.editable_lines_before(code_offset)
            } else {
                excerpt.buffer_range.start + code_offset
            };
            let line_text = if buffer.is_full_file {
                buffer.line(buffer_row).unwrap_or(dl.text)
            } else {
                dl.text
            };
            let col = clamp_utf8(line_text, display_col);
            Some(BufferLocation {
                buffer_id: excerpt.buffer_id,
                excerpt_index,
                file_path: Arc::clone(&excerpt.file_path),
                point: BufferPoint::new(buffer_row, col),
                is_deleted: false,
            })
        } else {
            let buffer_row = excerpt.buffer_range.start + code_offset;
            if buffer_row >= excerpt.buffer_range.end {
                return None;
            }
            let line_text = buffer.line(buffer_row).unwrap_or("");
            let col = clamp_utf8(line_text, display_col);
            Some(BufferLocation {
                buffer_id: excerpt.buffer_id,
                excerpt_index,
                file_path: Arc::clone(&excerpt.file_path),
                point: BufferPoint::new(buffer_row, col),
                is_deleted: false,
            })
        }
    }

    /// Maps a [`BufferPoint`] back to `(display_row, display_col)`.
    pub fn buffer_point_to_display(
        &self,
        buffer_id: BufferId,
        point: BufferPoint,
    ) -> Option<(usize, usize)> {
        let buffer = self.multi_buffer.buffer(buffer_id)?;
        let exact_excerpt = self
            .multi_buffer
            .excerpts
            .iter()
            .enumerate()
            .find(|(_, ex)| {
                ex.buffer_id == buffer_id
                    && !ex.is_collapsed
                    && ex.buffer_range.contains(&point.row)
            });
        let (excerpt_index, excerpt) = if let Some(hit) = exact_excerpt {
            hit
        } else {
            self.multi_buffer
                .excerpts
                .iter()
                .enumerate()
                .filter(|(_, ex)| ex.buffer_id == buffer_id && !ex.is_collapsed)
                .min_by_key(|(_, ex)| {
                    if point.row < ex.buffer_range.start {
                        ex.buffer_range.start - point.row
                    } else {
                        point.row.saturating_sub(ex.buffer_range.end)
                    }
                })?
        };

        let clamped_row = if excerpt.buffer_range.is_empty() {
            excerpt.buffer_range.start
        } else {
            point
                .row
                .clamp(excerpt.buffer_range.start, excerpt.buffer_range.end - 1)
        };
        let target_editable_offset = clamped_row - excerpt.buffer_range.start;

        let code_offset = if let Some(ref hunk) = excerpt.hunk {
            if buffer.is_full_file {
                hunk.nth_editable_code_offset(target_editable_offset)
                    .unwrap_or_else(|| hunk.line_count().saturating_sub(1))
            } else {
                target_editable_offset.min(hunk.line_count().saturating_sub(1))
            }
        } else {
            target_editable_offset
        };

        let display_row = self.display_line_for_code_anchor(excerpt_index, code_offset)?;
        let line_text = self
            .code_text_for_anchor(excerpt_index, code_offset)
            .unwrap_or("");
        let display_col = clamp_utf8(line_text, point.col);
        Some((display_row, display_col))
    }

    pub fn display_point_to_mb_point(
        &self,
        display_row: usize,
        display_col: usize,
    ) -> Option<MultiBufferPoint> {
        let (excerpt_index, code_offset) = self.code_anchor_for_display_line(display_row)?;
        let loc = self.excerpt_location_by_index(excerpt_index)?;
        let line_text = self
            .code_text_for_anchor(excerpt_index, code_offset)
            .unwrap_or("");
        let mb_row = loc.code_range.start + code_offset;
        Some(MultiBufferPoint::new(
            mb_row,
            clamp_utf8(line_text, display_col),
        ))
    }

    pub fn mb_point_to_display_point(&self, mb_point: MultiBufferPoint) -> Option<(usize, usize)> {
        let idx = self
            .excerpt_locations
            .partition_point(|l| l.code_range.end <= mb_point.row);
        let loc = self
            .excerpt_locations
            .get(idx)
            .filter(|l| !l.is_collapsed && l.code_range.contains(&mb_point.row))?;
        let code_offset = mb_point.row - loc.code_range.start;
        let display_row = self.display_line_for_code_anchor(loc.excerpt_index, code_offset)?;
        let line_text = self
            .code_text_for_anchor(loc.excerpt_index, code_offset)
            .unwrap_or("");
        Some((display_row, clamp_utf8(line_text, mb_point.col)))
    }

    pub fn range_has_deleted_lines(&self, start_row: usize, end_row: usize) -> bool {
        let (s, e) = if start_row <= end_row {
            (start_row, end_row)
        } else {
            (end_row, start_row)
        };
        for row in s..=e {
            if matches!(
                self.resolve_display_line(row),
                Some(ResolvedDisplayLine::Code {
                    diff_kind: DiffLineKind::Deleted,
                    ..
                })
            ) {
                return true;
            }
        }
        false
    }

    /// Captures an invariant `(file_path, is_deleted, line_number)` anchor for a visual code row.
    pub fn code_line_anchor(&self, display_row: usize) -> Option<CodeLineAnchor> {
        let (excerpt_index, code_offset) = self.code_anchor_for_display_line(display_row)?;
        let excerpt = self.multi_buffer.excerpts.get(excerpt_index)?;
        let buffer = self.multi_buffer.buffer(excerpt.buffer_id)?;
        if let Some(ref hunk) = excerpt.hunk {
            let hl = hunk.line(code_offset)?;
            if hl.kind == DiffLineKind::Deleted {
                let line_number = hl.old_lineno?;
                return Some(CodeLineAnchor {
                    file_path: Arc::clone(&excerpt.file_path),
                    is_deleted: true,
                    line_number,
                });
            }
            let fallback_num = buffer.start_line_number.saturating_sub(1)
                + excerpt.buffer_range.start
                + hunk.editable_lines_before(code_offset)
                + 1;
            let line_number = hl.new_lineno.or(hl.old_lineno).unwrap_or(fallback_num);
            Some(CodeLineAnchor {
                file_path: Arc::clone(&excerpt.file_path),
                is_deleted: false,
                line_number,
            })
        } else {
            let line_number = buffer.start_line_number.saturating_sub(1)
                + excerpt.buffer_range.start
                + code_offset
                + 1;
            Some(CodeLineAnchor {
                file_path: Arc::clone(&excerpt.file_path),
                is_deleted: false,
                line_number,
            })
        }
    }

    /// Resolves a [`CodeLineAnchor`] back to `(display_row, excerpt_index, code_offset)`.
    pub fn resolve_code_line_anchor(
        &self,
        anchor: &CodeLineAnchor,
    ) -> Option<(usize, usize, usize)> {
        for loc in self.excerpt_locations.iter() {
            if loc.is_collapsed || loc.code_line_count == 0 {
                continue;
            }
            let excerpt = self.multi_buffer.excerpts.get(loc.excerpt_index)?;
            if excerpt.file_path != anchor.file_path {
                continue;
            }
            let buffer = self.multi_buffer.buffer(excerpt.buffer_id)?;
            if let Some(ref hunk) = excerpt.hunk {
                let in_range = if anchor.is_deleted {
                    hunk.old_range.contains(&anchor.line_number)
                } else {
                    hunk.new_range.contains(&anchor.line_number)
                };
                if !in_range {
                    continue;
                }
                let code_offset = hunk.find_line_offset(anchor.is_deleted, anchor.line_number);
                if let Some(offset) = code_offset
                    && let Some(display_row) =
                        self.display_line_for_code_anchor(loc.excerpt_index, offset)
                {
                    return Some((display_row, loc.excerpt_index, offset));
                }
            } else if !anchor.is_deleted {
                let base = buffer.start_line_number.saturating_sub(1);
                let Some(target_row) = anchor.line_number.checked_sub(base + 1) else {
                    continue;
                };
                if excerpt.buffer_range.contains(&target_row) {
                    let offset = target_row - excerpt.buffer_range.start;
                    if let Some(display_row) =
                        self.display_line_for_code_anchor(loc.excerpt_index, offset)
                    {
                        return Some((display_row, loc.excerpt_index, offset));
                    }
                }
            }
        }
        None
    }

    fn code_line_coords(
        excerpt: &Excerpt,
        buffer: &Buffer,
        code_offset: usize,
    ) -> Option<(bool, Option<usize>)> {
        if let Some(ref hunk) = excerpt.hunk {
            let hl = hunk.line(code_offset)?;
            if hl.kind == DiffLineKind::Deleted {
                return Some((true, hl.old_lineno));
            }
            let fallback = buffer.start_line_number.saturating_sub(1)
                + excerpt.buffer_range.start
                + hunk.editable_lines_before(code_offset)
                + 1;
            Some((false, hl.new_lineno.or(hl.old_lineno).or(Some(fallback))))
        } else if code_offset < excerpt.buffer_range.len() {
            let lineno = buffer.start_line_number.saturating_sub(1)
                + excerpt.buffer_range.start
                + code_offset
                + 1;
            Some((false, Some(lineno)))
        } else {
            None
        }
    }

    /// Captures a logical [`ScrollAnchor`] for the line currently at vertical scroll `scroll_y` in `O(log E)`.
    pub fn capture_scroll_anchor(
        &self,
        scroll_y: f64,
        line_height: f32,
        header_height: f32,
    ) -> Option<ScrollAnchor> {
        let total = self.total_display_lines();
        if total == 0 || !scroll_y.is_finite() {
            return None;
        }
        let clamped_y = scroll_y.max(0.0);
        let top_line_idx = self.line_at_y(clamped_y, line_height, header_height);
        let line_y = self.y_for_line(top_line_idx, line_height, header_height);
        let pixel_offset_in_line = clamped_y - line_y;

        let loc_idx = self.excerpt_index_for_display_line(top_line_idx)?;
        let loc = &self.excerpt_locations[loc_idx];
        let excerpt = self.multi_buffer.excerpts.get(loc.excerpt_index)?;
        let buffer = self.multi_buffer.buffer(excerpt.buffer_id)?;
        let file_path = Arc::clone(&excerpt.file_path);

        let mut cur = loc.display_range.start;
        if loc.has_header {
            if top_line_idx == cur {
                return Some(ScrollAnchor {
                    file_path,
                    line_number: None,
                    is_header: true,
                    is_deleted: false,
                    inline_block: None,
                    pixel_offset_in_line,
                });
            }
            cur += 1;
        }

        if loc.is_collapsed || loc.code_line_count == 0 {
            return Some(ScrollAnchor {
                file_path,
                line_number: None,
                is_header: true,
                is_deleted: false,
                inline_block: None,
                pixel_offset_in_line,
            });
        }

        if loc.has_top_gap {
            if top_line_idx == cur {
                let first_code_y = self.y_for_line(cur + 1, line_height, header_height);
                let (is_deleted, line_number) = Self::code_line_coords(excerpt, buffer, 0)?;
                return Some(ScrollAnchor {
                    file_path,
                    line_number,
                    is_header: false,
                    is_deleted,
                    inline_block: None,
                    pixel_offset_in_line: clamped_y - first_code_y,
                });
            }
            cur += 1;
        }

        let body_len = loc.code_line_count + loc.inline_line_count;
        if top_line_idx >= cur && top_line_idx < cur + body_len {
            let blocks = Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);
            return match Self::resolve_body_rel(blocks, loc.code_line_count, top_line_idx - cur)? {
                BodySlot::Code(code_offset) => {
                    let (is_deleted, line_number) =
                        Self::code_line_coords(excerpt, buffer, code_offset)?;
                    Some(ScrollAnchor {
                        file_path,
                        line_number,
                        is_header: false,
                        is_deleted,
                        inline_block: None,
                        pixel_offset_in_line,
                    })
                }
                BodySlot::InlineQuote {
                    block_id,
                    line_in_block,
                    ..
                } => {
                    let after_off = blocks
                        .iter()
                        .find(|b| b.id == block_id)
                        .map_or(0, |b| b.after_code_offset.min(loc.code_line_count - 1));
                    let (is_deleted, line_number) =
                        Self::code_line_coords(excerpt, buffer, after_off).unwrap_or((false, None));
                    Some(ScrollAnchor {
                        file_path,
                        line_number,
                        is_header: false,
                        is_deleted,
                        inline_block: Some((block_id, line_in_block)),
                        pixel_offset_in_line,
                    })
                }
            };
        }
        cur += body_len;

        if loc.has_bottom_gap && top_line_idx == cur {
            let last_code_off = loc.code_line_count - 1;
            let last_code_row = self
                .display_line_for_code_anchor(loc.excerpt_index, last_code_off)
                .unwrap_or(cur.saturating_sub(1));
            let last_code_y = self.y_for_line(last_code_row, line_height, header_height);
            let (is_deleted, line_number) = Self::code_line_coords(excerpt, buffer, last_code_off)?;
            return Some(ScrollAnchor {
                file_path,
                line_number,
                is_header: false,
                is_deleted,
                inline_block: None,
                pixel_offset_in_line: clamped_y - last_code_y,
            });
        }

        None
    }

    /// Resolves a [`ScrollAnchor`] back to `(display_row, apply_pixel_offset)` with graceful
    /// fallback from exact line -> closest line -> file header.
    pub fn resolve_scroll_anchor(&self, anchor: &ScrollAnchor) -> Option<(usize, bool)> {
        if let Some((block_id, line_in_block)) = anchor.inline_block
            && let Some(range) = self.inline_block_display_range(block_id)
        {
            let row = (range.start + line_in_block).min(range.end.saturating_sub(1));
            return Some((row, true));
        }

        let inline_block_missed = anchor.inline_block.is_some();
        let same_file = |ex: &Excerpt| {
            Arc::ptr_eq(&ex.file_path, &anchor.file_path) || ex.file_path == anchor.file_path
        };

        if anchor.is_header {
            for loc in self.excerpt_locations.iter() {
                if let Some(excerpt) = self.multi_buffer.excerpts.get(loc.excerpt_index)
                    && same_file(excerpt)
                {
                    return Some((loc.display_range.start, !inline_block_missed));
                }
            }
            return None;
        }

        let mut first_file_row: Option<usize> = None;
        let mut best_closest: Option<(usize, usize, usize)> = None;

        for loc in self.excerpt_locations.iter() {
            let Some(excerpt) = self.multi_buffer.excerpts.get(loc.excerpt_index) else {
                continue;
            };
            if !same_file(excerpt) {
                continue;
            }
            first_file_row.get_or_insert(loc.display_range.start);

            if loc.is_collapsed || loc.code_line_count == 0 {
                continue;
            }
            let Some(target_line) = anchor.line_number else {
                continue;
            };
            let Some(buffer) = self.multi_buffer.buffer(excerpt.buffer_id) else {
                continue;
            };

            if let Some(ref hunk) = excerpt.hunk {
                let in_range = if anchor.is_deleted {
                    hunk.old_range.contains(&target_line)
                } else {
                    hunk.new_range.contains(&target_line)
                };
                if in_range
                    && let Some(offset) = hunk.find_line_offset(anchor.is_deleted, target_line)
                    && let Some(row) = self.display_line_for_code_anchor(loc.excerpt_index, offset)
                {
                    return Some((row, !inline_block_missed));
                }

                let closest = hunk
                    .find_closest_line_offset(anchor.is_deleted, target_line)
                    .or_else(|| {
                        anchor
                            .is_deleted
                            .then(|| hunk.find_closest_line_offset(false, target_line))
                            .flatten()
                    });
                if let Some((offset, dist)) = closest
                    && best_closest.is_none_or(|(best_dist, _, _)| dist < best_dist)
                {
                    best_closest = Some((dist, loc.excerpt_index, offset));
                }
            } else {
                let base = buffer.start_line_number.saturating_sub(1);
                let start_lineno = base + excerpt.buffer_range.start + 1;
                let end_lineno = start_lineno + excerpt.buffer_range.len() - 1;
                if !anchor.is_deleted && target_line >= start_lineno && target_line <= end_lineno {
                    let offset = target_line - start_lineno;
                    if let Some(row) = self.display_line_for_code_anchor(loc.excerpt_index, offset)
                    {
                        return Some((row, !inline_block_missed));
                    }
                }
                let clamped = target_line.clamp(start_lineno, end_lineno);
                let dist = target_line.abs_diff(clamped);
                let offset = clamped - start_lineno;
                if best_closest.is_none_or(|(best_dist, _, _)| dist < best_dist) {
                    best_closest = Some((dist, loc.excerpt_index, offset));
                }
            }
        }

        if let Some((dist, ex_idx, offset)) = best_closest
            && let Some(row) = self.display_line_for_code_anchor(ex_idx, offset)
        {
            return Some((row, !inline_block_missed && dist == 0));
        }

        first_file_row.map(|row| (row, false))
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
            let Some(buffer) = multi_buffer.buffer(excerpt.buffer_id) else {
                continue;
            };
            let is_first_excerpt_of_file = excerpt.is_file_start
                || pos == 0
                || valid_excerpts[pos - 1].1.file_path != excerpt.file_path;

            let is_last_excerpt_of_file = (pos + 1 == total_valid)
                || valid_excerpts[pos + 1].1.file_path != excerpt.file_path;

            let prev_same_file = if !is_first_excerpt_of_file && pos > 0 {
                let prev_ex = valid_excerpts[pos - 1].1;
                multi_buffer.buffer(prev_ex.buffer_id).map(|b| (prev_ex, b))
            } else {
                None
            };
            let next_same_file = if !is_last_excerpt_of_file && pos + 1 < total_valid {
                let next_ex = valid_excerpts[pos + 1].1;
                multi_buffer.buffer(next_ex.buffer_id).map(|b| (next_ex, b))
            } else {
                None
            };

            let gaps = compute_excerpt_gaps(
                multi_buffer,
                excerpt,
                buffer,
                prev_same_file,
                next_same_file,
            );

            let has_header = show_headers && is_first_excerpt_of_file;

            let code_count = if excerpt.is_collapsed {
                0
            } else if let Some(ref hunk) = excerpt.hunk {
                hunk.line_count()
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
                + usize::from(gaps.has_top_gap)
                + code_count
                + inline_line_count
                + usize::from(gaps.has_bottom_gap);

            let display_range = running_display_idx..(running_display_idx + total_display_count);
            let code_range = running_mb_row..(running_mb_row + code_count);

            locations.push(ExcerptSliceRange {
                display_range,
                code_range,
                excerpt_index: excerpt_idx,
                is_file_start: is_first_excerpt_of_file,
                is_collapsed: excerpt.is_collapsed,
                top_hidden: gaps.top_hidden,
                bottom_hidden: gaps.bottom_hidden,
                has_header,
                has_top_gap: gaps.has_top_gap,
                has_bottom_gap: gaps.has_bottom_gap,
                bottom_is_count_known: gaps.bottom_is_count_known,
                can_expand_up: gaps.can_expand_up,
                can_expand_down: gaps.can_expand_down,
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
            let mid = usize::midpoint(low, high);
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
        let loc = self.excerpt_location_by_index(excerpt_index)?;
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
        let loc = self.excerpt_location_by_index(target.excerpt_index)?;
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
            let hl = hunk.line(code_offset)?;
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
                    is_dirty: buffer.is_dirty,
                });
            }
            cur += 1;
        }

        if !loc.is_collapsed {
            if loc.has_top_gap {
                if line_idx == cur {
                    return Some(ResolvedDisplayLine::FoldGap {
                        excerpt_index: loc.excerpt_index,
                        hidden_count: loc.top_hidden,
                        is_count_known: true,
                        is_top: true,
                        is_bottom: false,
                        is_expandable: loc.can_expand_up,
                    });
                }
                cur += 1;
            }

            let body_len = loc.code_line_count + loc.inline_line_count;
            if body_len > 0 && line_idx >= cur && line_idx < (cur + body_len) {
                let rel_idx = line_idx - cur;
                let blocks = Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);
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
                                if let Some(hl) = hunk.line(offset) {
                                    (
                                        hl.kind,
                                        hl.text,
                                        hl.old_lineno,
                                        hl.new_lineno,
                                        hl.word_diff_ranges,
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
                            expand_info: expand_info_for_code_offset(loc, offset),
                        });
                    }
                }
            }
            cur += body_len;

            if loc.has_bottom_gap && line_idx == cur {
                return Some(ResolvedDisplayLine::FoldGap {
                    excerpt_index: loc.excerpt_index,
                    hidden_count: loc.bottom_hidden,
                    is_count_known: loc.bottom_is_count_known,
                    is_top: false,
                    is_bottom: true,
                    is_expandable: loc.can_expand_down,
                });
            }
        }

        None
    }

    /// Visits every `Code` display line in `start_row..=end_row` in `O(log E + K)` without
    /// per-line binary searches, supporting early termination via [`ControlFlow`].
    pub fn try_for_each_code_line<B>(
        &self,
        start_row: usize,
        end_row: usize,
        mut f: impl FnMut(usize, &str) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        if start_row > end_row || self.excerpt_locations.is_empty() {
            return ControlFlow::Continue(());
        }
        let Some(start_loc_idx) = self.excerpt_index_for_display_line(start_row) else {
            return ControlFlow::Continue(());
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
                    hunk.line_text(offset).unwrap_or("")
                } else {
                    buffer
                        .line(excerpt.buffer_range.start + offset)
                        .unwrap_or("")
                };
                f(row, text)?;
            }
        }
        ControlFlow::Continue(())
    }

    /// Visits every `Code` display line in `start_row..=end_row` in `O(log E + K)` without
    /// per-line binary searches, skipping headers, fold gaps, inline quote rows, and collapsed excerpts.
    pub fn for_each_code_line(
        &self,
        start_row: usize,
        end_row: usize,
        mut f: impl FnMut(usize, &str),
    ) {
        let _ = self.try_for_each_code_line::<()>(start_row, end_row, |row, text| {
            f(row, text);
            ControlFlow::Continue(())
        });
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
                    file_path: Arc::clone(&excerpt.file_path),
                    file_status: excerpt.file_status,
                    additions: buffer.total_additions,
                    deletions: buffer.total_deletions,
                    is_collapsed: excerpt.is_collapsed,
                    is_dirty: buffer.is_dirty,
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
                            is_count_known: true,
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
                let blocks = Self::blocks_for_excerpt_slice(&self.inline_blocks, loc.excerpt_index);

                for rel in start_rel..end_rel {
                    let line_display_idx = body_start_idx + rel;
                    let Some(slot) = Self::resolve_body_rel(blocks, loc.code_line_count, rel)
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
                                    if let Some(hl) = hunk.line(offset) {
                                        (
                                            hl.kind,
                                            hl.text.to_string(),
                                            hl.old_lineno,
                                            hl.new_lineno,
                                            hunk.word_diff_arc(offset),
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
                                    can_expand_up: loc.can_expand_up,
                                    can_expand_down: loc.can_expand_down,
                                    expand_info: expand_info_for_code_offset(loc, offset),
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
                        is_count_known: loc.bottom_is_count_known,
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
    use crate::element::HEADER_HEIGHT;
    use crate::multibuffer::{Buffer, DiffHunk, DiffLine, Excerpt, FileDiffStatus};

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
        assert!(loc1.can_expand_up);
        assert!(loc1.has_bottom_gap);
        assert_eq!(loc1.bottom_hidden, 2);
        assert!(loc1.bottom_is_count_known);

        assert_eq!(dm.total_display_lines(), 8);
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

        // Bidirectional coordinate mapping across gap
        let loc = dm
            .display_point_to_buffer(5, 3)
            .expect("display 5 maps to line 6");
        assert_eq!(loc.point, BufferPoint::new(6, 3));
        assert!(!loc.is_deleted);
        assert_eq!(
            dm.buffer_point_to_display(b1_id, BufferPoint::new(6, 3)),
            Some((5, 3))
        );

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
    fn test_display_map_deleted_line_mapping() {
        let mut mb = MultiBuffer::new();
        let hunk = Arc::new(DiffHunk::new(
            1..3,
            1..3,
            vec![
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "a".into(),
                    old_lineno: Some(1),
                    new_lineno: Some(1),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old".into(),
                    old_lineno: Some(2),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "new".into(),
                    old_lineno: None,
                    new_lineno: Some(2),
                    word_diff_ranges: None,
                },
            ],
        ));
        let buf = Buffer::new("h.rs", vec!["a".into(), "new".into()], 1, 1, 1);
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "h.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(hunk),
            true,
        ));

        let dm = DisplayMap::new(mb);
        // Row 0 = Header, 1 = Unchanged("a"), 2 = Deleted("old"), 3 = Added("new")
        let loc_del = dm.display_point_to_buffer(2, 1).expect("deleted row");
        assert!(loc_del.is_deleted);
        assert!(dm.range_has_deleted_lines(1, 2));
        assert!(!dm.range_has_deleted_lines(3, 3));

        let loc_add = dm.display_point_to_buffer(3, 2).expect("added row");
        assert!(!loc_add.is_deleted);
        assert_eq!(loc_add.point, BufferPoint::new(1, 2));
        assert_eq!(
            dm.buffer_point_to_display(id, BufferPoint::new(1, 2)),
            Some((3, 2))
        );
    }

    #[test]
    fn test_display_map_lazy_diff_column_clamping() {
        let mut mb = MultiBuffer::new();
        let hunk = Arc::new(DiffHunk::new(
            1..2,
            1..2,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "let x = 1;".into(),
                    old_lineno: Some(1),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "let x = 200;".into(),
                    old_lineno: None,
                    new_lineno: Some(1),
                    word_diff_ranges: None,
                },
            ],
        ));
        let buf = Buffer::new_lazy_diff("lazy.rs", 1, hunk.line_count(), 1, 1);
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "lazy.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(hunk),
            true,
        ));
        let dm = DisplayMap::new(mb);
        // Row 0 = header, row 1 = deleted, row 2 = added ("let x = 200;")
        let loc = dm
            .display_point_to_buffer(2, 12)
            .expect("lazy click maps col");
        assert_eq!(loc.point, BufferPoint::new(1, 12));
        assert!(!loc.is_deleted);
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

    #[test]
    fn test_lazy_diff_gap_metadata_and_expand_info() {
        let dir = std::env::temp_dir().join(format!(
            "aera-dm-gaps-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("gaps.rs");
        let content = (1..=20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, content).expect("write");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());
        let mut buf = Buffer::new_lazy_diff("gaps.rs", 2, 4, 1, 1);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);

        // Single-line hunk at line 4 -> UpAndDown; multi-line hunk at lines 10..=12
        let h1 = Arc::new(DiffHunk::new(
            4..5,
            4..5,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "line 4".to_string(),
                old_lineno: None,
                new_lineno: Some(4),
                word_diff_ranges: None,
            }],
        ));
        let h2 = Arc::new(DiffHunk::new(
            10..13,
            10..13,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old 10".to_string(),
                    old_lineno: Some(10),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "line 10".to_string(),
                    old_lineno: None,
                    new_lineno: Some(10),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "line 11".to_string(),
                    old_lineno: Some(11),
                    new_lineno: Some(11),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "line 12".to_string(),
                    old_lineno: Some(12),
                    new_lineno: Some(12),
                    word_diff_ranges: None,
                },
            ],
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "gaps.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(h1),
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "gaps.rs",
            FileDiffStatus::Modified,
            1..4,
            Some(h2),
            false,
        ));

        // Commit-style diff in a MultiBuffer without base_directory -> non-expandable
        let mut commit_mb = MultiBuffer::new();
        let commit_hunk = Arc::new(DiffHunk::new(
            4..5,
            4..5,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "readonly".to_string(),
                old_lineno: None,
                new_lineno: Some(4),
                word_diff_ranges: None,
            }],
        ));
        let mut commit_buf = Buffer::new_lazy_diff("commit.rs", 1, 1, 1, 0);
        commit_buf.is_full_file = false;
        let commit_id = commit_mb.add_buffer(commit_buf);
        commit_mb.add_excerpt(Excerpt::new(
            commit_id,
            "commit.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(commit_hunk),
            true,
        ));
        let commit_dm = DisplayMap::new(commit_mb);

        let dm = DisplayMap::new(mb.clone());
        let loc0 = &dm.excerpt_locations[0];
        assert!(loc0.has_top_gap);
        assert_eq!(loc0.top_hidden, 3);
        assert!(loc0.has_bottom_gap);
        assert_eq!(loc0.bottom_hidden, 5); // lines 5..=9
        assert!(loc0.bottom_is_count_known);
        assert!(loc0.can_expand_up);
        assert!(loc0.can_expand_down);

        let loc1 = &dm.excerpt_locations[1];
        assert!(!loc1.has_top_gap);
        assert!(loc1.can_expand_up);
        assert!(loc1.has_bottom_gap);
        assert!(!loc1.bottom_is_count_known);
        assert!(loc1.can_expand_down);

        let loc_commit = &commit_dm.excerpt_locations[0];
        assert!(!loc_commit.has_top_gap);
        assert!(!loc_commit.has_bottom_gap);
        assert!(!loc_commit.can_expand_up);
        assert!(!loc_commit.can_expand_down);

        // Single-line hunk gets UpAndDown
        assert!(matches!(
            dm.resolve_display_line(2),
            Some(ResolvedDisplayLine::Code {
                expand_info: Some(ExpandInfo {
                    direction: ExpandDirection::UpAndDown,
                    excerpt_index: 0,
                }),
                ..
            })
        ));
        // Bottom fold gap of loc0 is expandable & known
        assert!(matches!(
            dm.resolve_display_line(3),
            Some(ResolvedDisplayLine::FoldGap {
                excerpt_index: 0,
                hidden_count: 5,
                is_count_known: true,
                is_expandable: true,
                ..
            })
        ));
        // Multi-line hunk 1: top row gets Up, middle gets None, last row gets Down
        assert!(matches!(
            dm.resolve_display_line(4),
            Some(ResolvedDisplayLine::Code {
                expand_info: Some(ExpandInfo {
                    direction: ExpandDirection::Up,
                    excerpt_index: 1,
                }),
                ..
            })
        ));
        assert!(matches!(
            dm.resolve_display_line(5),
            Some(ResolvedDisplayLine::Code {
                expand_info: None,
                ..
            })
        ));
        assert!(matches!(
            dm.resolve_display_line(7),
            Some(ResolvedDisplayLine::Code {
                expand_info: Some(ExpandInfo {
                    direction: ExpandDirection::Down,
                    excerpt_index: 1,
                }),
                ..
            })
        ));

        // Anchor round-trip across lazy promotion & hunk merge!
        let del_anchor = dm.code_line_anchor(4).expect("deleted anchor");
        let add_anchor = dm.code_line_anchor(5).expect("added anchor");
        assert!(del_anchor.is_deleted && del_anchor.line_number == 10);
        assert!(!add_anchor.is_deleted && add_anchor.line_number == 10);

        let mut expanded_mb = mb;
        expanded_mb.expand_excerpt(0, 0, 5);
        let expanded_dm = DisplayMap::new(expanded_mb);
        let (del_row, _, _) = expanded_dm
            .resolve_code_line_anchor(&del_anchor)
            .expect("del anchor resolves after merge");
        let (add_row, _, _) = expanded_dm
            .resolve_code_line_anchor(&add_anchor)
            .expect("add anchor resolves after merge");
        assert!(matches!(
            expanded_dm.resolve_display_line(del_row),
            Some(ResolvedDisplayLine::Code {
                text: "old 10",
                diff_kind: DiffLineKind::Deleted,
                ..
            })
        ));
        assert!(matches!(
            expanded_dm.resolve_display_line(add_row),
            Some(ResolvedDisplayLine::Code {
                text: "line 10",
                diff_kind: DiffLineKind::Added,
                ..
            })
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rebuild_for_edited_buffer_updates_gap_counts() {
        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_lines(
            "edit_gaps.rs",
            (1..=10).map(|i| format!("l{i}")).collect(),
            true,
            None,
            None,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "edit_gaps.rs",
            FileDiffStatus::Modified,
            3..6,
            None,
            true,
        ));
        let dm0 = DisplayMap::new(mb.clone());
        assert_eq!(dm0.excerpt_locations[0].top_hidden, 3);
        assert_eq!(dm0.excerpt_locations[0].bottom_hidden, 4);

        let edit = mb
            .replace_buffer_range(
                id,
                BufferPoint::new(4, 0),
                BufferPoint::new(4, 2),
                "l5a\nl5b",
            )
            .expect("insert line");
        let _ = edit;
        let dm1 = dm0.rebuild_for_edited_buffer(Arc::new(mb), id, Vec::new());
        assert_eq!(dm1.excerpt_locations[0].top_hidden, 3);
        assert_eq!(dm1.excerpt_locations[0].bottom_hidden, 4);
        assert_eq!(dm1.excerpt_locations[0].code_line_count, 4);
    }

    #[test]
    fn test_scroll_anchor_exact_and_reordered_file() {
        let mut mb1 = MultiBuffer::new();
        let b1 = Buffer::new("b.rs", (1..=6).map(|i| format!("b_{i}")).collect(), 1, 0, 0);
        let id1 = mb1.add_buffer(b1);
        mb1.add_excerpt(Excerpt::new(
            id1,
            "b.rs",
            FileDiffStatus::Modified,
            0..6,
            None,
            true,
        ));
        let dm1 = DisplayMap::new(mb1);
        // Row 0 = header, row 1 = b_1, row 2 = b_2, row 3 = b_3
        let line_h = 20.0_f32;
        let row3_y = dm1.y_for_line(3, line_h, HEADER_HEIGHT);
        let anchor = dm1
            .capture_scroll_anchor(row3_y + 7.5, line_h, HEADER_HEIGHT)
            .expect("capture scroll anchor");
        assert_eq!(anchor.file_path.as_ref(), "b.rs");
        assert_eq!(anchor.line_number, Some(3));
        assert!(!anchor.is_header);
        assert!(!anchor.is_deleted);
        assert!((anchor.pixel_offset_in_line - 7.5).abs() < 1e-6);

        // Prepend a new file "a.rs" above "b.rs"
        let mut mb2 = MultiBuffer::new();
        let a2 = Buffer::new("a.rs", (1..=5).map(|i| format!("a_{i}")).collect(), 1, 0, 0);
        let id_a = mb2.add_buffer(a2);
        mb2.add_excerpt(Excerpt::new(
            id_a,
            "a.rs",
            FileDiffStatus::Modified,
            0..5,
            None,
            true,
        ));
        let b2 = Buffer::new("b.rs", (1..=6).map(|i| format!("b_{i}")).collect(), 1, 0, 0);
        let id_b = mb2.add_buffer(b2);
        mb2.add_excerpt(Excerpt::new(
            id_b,
            "b.rs",
            FileDiffStatus::Modified,
            0..6,
            None,
            true,
        ));
        let dm2 = DisplayMap::new(mb2);

        let (resolved_row, apply_px) = dm2
            .resolve_scroll_anchor(&anchor)
            .expect("resolve shifted file anchor");
        assert!(apply_px);
        assert!(matches!(
            dm2.resolve_display_line(resolved_row),
            Some(ResolvedDisplayLine::Code { text: "b_3", .. })
        ));
    }

    #[test]
    fn test_scroll_anchor_deleted_line_closest_and_sparse_hunk() {
        // 1) Deleted DiffLine exact hit & fallback when that deleted line disappears
        let hunk1 = Arc::new(DiffHunk::new(
            10..13,
            10..12,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old_10".into(),
                    old_lineno: Some(10),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old_11".into(),
                    old_lineno: Some(11),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old_12".into(),
                    old_lineno: Some(12),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "new_10".into(),
                    old_lineno: None,
                    new_lineno: Some(10),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "ctx_11".into(),
                    old_lineno: Some(13),
                    new_lineno: Some(11),
                    word_diff_ranges: None,
                },
            ],
        ));
        let mut mb1 = MultiBuffer::new();
        let id1 = mb1.add_buffer(Buffer::new_lazy_diff("diff.rs", 10, 5, 1, 3));
        mb1.add_excerpt(Excerpt::new(
            id1,
            "diff.rs",
            FileDiffStatus::Modified,
            0..5,
            Some(hunk1),
            true,
        ));
        let dm1 = DisplayMap::new(mb1);
        let line_h = 20.0_f32;
        // Row 0 = header, row 1 = old_10, row 2 = old_11
        let y_old_11 = dm1.y_for_line(2, line_h, HEADER_HEIGHT);
        let anchor = dm1
            .capture_scroll_anchor(y_old_11 + 4.0, line_h, HEADER_HEIGHT)
            .expect("deleted line anchor");
        assert!(anchor.is_deleted);
        assert_eq!(anchor.line_number, Some(11));

        // Still present -> exact hit with apply_pixel_offset == true
        let (exact_row, exact_px) = dm1
            .resolve_scroll_anchor(&anchor)
            .expect("exact deleted hit");
        assert_eq!(exact_row, 2);
        assert!(exact_px);

        // Updated hunk where old_11 was reverted to Unchanged ctx_11 -> resolves to ctx_11 with dist == 0
        let hunk_reverted = Arc::new(DiffHunk::new(
            10..12,
            10..12,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old_10".into(),
                    old_lineno: Some(10),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "new_10".into(),
                    old_lineno: None,
                    new_lineno: Some(10),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "ctx_11".into(),
                    old_lineno: Some(11),
                    new_lineno: Some(11),
                    word_diff_ranges: None,
                },
            ],
        ));
        let mut mb_rev = MultiBuffer::new();
        let id_rev = mb_rev.add_buffer(Buffer::new_lazy_diff("diff.rs", 10, 3, 1, 1));
        mb_rev.add_excerpt(Excerpt::new(
            id_rev,
            "diff.rs",
            FileDiffStatus::Modified,
            0..3,
            Some(hunk_reverted),
            true,
        ));
        let dm_rev = DisplayMap::new(mb_rev);
        let (rev_row, rev_px) = dm_rev
            .resolve_scroll_anchor(&anchor)
            .expect("reverted deleted fallback");
        assert!(rev_px);
        assert!(matches!(
            dm_rev.resolve_display_line(rev_row),
            Some(ResolvedDisplayLine::Code { text: "ctx_11", .. })
        ));

        // Updated hunk where old_11 no longer appears in the hunk -> closest deleted line old_10 (dist > 0 => apply_px = false)
        let hunk2 = Arc::new(DiffHunk::new(
            10..11,
            10..11,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "old_10".into(),
                    old_lineno: Some(10),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "new_10".into(),
                    old_lineno: None,
                    new_lineno: Some(10),
                    word_diff_ranges: None,
                },
            ],
        ));
        let mut mb2 = MultiBuffer::new();
        let id2 = mb2.add_buffer(Buffer::new_lazy_diff("diff.rs", 10, 2, 1, 1));
        mb2.add_excerpt(Excerpt::new(
            id2,
            "diff.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(hunk2),
            true,
        ));
        let dm2 = DisplayMap::new(mb2);
        let (closest_row, closest_px) = dm2
            .resolve_scroll_anchor(&anchor)
            .expect("closest deleted fallback");
        assert!(!closest_px);
        assert!(matches!(
            dm2.resolve_display_line(closest_row),
            Some(ResolvedDisplayLine::Code { text: "old_10", .. })
        ));

        // 2) SparseHunk pure deletion + closest line fallback when edited lines deleted
        let mut mb_sparse = MultiBuffer::new();
        let baseline: Vec<String> = (1..=8).map(|i| format!("s_{i}")).collect();
        let disk = Buffer::from_disk_lines("sparse.rs", baseline.clone(), true, None, None);
        let sid = mb_sparse.add_buffer(disk);
        mb_sparse.add_excerpt(Excerpt::new(
            sid,
            "sparse.rs",
            FileDiffStatus::Modified,
            0..8,
            None,
            true,
        ));
        // Create a sparse diff by replacing line 4 ("s_4\ns_5") with a single edited line.
        mb_sparse
            .replace_buffer_range(sid, BufferPoint::new(3, 0), BufferPoint::new(4, 3), "s_4_5")
            .expect("sparse edit");
        assert!(
            mb_sparse.excerpts[0]
                .hunk
                .as_ref()
                .is_some_and(|h| h.is_sparse())
        );
        let dm_sparse = DisplayMap::new(mb_sparse.clone());
        // Row for new line 8 ("s_8"): capture anchor on line 8, then truncate lines 6..=8 in buffer.
        let row_8 = (0..dm_sparse.total_display_lines())
            .find(|&r| {
                matches!(
                    dm_sparse.resolve_display_line(r),
                    Some(ResolvedDisplayLine::Code { text: "s_8", .. })
                )
            })
            .expect("s_8 row");
        let y_8 = dm_sparse.y_for_line(row_8, line_h, HEADER_HEIGHT);
        let anchor_8 = dm_sparse
            .capture_scroll_anchor(y_8 + 5.0, line_h, HEADER_HEIGHT)
            .expect("anchor s_8");
        assert_eq!(anchor_8.line_number, Some(7)); // 8 lines -> 1 deleted+2? wait s_4_5 replaced s_4+s_5 so 7 lines total!

        // Now delete lines from row 4 to end of buffer so target line 7 vanishes -> clamps closest in SparseHunk.
        mb_sparse
            .replace_buffer_range(sid, BufferPoint::new(4, 0), BufferPoint::new(6, 3), "")
            .expect("delete tail");
        let dm_sparse_after = DisplayMap::new(mb_sparse);
        let (fallback_row, fallback_px) = dm_sparse_after
            .resolve_scroll_anchor(&anchor_8)
            .expect("sparse closest fallback");
        assert!(!fallback_px);
        assert!(matches!(
            dm_sparse_after.resolve_display_line(fallback_row),
            Some(ResolvedDisplayLine::Code { .. })
        ));
    }

    #[test]
    fn test_scroll_anchor_collapsed_vanished_gaps_and_inline_quote() {
        let dir = std::env::temp_dir().join(format!(
            "aera-dm-scroll-anchor-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let content = (1..=20)
            .map(|i| format!("l_{i}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(dir.join("g.rs"), content).expect("write");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());
        let mut buf = Buffer::new_lazy_diff("g.rs", 2, 2, 0, 0);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        let hunk = Arc::new(DiffHunk::new(
            8..10,
            8..10,
            vec![
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "l_8".into(),
                    old_lineno: Some(8),
                    new_lineno: Some(8),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "l_9".into(),
                    old_lineno: Some(9),
                    new_lineno: Some(9),
                    word_diff_ranges: None,
                },
            ],
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "g.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(hunk),
            true,
        ));

        let base_dm = DisplayMap::new(mb.clone());
        let line_h = 20.0_f32;
        // Row 0 = Header, Row 1 = TopGap, Row 2 = l_8, Row 3 = l_9, Row 4 = BottomGap
        let y_top_gap = base_dm.y_for_line(1, line_h, HEADER_HEIGHT);
        let y_first_code = base_dm.y_for_line(2, line_h, HEADER_HEIGHT);
        let gap_anchor = base_dm
            .capture_scroll_anchor(y_top_gap + 6.0, line_h, HEADER_HEIGHT)
            .expect("top gap anchor");
        assert_eq!(gap_anchor.line_number, Some(8));
        assert!(gap_anchor.pixel_offset_in_line < 0.0);
        assert!(
            ((y_top_gap + 6.0) - (y_first_code + gap_anchor.pixel_offset_in_line)).abs() < 1e-6
        );

        // Expand top gap completely -> TopGap disappears, l_8 moves to row 1, screen Y stays pinned!
        let mut expanded_mb = mb.clone();
        expanded_mb.expand_excerpt(0, 10, 0);
        let expanded_dm = DisplayMap::new(expanded_mb);
        let (row_l8, apply_px) = expanded_dm
            .resolve_scroll_anchor(&gap_anchor)
            .expect("l_8 after top gap gone");
        assert!(apply_px);
        let next_scroll_y =
            expanded_dm.y_for_line(row_l8, line_h, HEADER_HEIGHT) + gap_anchor.pixel_offset_in_line;
        let l8_screen_y = expanded_dm.y_for_line(row_l8, line_h, HEADER_HEIGHT) - next_scroll_y;
        assert!((l8_screen_y - (y_first_code - (y_top_gap + 6.0))).abs() < 1e-6);

        // BottomGap anchor captures positive offset relative to last code line l_9
        let y_bot_gap = base_dm.y_for_line(4, line_h, HEADER_HEIGHT);
        let bot_anchor = base_dm
            .capture_scroll_anchor(y_bot_gap + 3.0, line_h, HEADER_HEIGHT)
            .expect("bottom gap anchor");
        assert_eq!(bot_anchor.line_number, Some(9));
        assert!(bot_anchor.pixel_offset_in_line > 0.0);

        // InlineQuote block anchor: exact when block remains, falls back to anchored code line when removed
        let dm_quote = base_dm.with_inline_blocks(vec![InlineQuoteBlock {
            id: 99,
            excerpt_index: 0,
            after_code_offset: 0,
            height_in_lines: 2,
        }]);
        // Row 0=Header, 1=TopGap, 2=l_8, 3=Quote[0], 4=Quote[1], 5=l_9
        let y_quote_1 = dm_quote.y_for_line(4, line_h, HEADER_HEIGHT);
        let quote_anchor = dm_quote
            .capture_scroll_anchor(y_quote_1 + 4.0, line_h, HEADER_HEIGHT)
            .expect("quote anchor");
        assert_eq!(quote_anchor.inline_block, Some((99, 1)));
        assert_eq!(quote_anchor.line_number, Some(8));
        assert_eq!(
            dm_quote.resolve_scroll_anchor(&quote_anchor),
            Some((4, true))
        );
        // Block removed -> falls back to row 2 (l_8) without sub-line block pixel offset
        assert_eq!(
            base_dm.resolve_scroll_anchor(&quote_anchor),
            Some((2, false))
        );

        // Collapsed file fallback -> header (row 0, false)
        let mut collapsed_mb = mb;
        collapsed_mb.excerpts[0].is_collapsed = true;
        let collapsed_dm = DisplayMap::new(collapsed_mb);
        assert_eq!(
            collapsed_dm.resolve_scroll_anchor(&gap_anchor),
            Some((0, false))
        );

        // Vanished file -> None
        let empty_dm = DisplayMap::new(MultiBuffer::new());
        assert_eq!(empty_dm.resolve_scroll_anchor(&gap_anchor), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
