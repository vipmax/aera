use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AvailableSpace, Bounds, DecorationRun, Element, ElementId, Font, GlobalElementId, Half,
    HighlightStyle, Hsla, InspectorElementId, LayoutId, LineLayout, Pixels, Point, SharedString,
    Size, StrikethroughStyle, Style, TextAlign, TextOverflow, TextRun, TextStyle, TruncateFrom,
    UnderlineStyle, WhiteSpace, Window, WrapBoundary, WrappedLine, fill, point, px, size,
    underline_y_offset,
};
use smallvec::SmallVec;

use crate::chat_search::ChatSearchResults;
use crate::markdown::{MarkdownLink, build_table_layout, parse_markdown_inline_plain};
use crate::model::{BlockKind, ChatBlockItem};
use crate::theme::ChatTheme;

pub type HighlightRun = (Range<usize>, HighlightStyle);
pub type SharedHighlights = Rc<[HighlightRun]>;
pub type SharedLinks = Rc<[MarkdownLink]>;

const MAX_SHAPED_TEXT_ENTRIES: usize = 512;

#[derive(Default)]
struct ShapedKeyHasher(u64);

impl Hasher for ShapedKeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3) ^ u64::from(b);
        }
    }

    #[inline]
    fn write_u64(&mut self, val: u64) {
        self.0 ^= val;
        self.0 = self.0.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(27);
    }

    #[inline]
    fn write_usize(&mut self, val: usize) {
        self.write_u64(val as u64);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct TextShapeStyleKey {
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    white_space: WhiteSpace,
    line_clamp: Option<usize>,
    scale_factor_bits: u32,
}

impl TextShapeStyleKey {
    #[inline]
    fn from_style(
        text_style: &TextStyle,
        font_size: Pixels,
        line_height: Pixels,
        scale_factor_bits: u32,
    ) -> Self {
        Self {
            font: text_style.font(),
            font_size,
            line_height,
            white_space: text_style.white_space,
            line_clamp: text_style.line_clamp,
            scale_factor_bits,
        }
    }
}

pub struct ShapedTextData {
    pub lines: SmallVec<[Rc<WrappedLine>; 1]>,
    pub len: usize,
    pub line_height: Pixels,
    pub wrap_width: Option<Pixels>,
    pub size: Size<Pixels>,
    /// Cumulative size of `lines[..lines.len().saturating_sub(1)]` for O(1) incremental line append.
    prefix_size: Size<Pixels>,
}

impl std::fmt::Debug for ShapedTextData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShapedTextData")
            .field("lines", &self.lines.len())
            .field("len", &self.len)
            .field("line_height", &self.line_height)
            .field("wrap_width", &self.wrap_width)
            .field("size", &self.size)
            .field("prefix_size", &self.prefix_size)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VisualLineInfo {
    pub byte_range: Range<usize>,
    /// Unclamped visual-line end offset for selection extension (`Shift+End`/`Cmd+Shift+Right`).
    pub selection_end: usize,
    pub caret_x: Pixels,
    pub y_top: Pixels,
    pub line_height: Pixels,
}

#[derive(Clone, Copy, Debug)]
struct VisualSubLine<'a> {
    line: &'a WrappedLine,
    line_start_ix: usize,
    vis_start: usize,
    vis_end: usize,
    is_last_vis: bool,
    y_top: Pixels,
    aligned_left: Pixels,
    vis_start_x: Pixels,
}

#[derive(Clone)]
pub struct ChatTextLayout {
    shaped: Option<Rc<ShapedTextData>>,
    bounds: Bounds<Pixels>,
    text_align: TextAlign,
}

impl Default for ChatTextLayout {
    fn default() -> Self {
        Self {
            shaped: None,
            bounds: Bounds::default(),
            text_align: TextAlign::Left,
        }
    }
}

impl std::fmt::Debug for ChatTextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatTextLayout")
            .field("shaped", &self.shaped)
            .field("bounds", &self.bounds)
            .field("text_align", &self.text_align)
            .finish()
    }
}

impl ChatTextLayout {
    #[inline]
    pub fn line_layouts(&self) -> &[Rc<WrappedLine>] {
        self.shaped.as_deref().map_or(&[], |s| s.lines.as_slice())
    }

    #[inline]
    pub fn line_height(&self) -> Pixels {
        self.shaped.as_deref().map_or(px(0.), |s| s.line_height)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.shaped.as_deref().map_or(0, |s| s.len)
    }

    fn wrap_boundary_byte_index(line: &WrappedLine, wrap_ix: usize) -> usize {
        let line_len = line.len();
        line.wrap_boundaries
            .get(wrap_ix)
            .and_then(|wb| {
                line.unwrapped_layout
                    .runs
                    .get(wb.run_ix)
                    .and_then(|run| run.glyphs.get(wb.glyph_ix))
                    .map(|glyph| glyph.index.min(line_len))
            })
            .unwrap_or(line_len)
    }

    fn sub_line_at<'a>(
        &'a self,
        line: &'a WrappedLine,
        line_start_ix: usize,
        line_top_y: Pixels,
        line_height: Pixels,
        wrap_k: usize,
    ) -> VisualSubLine<'a> {
        let line_len = line.len();
        let wrap_count = line.wrap_boundaries.len();
        let k = wrap_k.min(wrap_count);
        let is_last_vis = k == wrap_count;
        let vis_start = if k == 0 {
            0
        } else {
            Self::wrap_boundary_byte_index(line, k - 1)
        };
        let next_wb = line.wrap_boundaries.get(k);
        let vis_end = if next_wb.is_some() {
            Self::wrap_boundary_byte_index(line, k).clamp(vis_start, line_len)
        } else {
            line_len
        };
        let vis_start_x = line.unwrapped_layout.x_for_index(vis_start);
        let aligned_left = aligned_origin_x(
            self.bounds.origin,
            self.bounds.size.width,
            vis_start_x,
            self.text_align,
            &line.unwrapped_layout,
            next_wb,
        );
        VisualSubLine {
            line,
            line_start_ix,
            vis_start,
            vis_end,
            is_last_vis,
            y_top: line_top_y + line_height * (k as f32),
            aligned_left,
            vis_start_x,
        }
    }

    fn find_sub_line_for_index<'a>(
        &'a self,
        shaped: &'a ShapedTextData,
        index: usize,
    ) -> Option<(usize, usize, Pixels, VisualSubLine<'a>)> {
        if shaped.lines.is_empty() {
            return None;
        }
        let line_height = shaped.line_height;
        let mut cur_y = self.bounds.top();
        let mut line_start_ix = 0usize;

        for (line_ix, line) in shaped.lines.iter().enumerate() {
            let line_len = line.len();
            let line_end_ix = line_start_ix + line_len;
            let is_last_line = line_ix + 1 == shaped.lines.len();
            if index <= line_end_ix || is_last_line {
                let local_ix = index.saturating_sub(line_start_ix).min(line_len);
                let wrap_count = line.wrap_boundaries.len();
                let mut vis_start = 0usize;
                let mut matched_k = wrap_count;
                for k in 0..=wrap_count {
                    let is_last_vis = k == wrap_count;
                    let vis_end = if is_last_vis {
                        line_len
                    } else {
                        Self::wrap_boundary_byte_index(line, k).clamp(vis_start, line_len)
                    };
                    if is_last_vis || (local_ix >= vis_start && local_ix < vis_end) {
                        matched_k = k;
                        break;
                    }
                    vis_start = vis_end;
                }
                let sub =
                    self.sub_line_at(line.as_ref(), line_start_ix, cur_y, line_height, matched_k);
                return Some((line_ix, matched_k, cur_y, sub));
            }
            cur_y += line.size(line_height).height;
            line_start_ix += line_len + 1;
        }
        None
    }

    fn max_caret_offset_on_sub_line(sub: &VisualSubLine<'_>, plain: &str) -> usize {
        let start = clamp_char_boundary(plain, sub.line_start_ix + sub.vis_start);
        let end = clamp_char_boundary(plain, sub.line_start_ix + sub.vis_end);
        if sub.is_last_vis || end <= start {
            end
        } else {
            aera_text::prev_char_boundary(plain, end).max(start)
        }
    }

    fn offset_for_x_on_sub_line(sub: &VisualSubLine<'_>, plain: &str, target_x: Pixels) -> usize {
        let global_start = clamp_char_boundary(plain, sub.line_start_ix + sub.vis_start);
        let global_max = Self::max_caret_offset_on_sub_line(sub, plain);
        let rel_x = sub.vis_start_x + (target_x - sub.aligned_left);
        let local_ix = sub.line.unwrapped_layout.closest_index_for_x(rel_x);
        let raw_global = (sub.line_start_ix + local_ix).clamp(global_start, global_max);
        clamp_char_boundary(plain, raw_global).clamp(global_start, global_max)
    }

    /// Computes the exact screen-space caret quad for local byte `index` within this layout.
    pub(crate) fn caret_rect_for_index(&self, index: usize) -> Option<Bounds<Pixels>> {
        let shaped = self.shaped.as_deref()?;
        let line_height = if shaped.line_height > px(0.) {
            shaped.line_height
        } else {
            self.bounds.size.height.max(px(14.))
        };
        let caret_h = (line_height - px(2.)).max(px(1.));
        let clamped_ix = index.min(shaped.len);
        let Some((_, _, _, sub)) = self.find_sub_line_for_index(shaped, clamped_ix) else {
            return Some(Bounds::new(
                point(self.bounds.left(), self.bounds.top() + px(1.)),
                size(px(2.), caret_h),
            ));
        };
        let local_ix = clamped_ix
            .saturating_sub(sub.line_start_ix)
            .clamp(sub.vis_start, sub.vis_end);
        let x =
            sub.aligned_left + (sub.line.unwrapped_layout.x_for_index(local_ix) - sub.vis_start_x);
        Some(Bounds::new(
            point(x, sub.y_top + px(1.)),
            size(px(2.), caret_h),
        ))
    }

    /// Returns the visual-line byte range (with wrapped non-last end clamped to stay on the line)
    /// and caret screen coordinates for local byte `index`.
    pub(crate) fn visual_line_for_index(
        &self,
        plain: &str,
        index: usize,
    ) -> Option<VisualLineInfo> {
        let shaped = self.shaped.as_deref()?;
        let line_height = if shaped.line_height > px(0.) {
            shaped.line_height
        } else {
            self.bounds.size.height.max(px(14.))
        };
        let clamped_ix = clamp_char_boundary(plain, index);
        let Some((_, _, _, sub)) = self.find_sub_line_for_index(shaped, clamped_ix) else {
            return Some(VisualLineInfo {
                byte_range: 0..0,
                selection_end: 0,
                caret_x: self.bounds.left(),
                y_top: self.bounds.top(),
                line_height,
            });
        };
        let start = clamp_char_boundary(plain, sub.line_start_ix + sub.vis_start);
        let selection_end = clamp_char_boundary(plain, sub.line_start_ix + sub.vis_end).max(start);
        let end = Self::max_caret_offset_on_sub_line(&sub, plain);
        let local_ix = clamped_ix
            .saturating_sub(sub.line_start_ix)
            .clamp(sub.vis_start, sub.vis_end);
        let caret_x =
            sub.aligned_left + (sub.line.unwrapped_layout.x_for_index(local_ix) - sub.vis_start_x);
        Some(VisualLineInfo {
            byte_range: start..end,
            selection_end,
            caret_x,
            y_top: sub.y_top,
            line_height,
        })
    }

    /// Moves one visual line up or down inside this layout toward `target_x`.
    /// Returns `None` if `index` is already on the first (for up) or last (for down) visual line.
    pub(crate) fn index_on_adjacent_visual_line(
        &self,
        plain: &str,
        index: usize,
        down: bool,
        target_x: Pixels,
    ) -> Option<usize> {
        let shaped = self.shaped.as_deref()?;
        let line_height = shaped.line_height;
        let (line_ix, wrap_k, line_top_y, cur_sub) =
            self.find_sub_line_for_index(shaped, clamp_char_boundary(plain, index))?;
        let cur_line = shaped.lines[line_ix].as_ref();
        let target_sub = if down {
            if wrap_k < cur_line.wrap_boundaries.len() {
                self.sub_line_at(
                    cur_line,
                    cur_sub.line_start_ix,
                    line_top_y,
                    line_height,
                    wrap_k + 1,
                )
            } else {
                let next_line = shaped.lines.get(line_ix + 1)?.as_ref();
                let next_start_ix = cur_sub.line_start_ix + cur_line.len() + 1;
                let next_top_y = line_top_y + cur_line.size(line_height).height;
                self.sub_line_at(next_line, next_start_ix, next_top_y, line_height, 0)
            }
        } else if wrap_k > 0 {
            self.sub_line_at(
                cur_line,
                cur_sub.line_start_ix,
                line_top_y,
                line_height,
                wrap_k - 1,
            )
        } else {
            let prev_line_ix = line_ix.checked_sub(1)?;
            let prev_line = shaped.lines[prev_line_ix].as_ref();
            let prev_start_ix = cur_sub.line_start_ix.saturating_sub(prev_line.len() + 1);
            let prev_top_y = line_top_y - prev_line.size(line_height).height;
            self.sub_line_at(
                prev_line,
                prev_start_ix,
                prev_top_y,
                line_height,
                prev_line.wrap_boundaries.len(),
            )
        };
        Some(Self::offset_for_x_on_sub_line(&target_sub, plain, target_x))
    }

    /// Maps `target_x` onto the first (`top_line = true`) or last (`top_line = false`) visual line
    /// of this layout.
    pub(crate) fn index_on_edge_visual_line(
        &self,
        plain: &str,
        top_line: bool,
        target_x: Pixels,
    ) -> usize {
        let Some(shaped) = self.shaped.as_deref() else {
            return if top_line { 0 } else { plain.len() };
        };
        if shaped.lines.is_empty() {
            return if top_line { 0 } else { plain.len() };
        }
        let line_height = shaped.line_height;
        let sub = if top_line {
            self.sub_line_at(
                shaped.lines[0].as_ref(),
                0,
                self.bounds.top(),
                line_height,
                0,
            )
        } else {
            let mut cur_y = self.bounds.top();
            let mut line_start_ix = 0usize;
            for line in &shaped.lines[..shaped.lines.len() - 1] {
                cur_y += line.size(line_height).height;
                line_start_ix += line.len() + 1;
            }
            let last = shaped.lines[shaped.lines.len() - 1].as_ref();
            self.sub_line_at(
                last,
                line_start_ix,
                cur_y,
                line_height,
                last.wrap_boundaries.len(),
            )
        };
        Self::offset_for_x_on_sub_line(&sub, plain, target_x)
    }

    pub fn index_for_position(&self, position: Point<Pixels>) -> Result<usize, usize> {
        let Some(shaped) = self.shaped.as_deref() else {
            return Err(0);
        };
        if position.y < self.bounds.top() {
            return Err(0);
        }
        let line_height = shaped.line_height;
        let mut line_origin = self.bounds.origin;
        let mut line_start_ix = 0usize;
        for line in &shaped.lines {
            let line_bottom = line_origin.y + line.size(line_height).height;
            if position.y > line_bottom {
                line_origin.y = line_bottom;
                line_start_ix += line.len() + 1;
            } else {
                let position_within_line = position - line_origin;
                return match line.index_for_position(position_within_line, line_height) {
                    Ok(index_within_line) => Ok(line_start_ix + index_within_line),
                    Err(index_within_line) => Err(line_start_ix + index_within_line),
                };
            }
        }
        Err(line_start_ix.saturating_sub(1))
    }

    #[cfg(test)]
    pub fn position_for_index(&self, index: usize) -> Option<Point<Pixels>> {
        let shaped = self.shaped.as_deref()?;
        let line_height = shaped.line_height;
        let mut line_origin = self.bounds.origin;
        let mut line_start_ix = 0usize;
        for line in &shaped.lines {
            let line_end_ix = line_start_ix + line.len();
            if index < line_start_ix {
                break;
            }
            if index > line_end_ix {
                line_origin.y += line.size(line_height).height;
                line_start_ix = line_end_ix + 1;
                continue;
            }
            let ix_within_line = index - line_start_ix;
            return Some(line_origin + line.position_for_index(ix_within_line, line_height)?);
        }
        None
    }
}

