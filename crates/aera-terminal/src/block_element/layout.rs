use super::{
    BODY_PAD_BOTTOM, BODY_PAD_TOP, BORDER_HEIGHT, Bounds, Context, FONT_SIZE, HEADER_HEIGHT, Hash,
    Hasher, HeaderButtonKind, LINE_HEIGHT, Pixels, Point, Range, Rc, TerminalBlock,
    TerminalInlineQuoteSlot, Window, point, px, size,
};

/// Scaled vertical and font metrics for block-mode terminal rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockFontMetrics {
    pub font_size: f32,
    pub font_weight: gpui::FontWeight,
    pub line_height: f32,
    pub header_height: f32,
    pub status_font_size: f32,
}

impl BlockFontMetrics {
    #[must_use]
    pub fn from_font_size(font_size: f32) -> Self {
        Self::from_font(font_size, gpui::FontWeight::NORMAL)
    }

    #[must_use]
    pub fn from_font(font_size: f32, font_weight: gpui::FontWeight) -> Self {
        let fs = if font_size.is_finite() {
            font_size.clamp(6.0, 48.0)
        } else {
            FONT_SIZE
        };
        let scale = fs / FONT_SIZE;
        Self {
            font_size: fs,
            font_weight,
            line_height: (LINE_HEIGHT * scale).round().max(10.0),
            header_height: (HEADER_HEIGHT * scale).round().max(20.0),
            status_font_size: (11.0 * scale).clamp(6.0, 44.0),
        }
    }
}

impl Default for BlockFontMetrics {
    fn default() -> Self {
        Self::from_font_size(FONT_SIZE)
    }
}