struct CachedShapedEntry {
    last_used: u64,
    plain: SharedString,
    highlights: SharedHighlights,
    style: TextShapeStyleKey,
    unwrapped: Option<Rc<ShapedTextData>>,
    wrapped: Option<(Pixels, Rc<ShapedTextData>)>,
}

#[derive(Default)]
pub(crate) struct ShapedTextCache {
    entries: HashMap<(u64, usize), CachedShapedEntry, BuildHasherDefault<ShapedKeyHasher>>,
    clock: u64,
}

impl std::fmt::Debug for ShapedTextCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShapedTextCache")
            .field("entries", &self.entries.len())
            .field("clock", &self.clock)
            .finish()
    }
}

#[inline]
fn shared_str_eq(a: &SharedString, b: &SharedString) -> bool {
    (a.as_ptr() == b.as_ptr() && a.len() == b.len()) || a == b
}

#[inline]
fn shared_highlights_eq(a: &SharedHighlights, b: &SharedHighlights) -> bool {
    Rc::ptr_eq(a, b) || a.as_ref() == b.as_ref()
}

impl ShapedTextCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn evict_coldest_if_full(&mut self, incoming_key: (u64, usize)) {
        if self.entries.contains_key(&incoming_key) || self.entries.len() < MAX_SHAPED_TEXT_ENTRIES
        {
            return;
        }
        let target = MAX_SHAPED_TEXT_ENTRIES * 3 / 4;
        let drop_count = self.entries.len().saturating_sub(target);
        if drop_count == 0 {
            return;
        }
        let mut ages: Vec<(u64, (u64, usize))> = self
            .entries
            .iter()
            .map(|(&k, entry)| (entry.last_used, k))
            .collect();
        if drop_count < ages.len() {
            ages.select_nth_unstable_by_key(drop_count - 1, |&(age, _)| age);
        }
        for &(_, k) in &ages[..drop_count.min(ages.len())] {
            self.entries.remove(&k);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_shape(
        &mut self,
        item_id: u64,
        subkey: usize,
        plain: &SharedString,
        highlights: &SharedHighlights,
        text_style: &TextStyle,
        style_key: &TextShapeStyleKey,
        wrap_width: Option<Pixels>,
        window: &mut Window,
    ) -> Rc<ShapedTextData> {
        let key = (item_id, subkey);
        let tick = self.tick();

        let mut incremental_prev: Option<(SharedString, SharedHighlights, Rc<ShapedTextData>)> =
            None;

        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = tick;
            if shared_str_eq(&entry.plain, plain)
                && shared_highlights_eq(&entry.highlights, highlights)
                && &entry.style == style_key
            {
                match wrap_width {
                    None => {
                        if let Some(ref shaped) = entry.unwrapped {
                            return Rc::clone(shaped);
                        }
                    }
                    Some(w) => {
                        if let Some((cached_w, ref shaped)) = entry.wrapped
                            && cached_w == w
                        {
                            return Rc::clone(shaped);
                        }
                    }
                }
            } else {
                if &entry.style == style_key && text_style.line_clamp.is_none() {
                    let prev_shaped = match wrap_width {
                        None => entry.unwrapped.clone(),
                        Some(w) => entry
                            .wrapped
                            .as_ref()
                            .and_then(|(cw, s)| (*cw == w).then(|| Rc::clone(s))),
                    };
                    if let Some(prev_shaped) = prev_shaped {
                        incremental_prev = Some((
                            entry.plain.clone(),
                            Rc::clone(&entry.highlights),
                            prev_shaped,
                        ));
                    }
                }
                entry.plain = plain.clone();
                entry.highlights = Rc::clone(highlights);
                entry.style = style_key.clone();
                entry.unwrapped = None;
                entry.wrapped = None;
            }
        }

        let shaped = incremental_prev
            .and_then(|(old_plain, old_highlights, old_shaped)| {
                try_shape_text_incremental(
                    &old_plain,
                    old_highlights.as_ref(),
                    &old_shaped,
                    plain,
                    highlights.as_ref(),
                    text_style,
                    style_key.font_size,
                    style_key.line_height,
                    wrap_width,
                    window,
                )
            })
            .map_or_else(
                || {
                    Rc::new(shape_text_uncached(
                        plain,
                        highlights.as_ref(),
                        text_style,
                        style_key.font_size,
                        style_key.line_height,
                        wrap_width,
                        None,
                        window,
                    ))
                },
                Rc::new,
            );

        self.evict_coldest_if_full(key);
        let entry = self
            .entries
            .entry(key)
            .or_insert_with(|| CachedShapedEntry {
                last_used: tick,
                plain: plain.clone(),
                highlights: Rc::clone(highlights),
                style: style_key.clone(),
                unwrapped: None,
                wrapped: None,
            });
        entry.last_used = tick;
        match wrap_width {
            None => entry.unwrapped = Some(Rc::clone(&shaped)),
            Some(w) => entry.wrapped = Some((w, Rc::clone(&shaped))),
        }
        shaped
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextAnchor {
    pub item_id: u64,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatSelection {
    pub anchor: TextAnchor,
    pub focus: TextAnchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveCaret {
    pub item_idx: usize,
    pub offset: usize,
}

#[derive(Clone)]
pub struct RenderedTextBlock {
    pub item_id: u64,
    pub idx: usize,
    pub base_offset: usize,
    pub plain: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: ChatTextLayout,
    pub links: SharedLinks,
}

impl std::fmt::Debug for RenderedTextBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedTextBlock")
            .field("item_id", &self.item_id)
            .field("idx", &self.idx)
            .field("bounds", &self.bounds)
            .field("links", &self.links)
            .finish_non_exhaustive()
    }
}

pub struct SelectableText {
    highlights: Option<SharedHighlights>,
    item_id: u64,
    item_idx: usize,
    base_offset: usize,
    plain: SharedString,
    links: SharedLinks,
    sel_range: Option<Range<usize>>,
    quote_ranges: Vec<Range<usize>>,
    search_results: Option<ChatSearchResults>,
    registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
    shaped_cache: Option<(Rc<RefCell<ShapedTextCache>>, usize)>,
    shaped_slot: Rc<RefCell<Option<Rc<ShapedTextData>>>>,
    layout: ChatTextLayout,
}

impl std::fmt::Debug for SelectableText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectableText")
            .field("item_id", &self.item_id)
            .field("item_idx", &self.item_idx)
            .field("base_offset", &self.base_offset)
            .field("links", &self.links)
            .field("sel_range", &self.sel_range)
            .field("quote_ranges", &self.quote_ranges)
            .finish_non_exhaustive()
    }
}

impl SelectableText {
    pub fn new(
        item_id: u64,
        item_idx: usize,
        plain: SharedString,
        links: SharedLinks,
        sel_range: Option<Range<usize>>,
        registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
    ) -> Self {
        Self {
            highlights: None,
            item_id,
            item_idx,
            base_offset: 0,
            plain,
            links,
            sel_range,
            quote_ranges: Vec::new(),
            search_results: None,
            registry,
            shaped_cache: None,
            shaped_slot: Rc::new(RefCell::new(None)),
            layout: ChatTextLayout::default(),
        }
    }

    pub fn with_highlights(mut self, highlights: SharedHighlights) -> Self {
        self.highlights = Some(highlights);
        self
    }

    pub(crate) fn with_shaped_cache(
        mut self,
        cache: Rc<RefCell<ShapedTextCache>>,
        subkey: usize,
    ) -> Self {
        self.shaped_cache = Some((cache, subkey));
        self
    }

    pub fn with_base_offset(mut self, base_offset: usize) -> Self {
        self.base_offset = base_offset;
        self
    }

    pub fn with_quote_ranges(mut self, quote_ranges: Vec<Range<usize>>) -> Self {
        self.quote_ranges = quote_ranges;
        self
    }

    pub fn with_search_results(mut self, search_results: Option<ChatSearchResults>) -> Self {
        self.search_results = search_results;
        self
    }
}

fn compute_text_runs(
    text: &str,
    default_style: &TextStyle,
    highlights: &[HighlightRun],
) -> Vec<TextRun> {
    if highlights.is_empty() {
        return vec![default_style.to_run(text.len())];
    }
    let mut runs = Vec::with_capacity(highlights.len() * 2 + 1);
    let mut ix = 0usize;
    for (range, highlight) in highlights {
        if range.start >= text.len() {
            continue;
        }
        let start = range.start.max(ix);
        let end = range.end.min(text.len());
        if start >= end {
            continue;
        }
        if ix < start {
            debug_assert!(text.is_char_boundary(start));
            runs.push(default_style.to_run(start - ix));
        }
        debug_assert!(text.is_char_boundary(start));
        debug_assert!(text.is_char_boundary(end));
        runs.push(
            default_style
                .clone()
                .highlight(*highlight)
                .to_run(end - start),
        );
        ix = end;
    }
    if ix < text.len() {
        runs.push(default_style.to_run(text.len() - ix));
    }
    runs
}

#[allow(clippy::too_many_arguments)]
fn shape_text_uncached(
    plain: &SharedString,
    highlights: &[HighlightRun],
    text_style: &TextStyle,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    truncate_width: Option<(Pixels, SharedString, TruncateFrom)>,
    window: &Window,
) -> ShapedTextData {
    let single_run_buf;
    let runs_vec_buf;
    let runs: &[TextRun] = if highlights.is_empty() {
        single_run_buf = [text_style.to_run(plain.len())];
        &single_run_buf
    } else {
        runs_vec_buf = compute_text_runs(plain.as_ref(), text_style, highlights);
        &runs_vec_buf
    };

    let (text, owned_runs): (SharedString, Option<Vec<TextRun>>) =
        if let Some((trunc_w, affix, from)) = truncate_width {
            let mut line_wrapper = window
                .text_system()
                .line_wrapper(text_style.font(), font_size);
            if let Some(max_lines) = text_style.line_clamp
                && let Some(w) = wrap_width
            {
                let (t, r) = line_wrapper.truncate_wrapped_line(
                    plain.clone(),
                    w,
                    max_lines,
                    &affix,
                    runs,
                    from,
                );
                (t, Some(r.into_owned()))
            } else if let Ok(unclipped) =
                window
                    .text_system()
                    .shape_text(plain.clone(), font_size, runs, None, None)
                && unclipped
                    .iter()
                    .all(|line| line.size(line_height).width <= trunc_w)
            {
                (plain.clone(), None)
            } else {
                let (t, r) = line_wrapper.truncate_line(plain.clone(), trunc_w, &affix, runs, from);
                (t, Some(r.into_owned()))
            }
        } else {
            (plain.clone(), None)
        };

    let active_runs = owned_runs.as_deref().unwrap_or(runs);
    let len = text.len();
    let (lines, len) = window
        .text_system()
        .shape_text(
            text,
            font_size,
            active_runs,
            wrap_width,
            text_style.line_clamp,
        )
        .map_or_default(|lines| (lines, len));

    let mut out_size: Size<Pixels> = Size::default();
    let mut prefix_size: Size<Pixels> = Size::default();
    let line_count = lines.len();
    let mut rc_lines: SmallVec<[Rc<WrappedLine>; 1]> = SmallVec::with_capacity(line_count);
    for (ix, line) in lines.into_iter().enumerate() {
        let line_size = line.size(line_height);
        out_size.height += line_size.height;
        out_size.width = out_size.width.max(line_size.width).ceil();
        if ix + 1 < line_count {
            prefix_size = out_size;
        }
        rc_lines.push(Rc::new(line));
    }

    ShapedTextData {
        lines: rc_lines,
        len,
        line_height,
        wrap_width,
        size: out_size,
        prefix_size,
    }
}

/// Checks whether all highlight runs overlapping `[0..split_at)` are identical between `old` and
/// `new`, returning the index in `new` where suffix runs starting at `>= split_at` begin.
fn highlights_prefix_equal(
    old: &[HighlightRun],
    new: &[HighlightRun],
    split_at: usize,
) -> Option<usize> {
    let mut i = 0;
    loop {
        let old_in = old.get(i).is_some_and(|(r, _)| r.start < split_at);
        let new_in = new.get(i).is_some_and(|(r, _)| r.start < split_at);
        if !old_in && !new_in {
            break;
        }
        if !old_in || !new_in {
            return None;
        }
        if old[i] != new[i] || old[i].0.end > split_at {
            return None;
        }
        i += 1;
    }
    if old[i..].iter().any(|(r, _)| r.start < split_at)
        || new[i..].iter().any(|(r, _)| r.start < split_at)
    {
        return None;
    }
    Some(i)
}

#[allow(clippy::too_many_arguments)]
fn try_shape_text_incremental(
    old_plain: &SharedString,
    old_highlights: &[HighlightRun],
    old_shaped: &ShapedTextData,
    new_plain: &SharedString,
    new_highlights: &[HighlightRun],
    text_style: &TextStyle,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    window: &Window,
) -> Option<ShapedTextData> {
    if text_style.line_clamp.is_some()
        || old_shaped.lines.len() < 2
        || old_shaped.len != old_plain.len()
        || old_shaped.line_height != line_height
        || old_shaped.wrap_width != wrap_width
    {
        return None;
    }
    let split_at = old_plain.rfind('\n')? + 1;
    if new_plain.len() < split_at
        || new_plain.as_bytes()[..split_at] != old_plain.as_bytes()[..split_at]
    {
        return None;
    }
    let tail_hl_start = highlights_prefix_equal(old_highlights, new_highlights, split_at)?;

    let tail_plain: SharedString = new_plain[split_at..].to_owned().into();
    let tail_highlights: Vec<HighlightRun> = new_highlights[tail_hl_start..]
        .iter()
        .map(|(r, style)| ((r.start - split_at)..(r.end - split_at), *style))
        .collect();
    let tail_shaped = shape_text_uncached(
        &tail_plain,
        &tail_highlights,
        text_style,
        font_size,
        line_height,
        wrap_width,
        None,
        window,
    );
    if tail_shaped.lines.is_empty() {
        return None;
    }

    let stable_line_count = old_shaped.lines.len() - 1;
    let mut lines: SmallVec<[Rc<WrappedLine>; 1]> =
        SmallVec::with_capacity(stable_line_count + tail_shaped.lines.len());
    lines.extend(old_shaped.lines[..stable_line_count].iter().cloned());
    lines.extend(tail_shaped.lines);

    let size = Size {
        width: old_shaped.prefix_size.width.max(tail_shaped.size.width),
        height: old_shaped.prefix_size.height + tail_shaped.size.height,
    };
    let prefix_size = Size {
        width: old_shaped
            .prefix_size
            .width
            .max(tail_shaped.prefix_size.width),
        height: old_shaped.prefix_size.height + tail_shaped.prefix_size.height,
    };

    Some(ShapedTextData {
        lines,
        len: new_plain.len(),
        line_height,
        wrap_width,
        size,
        prefix_size,
    })
}

#[inline]
fn decoration_from_text_style(
    text_style: &TextStyle,
    highlight: Option<&HighlightStyle>,
    len: u32,
) -> DecorationRun {
    let mut color = text_style.color;
    let mut background_color = text_style.background_color;
    let mut underline = text_style.underline;
    let mut strikethrough = text_style.strikethrough;
    if let Some(hl) = highlight {
        if let Some(c) = hl.color {
            color = color.blend(c);
        }
        if let Some(factor) = hl.fade_out {
            color.fade_out(factor);
        }
        if let Some(bg) = hl.background_color {
            background_color = Some(bg);
        }
        if let Some(u) = hl.underline {
            underline = Some(u);
        }
        if let Some(s) = hl.strikethrough {
            strikethrough = Some(s);
        }
    }
    DecorationRun {
        len,
        color,
        background_color,
        underline,
        strikethrough,
    }
}