#[derive(Debug, Default)]
pub struct BlockRangesCache {
    pub(super) ranges: Rc<Vec<BlockRange>>,
    pub(super) key: (usize, u64, u64, u32),
    pub(super) total_h: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockRange {
    pub block_idx: usize,
    pub block_id: u64,
    pub y_start: f64,
    pub y_end: f64,
}

pub(super) fn slots_geometry_hash(slots: &[TerminalInlineQuoteSlot]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    slots.len().hash(&mut hasher);
    for s in slots {
        s.block.id.hash(&mut hasher);
        s.block.block_id.hash(&mut hasher);
        s.block.after_line_idx.hash(&mut hasher);
        s.block.height_in_lines.hash(&mut hasher);
    }
    hasher.finish()
}

pub(super) fn block_slots_height(
    block: &TerminalBlock,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> f64 {
    if block.is_collapsed || block.lines.is_empty() || slots.is_empty() {
        return 0.0;
    }
    slots
        .iter()
        .filter(|s| s.block.block_id == block.id)
        .map(|s| s.block.height_in_lines.max(1) as f64 * f64::from(metrics.line_height))
        .sum()
}

pub(super) fn slots_height_before_line(
    block: &TerminalBlock,
    line_idx: usize,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> f64 {
    if block.is_collapsed || block.lines.is_empty() || slots.is_empty() {
        return 0.0;
    }
    let max_line = block.lines.len().saturating_sub(1);
    slots
        .iter()
        .filter(|s| s.block.block_id == block.id && s.block.after_line_idx.min(max_line) < line_idx)
        .map(|s| s.block.height_in_lines.max(1) as f64 * f64::from(metrics.line_height))
        .sum()
}

#[cfg(test)]
pub fn line_y_offset_in_block(
    block: &TerminalBlock,
    line_idx: usize,
    slots: &[TerminalInlineQuoteSlot],
) -> f64 {
    line_y_offset_in_block_with_metrics(block, line_idx, slots, BlockFontMetrics::default())
}

pub fn line_y_offset_in_block_with_metrics(
    block: &TerminalBlock,
    line_idx: usize,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> f64 {
    f64::from(metrics.header_height + BODY_PAD_TOP)
        + line_idx as f64 * f64::from(metrics.line_height)
        + slots_height_before_line(block, line_idx, slots, metrics)
}

#[cfg(test)]
pub fn slot_y_offset_in_block(
    block: &TerminalBlock,
    slot_index: usize,
    slots: &[TerminalInlineQuoteSlot],
) -> Option<f64> {
    slot_y_offset_in_block_with_metrics(block, slot_index, slots, BlockFontMetrics::default())
}

pub fn slot_y_offset_in_block_with_metrics(
    block: &TerminalBlock,
    slot_index: usize,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> Option<f64> {
    if block.is_collapsed || block.lines.is_empty() {
        return None;
    }
    let target = slots.get(slot_index)?;
    if target.block.block_id != block.id {
        return None;
    }
    let max_line = block.lines.len().saturating_sub(1);
    let anchor = target.block.after_line_idx.min(max_line);
    let mut y = f64::from(metrics.header_height + BODY_PAD_TOP)
        + (anchor + 1) as f64 * f64::from(metrics.line_height);
    for (idx, s) in slots.iter().enumerate() {
        if s.block.block_id != block.id {
            continue;
        }
        let s_anchor = s.block.after_line_idx.min(max_line);
        if s_anchor < anchor || (s_anchor == anchor && idx < slot_index) {
            y += s.block.height_in_lines.max(1) as f64 * f64::from(metrics.line_height);
        }
    }
    Some(y)
}

#[cfg(test)]
pub fn line_idx_for_body_y(
    block: &TerminalBlock,
    rel_body_y: f64,
    slots: &[TerminalInlineQuoteSlot],
) -> usize {
    line_idx_for_body_y_with_metrics(block, rel_body_y, slots, BlockFontMetrics::default())
}

pub fn line_idx_for_body_y_with_metrics(
    block: &TerminalBlock,
    rel_body_y: f64,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> usize {
    if rel_body_y <= 0.0 || block.lines.len() <= 1 {
        return 0;
    }
    let lh = f64::from(metrics.line_height);
    if !slots.iter().any(|s| s.block.block_id == block.id) {
        return ((rel_body_y / lh).floor().max(0.0) as usize).min(block.lines.len() - 1);
    }
    let mut lo = 0usize;
    let mut hi = block.lines.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let next_top =
            (mid + 1) as f64 * lh + slots_height_before_line(block, mid + 1, slots, metrics);
        if next_top <= rel_body_y {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo.min(block.lines.len() - 1)
}

pub(super) fn visible_line_range_in_block(
    block: &TerminalBlock,
    rel_vp_top: f64,
    rel_vp_bottom: f64,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> Range<usize> {
    if block.lines.is_empty() {
        return 0..0;
    }
    let lh = f64::from(metrics.line_height);
    if !slots.iter().any(|s| s.block.block_id == block.id) {
        let first = (rel_vp_top / lh).floor().max(0.0) as usize;
        let last = ((rel_vp_bottom / lh).ceil().max(0.0) as usize).min(block.lines.len());
        return first.min(last)..last;
    }
    let mut lo = 0usize;
    let mut hi = block.lines.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let line_bottom =
            (mid + 1) as f64 * lh + slots_height_before_line(block, mid, slots, metrics);
        if line_bottom <= rel_vp_top {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let first = lo;

    let mut lo2 = first;
    let mut hi2 = block.lines.len();
    while lo2 < hi2 {
        let mid = lo2 + (hi2 - lo2) / 2;
        let line_top = mid as f64 * lh + slots_height_before_line(block, mid, slots, metrics);
        if line_top < rel_vp_bottom {
            lo2 = mid + 1;
        } else {
            hi2 = mid;
        }
    }
    let last = lo2.min(block.lines.len());
    first.min(last)..last
}

pub(super) fn block_height_with_slots(
    block: &TerminalBlock,
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> f64 {
    if block.is_collapsed || block.lines.is_empty() {
        f64::from(metrics.header_height + BORDER_HEIGHT)
    } else {
        f64::from(metrics.header_height + BODY_PAD_TOP + BODY_PAD_BOTTOM + BORDER_HEIGHT)
            + block.lines.len() as f64 * f64::from(metrics.line_height)
            + block_slots_height(block, slots, metrics)
    }
}

#[cfg(test)]
pub fn compute_block_ranges_with_slots(
    blocks: &[TerminalBlock],
    slots: &[TerminalInlineQuoteSlot],
) -> (Vec<BlockRange>, f64) {
    compute_block_ranges_with_metrics(blocks, slots, BlockFontMetrics::default())
}

pub fn compute_block_ranges_with_metrics(
    blocks: &[TerminalBlock],
    slots: &[TerminalInlineQuoteSlot],
    metrics: BlockFontMetrics,
) -> (Vec<BlockRange>, f64) {
    let mut ranges = Vec::with_capacity(blocks.len());
    let mut y = 0.0_f64;
    for (idx, block) in blocks.iter().enumerate() {
        let h = block_height_with_slots(block, slots, metrics);
        ranges.push(BlockRange {
            block_idx: idx,
            block_id: block.id,
            y_start: y,
            y_end: y + h,
        });
        y += h;
    }
    (ranges, y)
}

#[inline]
pub(super) fn collapse_btn_bounds(header_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let btn_h = px(18.0);
    let y_off = ((header_bounds.size.height - btn_h) * 0.5).max(px(0.0));
    Bounds::new(
        point(
            header_bounds.origin.x + px(8.0),
            header_bounds.origin.y + y_off,
        ),
        size(px(18.0), btn_h),
    )
}

#[inline]
pub(super) fn copy_btn_bounds(header_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let btn_h = px(20.0);
    let y_off = ((header_bounds.size.height - btn_h) * 0.5).max(px(0.0));
    Bounds::new(
        point(
            header_bounds.origin.x + header_bounds.size.width - px(28.0),
            header_bounds.origin.y + y_off,
        ),
        size(px(20.0), btn_h),
    )
}

pub(super) fn sticky_header_range(
    ranges: &[BlockRange],
    current_scroll_y: f64,
    metrics: BlockFontMetrics,
) -> Option<(&BlockRange, f32)> {
    if current_scroll_y <= 0.001 {
        return None;
    }
    let idx = ranges.partition_point(|r| r.y_end <= current_scroll_y);
    let range = ranges.get(idx)?;
    if range.y_start >= current_scroll_y {
        return None;
    }
    let remaining = (range.y_end - current_scroll_y) as f32;
    let offset_y = (remaining - metrics.header_height).min(0.0);
    Some((range, offset_y))
}

pub(super) fn hit_test_header_button(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    ranges: &[BlockRange],
    current_scroll_y: f64,
    metrics: BlockFontMetrics,
) -> Option<(u64, HeaderButtonKind)> {
    // Check sticky header first since it overlays the top of the viewport.
    if let Some((sticky_range, offset_y)) = sticky_header_range(ranges, current_scroll_y, metrics) {
        let sticky_bounds = Bounds::new(
            point(bounds.origin.x, bounds.origin.y + px(offset_y)),
            size(bounds.size.width, px(metrics.header_height)),
        );
        if sticky_bounds.contains(&pos) {
            if copy_btn_bounds(sticky_bounds).contains(&pos) {
                return Some((sticky_range.block_id, HeaderButtonKind::Copy));
            }
            return Some((sticky_range.block_id, HeaderButtonKind::Collapse));
        }
    }

    let rel_y = f64::from(f32::from(pos.y - bounds.origin.y)) + current_scroll_y;
    let idx = ranges.partition_point(|r| r.y_end <= rel_y);
    let range = ranges.get(idx)?;
    if rel_y < range.y_start || rel_y >= range.y_start + f64::from(metrics.header_height) {
        return None;
    }
    let header_top = bounds.origin.y + px((range.y_start - current_scroll_y) as f32);
    let header_bounds = Bounds::new(
        point(bounds.origin.x, header_top),
        size(bounds.size.width, px(metrics.header_height)),
    );
    if copy_btn_bounds(header_bounds).contains(&pos) {
        return Some((range.block_id, HeaderButtonKind::Copy));
    }
    // Clicking the chevron or anywhere on the header (excluding the copy button) toggles collapse.
    if collapse_btn_bounds(header_bounds).contains(&pos) || header_bounds.contains(&pos) {
        return Some((range.block_id, HeaderButtonKind::Collapse));
    }
    None
}

/// Callback invoked for per-block header actions (toggle collapse, copy output).
pub type BlockActionCallback<V> = Rc<dyn Fn(&mut V, u64, &mut Window, &mut Context<V>)>;

/// Callback invoked when an inline quote slot's measured height changes.
pub type SlotResizeCallback<V> = Rc<dyn Fn(&mut V, u64, usize, &mut Context<V>)>;