#[inline]
fn push_coalesced_decoration(out: &mut SmallVec<[DecorationRun; 8]>, next: DecorationRun) {
    if next.len == 0 {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.color == next.color
        && last.underline == next.underline
        && last.strikethrough == next.strikethrough
        && last.background_color == next.background_color
    {
        last.len += next.len;
    } else {
        out.push(next);
    }
}

fn build_line_decorations(
    line_start: usize,
    line_len: usize,
    text_style: &TextStyle,
    highlights: &[HighlightRun],
    hl_ix: &mut usize,
    out: &mut SmallVec<[DecorationRun; 8]>,
) {
    out.clear();
    if line_len == 0 {
        return;
    }
    let line_end = line_start + line_len;
    if *hl_ix < highlights.len() && highlights[*hl_ix].0.end <= line_start {
        if *hl_ix == 0 {
            *hl_ix = highlights.partition_point(|(range, _)| range.end <= line_start);
        } else {
            while *hl_ix < highlights.len() && highlights[*hl_ix].0.end <= line_start {
                *hl_ix += 1;
            }
        }
    }
    if *hl_ix >= highlights.len() || highlights[*hl_ix].0.start >= line_end {
        out.push(decoration_from_text_style(
            text_style,
            None,
            line_len as u32,
        ));
        return;
    }

    let mut pos = line_start;
    let mut j = *hl_ix;
    while pos < line_end {
        while j < highlights.len() && highlights[j].0.end <= pos {
            j += 1;
        }
        if j >= highlights.len() || highlights[j].0.start >= line_end {
            push_coalesced_decoration(
                out,
                decoration_from_text_style(text_style, None, (line_end - pos) as u32),
            );
            break;
        }
        let (ref range, ref style) = highlights[j];
        if range.start > pos {
            let gap_end = range.start.min(line_end);
            push_coalesced_decoration(
                out,
                decoration_from_text_style(text_style, None, (gap_end - pos) as u32),
            );
            pos = gap_end;
        } else {
            let seg_end = range.end.min(line_end);
            if seg_end > pos {
                push_coalesced_decoration(
                    out,
                    decoration_from_text_style(text_style, Some(style), (seg_end - pos) as u32),
                );
                pos = seg_end;
            }
            if range.end <= line_end {
                j += 1;
            }
        }
    }
    *hl_ix = j;
}

fn aligned_origin_x(
    origin: Point<Pixels>,
    align_width: Pixels,
    last_glyph_x: Pixels,
    align: TextAlign,
    layout: &LineLayout,
    wrap_boundary: Option<&WrapBoundary>,
) -> Pixels {
    if matches!(align, TextAlign::Left) {
        return origin.x;
    }

    let end_of_line = wrap_boundary
        .and_then(|wb| {
            layout
                .runs
                .get(wb.run_ix)
                .and_then(|run| run.glyphs.get(wb.glyph_ix))
        })
        .map_or(layout.width, |glyph| glyph.position.x);

    let line_width = end_of_line - last_glyph_x;

    match align {
        TextAlign::Left => origin.x,
        TextAlign::Center => (origin.x * 2.0 + align_width - line_width) / 2.0,
        TextAlign::Right => origin.x + align_width - line_width,
    }
}

#[inline]
fn visual_line_end_x(anchor_x: Pixels, anchor_position: Pixels, layout_width: Pixels) -> Pixels {
    anchor_x + (layout_width - anchor_position)
}

#[inline]
fn normalized_underline(run: &DecorationRun) -> Option<UnderlineStyle> {
    run.underline.map(|u| UnderlineStyle {
        color: Some(u.color.unwrap_or(run.color)),
        thickness: u.thickness,
        wavy: u.wavy,
    })
}

#[inline]
fn normalized_strikethrough(run: &DecorationRun) -> Option<StrikethroughStyle> {
    run.strikethrough.map(|s| StrikethroughStyle {
        color: Some(s.color.unwrap_or(run.color)),
        thickness: s.thickness,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialDecorationState {
    dec_ix: usize,
    run_end: usize,
    /// `Some(run_index)` when `start_index` falls strictly inside `decorations[run_index]`
    /// (`run_start < start_index < run_end`), so that decoration continues onto the visible line.
    continuing_run: Option<usize>,
}

fn initial_decoration_state_for_index(
    decorations: &[DecorationRun],
    start_index: usize,
    layout_len: usize,
) -> InitialDecorationState {
    let mut run_start = 0usize;
    for (ix, run) in decorations.iter().enumerate() {
        let run_end = run_start.saturating_add(run.len as usize);
        if start_index < run_end {
            if run_start < start_index {
                return InitialDecorationState {
                    dec_ix: ix + 1,
                    run_end,
                    continuing_run: Some(ix),
                };
            }
            return InitialDecorationState {
                dec_ix: ix,
                run_end: run_start,
                continuing_run: None,
            };
        }
        run_start = run_end;
    }
    InitialDecorationState {
        dec_ix: decorations.len(),
        run_end: layout_len,
        continuing_run: None,
    }
}

#[inline]
fn compute_skip_wraps(
    line_origin_y: Pixels,
    cull_top: Pixels,
    line_height: Pixels,
    wrap_count: usize,
) -> usize {
    if line_origin_y < cull_top && line_height > px(0.) && wrap_count > 0 {
        let n = ((cull_top - line_origin_y) / line_height).floor();
        if n.is_finite() && n > 0.0 {
            let mut skip = (n as usize).min(wrap_count);
            while skip > 0 && line_origin_y + line_height * (skip as f32) > cull_top {
                skip -= 1;
            }
            skip
        } else {
            0
        }
    } else {
        0
    }
}

#[allow(clippy::too_many_arguments)]
fn advance_decoration_for_glyph(
    glyph_index: usize,
    layout_len: usize,
    origin_x: Pixels,
    glyph_origin: Point<Pixels>,
    u_y_off: Pixels,
    strike_y_off: Pixels,
    decorations: &[DecorationRun],
    dec_ix: &mut usize,
    run_end: &mut usize,
    color: &mut Hsla,
    current_underline: &mut Option<(Point<Pixels>, UnderlineStyle)>,
    current_strikethrough: &mut Option<(Point<Pixels>, StrikethroughStyle)>,
) -> (
    Option<(Point<Pixels>, UnderlineStyle)>,
    Option<(Point<Pixels>, StrikethroughStyle)>,
) {
    let mut finished_underline = None;
    let mut finished_strikethrough = None;
    if glyph_index < *run_end {
        return (finished_underline, finished_strikethrough);
    }

    let mut style_run = decorations.get(*dec_ix);
    while let Some(run) = style_run {
        *dec_ix += 1;
        if glyph_index < *run_end + (run.len as usize) {
            break;
        }
        *run_end += run.len as usize;
        style_run = decorations.get(*dec_ix);
    }

    if let Some(style_run) = style_run {
        let next_underline = normalized_underline(style_run);
        if let Some((_, underline_style)) = current_underline
            && next_underline.as_ref() != Some(underline_style)
        {
            finished_underline = current_underline.take();
        }
        if let Some(run_underline) = next_underline {
            current_underline
                .get_or_insert((point(origin_x, glyph_origin.y + u_y_off), run_underline));
        }

        let next_strikethrough = normalized_strikethrough(style_run);
        if let Some((_, strikethrough_style)) = current_strikethrough
            && next_strikethrough.as_ref() != Some(strikethrough_style)
        {
            finished_strikethrough = current_strikethrough.take();
        }
        if let Some(run_strikethrough) = next_strikethrough {
            current_strikethrough.get_or_insert((
                point(origin_x, glyph_origin.y + strike_y_off),
                run_strikethrough,
            ));
        }

        *run_end += style_run.len as usize;
        *color = style_run.color;
    } else {
        *run_end = layout_len;
        finished_underline = current_underline.take();
        finished_strikethrough = current_strikethrough.take();
    }

    (finished_underline, finished_strikethrough)
}

#[allow(clippy::too_many_arguments)]
fn paint_line_background_culled(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Pixels,
    decorations: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    skip_wraps: usize,
    cull_bottom: Pixels,
    window: &mut Window,
    cx: &App,
) {
    if !decorations.iter().any(|run| run.background_color.is_some()) {
        return;
    }

    let text_system = cx.text_system();

    let (effective_skip_wraps, start_run_ix, start_glyph_ix, vis_y, start_glyph) = if skip_wraps > 0
        && let Some(wb) = wrap_boundaries.get(skip_wraps - 1)
        && let Some(glyph) = layout
            .runs
            .get(wb.run_ix)
            .and_then(|r| r.glyphs.get(wb.glyph_ix))
    {
        (
            skip_wraps,
            wb.run_ix,
            wb.glyph_ix,
            origin.y + line_height * (skip_wraps as f32),
            Some(glyph),
        )
    } else {
        (0usize, 0usize, 0usize, origin.y, None)
    };

    if vis_y >= cull_bottom {
        return;
    }

    let mut wraps = wrap_boundaries[effective_skip_wraps..].iter().peekable();
    let initial_last_glyph_x = start_glyph.map_or(px(0.), |g| g.position.x);
    let aligned_start_x = aligned_origin_x(
        origin,
        align_width,
        initial_last_glyph_x,
        align,
        layout,
        wraps.peek().copied(),
    );

    let (mut dec_ix, mut run_end, mut current_background) = if let Some(start_glyph) = start_glyph {
        let state = initial_decoration_state_for_index(decorations, start_glyph.index, layout.len);
        let bg = state
            .continuing_run
            .and_then(|ix| decorations.get(ix))
            .and_then(|d| d.background_color)
            .map(|bg| (point(aligned_start_x, vis_y), bg));
        (state.dec_ix, state.run_end, bg)
    } else {
        (0usize, 0usize, None)
    };

    let mut glyph_origin = point(aligned_start_x, vis_y);
    let mut anchor_x = glyph_origin.x;
    let mut anchor_position = initial_last_glyph_x;
    let mut max_glyph_size = size(px(0.), px(0.));
    let mut ended_early = false;

    'runs: for (run_ix, run) in layout.runs.iter().enumerate().skip(start_run_ix) {
        max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;
        let skip_g = if run_ix == start_run_ix {
            start_glyph_ix
        } else {
            0
        };

        for (glyph_ix, glyph) in run.glyphs.iter().enumerate().skip(skip_g) {
            glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);

            if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                wraps.next();
                if let Some((background_origin, background_color)) = current_background.as_mut() {
                    if glyph_origin.x == background_origin.x {
                        background_origin.x -= max_glyph_size.width.half();
                    }
                    window.paint_quad(fill(
                        Bounds {
                            origin: *background_origin,
                            size: size(glyph_origin.x - background_origin.x, line_height),
                        },
                        *background_color,
                    ));
                    if glyph.index >= run_end {
                        current_background = None;
                    }
                }

                glyph_origin.y += line_height;
                if glyph_origin.y >= cull_bottom {
                    ended_early = true;
                    current_background = None;
                    break 'runs;
                }
                glyph_origin.x = aligned_origin_x(
                    origin,
                    align_width,
                    glyph.position.x,
                    align,
                    layout,
                    wraps.peek().copied(),
                );
                anchor_x = glyph_origin.x;
                anchor_position = glyph.position.x;

                if let Some((background_origin, _)) = current_background.as_mut() {
                    background_origin.x = glyph_origin.x;
                    background_origin.y = glyph_origin.y;
                }
            }

            let mut finished_background: Option<(Point<Pixels>, Hsla)> = None;
            if glyph.index >= run_end {
                let mut style_run = decorations.get(dec_ix);
                while let Some(d_run) = style_run {
                    dec_ix += 1;
                    if glyph.index < run_end + (d_run.len as usize) {
                        break;
                    }
                    run_end += d_run.len as usize;
                    style_run = decorations.get(dec_ix);
                }
                if let Some(style_run) = style_run {
                    if let Some((_, background_color)) = &current_background
                        && style_run.background_color.as_ref() != Some(background_color)
                    {
                        finished_background = current_background.take();
                    }
                    if let Some(run_background) = style_run.background_color {
                        current_background
                            .get_or_insert((point(glyph_origin.x, glyph_origin.y), run_background));
                    }
                    run_end += style_run.len as usize;
                } else {
                    run_end = layout.len;
                    finished_background = current_background.take();
                }
            }

            if let Some((mut background_origin, background_color)) = finished_background {
                if background_origin.x == glyph_origin.x {
                    background_origin.x -= max_glyph_size.width.half();
                }
                let width = glyph_origin.x - background_origin.x;
                window.paint_quad(fill(
                    Bounds {
                        origin: background_origin,
                        size: size(width, line_height),
                    },
                    background_color,
                ));
            }
        }
    }

    if !ended_early
        && let Some((mut background_origin, background_color)) = current_background.take()
    {
        let last_line_end_x = visual_line_end_x(anchor_x, anchor_position, layout.width);
        if last_line_end_x == background_origin.x {
            background_origin.x -= max_glyph_size.width.half();
        }
        window.paint_quad(fill(
            Bounds {
                origin: background_origin,
                size: size(last_line_end_x - background_origin.x, line_height),
            },
            background_color,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_line_foreground_culled(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Pixels,
    decorations: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    skip_wraps: usize,
    cull_bottom: Pixels,
    window: &mut Window,
    cx: &App,
) {
    if layout.runs.is_empty() {
        return;
    }

    let padding_top = (line_height - layout.ascent - layout.descent) / 2.;
    let baseline_offset = point(px(0.), padding_top + layout.ascent);
    let text_system = cx.text_system();
    let mask = window.content_mask().bounds;

    let (effective_skip_wraps, start_run_ix, start_glyph_ix, vis_y, start_glyph) = if skip_wraps > 0
        && let Some(wb) = wrap_boundaries.get(skip_wraps - 1)
        && let Some(glyph) = layout
            .runs
            .get(wb.run_ix)
            .and_then(|r| r.glyphs.get(wb.glyph_ix))
    {
        (
            skip_wraps,
            wb.run_ix,
            wb.glyph_ix,
            origin.y + line_height * (skip_wraps as f32),
            Some(glyph),
        )
    } else {
        (0usize, 0usize, 0usize, origin.y, None)
    };

    if vis_y >= cull_bottom {
        return;
    }

    let mut wraps = wrap_boundaries[effective_skip_wraps..].iter().peekable();
    let initial_last_glyph_x = start_glyph.map_or(px(0.), |g| g.position.x);
    let aligned_start_x = aligned_origin_x(
        origin,
        align_width,
        initial_last_glyph_x,
        align,
        layout,
        wraps.peek().copied(),
    );

    if let [single] = decorations
        && single.underline.is_none()
        && single.strikethrough.is_none()
    {
        let color = single.color;
        let mut glyph_origin = point(aligned_start_x, vis_y);
        let mut anchor_x = glyph_origin.x;
        let mut anchor_position = initial_last_glyph_x;
        let mask_top = mask.top();
        let mask_bottom = mask.bottom();
        let mask_left = mask.left();
        let mask_right = mask.right();

        'fast_runs: for (run_ix, run) in layout.runs.iter().enumerate().skip(start_run_ix) {
            let max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;
            let cull_w = max_glyph_size.width;
            let cull_h = max_glyph_size.height.max(line_height);
            let mut line_y_ok = glyph_origin.y + cull_h > mask_top && glyph_origin.y < mask_bottom;
            let skip_g = if run_ix == start_run_ix {
                start_glyph_ix
            } else {
                0
            };

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate().skip(skip_g) {
                glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    glyph_origin.y += line_height;
                    if glyph_origin.y >= cull_bottom {
                        break 'fast_runs;
                    }
                    line_y_ok = glyph_origin.y + cull_h > mask_top && glyph_origin.y < mask_bottom;
                    glyph_origin.x = aligned_origin_x(
                        origin,
                        align_width,
                        glyph.position.x,
                        align,
                        layout,
                        wraps.peek().copied(),
                    );
                    anchor_x = glyph_origin.x;
                    anchor_position = glyph.position.x;
                }

                if line_y_ok && glyph_origin.x + cull_w > mask_left && glyph_origin.x < mask_right {
                    let vertical_offset = point(px(0.0), glyph.position.y);
                    let _ = if glyph.is_emoji {
                        window.paint_emoji(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                        )
                    } else {
                        window.paint_glyph(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                            color,
                        )
                    };
                }
            }
        }
        return;
    }

    let u_y_off = underline_y_offset(line_height, layout.ascent, layout.descent);
    let strike_y_off = ((layout.ascent * 0.5) + baseline_offset.y) * 0.5;

    let (mut dec_ix, mut run_end, mut color, mut current_underline, mut current_strikethrough) =
        if let Some(start_glyph) = start_glyph {
            let state =
                initial_decoration_state_for_index(decorations, start_glyph.index, layout.len);
            if let Some(d) = state.continuing_run.and_then(|ix| decorations.get(ix)) {
                let underline =
                    normalized_underline(d).map(|u| (point(aligned_start_x, vis_y + u_y_off), u));
                let strikethrough = normalized_strikethrough(d)
                    .map(|s| (point(aligned_start_x, vis_y + strike_y_off), s));
                (
                    state.dec_ix,
                    state.run_end,
                    d.color,
                    underline,
                    strikethrough,
                )
            } else {
                (state.dec_ix, state.run_end, gpui::black(), None, None)
            }
        } else {
            (0usize, 0usize, gpui::black(), None, None)
        };

    let mut glyph_origin = point(aligned_start_x, vis_y);
    let mut anchor_x = glyph_origin.x;
    let mut anchor_position = initial_last_glyph_x;
    let mut max_glyph_size = size(px(0.), px(0.));
    let mut ended_early = false;

    'runs: for (run_ix, run) in layout.runs.iter().enumerate().skip(start_run_ix) {
        max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;
        let cull_glyph_size = size(max_glyph_size.width, max_glyph_size.height.max(line_height));
        let skip_g = if run_ix == start_run_ix {
            start_glyph_ix
        } else {
            0
        };

        for (glyph_ix, glyph) in run.glyphs.iter().enumerate().skip(skip_g) {
            glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);

            if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                wraps.next();
                if let Some((underline_origin, underline_style)) = current_underline.as_mut() {
                    if glyph_origin.x == underline_origin.x {
                        underline_origin.x -= max_glyph_size.width.half();
                    }
                    window.paint_underline(
                        *underline_origin,
                        glyph_origin.x - underline_origin.x,
                        underline_style,
                    );
                    if glyph.index >= run_end {
                        current_underline = None;
                    }
                }
                if let Some((strikethrough_origin, strikethrough_style)) =
                    current_strikethrough.as_mut()
                {
                    if glyph_origin.x == strikethrough_origin.x {
                        strikethrough_origin.x -= max_glyph_size.width.half();
                    }
                    window.paint_strikethrough(
                        *strikethrough_origin,
                        glyph_origin.x - strikethrough_origin.x,
                        strikethrough_style,
                    );
                    if glyph.index >= run_end {
                        current_strikethrough = None;
                    }
                }

                glyph_origin.y += line_height;
                if glyph_origin.y >= cull_bottom {
                    ended_early = true;
                    current_underline = None;
                    current_strikethrough = None;
                    break 'runs;
                }
                glyph_origin.x = aligned_origin_x(
                    origin,
                    align_width,
                    glyph.position.x,
                    align,
                    layout,
                    wraps.peek().copied(),
                );
                anchor_x = glyph_origin.x;
                anchor_position = glyph.position.x;

                if let Some((underline_origin, _)) = current_underline.as_mut() {
                    underline_origin.x = glyph_origin.x;
                    underline_origin.y = glyph_origin.y + u_y_off;
                }
                if let Some((strikethrough_origin, _)) = current_strikethrough.as_mut() {
                    strikethrough_origin.x = glyph_origin.x;
                    strikethrough_origin.y = glyph_origin.y + strike_y_off;
                }
            }

            let (finished_underline, finished_strikethrough) = advance_decoration_for_glyph(
                glyph.index,
                layout.len,
                glyph_origin.x,
                glyph_origin,
                u_y_off,
                strike_y_off,
                decorations,
                &mut dec_ix,
                &mut run_end,
                &mut color,
                &mut current_underline,
                &mut current_strikethrough,
            );

            if let Some((mut underline_origin, underline_style)) = finished_underline {
                if underline_origin.x == glyph_origin.x {
                    underline_origin.x -= max_glyph_size.width.half();
                }
                window.paint_underline(
                    underline_origin,
                    glyph_origin.x - underline_origin.x,
                    &underline_style,
                );
            }

            if let Some((mut strikethrough_origin, strikethrough_style)) = finished_strikethrough {
                if strikethrough_origin.x == glyph_origin.x {
                    strikethrough_origin.x -= max_glyph_size.width.half();
                }
                window.paint_strikethrough(
                    strikethrough_origin,
                    glyph_origin.x - strikethrough_origin.x,
                    &strikethrough_style,
                );
            }

            let max_glyph_bounds = Bounds {
                origin: glyph_origin,
                size: cull_glyph_size,
            };
            if max_glyph_bounds.intersects(&mask) {
                let vertical_offset = point(px(0.0), glyph.position.y);
                let _ = if glyph.is_emoji {
                    window.paint_emoji(
                        glyph_origin + baseline_offset + vertical_offset,
                        run.font_id,
                        glyph.id,
                        layout.font_size,
                    )
                } else {
                    window.paint_glyph(
                        glyph_origin + baseline_offset + vertical_offset,
                        run.font_id,
                        glyph.id,
                        layout.font_size,
                        color,
                    )
                };
            }
        }
    }

    if !ended_early {
        let last_line_end_x = visual_line_end_x(anchor_x, anchor_position, layout.width);

        if let Some((mut underline_start, underline_style)) = current_underline.take() {
            if last_line_end_x == underline_start.x {
                underline_start.x -= max_glyph_size.width.half();
            }
            window.paint_underline(
                underline_start,
                last_line_end_x - underline_start.x,
                &underline_style,
            );
        }

        if let Some((mut strikethrough_start, strikethrough_style)) = current_strikethrough.take() {
            if last_line_end_x == strikethrough_start.x {
                strikethrough_start.x -= max_glyph_size.width.half();
            }
            window.paint_strikethrough(
                strikethrough_start,
                last_line_end_x - strikethrough_start.x,
                &strikethrough_style,
            );
        }
    }
}

fn paint_text_layout_culled(
    layout: &ChatTextLayout,
    bounds: Bounds<Pixels>,
    highlights: &[HighlightRun],
    cull_top: Pixels,
    cull_bottom: Pixels,
    window: &mut Window,
    cx: &App,
) -> Option<Range<usize>> {
    if cull_top >= cull_bottom {
        return None;
    }

    let line_height = layout.line_height();
    let text_style = window.text_style();
    let align = text_style.text_align;
    let align_width = bounds.size.width;
    let maybe_has_bg = text_style.background_color.is_some()
        || highlights
            .iter()
            .any(|(_, style)| style.background_color.is_some());
    let mut decorations: SmallVec<[DecorationRun; 8]> = SmallVec::new();
    let lines = layout.line_layouts();

    if maybe_has_bg {
        let mut first_vis: Option<(usize, Pixels, usize, usize)> = None;
        let mut end_vis_ix = 0usize;
        let mut last_vis_end = 0usize;

        window.paint_layer(|window| {
            let mut line_origin = bounds.origin;
            let mut line_start = 0usize;
            let mut hl_ix = 0usize;

            for (ix, line) in lines.iter().enumerate() {
                let line_len = line.len();
                let line_bottom = line_origin.y + line.size(line_height).height;
                if line_origin.y >= cull_bottom {
                    break;
                }
                if line_bottom > cull_top {
                    if first_vis.is_none() {
                        hl_ix = highlights.partition_point(|(range, _)| range.end <= line_start);
                        first_vis = Some((ix, line_origin.y, line_start, hl_ix));
                    }
                    end_vis_ix = ix + 1;
                    last_vis_end = line_start + line_len;
                    if !line.unwrapped_layout.runs.is_empty() {
                        build_line_decorations(
                            line_start,
                            line_len,
                            &text_style,
                            highlights,
                            &mut hl_ix,
                            &mut decorations,
                        );
                        let skip_wraps = compute_skip_wraps(
                            line_origin.y,
                            cull_top,
                            line_height,
                            line.wrap_boundaries.len(),
                        );
                        paint_line_background_culled(
                            line_origin,
                            &line.unwrapped_layout,
                            line_height,
                            align,
                            align_width,
                            &decorations,
                            &line.wrap_boundaries,
                            skip_wraps,
                            cull_bottom,
                            window,
                            cx,
                        );
                    }
                }
                line_origin.y = line_bottom;
                line_start += line_len + 1;
            }
        });

        let (first_vis_ix, first_vis_y, first_vis_start, first_hl_ix) = first_vis?;
        let vis_count = end_vis_ix - first_vis_ix;

        window.paint_layer(|window| {
            let mut line_origin = point(bounds.origin.x, first_vis_y);
            let mut line_start = first_vis_start;
            let mut hl_ix = first_hl_ix;

            for line in lines.iter().skip(first_vis_ix).take(vis_count) {
                let line_len = line.len();
                let line_bottom = line_origin.y + line.size(line_height).height;
                if !line.unwrapped_layout.runs.is_empty() {
                    build_line_decorations(
                        line_start,
                        line_len,
                        &text_style,
                        highlights,
                        &mut hl_ix,
                        &mut decorations,
                    );
                    let skip_wraps = compute_skip_wraps(
                        line_origin.y,
                        cull_top,
                        line_height,
                        line.wrap_boundaries.len(),
                    );
                    paint_line_foreground_culled(
                        line_origin,
                        &line.unwrapped_layout,
                        line_height,
                        align,
                        align_width,
                        &decorations,
                        &line.wrap_boundaries,
                        skip_wraps,
                        cull_bottom,
                        window,
                        cx,
                    );
                }
                line_origin.y = line_bottom;
                line_start += line_len + 1;
            }
        });

        Some(first_vis_start..last_vis_end)
    } else {
        let mut vis_start: Option<usize> = None;
        let mut vis_end = 0usize;
        let mut line_origin = bounds.origin;
        let mut line_start = 0usize;
        let mut hl_ix = 0usize;

        for line in lines {
            let line_len = line.len();
            let line_bottom = line_origin.y + line.size(line_height).height;
            if line_origin.y >= cull_bottom {
                break;
            }
            if line_bottom > cull_top {
                if vis_start.is_none() {
                    vis_start = Some(line_start);
                }
                vis_end = line_start + line_len;
                if !line.unwrapped_layout.runs.is_empty() {
                    build_line_decorations(
                        line_start,
                        line_len,
                        &text_style,
                        highlights,
                        &mut hl_ix,
                        &mut decorations,
                    );
                    let skip_wraps = compute_skip_wraps(
                        line_origin.y,
                        cull_top,
                        line_height,
                        line.wrap_boundaries.len(),
                    );
                    paint_line_foreground_culled(
                        line_origin,
                        &line.unwrapped_layout,
                        line_height,
                        align,
                        align_width,
                        &decorations,
                        &line.wrap_boundaries,
                        skip_wraps,
                        cull_bottom,
                        window,
                        cx,
                    );
                }
            }
            line_origin.y = line_bottom;
            line_start += line_len + 1;
        }

        vis_start.map(|start| start..vis_end)
    }
}

/// Returns the byte range covered by logical lines intersecting `[clip_top, clip_bottom)`.
fn visible_byte_range(
    layout: &ChatTextLayout,
    bounds_top: Pixels,
    clip_top: Pixels,
    clip_bottom: Pixels,
) -> Option<Range<usize>> {
    if clip_top >= clip_bottom {
        return None;
    }
    let line_height = layout.line_height();
    let mut cur_y = bounds_top;
    let mut line_start = 0usize;
    let mut vis_start: Option<usize> = None;
    let mut vis_end = 0usize;

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_bottom = cur_y + line.size(line_height).height;
        if cur_y >= clip_bottom {
            break;
        }
        if line_bottom > clip_top {
            if vis_start.is_none() {
                vis_start = Some(line_start);
            }
            vis_end = line_start + line_len;
        }
        cur_y = line_bottom;
        line_start += line_len + 1;
    }

    vis_start.map(|start| start..vis_end)
}

/// Iterates visual-line background rects for `sel` using `layout`'s already-shaped
/// `wrap_boundaries`, avoiding GPUI's `position_for_index` wrap-boundary ambiguity
/// (which maps the first byte of a wrapped line onto the end of the previous visual line).
pub(crate) fn for_each_text_range_rect(
    layout: &ChatTextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    emit: impl FnMut(Bounds<Pixels>),
) {
    for_each_text_range_rect_clipped(layout, bounds, sel, None, emit);
}

pub(crate) fn for_each_text_range_rect_clipped(
    layout: &ChatTextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    clip: Option<Bounds<Pixels>>,
    mut emit: impl FnMut(Bounds<Pixels>),
) {
    if sel.is_empty() {
        return;
    }
    if let Some(clip) = clip
        && (bounds.bottom() <= clip.top() || bounds.top() >= clip.bottom())
    {
        return;
    }

    let line_height = layout.line_height();
    let mut cur_y = bounds.top();
    let mut line_start = 0usize;

    for line in layout.line_layouts() {
        if line_start >= sel.end {
            break;
        }
        let line_len = line.len();
        let line_end = line_start + line_len;
        let line_sz = line.size(line_height);
        let line_bottom = cur_y + line_sz.height;

        if let Some(clip) = clip {
            if cur_y >= clip.bottom() {
                break;
            }
            if line_bottom <= clip.top() {
                cur_y = line_bottom;
                line_start = line_end + 1;
                continue;
            }
        }

        if line_len == 0 && sel.start <= line_start && sel.end > line_end {
            emit(Bounds::from_corners(
                point(bounds.left(), cur_y),
                point(bounds.left() + px(6.0), cur_y + line_height),
            ));
        } else if sel.start < line_end && sel.end > line_start {
            let s0 = sel.start.max(line_start) - line_start;
            let s1 = sel.end.min(line_end) - line_start;
            let skip_wraps = clip.map_or(0, |c| {
                compute_skip_wraps(cur_y, c.top(), line_height, line.wrap_boundaries.len())
            });
            let (effective_skip_wraps, mut vis_start) = if skip_wraps > 0
                && let Some(wb) = line.wrap_boundaries.get(skip_wraps - 1)
                && let Some(glyph) = line
                    .unwrapped_layout
                    .runs
                    .get(wb.run_ix)
                    .and_then(|run| run.glyphs.get(wb.glyph_ix))
            {
                (skip_wraps, glyph.index.min(line_len))
            } else {
                (0usize, 0usize)
            };
            let mut vis_y = cur_y + line_height * (effective_skip_wraps as f32);

            let boundary_indices = line.wrap_boundaries[effective_skip_wraps..]
                .iter()
                .filter_map(|wb| {
                    line.unwrapped_layout
                        .runs
                        .get(wb.run_ix)
                        .and_then(|run| run.glyphs.get(wb.glyph_ix))
                        .map(|glyph| glyph.index)
                });

            for vis_end in boundary_indices.chain(std::iter::once(line_len)) {
                if vis_start >= s1 {
                    break;
                }
                if let Some(clip) = clip
                    && vis_y >= clip.bottom()
                {
                    break;
                }
                let vis_end = vis_end.clamp(vis_start, line_len);
                let vis_visible = clip.is_none_or(|c| vis_y + line_height > c.top());
                if vis_visible && s0 < vis_end && s1 > vis_start {
                    let cs = s0.max(vis_start);
                    let ce = s1.min(vis_end);
                    let vis_start_x = line.unwrapped_layout.x_for_index(vis_start);
                    let x0 = line.unwrapped_layout.x_for_index(cs) - vis_start_x;
                    let x1 = line.unwrapped_layout.x_for_index(ce) - vis_start_x;
                    if x1 > x0 {
                        emit(Bounds::from_corners(
                            point(bounds.left() + x0, vis_y),
                            point(bounds.left() + x1, vis_y + line_height),
                        ));
                    }
                }
                vis_start = vis_end;
                vis_y += line_height;
            }
        }

        cur_y = line_bottom;
        line_start = line_end + 1;
    }
}

/// Paints background quads behind `SelectableText` using its already-shaped
/// `ChatTextLayout` so highlight boundaries never alter line wrapping.
fn paint_text_range(
    layout: &ChatTextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    bg: Hsla,
    clip: Option<Bounds<Pixels>>,
    window: &mut Window,
) {
    for_each_text_range_rect_clipped(layout, bounds, sel, clip, |rect| {
        window.paint_quad(fill(rect, bg));
    });
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            text_style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        let scale_factor_bits = window.scale_factor().to_bits();
        let style_key =
            TextShapeStyleKey::from_style(&text_style, font_size, line_height, scale_factor_bits);

        let plain = self.plain.clone();
        let highlights: SharedHighlights = self
            .highlights
            .as_ref()
            .map_or_else(|| Rc::from([]), Rc::clone);
        let shaped_cache = self
            .shaped_cache
            .as_ref()
            .map(|(cache, subkey)| (Rc::clone(cache), *subkey));
        let shaped_slot = Rc::clone(&self.shaped_slot);
        let item_id = self.item_id;

        let layout_id = window.request_measured_layout(
            Style::default(),
            move |known_dimensions, available_space, window, _cx| {
                let wrap_width = if text_style.white_space == WhiteSpace::Normal {
                    known_dimensions.width.or(match available_space.width {
                        AvailableSpace::Definite(x) => Some(x),
                        _ => None,
                    })
                } else {
                    None
                };

                let truncate_width = text_style.text_overflow.as_ref().and_then(|overflow| {
                    let w = known_dimensions.width.or(match available_space.width {
                        AvailableSpace::Definite(x) => match text_style.line_clamp {
                            Some(max_lines) => Some(x * max_lines),
                            None => Some(x),
                        },
                        _ => None,
                    })?;
                    Some(match overflow {
                        TextOverflow::Truncate(s) => (w, s.clone(), TruncateFrom::End),
                        TextOverflow::TruncateStart(s) => (w, s.clone(), TruncateFrom::Start),
                        TextOverflow::TruncateMiddle(s) => (w, s.clone(), TruncateFrom::Middle),
                    })
                });

                if truncate_width.is_none()
                    && let Some(ref current) = *shaped_slot.borrow()
                    && current.wrap_width == wrap_width
                {
                    return current.size;
                }

                let shaped = if truncate_width.is_none()
                    && let Some((ref cache, subkey)) = shaped_cache
                {
                    cache.borrow_mut().get_or_shape(
                        item_id,
                        subkey,
                        &plain,
                        &highlights,
                        &text_style,
                        &style_key,
                        wrap_width,
                        window,
                    )
                } else {
                    Rc::new(shape_text_uncached(
                        &plain,
                        highlights.as_ref(),
                        &text_style,
                        font_size,
                        line_height,
                        wrap_width,
                        truncate_width,
                        window,
                    ))
                };

                let measured_size = shaped.size;
                *shaped_slot.borrow_mut() = Some(shaped);
                measured_size
            },
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let shaped = self.shaped_slot.borrow_mut().take();
        let text_align = window.text_style().text_align;
        self.layout = ChatTextLayout {
            shaped,
            bounds,
            text_align,
        };
        self.registry.borrow_mut().push(RenderedTextBlock {
            item_id: self.item_id,
            idx: self.item_idx,
            base_offset: self.base_offset,
            plain: self.plain.clone(),
            bounds,
            layout: self.layout.clone(),
            links: Rc::clone(&self.links),
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let clip = window.content_mask().bounds;
        if clip.size.width <= px(0.) || clip.size.height <= px(0.) {
            return;
        }
        let line_height = self.layout.line_height();
        let cull_top = clip.top() - line_height;
        let cull_bottom = clip.bottom() + line_height;
        if bounds.bottom() <= cull_top || bounds.top() >= cull_bottom {
            return;
        }

        let culled_vis_range = if self.plain.len() == self.layout.len() {
            let highlights = self.highlights.as_deref().unwrap_or(&[]);
            Some(paint_text_layout_culled(
                &self.layout,
                bounds,
                highlights,
                cull_top,
                cull_bottom,
                window,
                cx,
            ))
        } else {
            let align = window.text_style().text_align;
            let mut line_origin = bounds.origin;
            for line in self.layout.line_layouts() {
                let _ = line.paint_background(
                    line_origin,
                    line_height,
                    align,
                    Some(bounds),
                    window,
                    cx,
                );
                let _ = line.paint(line_origin, line_height, align, Some(bounds), window, cx);
                line_origin.y += line.size(line_height).height;
            }
            None
        };

        let search_span = self.search_results.as_ref().and_then(|res| {
            let item_start = res.matches.partition_point(|m| m.item_idx < self.item_idx);
            res.matches
                .get(item_start)
                .is_some_and(|m| m.item_idx == self.item_idx)
                .then_some((res, item_start))
        });
        let has_quotes = !self.quote_ranges.is_empty();
        let has_sel = self.sel_range.as_ref().is_some_and(|r| !r.is_empty());
        if search_span.is_none() && !has_quotes && !has_sel {
            return;
        }

        let theme = ChatTheme::global(cx);
        if let Some((res, item_start)) = search_span {
            let vis_range = culled_vis_range.unwrap_or_else(|| {
                visible_byte_range(&self.layout, bounds.top(), clip.top(), clip.bottom())
            });
            if let Some(vis_range) = vis_range {
                let item_end = item_start
                    + res.matches[item_start..].partition_point(|m| m.item_idx == self.item_idx);
                let item_matches = &res.matches[item_start..item_end];
                let seg_start = self.base_offset;
                let seg_end = seg_start + self.plain.len();
                let vis_global_start = seg_start.saturating_add(vis_range.start);
                let vis_global_end = seg_start.saturating_add(vis_range.end);
                let first_vis_m = item_matches.partition_point(|m| m.end_col <= vis_global_start);
                for (offset, m) in item_matches[first_vis_m..].iter().enumerate() {
                    if m.start_col > vis_global_end {
                        break;
                    }
                    let local_s = m.start_col.max(seg_start);
                    let local_e = m.end_col.min(seg_end);
                    if local_s < local_e {
                        let is_current = res.current == Some(item_start + first_vis_m + offset);
                        let bg = if is_current {
                            theme.search_match_active_bg
                        } else {
                            theme.search_match_bg
                        };
                        paint_text_range(
                            &self.layout,
                            bounds,
                            &((local_s - seg_start)..(local_e - seg_start)),
                            bg,
                            Some(clip),
                            window,
                        );
                    }
                }
            }
        }
        for qr in &self.quote_ranges {
            let s = qr.start.min(self.plain.len());
            let e = qr.end.min(self.plain.len());
            if s < e {
                paint_text_range(
                    &self.layout,
                    bounds,
                    &(s..e),
                    theme.accent.opacity(0.22),
                    Some(clip),
                    window,
                );
            }
        }
        if let Some(sel) = self.sel_range.as_ref().filter(|r| !r.is_empty()) {
            paint_text_range(
                &self.layout,
                bounds,
                sel,
                theme.selection_bg,
                Some(clip),
                window,
            );
        }
    }
}
pub(crate) fn table_plain_text(markdown: &str, allow_incomplete_links: bool) -> String {
    let defaults = ChatTheme::vesper();
    if let Some(layout) = build_table_layout(
        markdown,
        gpui::black(),
        gpui::black(),
        gpui::black(),
        defaults.info,
        defaults.success,
        None,
        allow_incomplete_links,
    ) {
        layout.plain_text
    } else {
        parse_markdown_inline_plain(markdown, allow_incomplete_links).into_owned()
    }
}

pub(crate) fn session_message_plain_text(markdown: &str) -> String {
    let blocks = crate::markdown::split_markdown_blocks(markdown);
    let mut out = String::new();
    for block in blocks {
        let piece: std::borrow::Cow<'_, str> = match block.kind {
            crate::markdown::ParsedBlockKind::Heading
            | crate::markdown::ParsedBlockKind::Paragraph
            | crate::markdown::ParsedBlockKind::ListItem
            | crate::markdown::ParsedBlockKind::Table
            | crate::markdown::ParsedBlockKind::Quote => {
                parse_markdown_inline_plain(&block.markdown, false)
            }
            crate::markdown::ParsedBlockKind::Code => std::borrow::Cow::Owned(block.raw_text),
            crate::markdown::ParsedBlockKind::Image { alt, url } => {
                let label = if alt.trim().is_empty() { url } else { alt };
                std::borrow::Cow::Owned(label)
            }
            crate::markdown::ParsedBlockKind::ThematicBreak => continue,
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(piece.as_ref());
    }
    out
}

pub fn plain_text_for_item(item: &ChatBlockItem) -> Option<String> {
    match item.kind() {
        BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
            Some(parse_markdown_inline_plain(item.markdown(), false).into_owned())
        }
        BlockKind::Quote => {
            if let Some(focused) = crate::quote::extract_focused_quote(item.raw_text()) {
                Some(focused.context_text)
            } else {
                Some(parse_markdown_inline_plain(item.markdown(), false).into_owned())
            }
        }
        BlockKind::Code => Some(item.raw_text().to_string()),
        BlockKind::Table => Some(table_plain_text(item.markdown(), false)),
        BlockKind::SessionMessage => item
            .as_session_message()
            .filter(|m| !m.markdown.trim().is_empty())
            .map(|m| session_message_plain_text(&m.markdown)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedSelection {
    pub start_ix: usize,
    pub end_ix: usize,
    pub start_offset: usize,
    pub end_offset: usize,
    pub caret_ix: usize,
    pub caret_offset: usize,
}

impl ResolvedSelection {
    pub fn range_for_index(&self, item_idx: usize, plain_len: usize) -> Option<Range<usize>> {
        if item_idx < self.start_ix || item_idx > self.end_ix {
            return None;
        }
        let s = if item_idx == self.start_ix {
            self.start_offset.min(plain_len)
        } else {
            0
        };
        let e = if item_idx == self.end_ix {
            self.end_offset.min(plain_len)
        } else {
            plain_len
        };
        (s < e).then_some(s..e)
    }
}

impl ChatSelection {
    #[inline]
    pub const fn caret(anchor: TextAnchor) -> Self {
        Self {
            anchor,
            focus: anchor,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    pub fn ordered(
        &self,
        items: &[ChatBlockItem],
    ) -> Option<(usize, usize, TextAnchor, TextAnchor)> {
        let mut a_ix = None;
        let mut f_ix = None;
        for (ix, item) in items.iter().enumerate() {
            if item.id == self.anchor.item_id {
                a_ix = Some(ix);
            }
            if item.id == self.focus.item_id {
                f_ix = Some(ix);
            }
            if a_ix.is_some() && f_ix.is_some() {
                break;
            }
        }
        let (a_ix, f_ix) = (a_ix?, f_ix?);
        if (a_ix, self.anchor.offset) <= (f_ix, self.focus.offset) {
            Some((a_ix, f_ix, self.anchor, self.focus))
        } else {
            Some((f_ix, a_ix, self.focus, self.anchor))
        }
    }

    /// Resolves selection indices in O(1) when the cached `(anchor_id, anchor_ix, focus_id, focus_ix)`
    /// hint still matches `items`, falling back to a reverse scan from the visible tail.
    pub fn resolve_with_hint(
        &self,
        items: &[ChatBlockItem],
        hint: Option<(u64, usize, u64, usize)>,
    ) -> Option<(ResolvedSelection, (u64, usize, u64, usize))> {
        let mut a_ix = hint.and_then(|(aid, aix, _, _)| {
            (aid == self.anchor.item_id
                && items.get(aix).is_some_and(|b| b.id == self.anchor.item_id))
            .then_some(aix)
        });
        let mut f_ix = hint.and_then(|(_, _, fid, fix)| {
            (fid == self.focus.item_id
                && items.get(fix).is_some_and(|b| b.id == self.focus.item_id))
            .then_some(fix)
        });
        if a_ix.is_none() || f_ix.is_none() {
            for (ix, item) in items.iter().enumerate().rev() {
                if a_ix.is_none() && item.id == self.anchor.item_id {
                    a_ix = Some(ix);
                }
                if f_ix.is_none() && item.id == self.focus.item_id {
                    f_ix = Some(ix);
                }
                if a_ix.is_some() && f_ix.is_some() {
                    break;
                }
            }
        }
        let (a_ix, f_ix) = (a_ix?, f_ix?);
        let next_hint = (self.anchor.item_id, a_ix, self.focus.item_id, f_ix);
        let resolved = if (a_ix, self.anchor.offset) <= (f_ix, self.focus.offset) {
            ResolvedSelection {
                start_ix: a_ix,
                end_ix: f_ix,
                start_offset: self.anchor.offset,
                end_offset: self.focus.offset,
                caret_ix: f_ix,
                caret_offset: self.focus.offset,
            }
        } else {
            ResolvedSelection {
                start_ix: f_ix,
                end_ix: a_ix,
                start_offset: self.focus.offset,
                end_offset: self.anchor.offset,
                caret_ix: f_ix,
                caret_offset: self.focus.offset,
            }
        };
        Some((resolved, next_hint))
    }

    /// Returns `(has_any_text, has_non_whitespace_text)` without joining or retaining strings.
    pub fn text_flags(&self, items: &[ChatBlockItem]) -> (bool, bool) {
        let Some((start_ix, end_ix, start, end)) = self.ordered(items) else {
            return (false, false);
        };
        let mut has_any = false;
        for (ix, item) in items.iter().enumerate().take(end_ix + 1).skip(start_ix) {
            let Some(plain) = plain_text_for_item(item) else {
                continue;
            };
            let s = if ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            if s < e {
                has_any = true;
                if !plain[s..e].trim().is_empty() {
                    return (true, true);
                }
            }
        }
        (has_any, false)
    }

    pub fn extract_text(&self, items: &[ChatBlockItem]) -> String {
        let Some((start_ix, end_ix, start, end)) = self.ordered(items) else {
            return String::new();
        };
        let mut parts = Vec::new();
        for (ix, item) in items.iter().enumerate().take(end_ix + 1).skip(start_ix) {
            let Some(plain) = plain_text_for_item(item) else {
                continue;
            };
            let s = if ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            if s < e {
                parts.push(plain[s..e].to_string());
            }
        }
        parts.join("\n")
    }
}

pub use aera_text::{clamp_char_boundary, word_range_at};

fn hit_test_direct_ordered<'a>(
    blocks: impl Iterator<Item = &'a RenderedTextBlock>,
    pos: Point<Pixels>,
) -> Option<TextAnchor> {
    for blk in blocks {
        if blk.bounds.contains(&pos)
            && let Ok(idx) = blk.layout.index_for_position(pos)
        {
            return Some(TextAnchor {
                item_id: blk.item_id,
                offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
            });
        }
    }
    None
}

/// Strict hit-test for double/triple clicks: only matches when `pos` lands
/// directly on a text block's rendered text, never falling back to a neighboring block.
pub fn hit_test_direct(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
        return hit_test_direct_ordered(blocks.iter(), pos);
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    hit_test_direct_ordered(sorted.into_iter(), pos)
}

pub fn hit_test_link(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<String> {
    for blk in blocks {
        if blk.bounds.contains(&pos)
            && !blk.links.is_empty()
            && let Ok(idx) = blk.layout.index_for_position(pos)
            && let Some(link) = blk
                .links
                .iter()
                .find(|l| idx >= l.range.start && idx < l.range.end)
        {
            return Some(link.url.clone());
        }
    }
    None
}

fn horizontal_distance(bounds: Bounds<Pixels>, x: Pixels) -> Pixels {
    if x < bounds.left() {
        bounds.left() - x
    } else if x > bounds.right() {
        x - bounds.right()
    } else {
        px(0.)
    }
}

fn hit_test_blocks_ordered<'a>(
    blocks: impl DoubleEndedIterator<Item = &'a RenderedTextBlock> + Clone,
    pos: Point<Pixels>,
) -> Option<TextAnchor> {
    // Exact 2D containment (handles multi-column table cells sharing a Y band)
    for blk in blocks.clone() {
        if blk.bounds.contains(&pos) {
            let idx = match blk.layout.index_for_position(pos) {
                Ok(i) | Err(i) => i,
            };
            return Some(TextAnchor {
                item_id: blk.item_id,
                offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
            });
        }
    }

    // Vertical band overlap: pick the cell/block closest in X (identical to first match for 1D blocks)
    let mut y_match: Option<(&RenderedTextBlock, Pixels)> = None;
    for blk in blocks.clone() {
        if pos.y >= blk.bounds.top() && pos.y <= blk.bounds.bottom() {
            let dx = horizontal_distance(blk.bounds, pos.x);
            if y_match.is_none_or(|(_, best_dx)| dx < best_dx) {
                y_match = Some((blk, dx));
            }
        }
    }
    if let Some((blk, _)) = y_match {
        let idx = match blk.layout.index_for_position(pos) {
            Ok(i) | Err(i) => i,
        };
        return Some(TextAnchor {
            item_id: blk.item_id,
            offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
        });
    }

    // Above first visible text block -> start of first block; in gap -> start of next block (closest column in X)
    if let Some(first_after) = blocks.clone().find(|blk| pos.y < blk.bounds.top()) {
        let mut best = first_after;
        let mut best_dx = horizontal_distance(first_after.bounds, pos.x);
        for blk in blocks.clone() {
            if blk.item_id == first_after.item_id
                && pos.y < blk.bounds.top()
                && blk.bounds.top() < first_after.bounds.bottom()
            {
                let dx = horizontal_distance(blk.bounds, pos.x);
                if dx < best_dx {
                    best = blk;
                    best_dx = dx;
                }
            }
        }
        return Some(TextAnchor {
            item_id: best.item_id,
            offset: best.base_offset,
        });
    }

    // Below last visible text block -> end of last block
    let last = blocks.last()?;
    Some(TextAnchor {
        item_id: last.item_id,
        offset: last.base_offset + last.plain.len(),
    })
}

pub fn hit_test_blocks(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_empty() {
        return None;
    }
    if blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
        return hit_test_blocks_ordered(blocks.iter(), pos);
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    hit_test_blocks_ordered(sorted.iter().copied(), pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatSessionModel;

    #[test]
    fn extracts_cross_block_selection_even_reversed() {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();
        let text_indices: Vec<usize> = model
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, b)| plain_text_for_item(b).map(|_| i))
            .take(3)
            .collect();
        assert!(text_indices.len() >= 2);
        let first_id = model.items[text_indices[0]].id;
        let second_id = model.items[text_indices[1]].id;
        let second_plain = plain_text_for_item(&model.items[text_indices[1]]).expect("text block");

        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: second_id,
                offset: second_plain.len().min(6),
            },
            focus: TextAnchor {
                item_id: first_id,
                offset: 0,
            },
        };
        let extracted = sel.extract_text(&model.items);
        assert!(extracted.contains('\n'));
        assert_ne!(extracted, "");
    }

    #[test]
    fn double_click_word_boundary_works_for_cyrillic_and_identifiers() {
        let s = "Привет, gpui_list!";
        let r1 = word_range_at(s, 4);
        assert_eq!(&s[r1], "Привет");
        let r2 = word_range_at(s, "Привет, g".len() + 3);
        assert_eq!(&s[r2], "gpui_list");
    }

    #[test]
    fn table_plain_text_and_offsets_produce_clean_tsv_and_selection() {
        use crate::model::{AuthorRole, ChatBlockItem, TextKind};

        let item = ChatBlockItem::text(
            42,
            1,
            AuthorRole::Agent,
            TextKind::Table,
            "| Name | Info |\n|---|---|\n| **Alpha** | `# 1` |\n| [Beta](https://example.com) | ok |",
            None,
        )
        .with_turn_bounds(true, true);
        let plain = plain_text_for_item(&item).expect("table plain text");
        assert_eq!(plain, "Name\tInfo\nAlpha\t# 1\nBeta\tok");

        let layout = build_table_layout(
            item.markdown(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            None,
            false,
        )
        .expect("table layout");
        assert_eq!(layout.header_cells[0].base_offset, 0);
        assert_eq!(layout.header_cells[1].base_offset, "Name\t".len());
        assert_eq!(layout.body_rows[0][0].base_offset, "Name\tInfo\n".len());
        assert_eq!(layout.body_rows[0][1].plain, "# 1");
        assert_eq!(layout.body_rows[1][0].links.len(), 1);

        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: 42,
                offset: layout.body_rows[0][0].base_offset,
            },
            focus: TextAnchor {
                item_id: 42,
                offset: layout.body_rows[0][1].base_offset + layout.body_rows[0][1].plain.len(),
            },
        };
        assert_eq!(sel.extract_text(&[item]), "Alpha\t# 1");
    }

    #[test]
    fn resolve_with_hint_uses_cached_indices_and_recovers_after_splice() {
        let mut items = vec![
            ChatBlockItem::text(
                10,
                1,
                crate::model::AuthorRole::User,
                crate::model::TextKind::Paragraph,
                "aaa",
                None,
            ),
            ChatBlockItem::text(
                20,
                1,
                crate::model::AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                "bbb",
                None,
            ),
            ChatBlockItem::text(
                30,
                2,
                crate::model::AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                "ccc",
                None,
            ),
        ];
        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: 30,
                offset: 2,
            },
            focus: TextAnchor {
                item_id: 20,
                offset: 1,
            },
        };
        let (r1, hint1) = sel.resolve_with_hint(&items, None).expect("resolve");
        assert_eq!(
            (r1.start_ix, r1.end_ix, r1.start_offset, r1.end_offset),
            (1, 2, 1, 2)
        );
        assert_eq!(hint1, (30, 2, 20, 1));

        // Reuse hint directly.
        let (r2, hint2) = sel
            .resolve_with_hint(&items, Some(hint1))
            .expect("cached resolve");
        assert_eq!((r2.start_ix, r2.end_ix), (1, 2));
        assert_eq!(hint2, hint1);

        // Insert a new item before index 1 so cached indices become stale.
        items.insert(
            0,
            ChatBlockItem::text(
                5,
                0,
                crate::model::AuthorRole::User,
                crate::model::TextKind::Paragraph,
                "zzz",
                None,
            ),
        );
        let (r3, hint3) = sel
            .resolve_with_hint(&items, Some(hint2))
            .expect("recovered resolve");
        assert_eq!(
            (r3.start_ix, r3.end_ix, r3.start_offset, r3.end_offset),
            (2, 3, 1, 2)
        );
        assert_eq!(hint3, (30, 3, 20, 2));
    }

    #[test]
    fn text_flags_distinguish_empty_whitespace_and_content() {
        let items = vec![ChatBlockItem::text(
            1,
            0,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "   hello",
            None,
        )];
        let empty = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 2,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 2,
            },
        };
        assert_eq!(empty.text_flags(&items), (false, false));

        let ws_only = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 3,
            },
        };
        assert_eq!(ws_only.text_flags(&items), (true, false));

        let with_text = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 8,
            },
        };
        assert_eq!(with_text.text_flags(&items), (true, true));
    }

    #[test]
    fn compute_runs_and_line_decorations_handle_multiline_and_spanning_highlights() {
        let text = "hello world\nsecond line here\nthird";
        let default_style = TextStyle::default();
        let hl_color = gpui::hsla(0.6, 0.8, 0.5, 1.0);
        let bg_color = gpui::hsla(0.1, 0.5, 0.2, 0.8);
        let underline = UnderlineStyle {
            color: Some(hl_color),
            thickness: px(1.0),
            wavy: false,
        };
        let highlights: Vec<HighlightRun> = vec![
            (
                6..18,
                HighlightStyle {
                    color: Some(hl_color),
                    background_color: Some(bg_color),
                    underline: Some(underline),
                    ..Default::default()
                },
            ),
            (
                18..22,
                HighlightStyle {
                    color: Some(hl_color),
                    background_color: Some(bg_color),
                    underline: Some(underline),
                    ..Default::default()
                },
            ),
        ];

        let runs = compute_text_runs(text, &default_style, &highlights);
        let total_run_len: usize = runs.iter().map(|r| r.len).sum();
        assert_eq!(total_run_len, text.len());

        let mut hl_ix = 0usize;
        let mut line_start = 0usize;
        let mut decs: SmallVec<[DecorationRun; 8]> = SmallVec::new();
        for line in text.split('\n') {
            build_line_decorations(
                line_start,
                line.len(),
                &default_style,
                &highlights,
                &mut hl_ix,
                &mut decs,
            );
            let dec_sum: usize = decs.iter().map(|d| d.len as usize).sum();
            assert_eq!(dec_sum, line.len(), "line={line:?}");
            // Coalescing merges the adjacent 18..22 run into 12..18 on line 2.
            if line == "second line here" {
                assert_eq!(decs.len(), 2);
                assert_eq!(decs[0].len, 10);
                assert_eq!(decs[1].len, 6);
            }
            line_start += line.len() + 1;
        }
    }

    #[test]
    fn compute_text_runs_skips_empty_and_inverted_highlights_without_duplicate_gaps() {
        let text = "hello world!!";
        let default_style = TextStyle::default();
        let hl = HighlightStyle {
            color: Some(gpui::hsla(0.5, 0.7, 0.5, 1.0)),
            ..Default::default()
        };
        #[allow(clippy::reversed_empty_ranges)]
        let highlights: Vec<HighlightRun> = vec![
            (0..0, hl),
            (4..4, hl),
            (9..5, hl),
            (3..7, hl),
            (7..7, hl),
            (2..5, hl),
            (13..13, hl),
            (20..25, hl),
            (10..12, hl),
        ];

        let runs = compute_text_runs(text, &default_style, &highlights);
        let lens: Vec<usize> = runs.iter().map(|r| r.len).collect();
        assert_eq!(lens.iter().sum::<usize>(), text.len());
        assert_eq!(lens, vec![3, 4, 3, 2, 1]);
    }

    #[test]
    fn advance_decoration_keeps_underline_and_strikethrough_continuous_when_color_is_none() {
        let red = gpui::hsla(0.0, 0.8, 0.5, 1.0);
        let blue = gpui::hsla(0.6, 0.8, 0.5, 1.0);
        let underline = UnderlineStyle {
            color: None,
            thickness: px(1.0),
            wavy: false,
        };
        let strike = StrikethroughStyle {
            color: None,
            thickness: px(1.0),
        };
        let decorations = [
            DecorationRun {
                len: 4,
                color: red,
                background_color: None,
                underline: Some(underline),
                strikethrough: Some(strike),
            },
            DecorationRun {
                len: 4,
                color: red,
                background_color: None,
                underline: Some(underline),
                strikethrough: Some(strike),
            },
            DecorationRun {
                len: 4,
                color: blue,
                background_color: None,
                underline: Some(underline),
                strikethrough: Some(strike),
            },
            DecorationRun {
                len: 4,
                color: blue,
                background_color: None,
                underline: None,
                strikethrough: None,
            },
        ];

        let mut dec_ix = 0usize;
        let mut run_end = 0usize;
        let mut color = gpui::black();
        let mut current_u = None;
        let mut current_s = None;

        // Run 0 starts underline & strikethrough with normalized color = Some(red).
        let (fin_u, fin_s) = advance_decoration_for_glyph(
            0,
            16,
            px(0.),
            point(px(0.), px(10.)),
            px(12.),
            px(6.),
            &decorations,
            &mut dec_ix,
            &mut run_end,
            &mut color,
            &mut current_u,
            &mut current_s,
        );
        assert!(fin_u.is_none());
        assert!(fin_s.is_none());
        assert_eq!(color, red);
        assert_eq!(
            current_u.map(|(p, u)| (p.x, u.color)),
            Some((px(0.), Some(red)))
        );
        assert_eq!(
            current_s.map(|(p, s)| (p.x, s.color)),
            Some((px(0.), Some(red)))
        );

        // Run 1 has identical effective color (None -> red): must NOT split either decoration.
        let (fin_u, fin_s) = advance_decoration_for_glyph(
            4,
            16,
            px(40.),
            point(px(40.), px(10.)),
            px(12.),
            px(6.),
            &decorations,
            &mut dec_ix,
            &mut run_end,
            &mut color,
            &mut current_u,
            &mut current_s,
        );
        assert!(fin_u.is_none());
        assert!(fin_s.is_none());
        assert_eq!(current_u.map(|(p, _)| p.x), Some(px(0.)));
        assert_eq!(current_s.map(|(p, _)| p.x), Some(px(0.)));

        // Run 2 changes text color to blue: must flush red decorations and start blue ones.
        let (fin_u, fin_s) = advance_decoration_for_glyph(
            8,
            16,
            px(80.),
            point(px(80.), px(10.)),
            px(12.),
            px(6.),
            &decorations,
            &mut dec_ix,
            &mut run_end,
            &mut color,
            &mut current_u,
            &mut current_s,
        );
        assert_eq!(
            fin_u.map(|(p, u)| (p.x, u.color)),
            Some((px(0.), Some(red)))
        );
        assert_eq!(
            fin_s.map(|(p, s)| (p.x, s.color)),
            Some((px(0.), Some(red)))
        );
        assert_eq!(
            current_u.map(|(p, u)| (p.x, u.color)),
            Some((px(80.), Some(blue)))
        );
        assert_eq!(
            current_s.map(|(p, s)| (p.x, s.color)),
            Some((px(80.), Some(blue)))
        );

        // Run 3 disables decorations: flushes blue decorations.
        let (fin_u, fin_s) = advance_decoration_for_glyph(
            12,
            16,
            px(120.),
            point(px(120.), px(10.)),
            px(12.),
            px(6.),
            &decorations,
            &mut dec_ix,
            &mut run_end,
            &mut color,
            &mut current_u,
            &mut current_s,
        );
        assert_eq!(
            fin_u.map(|(p, u)| (p.x, u.color)),
            Some((px(80.), Some(blue)))
        );
        assert_eq!(
            fin_s.map(|(p, s)| (p.x, s.color)),
            Some((px(80.), Some(blue)))
        );
        assert!(current_u.is_none());
        assert!(current_s.is_none());
    }

    #[test]
    fn initial_decoration_state_for_index_handles_boundary_and_continuing_runs() {
        let make_run = |len: u32| DecorationRun {
            len,
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let decs = [make_run(6), make_run(8), make_run(4)];

        assert_eq!(
            initial_decoration_state_for_index(&decs, 0, 18),
            InitialDecorationState {
                dec_ix: 0,
                run_end: 0,
                continuing_run: None,
            }
        );
        assert_eq!(
            initial_decoration_state_for_index(&decs, 3, 18),
            InitialDecorationState {
                dec_ix: 1,
                run_end: 6,
                continuing_run: Some(0),
            }
        );
        assert_eq!(
            initial_decoration_state_for_index(&decs, 6, 18),
            InitialDecorationState {
                dec_ix: 1,
                run_end: 6,
                continuing_run: None,
            }
        );
        assert_eq!(
            initial_decoration_state_for_index(&decs, 10, 18),
            InitialDecorationState {
                dec_ix: 2,
                run_end: 14,
                continuing_run: Some(1),
            }
        );
        assert_eq!(
            initial_decoration_state_for_index(&decs, 18, 18),
            InitialDecorationState {
                dec_ix: 3,
                run_end: 18,
                continuing_run: None,
            }
        );
        assert_eq!(
            initial_decoration_state_for_index(&[], 5, 18),
            InitialDecorationState {
                dec_ix: 0,
                run_end: 18,
                continuing_run: None,
            }
        );
    }

    #[gpui::test]
    fn wrapped_center_and_right_alignment_origin_and_end_x_geometry(cx: &mut gpui::TestAppContext) {
        use gpui::prelude::FluentBuilder;
        use gpui::{Context, IntoElement, ParentElement, Render, Styled, div};

        struct AlignHarness {
            plain: SharedString,
            highlights: SharedHighlights,
            registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
            scroll_y: Pixels,
            align: TextAlign,
        }

        impl Render for AlignHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                self.registry.borrow_mut().clear();
                let selectable = SelectableText::new(
                    1,
                    0,
                    self.plain.clone(),
                    Rc::from([]),
                    None,
                    Rc::clone(&self.registry),
                )
                .with_highlights(Rc::clone(&self.highlights));

                div().w(px(180.)).h(px(60.)).overflow_hidden().child(
                    div()
                        .w_full()
                        .mt(self.scroll_y)
                        .when(self.align == TextAlign::Center, Styled::text_center)
                        .when(self.align == TextAlign::Right, Styled::text_right)
                        .child(selectable),
                )
            }
        }

        let plain: SharedString =
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi".into();
        let hl_style = HighlightStyle {
            color: Some(gpui::hsla(0.55, 0.85, 0.55, 1.0)),
            background_color: Some(gpui::hsla(0.1, 0.4, 0.2, 0.6)),
            underline: Some(UnderlineStyle {
                color: None,
                thickness: px(1.0),
                wavy: false,
            }),
            strikethrough: Some(StrikethroughStyle {
                color: None,
                thickness: px(1.0),
            }),
            ..Default::default()
        };
        let highlights: SharedHighlights = Rc::from(vec![(0..plain.len(), hl_style)]);
        let registry: Rc<RefCell<Vec<RenderedTextBlock>>> = Rc::new(RefCell::new(Vec::new()));

        let (view, mut cx) = cx.add_window_view(|_window, _cx| AlignHarness {
            plain: plain.clone(),
            highlights: Rc::clone(&highlights),
            registry: Rc::clone(&registry),
            scroll_y: px(0.),
            align: TextAlign::Center,
        });
        let cx = &mut cx;

        for (scroll_y, align) in [
            (px(0.), TextAlign::Center),
            (px(-48.), TextAlign::Center),
            (px(0.), TextAlign::Right),
            (px(-48.), TextAlign::Right),
        ] {
            cx.update(|window, cx| {
                view.update(cx, |h, _cx| {
                    h.scroll_y = scroll_y;
                    h.align = align;
                });
                window.draw(cx).clear(cx);
            });
        }

        cx.update(|window, cx| {
            view.update(cx, |h, _cx| {
                h.scroll_y = px(0.);
                h.align = TextAlign::Left;
            });
            window.draw(cx).clear(cx);

            let blocks = registry.borrow();
            let blk = blocks.last().expect("rendered block");
            let line = blk
                .layout
                .line_layouts()
                .iter()
                .next()
                .expect("at least one wrapped line");
            assert!(
                line.wrap_boundaries.len() >= 2,
                "expected at least 2 wrap boundaries, got {}",
                line.wrap_boundaries.len()
            );

            let origin = blk.bounds.origin;
            let align_width = blk.bounds.size.width;
            let unwrapped = &line.unwrapped_layout;
            let last_wb = line.wrap_boundaries.last().expect("last wrap boundary");
            let last_wb_x = unwrapped.runs[last_wb.run_ix].glyphs[last_wb.glyph_ix]
                .position
                .x;
            let last_vis_width = unwrapped.width - last_wb_x;

            let left_anchor = aligned_origin_x(
                origin,
                align_width,
                last_wb_x,
                TextAlign::Left,
                unwrapped,
                None,
            );
            assert_eq!(left_anchor, origin.x);
            let left_end = visual_line_end_x(left_anchor, last_wb_x, unwrapped.width);
            let left_diff = left_end - (origin.x + last_vis_width);
            assert!(left_diff > px(-0.01) && left_diff < px(0.01));

            let center_anchor = aligned_origin_x(
                origin,
                align_width,
                last_wb_x,
                TextAlign::Center,
                unwrapped,
                None,
            );
            let center_end = visual_line_end_x(center_anchor, last_wb_x, unwrapped.width);
            let left_margin = center_anchor - origin.x;
            let right_margin = (origin.x + align_width) - center_end;
            let margin_diff = left_margin - right_margin;
            assert!(margin_diff > px(-0.01) && margin_diff < px(0.01));
            let center_width_diff = (center_end - center_anchor) - last_vis_width;
            assert!(center_width_diff > px(-0.01) && center_width_diff < px(0.01));

            let right_anchor = aligned_origin_x(
                origin,
                align_width,
                last_wb_x,
                TextAlign::Right,
                unwrapped,
                None,
            );
            let right_end = visual_line_end_x(right_anchor, last_wb_x, unwrapped.width);
            let right_diff = right_end - (origin.x + align_width);
            assert!(right_diff > px(-0.01) && right_diff < px(0.01));
            let right_width_diff = (right_end - right_anchor) - last_vis_width;
            assert!(right_width_diff > px(-0.01) && right_width_diff < px(0.01));
        });
    }

    #[gpui::test]
    fn selectable_text_culled_paint_and_clipped_rects_work_across_scroll_positions(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::prelude::FluentBuilder;
        use gpui::{Context, IntoElement, ParentElement, Render, Styled, div};

        struct Harness {
            plain: SharedString,
            highlights: SharedHighlights,
            registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
            scroll_y: Pixels,
            align: TextAlign,
        }

        impl Render for Harness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                self.registry.borrow_mut().clear();
                let selectable = SelectableText::new(
                    1,
                    0,
                    self.plain.clone(),
                    Rc::from([]),
                    Some(0..self.plain.len()),
                    Rc::clone(&self.registry),
                )
                .with_highlights(Rc::clone(&self.highlights))
                .with_quote_ranges(vec![10..50, 80..120]);

                div().w(px(260.)).h(px(140.)).overflow_hidden().child(
                    div()
                        .w_full()
                        .mt(self.scroll_y)
                        .when(self.align == TextAlign::Center, Styled::text_center)
                        .when(self.align == TextAlign::Right, Styled::text_right)
                        .child(selectable),
                )
            }
        }

        let plain: SharedString = (0..24)
            .map(|i| {
                format!(
                    "Line {i:02}: very long wrapped segment with styled tokens and links inside paragraph"
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into();

        let first_link_end = plain.find('\n').unwrap_or(plain.len());
        let hl_style = HighlightStyle {
            color: Some(gpui::hsla(0.55, 0.85, 0.55, 1.0)),
            background_color: Some(gpui::hsla(0.0, 0.0, 0.2, 0.5)),
            underline: Some(UnderlineStyle {
                color: None,
                thickness: px(1.0),
                wavy: false,
            }),
            ..Default::default()
        };
        let strike_style = HighlightStyle {
            strikethrough: Some(StrikethroughStyle {
                color: None,
                thickness: px(1.0),
            }),
            ..Default::default()
        };
        let highlights: SharedHighlights = Rc::from(vec![
            (
                5..first_link_end.saturating_add(40).min(plain.len()),
                hl_style,
            ),
            (
                (plain.len() / 2)..(plain.len() / 2 + 24).min(plain.len()),
                strike_style,
            ),
        ]);
        let registry: Rc<RefCell<Vec<RenderedTextBlock>>> = Rc::new(RefCell::new(Vec::new()));

        let (view, mut cx) = cx.add_window_view(|_window, _cx| Harness {
            plain: plain.clone(),
            highlights: Rc::clone(&highlights),
            registry: Rc::clone(&registry),
            scroll_y: px(0.),
            align: TextAlign::Left,
        });
        let cx = &mut cx;

        // Draw top, mid, bottom, completely-below, completely-above, center & right aligned.
        for (scroll_y, align) in [
            (px(0.), TextAlign::Left),
            (px(-180.), TextAlign::Left),
            (px(-420.), TextAlign::Center),
            (px(-240.), TextAlign::Right),
            (px(500.), TextAlign::Left),
            (px(-2000.), TextAlign::Left),
        ] {
            cx.update(|window, cx| {
                view.update(cx, |h, _cx| {
                    h.scroll_y = scroll_y;
                    h.align = align;
                });
                window.draw(cx).clear(cx);
            });
        }

        // Verify clipped selection rect helper at y=0 against unclipped rects.
        cx.update(|window, cx| {
            view.update(cx, |h, _cx| {
                h.scroll_y = px(0.);
                h.align = TextAlign::Left;
            });
            window.draw(cx).clear(cx);

            let blocks = registry.borrow();
            let blk = blocks.last().expect("rendered block");
            let full_range = 0..blk.plain.len();
            let mut unclipped = Vec::new();
            for_each_text_range_rect(&blk.layout, blk.bounds, &full_range, |r| {
                unclipped.push(r);
            });
            assert!(unclipped.len() > 24, "expected wrapped lines");

            let clip = Bounds::from_corners(point(px(0.), px(40.)), point(px(300.), px(120.)));
            let mut clipped = Vec::new();
            for_each_text_range_rect_clipped(
                &blk.layout,
                blk.bounds,
                &full_range,
                Some(clip),
                |r| clipped.push(r),
            );
            assert_ne!(clipped.len(), 0);
            assert!(clipped.len() < unclipped.len());
            let expected: Vec<_> = unclipped
                .into_iter()
                .filter(|r| r.bottom() > clip.top() && r.top() < clip.bottom())
                .collect();
            assert_eq!(clipped, expected);
        });
    }

    #[gpui::test]
    fn shaped_text_cache_reuses_wrapped_and_unwrapped_layouts_and_evicts_coldest(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Context, FontWeight, IntoElement, Render, Window, div, px};

        struct DummyView;
        impl Render for DummyView {
            fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let (_view, mut cx) = cx.add_window_view(|_, _| DummyView);
        let cx = &mut cx;
        cx.update(|window, _cx| {
            let mut cache = ShapedTextCache::new();
            let plain: SharedString = "Alpha beta gamma delta epsilon zeta eta theta".into();
            let hl: SharedHighlights = Rc::from([]);
            let style = window.text_style();
            let font_size = px(13.5);
            let line_height = px(20.0);
            let key_a = TextShapeStyleKey::from_style(
                &style,
                font_size,
                line_height,
                window.scale_factor().to_bits(),
            );

            // Both unwrapped (Taffy min/max probe) and wrapped cache slots coexist without eviction.
            let u1 = cache.get_or_shape(10, 0, &plain, &hl, &style, &key_a, None, window);
            let w1 = cache.get_or_shape(10, 0, &plain, &hl, &style, &key_a, Some(px(140.)), window);
            let u2 = cache.get_or_shape(10, 0, &plain, &hl, &style, &key_a, None, window);
            let w2 = cache.get_or_shape(10, 0, &plain, &hl, &style, &key_a, Some(px(140.)), window);
            assert!(Rc::ptr_eq(&u1, &u2), "unwrapped probe should reuse Rc");
            assert!(
                Rc::ptr_eq(&w1, &w2),
                "wrapped probe/reentry should reuse Rc"
            );
            assert_ne!(Rc::as_ptr(&u1), Rc::as_ptr(&w1));
            assert_eq!(cache.len(), 1);

            // Style change invalidates both variants for that key cleanly.
            let mut style_bold = style.clone();
            style_bold.font_weight = FontWeight::BOLD;
            let key_b = TextShapeStyleKey::from_style(
                &style_bold,
                font_size,
                line_height,
                window.scale_factor().to_bits(),
            );
            let u3 = cache.get_or_shape(10, 0, &plain, &hl, &style_bold, &key_b, None, window);
            assert!(!Rc::ptr_eq(&u1, &u3));

            // Bounded eviction keeps entries <= MAX_SHAPED_TEXT_ENTRIES.
            let short: SharedString = "x".into();
            for id in 100..700u64 {
                let _ =
                    cache.get_or_shape(id, 0, &short, &hl, &style, &key_a, Some(px(120.)), window);
            }
            assert!(cache.len() <= MAX_SHAPED_TEXT_ENTRIES);

            cache.clear();
            assert_eq!(cache.len(), 0);
        });
    }

    #[gpui::test]
    fn chat_text_layout_caret_rect_and_wrapped_visual_line_navigation(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{
            Context, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px,
        };

        struct WrapHarness {
            plain: SharedString,
            registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
        }

        impl Render for WrapHarness {
            fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                self.registry.borrow_mut().clear();
                div()
                    .w(px(120.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .child(SelectableText::new(
                        7,
                        0,
                        self.plain.clone(),
                        Rc::from([]),
                        None,
                        Rc::clone(&self.registry),
                    ))
            }
        }

        let registry: Rc<RefCell<Vec<RenderedTextBlock>>> = Rc::new(RefCell::new(Vec::new()));
        let plain: SharedString =
            "alpha beta gamma delta epsilon zeta eta theta\nsecond line here".into();
        let (_view, mut cx) = cx.add_window_view(|_, _| WrapHarness {
            plain: plain.clone(),
            registry: Rc::clone(&registry),
        });
        let cx = &mut cx;

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let blocks = registry.borrow();
            let blk = blocks.last().expect("rendered wrapped block");
            let info0 = blk
                .layout
                .visual_line_for_index(&blk.plain, 0)
                .expect("line 0 info");
            assert_eq!(info0.byte_range.start, 0);
            assert!(
                info0.byte_range.end < blk.plain.find('\n').expect("newline"),
                "narrow width should wrap first paragraph across visual lines"
            );

            let rect0 = blk.layout.caret_rect_for_index(0).expect("caret rect 0");
            assert_eq!(rect0.size.width, px(2.));
            assert!(rect0.size.height > px(10.));

            // Stepping down from line 0 lands on visual line 1 with strictly greater Y.
            let down1 = blk
                .layout
                .index_on_adjacent_visual_line(&blk.plain, 0, true, info0.caret_x)
                .expect("step down to wrapped line 1");
            assert!(down1 > info0.byte_range.end);
            let rect1 = blk
                .layout
                .caret_rect_for_index(down1)
                .expect("caret rect 1");
            assert!(rect1.top() > rect0.top() + px(10.));

            // Stepping back up from visual line 1 returns to visual line 0.
            let up0 = blk
                .layout
                .index_on_adjacent_visual_line(&blk.plain, down1, false, rect1.left())
                .expect("step up to line 0");
            assert!(up0 <= info0.byte_range.end);
            assert!(
                blk.layout
                    .index_on_adjacent_visual_line(&blk.plain, up0, false, rect0.left())
                    .is_none(),
                "stepping up from top visual line must return None"
            );

            // Edge visual line helper reaches top and bottom visual lines cleanly.
            let top_ix = blk
                .layout
                .index_on_edge_visual_line(&blk.plain, true, rect0.left());
            let bot_ix = blk
                .layout
                .index_on_edge_visual_line(&blk.plain, false, px(500.));
            assert_eq!(top_ix, 0);
            assert_eq!(bot_ix, blk.plain.len());
        });
    }

    #[gpui::test]
    fn shaped_text_cache_reuses_frozen_prefix_lines_and_matches_full_shape(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_view, mut cx) = cx.add_window_view(|_, _| gpui::Empty);
        let mut cache = ShapedTextCache::new();
        let hl_style = gpui::HighlightStyle {
            color: Some(gpui::hsla(0.5, 0.7, 0.5, 1.0)),
            ..Default::default()
        };

        cx.update(|window, _cx| {
            let text_style = window.text_style();
            let font_size = px(13.);
            let line_height = px(18.);
            let style_key = TextShapeStyleKey::from_style(
                &text_style,
                font_size,
                line_height,
                window.scale_factor().to_bits(),
            );
            let wrap_width = Some(px(260.));

            let steps: [(&str, Vec<HighlightRun>); 4] = [
                (
                    "line zero\nline one",
                    vec![(0..4, hl_style), (10..14, hl_style)],
                ),
                (
                    "line zero\nline one extended",
                    vec![(0..4, hl_style), (10..14, hl_style), (19..27, hl_style)],
                ),
                (
                    "line zero\nline one extended\nline two",
                    vec![
                        (0..4, hl_style),
                        (10..14, hl_style),
                        (19..27, hl_style),
                        (28..32, hl_style),
                    ],
                ),
                (
                    "line zero\nline one extended\nline two\n",
                    vec![
                        (0..4, hl_style),
                        (10..14, hl_style),
                        (19..27, hl_style),
                        (28..32, hl_style),
                    ],
                ),
            ];

            let mut prev_first_line: Option<Rc<WrappedLine>> = None;
            for (step_ix, (text, hl_vec)) in steps.into_iter().enumerate() {
                let plain: SharedString = text.into();
                let hl: SharedHighlights = Rc::from(hl_vec);
                let inc = cache.get_or_shape(
                    42,
                    0,
                    &plain,
                    &hl,
                    &text_style,
                    &style_key,
                    wrap_width,
                    window,
                );
                let full = shape_text_uncached(
                    &plain,
                    hl.as_ref(),
                    &text_style,
                    font_size,
                    line_height,
                    wrap_width,
                    None,
                    window,
                );

                assert_eq!(inc.len, full.len, "step {step_ix} len");
                assert_eq!(inc.size, full.size, "step {step_ix} size");
                assert_eq!(
                    inc.prefix_size, full.prefix_size,
                    "step {step_ix} prefix_size"
                );
                assert_eq!(
                    inc.lines.len(),
                    full.lines.len(),
                    "step {step_ix} line count"
                );
                for (a, b) in inc.lines.iter().zip(full.lines.iter()) {
                    assert_eq!(a.text, b.text);
                    assert_eq!(a.size(line_height), b.size(line_height));
                }

                if let Some(ref prev0) = prev_first_line {
                    assert!(
                        Rc::ptr_eq(prev0, &inc.lines[0]),
                        "step {step_ix} must reuse frozen Rc<WrappedLine> for line 0"
                    );
                }
                prev_first_line = Some(Rc::clone(&inc.lines[0]));
            }
        });
    }
}
