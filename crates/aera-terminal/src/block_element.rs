//! Virtualized canvas element for MultiBuffer terminal blocks.
//!
//! Only visible block headers and visible output lines are shaped and painted
//! on each frame, keeping scrolling at 120 FPS even with tens of thousands of lines.

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Context, DispatchPhase, Element, Entity,
    FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    ScrollDelta, ScrollEvent, ShapedLine, SharedString, TextAlign, TextRun, TouchPhase, Window,
    fill, font, point, px, size,
};

use crate::ansi::BlockLine;
use crate::block_session::{BlockStatus, BlockTerminalSession, TerminalBlock};
use crate::color::{TerminalColor, TerminalTheme};
use crate::{clamp_finite_f32, clamp_finite_f64};

#[cfg(target_os = "macos")]
const TERM_FONT: &str = "Menlo";

#[cfg(target_os = "windows")]
const TERM_FONT: &str = "Cascadia Code";

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
const TERM_FONT: &str = "DejaVu Sans Mono";

pub const HEADER_HEIGHT: f32 = 28.0;
pub const BODY_PAD_TOP: f32 = 4.0;
pub const BODY_PAD_BOTTOM: f32 = 10.0;
pub const LINE_HEIGHT: f32 = 17.0;
pub const BORDER_HEIGHT: f32 = 1.0;
pub const HORIZONTAL_PAD: f32 = 14.0;
pub const FONT_SIZE: f32 = 12.0;

const DECAY_RATE: f32 = 32.0;
const GESTURE_ACTIVE_TIMEOUT: Duration = Duration::from_millis(150);
const SCROLLBAR_WIDTH: f32 = 6.0;
const SCROLLBAR_PADDING_RIGHT: f32 = 2.0;
const MIN_THUMB_HEIGHT: f32 = 28.0;
const SCROLLBAR_IDLE_TIMEOUT: Duration = Duration::from_millis(800);
const SCROLLBAR_FADE_DURATION: f32 = 0.35;

pub const SHAPE_CACHE_SLOTS: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalScrollAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderButtonKind {
    Collapse,
    Copy,
}

/// A 3D coordinate in the virtualized terminal block list: `(block_idx, line_idx, byte_col)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TerminalPoint {
    pub block_idx: usize,
    pub line_idx: usize,
    pub col: usize,
}

impl TerminalPoint {
    pub const fn new(block_idx: usize, line_idx: usize, col: usize) -> Self {
        Self {
            block_idx,
            line_idx,
            col,
        }
    }
}

/// Text selection inside the terminal block output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSelection {
    pub anchor: TerminalPoint,
    pub head: TerminalPoint,
}

impl TerminalSelection {
    pub const fn caret(point: TerminalPoint) -> Self {
        Self {
            anchor: point,
            head: point,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn range(&self) -> (TerminalPoint, TerminalPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TerminalSelectionMode {
    #[default]
    Char,
    Word {
        base_start: TerminalPoint,
        base_end: TerminalPoint,
    },
    Line {
        base_block: usize,
        base_line: usize,
    },
}

pub type RenderTerminalInlineQuoteFn = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalQuoteHighlightRange {
    pub block_id: u64,
    pub start_block_id: u64,
    pub start_line_idx: usize,
    pub start_col: usize,
    pub end_block_id: u64,
    pub end_line_idx: usize,
    pub end_col: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalInlineQuoteBlock {
    pub id: u64,
    pub tab_id: u64,
    pub block_id: u64,
    pub after_line_idx: usize,
    pub height_in_lines: usize,
}

#[derive(Clone)]
pub struct TerminalInlineQuoteSlot {
    pub block: TerminalInlineQuoteBlock,
    pub highlight: TerminalQuoteHighlightRange,
    pub render: RenderTerminalInlineQuoteFn,
}

impl std::fmt::Debug for TerminalInlineQuoteSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalInlineQuoteSlot")
            .field("block", &self.block)
            .field("highlight", &self.highlight)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalQuoteSelection {
    pub start_block_id: u64,
    pub start_line_idx: usize,
    pub start_col: usize,
    pub end_block_id: u64,
    pub end_line_idx: usize,
    pub end_col: usize,
    pub command: String,
    pub working_directory: String,
    pub selected_text: String,
    pub context_text: String,
}

type CacheSlot = Option<(u64, usize, u64, bool, ShapedLine)>;

struct StickyHeaderShapeCache {
    block_id: u64,
    status_key: u8,
    is_dark: bool,
    folder_shaped: ShapedLine,
    cmd_shaped: ShapedLine,
    status_shaped: ShapedLine,
}

/// Direct-mapped cache of shaped terminal output lines (lazily allocated on first use).
pub struct TerminalShapeCache {
    entries: Vec<CacheSlot>,
    sticky: Option<StickyHeaderShapeCache>,
}

impl std::fmt::Debug for TerminalShapeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalShapeCache")
            .field("slots", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Default for TerminalShapeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalShapeCache {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            sticky: None,
        }
    }

    #[inline]
    fn slot_index(block_id: u64, line_idx: usize) -> usize {
        ((block_id as usize).wrapping_mul(1_315_423_911) ^ line_idx) % SHAPE_CACHE_SLOTS
    }

    #[inline]
    pub fn get(
        &self,
        block_id: u64,
        line_idx: usize,
        version: u64,
        is_dark: bool,
    ) -> Option<&ShapedLine> {
        if self.entries.is_empty() {
            return None;
        }
        let slot = Self::slot_index(block_id, line_idx);
        if let Some((id, idx, ver, dark, shaped)) = &self.entries[slot]
            && *id == block_id
            && *idx == line_idx
            && *ver == version
            && *dark == is_dark
        {
            return Some(shaped);
        }
        None
    }

    #[inline]
    pub fn insert(
        &mut self,
        block_id: u64,
        line_idx: usize,
        version: u64,
        is_dark: bool,
        shaped: ShapedLine,
    ) {
        if self.entries.is_empty() {
            self.entries.resize_with(SHAPE_CACHE_SLOTS, || None);
        }
        let slot = Self::slot_index(block_id, line_idx);
        self.entries[slot] = Some((block_id, line_idx, version, is_dark, shaped));
    }
}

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
        }
    }
}

impl TerminalScrollState {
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
        let is_ascii_query = query.is_ascii();
        let needle_ascii: Vec<u8> = if is_ascii_query {
            query.bytes().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            Vec::new()
        };
        let needle = if is_ascii_query {
            String::new()
        } else {
            query.to_lowercase()
        };
        let needle_chars: Vec<char> = if is_ascii_query {
            Vec::new()
        } else {
            needle.chars().collect()
        };

        for (b_idx, block) in blocks.iter().enumerate() {
            if block.is_collapsed {
                continue;
            }
            for (l_idx, line) in block.lines.iter().enumerate() {
                if is_ascii_query {
                    let hay = line.raw_text.as_bytes();
                    let n_len = needle_ascii.len();
                    if hay.len() < n_len {
                        continue;
                    }
                    let mut i = 0usize;
                    while i + n_len <= hay.len() {
                        if hay[i..i + n_len]
                            .iter()
                            .zip(&needle_ascii)
                            .all(|(&hb, &nb)| hb.to_ascii_lowercase() == nb)
                        {
                            self.search_matches.push(TerminalSearchMatch {
                                block_idx: b_idx,
                                line_idx: l_idx,
                                start_col: i,
                                end_col: i + n_len,
                            });
                            i += n_len;
                        } else {
                            i += 1;
                        }
                    }
                    continue;
                }

                let hay_lower = line.raw_text.to_lowercase();
                if hay_lower.len() == line.raw_text.len() {
                    let mut start = 0usize;
                    while let Some(rel) = hay_lower[start..].find(&needle) {
                        let m_start = start + rel;
                        let m_end = m_start + needle.len();
                        self.search_matches.push(TerminalSearchMatch {
                            block_idx: b_idx,
                            line_idx: l_idx,
                            start_col: m_start,
                            end_col: m_end,
                        });
                        start = m_end.max(start + 1);
                    }
                } else {
                    let raw_chars: Vec<(usize, char)> = line.raw_text.char_indices().collect();
                    if needle_chars.is_empty() || raw_chars.len() < needle_chars.len() {
                        continue;
                    }
                    let mut i = 0usize;
                    while i + needle_chars.len() <= raw_chars.len() {
                        let matched = raw_chars[i..i + needle_chars.len()]
                            .iter()
                            .zip(&needle_chars)
                            .all(|((_, rc), nc)| rc.to_lowercase().next() == Some(*nc));
                        if matched {
                            let m_start = raw_chars[i].0;
                            let m_end = raw_chars
                                .get(i + needle_chars.len())
                                .map_or(line.raw_text.len(), |(b, _)| *b);
                            self.search_matches.push(TerminalSearchMatch {
                                block_idx: b_idx,
                                line_idx: l_idx,
                                start_col: m_start,
                                end_col: m_end,
                            });
                            i += needle_chars.len();
                        } else {
                            i += 1;
                        }
                    }
                }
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
        let (ranges, total_h) = compute_block_ranges_with_slots(blocks, slots);
        let Some(range) = ranges.get(block_idx) else {
            return;
        };
        let Some(block) = blocks.get(block_idx) else {
            return;
        };
        let line_y = range.y_start + line_y_offset_in_block(block, line_idx, slots);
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
        let Some(slot_index) = slots.iter().position(|s| s.block.id == slot_id) else {
            return;
        };
        let slot = &slots[slot_index];
        let Some(block_idx) = blocks.iter().position(|b| b.id == slot.block.block_id) else {
            return;
        };
        let block = &blocks[block_idx];
        let Some(y_rel) = slot_y_offset_in_block(block, slot_index, slots) else {
            return;
        };
        let (ranges, total_h) = compute_block_ranges_with_slots(blocks, slots);
        let Some(range) = ranges.get(block_idx) else {
            return;
        };
        let slot_top = range.y_start + y_rel;
        let slot_bottom =
            slot_top + slot.block.height_in_lines.max(1) as f64 * f64::from(LINE_HEIGHT);
        let vp_h = self.last_viewport_height;
        let max_scroll = if total_h.is_finite() && vp_h.is_finite() {
            (total_h - vp_h).max(0.0)
        } else {
            0.0
        };
        let top_clearance = f64::from(HEADER_HEIGHT);
        let mut next_scroll = clamp_finite_f64(self.current_scroll_y, 0.0, max_scroll);
        if slot_top < next_scroll + top_clearance {
            next_scroll = (slot_top - top_clearance).max(0.0);
        } else if slot_bottom > next_scroll + vp_h {
            next_scroll = (slot_bottom - vp_h).min(max_scroll);
        }
        if (next_scroll - self.current_scroll_y).abs() > 0.5 || slot_bottom > self.current_scroll_y + vp_h {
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

        let command = if !e_block.command.trim().is_empty() {
            e_block.command.clone()
        } else {
            e_block.header_display_command()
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

#[derive(Debug, Default)]
pub struct BlockRangesCache {
    ranges: Rc<Vec<BlockRange>>,
    key: (usize, u64, u64),
    total_h: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockRange {
    pub block_idx: usize,
    pub block_id: u64,
    pub y_start: f64,
    pub y_end: f64,
}

fn slots_geometry_hash(slots: &[TerminalInlineQuoteSlot]) -> u64 {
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

fn block_slots_height(block: &TerminalBlock, slots: &[TerminalInlineQuoteSlot]) -> f64 {
    if block.is_collapsed || block.lines.is_empty() || slots.is_empty() {
        return 0.0;
    }
    slots
        .iter()
        .filter(|s| s.block.block_id == block.id)
        .map(|s| s.block.height_in_lines.max(1) as f64 * f64::from(LINE_HEIGHT))
        .sum()
}

fn slots_height_before_line(
    block: &TerminalBlock,
    line_idx: usize,
    slots: &[TerminalInlineQuoteSlot],
) -> f64 {
    if block.is_collapsed || block.lines.is_empty() || slots.is_empty() {
        return 0.0;
    }
    let max_line = block.lines.len().saturating_sub(1);
    slots
        .iter()
        .filter(|s| {
            s.block.block_id == block.id && s.block.after_line_idx.min(max_line) < line_idx
        })
        .map(|s| s.block.height_in_lines.max(1) as f64 * f64::from(LINE_HEIGHT))
        .sum()
}

pub fn line_y_offset_in_block(
    block: &TerminalBlock,
    line_idx: usize,
    slots: &[TerminalInlineQuoteSlot],
) -> f64 {
    f64::from(HEADER_HEIGHT + BODY_PAD_TOP)
        + line_idx as f64 * f64::from(LINE_HEIGHT)
        + slots_height_before_line(block, line_idx, slots)
}

pub fn slot_y_offset_in_block(
    block: &TerminalBlock,
    slot_index: usize,
    slots: &[TerminalInlineQuoteSlot],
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
    let mut y =
        f64::from(HEADER_HEIGHT + BODY_PAD_TOP) + (anchor + 1) as f64 * f64::from(LINE_HEIGHT);
    for (idx, s) in slots.iter().enumerate() {
        if s.block.block_id != block.id {
            continue;
        }
        let s_anchor = s.block.after_line_idx.min(max_line);
        if s_anchor < anchor || (s_anchor == anchor && idx < slot_index) {
            y += s.block.height_in_lines.max(1) as f64 * f64::from(LINE_HEIGHT);
        }
    }
    Some(y)
}

pub fn line_idx_for_body_y(
    block: &TerminalBlock,
    rel_body_y: f64,
    slots: &[TerminalInlineQuoteSlot],
) -> usize {
    if rel_body_y <= 0.0 || block.lines.len() <= 1 {
        return 0;
    }
    if !slots.iter().any(|s| s.block.block_id == block.id) {
        return ((rel_body_y / f64::from(LINE_HEIGHT))
            .floor()
            .max(0.0) as usize)
            .min(block.lines.len() - 1);
    }
    let mut lo = 0usize;
    let mut hi = block.lines.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let next_top = (mid + 1) as f64 * f64::from(LINE_HEIGHT)
            + slots_height_before_line(block, mid + 1, slots);
        if next_top <= rel_body_y {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo.min(block.lines.len() - 1)
}

fn visible_line_range_in_block(
    block: &TerminalBlock,
    rel_vp_top: f64,
    rel_vp_bottom: f64,
    slots: &[TerminalInlineQuoteSlot],
) -> Range<usize> {
    if block.lines.is_empty() {
        return 0..0;
    }
    if !slots.iter().any(|s| s.block.block_id == block.id) {
        let first = (rel_vp_top / f64::from(LINE_HEIGHT))
            .floor()
            .max(0.0) as usize;
        let last = ((rel_vp_bottom / f64::from(LINE_HEIGHT))
            .ceil()
            .max(0.0) as usize)
            .min(block.lines.len());
        return first.min(last)..last;
    }
    let lh = f64::from(LINE_HEIGHT);
    let mut lo = 0usize;
    let mut hi = block.lines.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let line_bottom =
            (mid + 1) as f64 * lh + slots_height_before_line(block, mid, slots);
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
        let line_top = mid as f64 * lh + slots_height_before_line(block, mid, slots);
        if line_top < rel_vp_bottom {
            lo2 = mid + 1;
        } else {
            hi2 = mid;
        }
    }
    let last = lo2.min(block.lines.len());
    first.min(last)..last
}

fn block_height_with_slots(block: &TerminalBlock, slots: &[TerminalInlineQuoteSlot]) -> f64 {
    if block.is_collapsed || block.lines.is_empty() {
        f64::from(HEADER_HEIGHT + BORDER_HEIGHT)
    } else {
        f64::from(HEADER_HEIGHT + BODY_PAD_TOP + BODY_PAD_BOTTOM + BORDER_HEIGHT)
            + block.lines.len() as f64 * f64::from(LINE_HEIGHT)
            + block_slots_height(block, slots)
    }
}

pub fn compute_block_ranges_with_slots(
    blocks: &[TerminalBlock],
    slots: &[TerminalInlineQuoteSlot],
) -> (Vec<BlockRange>, f64) {
    let mut ranges = Vec::with_capacity(blocks.len());
    let mut y = 0.0_f64;
    for (idx, block) in blocks.iter().enumerate() {
        let h = block_height_with_slots(block, slots);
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
fn collapse_btn_bounds(header_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(
            header_bounds.origin.x + px(8.0),
            header_bounds.origin.y + px(5.0),
        ),
        size(px(18.0), px(18.0)),
    )
}

#[inline]
fn copy_btn_bounds(header_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(
            header_bounds.origin.x + header_bounds.size.width - px(28.0),
            header_bounds.origin.y + px(4.0),
        ),
        size(px(20.0), px(20.0)),
    )
}

fn sticky_header_range(ranges: &[BlockRange], current_scroll_y: f64) -> Option<(&BlockRange, f32)> {
    if current_scroll_y <= 0.001 {
        return None;
    }
    let idx = ranges.partition_point(|r| r.y_end <= current_scroll_y);
    let range = ranges.get(idx)?;
    if range.y_start >= current_scroll_y {
        return None;
    }
    let remaining = (range.y_end - current_scroll_y) as f32;
    let offset_y = (remaining - HEADER_HEIGHT).min(0.0);
    Some((range, offset_y))
}

fn hit_test_header_button(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    ranges: &[BlockRange],
    current_scroll_y: f64,
) -> Option<(u64, HeaderButtonKind)> {
    // Check sticky header first since it overlays the top of the viewport.
    if let Some((sticky_range, offset_y)) = sticky_header_range(ranges, current_scroll_y) {
        let sticky_bounds = Bounds::new(
            point(bounds.origin.x, bounds.origin.y + px(offset_y)),
            size(bounds.size.width, px(HEADER_HEIGHT)),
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
    if rel_y < range.y_start || rel_y >= range.y_start + f64::from(HEADER_HEIGHT) {
        return None;
    }
    let header_top = bounds.origin.y + px((range.y_start - current_scroll_y) as f32);
    let header_bounds = Bounds::new(
        point(bounds.origin.x, header_top),
        size(bounds.size.width, px(HEADER_HEIGHT)),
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

pub struct PreparedTerminalSlot {
    pub bounds: Bounds<Pixels>,
    pub icon_origin: Point<Pixels>,
    pub element: AnyElement,
}

impl std::fmt::Debug for PreparedTerminalSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedTerminalSlot")
            .field("bounds", &self.bounds)
            .finish_non_exhaustive()
    }
}

pub struct TerminalBlocksPrepaintState {
    pub hitbox: Hitbox,
    pub slot_clip_bounds: Bounds<Pixels>,
    pub slots: Vec<PreparedTerminalSlot>,
    pub ranges: Rc<Vec<BlockRange>>,
    pub total_content_h: f64,
    pub has_session: bool,
}

impl std::fmt::Debug for TerminalBlocksPrepaintState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalBlocksPrepaintState")
            .field("slots", &self.slots.len())
            .finish_non_exhaustive()
    }
}

/// Custom virtualized GPUI element that renders visible terminal blocks & output lines.
pub struct TerminalBlocksElement<V: 'static> {
    pub view: Entity<V>,
    pub theme: TerminalTheme,
    pub input_focus: FocusHandle,
    pub get_session: fn(&V) -> Option<&BlockTerminalSession>,
    pub get_scroll_state: fn(&V) -> Option<&TerminalScrollState>,
    pub get_scroll_state_mut: fn(&mut V) -> Option<&mut TerminalScrollState>,
    pub get_inline_slots: fn(&V) -> &[TerminalInlineQuoteSlot],
    pub on_resize_slot: SlotResizeCallback<V>,
    pub on_toggle_collapse: BlockActionCallback<V>,
    pub on_copy_block: BlockActionCallback<V>,
}

impl<V: 'static> std::fmt::Debug for TerminalBlocksElement<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalBlocksElement")
            .finish_non_exhaustive()
    }
}

const SLOT_LEFT_OFFSET: f32 = HORIZONTAL_PAD + 14.0;
const SLOT_RIGHT_PAD: f32 = 14.0;
const QUOTE_ICON_LEFT: f32 = 10.0;

impl<V: 'static> Element for TerminalBlocksElement<V> {
    type RequestLayoutState = ();
    type PrepaintState = TerminalBlocksPrepaintState;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = gpui::Style {
            size: gpui::Size {
                width: gpui::relative(1.0).into(),
                height: gpui::relative(1.0).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let get_session = self.get_session;
        let get_scroll_state = self.get_scroll_state;
        let get_scroll_state_mut = self.get_scroll_state_mut;
        let get_inline_slots = self.get_inline_slots;

        let (ranges_rc, total_content_h, ranges_key, ranges_miss, current_scroll_y, slot_specs, has_session) = {
            let v = self.view.read(cx);
            let Some(session) = get_session(v) else {
                return TerminalBlocksPrepaintState {
                    hitbox,
                    slot_clip_bounds: bounds,
                    slots: Vec::new(),
                    ranges: Rc::new(Vec::new()),
                    total_content_h: 0.0,
                    has_session: false,
                };
            };
            let inline_slots = get_inline_slots(v);
            let key = (
                session.blocks.len(),
                session.blocks.iter().fold(0u64, |acc, b| {
                    acc.wrapping_mul(31)
                        .wrapping_add(b.id)
                        .wrapping_add(b.version)
                        .wrapping_add(u64::from(b.is_collapsed) << 32)
                }),
                slots_geometry_hash(inline_slots),
            );
            let (ranges_rc, total_h, miss) = if let Some(state) = get_scroll_state(v)
                && state.cached_ranges.key == key
                && !state.cached_ranges.ranges.is_empty()
            {
                (
                    state.cached_ranges.ranges.clone(),
                    state.cached_ranges.total_h,
                    false,
                )
            } else {
                let (ranges, total_h) =
                    compute_block_ranges_with_slots(&session.blocks, inline_slots);
                (Rc::new(ranges), total_h, true)
            };

            let raw_vp_h = f64::from(f32::from(bounds.size.height));
            let viewport_h = if raw_vp_h.is_finite() {
                raw_vp_h.max(1.0)
            } else {
                1.0
            };
            let max_scroll_y = if total_h.is_finite() {
                (total_h - viewport_h).max(0.0)
            } else {
                0.0
            };
            let scroll_y = get_scroll_state(v).map_or(0.0, |s| {
                if s.scroll_to_bottom_pending {
                    max_scroll_y
                } else {
                    clamp_finite_f64(s.current_scroll_y, 0.0, max_scroll_y)
                }
            });

            let specs: Vec<(u64, f64, usize, RenderTerminalInlineQuoteFn)> = inline_slots
                .iter()
                .enumerate()
                .filter_map(|(slot_idx, slot)| {
                    let b_idx = session
                        .blocks
                        .iter()
                        .position(|b| b.id == slot.block.block_id)?;
                    let block = &session.blocks[b_idx];
                    let range = ranges_rc.get(b_idx)?;
                    let y_rel = slot_y_offset_in_block(block, slot_idx, inline_slots)?;
                    Some((
                        slot.block.id,
                        range.y_start + y_rel,
                        slot.block.height_in_lines.max(1),
                        slot.render.clone(),
                    ))
                })
                .collect();

            (ranges_rc, total_h, key, miss, scroll_y, specs, true)
        };

        let viewport_h = f64::from(f32::from(bounds.size.height)).max(1.0);
        let code_viewport_w =
            (f64::from(f32::from(bounds.size.width)) - f64::from(HORIZONTAL_PAD * 2.0)).max(1.0);
        let max_scroll_y = (total_content_h - viewport_h).max(0.0);

        self.view.update(cx, |this, _| {
            let Some(state) = get_scroll_state_mut(this) else {
                return;
            };
            if ranges_miss {
                state.cached_ranges.ranges = ranges_rc.clone();
                state.cached_ranges.key = ranges_key;
                state.cached_ranges.total_h = total_content_h;
            }
            state.last_viewport_height = viewport_h;
            if state.scroll_to_bottom_pending {
                state.target_scroll_y = max_scroll_y;
                state.current_scroll_y = max_scroll_y;
                state.scroll_to_bottom_pending = false;
            }
            if state.target_scroll_y > max_scroll_y {
                state.target_scroll_y = max_scroll_y;
            }
            if state.current_scroll_y > max_scroll_y {
                state.current_scroll_y = max_scroll_y;
            }
            let max_x = (state.max_line_width - code_viewport_w).max(0.0);
            if state.target_scroll_x > max_x {
                state.target_scroll_x = max_x;
            }
            if state.current_scroll_x > max_x {
                state.current_scroll_x = max_x;
            }
        });

        let slot_clip_bounds = if let Some((_, sticky_offset_y)) =
            sticky_header_range(&ranges_rc, current_scroll_y)
        {
            let clip_top = (sticky_offset_y + HEADER_HEIGHT + BORDER_HEIGHT).max(0.0);
            let next_h = (f32::from(bounds.size.height) - clip_top).max(0.0);
            Bounds::new(
                point(bounds.origin.x, bounds.origin.y + px(clip_top)),
                size(bounds.size.width, px(next_h)),
            )
        } else {
            bounds
        };

        let mut prepared_slots = Vec::new();
        if !slot_specs.is_empty() {
            let slot_x = bounds.origin.x + px(SLOT_LEFT_OFFSET);
            let slot_width =
                (bounds.size.width - px(SLOT_LEFT_OFFSET + SLOT_RIGHT_PAD)).max(px(40.0));
            let mut resized: Vec<(u64, usize)> = Vec::new();

            for (slot_id, abs_y, height_in_lines, render_fn) in slot_specs {
                let slot_y = abs_y - current_scroll_y;
                let slot_h_f = height_in_lines as f32 * LINE_HEIGHT;
                if slot_y + f64::from(slot_h_f) < 0.0 || slot_y >= viewport_h {
                    continue;
                }

                let mut el = render_fn(window, cx);
                let measured = el.layout_as_root(
                    size(
                        AvailableSpace::Definite(slot_width),
                        AvailableSpace::MinContent,
                    ),
                    window,
                    cx,
                );
                let needed_lines =
                    ((f32::from(measured.height) / LINE_HEIGHT).ceil() as usize).max(1);
                if needed_lines != height_in_lines {
                    resized.push((slot_id, needed_lines));
                }

                let alloc_h = px(slot_h_f);
                let origin = point(slot_x, bounds.origin.y + px(slot_y as f32));
                window.with_content_mask(Some(ContentMask { bounds: slot_clip_bounds }), |window| {
                    el.prepaint_as_root(
                        origin,
                        size(
                            AvailableSpace::Definite(slot_width),
                            AvailableSpace::Definite(alloc_h),
                        ),
                        window,
                        cx,
                    );
                });
                prepared_slots.push(PreparedTerminalSlot {
                    bounds: Bounds::new(origin, size(slot_width, alloc_h))
                        .intersect(&slot_clip_bounds),
                    icon_origin: point(bounds.origin.x + px(QUOTE_ICON_LEFT), origin.y),
                    element: el,
                });
            }

            if !resized.is_empty() {
                let view = self.view.clone();
                let on_resize_slot = self.on_resize_slot.clone();
                cx.defer(move |cx| {
                    view.update(cx, |v, cx| {
                        for (id, h) in resized {
                            on_resize_slot(v, id, h, cx);
                        }
                    });
                });
            }
        }

        TerminalBlocksPrepaintState {
            hitbox,
            slot_clip_bounds,
            slots: prepared_slots,
            ranges: ranges_rc,
            total_content_h,
            has_session,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint_state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = self.theme;
        if !prepaint_state.has_session {
            window.paint_quad(fill(bounds, theme.background));
            return;
        }
        let hitbox = &prepaint_state.hitbox;
        let get_session = self.get_session;
        let get_scroll_state = self.get_scroll_state;
        let get_scroll_state_mut = self.get_scroll_state_mut;
        let get_inline_slots = self.get_inline_slots;
        let ranges_rc = prepaint_state.ranges.clone();
        let total_content_h = prepaint_state.total_content_h;

        let raw_vp_h = f64::from(f32::from(bounds.size.height));
        let viewport_h = if raw_vp_h.is_finite() {
            raw_vp_h.max(1.0)
        } else {
            1.0
        };
        let raw_vp_w = f64::from(f32::from(bounds.size.width));
        let code_viewport_w = if raw_vp_w.is_finite() {
            (raw_vp_w - f64::from(HORIZONTAL_PAD * 2.0)).max(1.0)
        } else {
            1.0
        };
        let max_scroll_y = if total_content_h.is_finite() {
            (total_content_h - viewport_h).max(0.0)
        } else {
            0.0
        };
        let max_scroll_x = {
            let v = self.view.read(cx);
            get_scroll_state(v).map_or(0.0, |s| {
                if s.max_line_width.is_finite() {
                    (s.max_line_width - code_viewport_w).max(0.0)
                } else {
                    0.0
                }
            })
        };

        // 1. Scroll wheel / trackpad listener
        let view_scroll = self.view.clone();
        let scroll_hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !scroll_hitbox.should_handle_scroll(window) {
                return;
            }
            let is_pixel_delta = matches!(event.delta, ScrollDelta::Pixels(_));
            let (mut delta_x, mut delta_y) = match event.delta {
                ScrollDelta::Pixels(pt) => (f64::from(f32::from(pt.x)), f64::from(f32::from(pt.y))),
                ScrollDelta::Lines(pt) => (
                    f64::from(pt.x * LINE_HEIGHT * 3.0),
                    f64::from(pt.y * LINE_HEIGHT * 3.0),
                ),
            };

            if !delta_x.is_finite() {
                delta_x = 0.0;
            }
            if !delta_y.is_finite() {
                delta_y = 0.0;
            }

            if event.modifiers.shift && delta_x == 0.0 && delta_y != 0.0 {
                delta_x = delta_y;
                delta_y = 0.0;
            }

            let is_started = matches!(event.touch_phase, TouchPhase::Started);
            let is_ended = matches!(event.touch_phase, TouchPhase::Ended);

            if delta_x == 0.0 && delta_y == 0.0 && !is_started && !is_ended {
                return;
            }

            view_scroll.update(cx, |this, cx| {
                let Some(state) = get_scroll_state_mut(this) else {
                    return;
                };
                let now = Instant::now();
                if is_started
                    || state
                        .last_event_time
                        .is_none_or(|t| now.duration_since(t) > GESTURE_ACTIVE_TIMEOUT)
                {
                    state.locked_scroll_axis = None;
                }

                if delta_x != 0.0 || delta_y != 0.0 {
                    let axis = *state.locked_scroll_axis.get_or_insert_with(|| {
                        if delta_x.abs() > delta_y.abs() * 1.2 {
                            TerminalScrollAxis::Horizontal
                        } else {
                            TerminalScrollAxis::Vertical
                        }
                    });
                    match axis {
                        TerminalScrollAxis::Horizontal => delta_y = 0.0,
                        TerminalScrollAxis::Vertical => delta_x = 0.0,
                    }
                }

                if is_ended {
                    state.locked_scroll_axis = None;
                }

                let can_scroll_y = delta_y != 0.0 && max_scroll_y > 0.0;
                let can_scroll_x = delta_x != 0.0 && max_scroll_x > 0.0;
                if !can_scroll_y && !can_scroll_x {
                    return;
                }

                if can_scroll_y {
                    let next_y = clamp_finite_f64(state.target_scroll_y - delta_y, 0.0, max_scroll_y);
                    state.target_scroll_y = next_y;
                    if is_pixel_delta {
                        state.current_scroll_y = next_y;
                    }
                    state.stick_to_bottom = next_y >= max_scroll_y - 2.0;
                }
                if can_scroll_x {
                    let next_x = clamp_finite_f64(state.target_scroll_x - delta_x, 0.0, max_scroll_x);
                    state.target_scroll_x = next_x;
                    if is_pixel_delta {
                        state.current_scroll_x = next_x;
                    }
                }

                state.last_event_time = Some(now);
                state.last_scroll_activity = Some(now);
                window.request_animation_frame();
                cx.stop_propagation();
            });
        });

        // 2. Scrollbar geometry & mouse interactions (drag + header clicks)
        let track_x =
            bounds.origin.x + bounds.size.width - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);
        let track_bounds = Bounds::new(
            point(track_x - px(4.0), bounds.origin.y),
            size(px(SCROLLBAR_WIDTH + 6.0), bounds.size.height),
        );
        let has_v_scroll = total_content_h.is_finite() && total_content_h > viewport_h + 0.5;
        let thumb_h = if has_v_scroll {
            let min_thumb_h = f64::from(MIN_THUMB_HEIGHT).min(viewport_h);
            clamp_finite_f64(
                (viewport_h / total_content_h) * viewport_h,
                min_thumb_h,
                viewport_h,
            )
        } else {
            0.0
        };
        let track_travel = (viewport_h - thumb_h).max(1.0);

        let view_down = self.view.clone();
        let down_hitbox = hitbox.clone();
        let down_ranges = ranges_rc.clone();
        let slot_bounds_for_click: Vec<Bounds<Pixels>> =
            prepaint_state.slots.iter().map(|s| s.bounds).collect();
        let on_toggle_collapse = self.on_toggle_collapse.clone();
        let on_copy_block = self.on_copy_block.clone();
        let self_input_focus = self.input_focus.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !down_hitbox.is_hovered(window)
            {
                return;
            }
            if slot_bounds_for_click
                .iter()
                .any(|b| b.contains(&event.position))
            {
                return;
            }

            if has_v_scroll && track_bounds.contains(&event.position) {
                let ev_y = f64::from(f32::from(event.position.y));
                view_down.update(cx, |this, cx| {
                    let Some(state) = get_scroll_state_mut(this) else {
                        return;
                    };
                    state.last_scroll_activity = Some(Instant::now());
                    let progress =
                        clamp_finite_f64(state.current_scroll_y / max_scroll_y, 0.0, 1.0);
                    let thumb_top = f64::from(f32::from(bounds.origin.y)) + progress * track_travel;
                    let thumb_bounds = Bounds::new(
                        point(track_x, px(thumb_top as f32)),
                        size(px(SCROLLBAR_WIDTH), px(thumb_h as f32)),
                    );

                    if thumb_bounds.contains(&event.position) {
                        state.is_dragging_scrollbar = true;
                        state.scrollbar_drag_offset_y = ev_y - thumb_top;
                    } else {
                        let click_y = ev_y - f64::from(f32::from(bounds.origin.y)) - thumb_h / 2.0;
                        let ratio = clamp_finite_f64(click_y / track_travel, 0.0, 1.0);
                        let next_pos = ratio * max_scroll_y;
                        state.target_scroll_y = next_pos;
                        state.current_scroll_y = next_pos;
                        state.stick_to_bottom = next_pos >= max_scroll_y - 2.0;
                        state.is_dragging_scrollbar = true;
                        state.scrollbar_drag_offset_y = thumb_h / 2.0;
                        state.last_frame_time = None;
                    }
                    cx.notify();
                    cx.stop_propagation();
                });
                return;
            }

            let (current_scroll_y, current_scroll_x, shape_cache) = {
                let v = view_down.read(cx);
                let s = get_scroll_state(v);
                (
                    s.map_or(0.0, |s| s.current_scroll_y),
                    s.map_or(0.0, |s| s.current_scroll_x),
                    s.map(|s| s.shape_cache.clone()),
                )
            };
            if let Some((block_id, kind)) =
                hit_test_header_button(event.position, bounds, &down_ranges, current_scroll_y)
            {
                view_down.update(cx, |this, cx| {
                    cx.stop_propagation();
                    match kind {
                        HeaderButtonKind::Collapse => {
                            on_toggle_collapse(this, block_id, window, cx)
                        }
                        HeaderButtonKind::Copy => on_copy_block(this, block_id, window, cx),
                    }
                });
                return;
            }

            // Text selection start (char / word / line)
            let focus_handle = self_input_focus.clone();
            if let Some(cache) = shape_cache {
                let pt = {
                    let v = view_down.read(cx);
                    let slots = get_inline_slots(v);
                    get_session(v).and_then(|session| {
                        let mut cache_ref = cache.borrow_mut();
                        hit_test_terminal_position(
                            event.position,
                            bounds,
                            &down_ranges,
                            session,
                            slots,
                            current_scroll_y,
                            current_scroll_x,
                            &mut cache_ref,
                            &theme,
                            window,
                            true,
                        )
                    })
                };
                if let Some(pt) = pt {
                    window.focus(&focus_handle, cx);
                    view_down.update(cx, |this, cx| {
                        let line_text = get_session(this)
                            .and_then(|s| s.blocks.get(pt.block_idx))
                            .and_then(|b| b.lines.get(pt.line_idx))
                            .map_or("", |l| l.raw_text.as_str())
                            .to_owned();
                        let Some(state) = get_scroll_state_mut(this) else {
                            return;
                        };
                        match event.click_count {
                            2 => {
                                let range = word_range_at(&line_text, pt.col);
                                let base_start =
                                    TerminalPoint::new(pt.block_idx, pt.line_idx, range.start);
                                let base_end =
                                    TerminalPoint::new(pt.block_idx, pt.line_idx, range.end);
                                let sel = TerminalSelection {
                                    anchor: base_start,
                                    head: base_end,
                                };
                                state.output_selection_armed = !sel.is_empty();
                                state.selection = Some(sel);
                                state.selection_mode = TerminalSelectionMode::Word {
                                    base_start,
                                    base_end,
                                };
                            }
                            n if n >= 3 => {
                                let sel = TerminalSelection {
                                    anchor: TerminalPoint::new(pt.block_idx, pt.line_idx, 0),
                                    head: TerminalPoint::new(
                                        pt.block_idx,
                                        pt.line_idx,
                                        line_text.len(),
                                    ),
                                };
                                state.output_selection_armed = !sel.is_empty();
                                state.selection = Some(sel);
                                state.selection_mode = TerminalSelectionMode::Line {
                                    base_block: pt.block_idx,
                                    base_line: pt.line_idx,
                                };
                            }
                            _ => {
                                state.selection_mode = TerminalSelectionMode::Char;
                                if event.modifiers.shift
                                    && let Some(prev) = state.selection
                                {
                                    let sel = TerminalSelection {
                                        anchor: prev.anchor,
                                        head: pt,
                                    };
                                    state.output_selection_armed = !sel.is_empty();
                                    state.selection = Some(sel);
                                } else {
                                    state.selection = Some(TerminalSelection::caret(pt));
                                    state.output_selection_armed = false;
                                }
                            }
                        }
                        state.is_selecting = true;
                        cx.notify();
                        cx.stop_propagation();
                    });
                }
            }
        });

        let view_move = self.view.clone();
        let move_ranges = ranges_rc.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let is_over_scrollbar = has_v_scroll && track_bounds.contains(&event.position);
            let (
                current_scroll_y,
                current_scroll_x,
                is_selecting,
                anchor_pt,
                sel_mode,
                shape_cache,
            ) = {
                let v = view_move.read(cx);
                let s = get_scroll_state(v);
                (
                    s.map_or(0.0, |s| s.current_scroll_y),
                    s.map_or(0.0, |s| s.current_scroll_x),
                    s.is_some_and(|s| s.is_selecting),
                    s.and_then(|s| s.selection.map(|sel| sel.anchor)),
                    s.map_or(TerminalSelectionMode::Char, |s| s.selection_mode),
                    s.map(|s| s.shape_cache.clone()),
                )
            };

            if is_selecting {
                if !event.dragging() {
                    view_move.update(cx, |this, cx| {
                        if let Some(state) = get_scroll_state_mut(this) {
                            state.is_selecting = false;
                            cx.notify();
                        }
                    });
                    return;
                }
                if let Some(cache) = shape_cache {
                    let doc_y =
                        f64::from(f32::from(event.position.y - bounds.origin.y)) + current_scroll_y;
                    let target_block = move_ranges.partition_point(|r| r.y_end <= doc_y);
                    let prefer_down = anchor_pt.is_none_or(|a| target_block >= a.block_idx);
                    let pt = {
                        let v = view_move.read(cx);
                        let slots = get_inline_slots(v);
                        get_session(v).and_then(|session| {
                            let mut cache_ref = cache.borrow_mut();
                            hit_test_terminal_position(
                                event.position,
                                bounds,
                                &move_ranges,
                                session,
                                slots,
                                current_scroll_y,
                                current_scroll_x,
                                &mut cache_ref,
                                &theme,
                                window,
                                prefer_down,
                            )
                        })
                    };
                    if let Some(pt) = pt {
                        view_move.update(cx, |this, cx| {
                            let line_text = get_session(this)
                                .and_then(|s| s.blocks.get(pt.block_idx))
                                .and_then(|b| b.lines.get(pt.line_idx))
                                .map_or("", |l| l.raw_text.as_str())
                                .to_owned();
                            let Some(state) = get_scroll_state_mut(this) else {
                                return;
                            };
                            let next_sel = match sel_mode {
                                TerminalSelectionMode::Char => TerminalSelection {
                                    anchor: state.selection.map_or(pt, |s| s.anchor),
                                    head: pt,
                                },
                                TerminalSelectionMode::Word {
                                    base_start,
                                    base_end,
                                } => {
                                    let word = word_range_at(&line_text, pt.col);
                                    let w_start =
                                        TerminalPoint::new(pt.block_idx, pt.line_idx, word.start);
                                    let w_end =
                                        TerminalPoint::new(pt.block_idx, pt.line_idx, word.end);
                                    if pt < base_start {
                                        TerminalSelection {
                                            anchor: base_end,
                                            head: w_start,
                                        }
                                    } else {
                                        TerminalSelection {
                                            anchor: base_start,
                                            head: w_end,
                                        }
                                    }
                                }
                                TerminalSelectionMode::Line {
                                    base_block,
                                    base_line,
                                } => {
                                    let base_len = get_session(this)
                                        .and_then(|s| s.blocks.get(base_block))
                                        .and_then(|b| b.lines.get(base_line))
                                        .map_or(0, |l| l.raw_text.len());
                                    // Re-borrow mutably after reading session
                                    let line_len = line_text.len();
                                    let Some(state) = get_scroll_state_mut(this) else {
                                        return;
                                    };
                                    let sel = if (pt.block_idx, pt.line_idx)
                                        < (base_block, base_line)
                                    {
                                        TerminalSelection {
                                            anchor: TerminalPoint::new(
                                                base_block, base_line, base_len,
                                            ),
                                            head: TerminalPoint::new(pt.block_idx, pt.line_idx, 0),
                                        }
                                    } else {
                                        TerminalSelection {
                                            anchor: TerminalPoint::new(base_block, base_line, 0),
                                            head: TerminalPoint::new(
                                                pt.block_idx,
                                                pt.line_idx,
                                                line_len,
                                            ),
                                        }
                                    };
                                    state.output_selection_armed = !sel.is_empty();
                                    state.selection = Some(sel);
                                    // Auto-scroll
                                    if event.position.y < bounds.origin.y {
                                        let overscroll = f64::from(f32::from(
                                            bounds.origin.y - event.position.y,
                                        ));
                                        let next_y = (state.current_scroll_y
                                            - overscroll.min(24.0))
                                        .max(0.0);
                                        state.current_scroll_y = next_y;
                                        state.target_scroll_y = next_y;
                                    } else if event.position.y
                                        > bounds.origin.y + bounds.size.height
                                    {
                                        let overscroll = f64::from(f32::from(
                                            event.position.y
                                                - (bounds.origin.y + bounds.size.height),
                                        ));
                                        let next_y = (state.current_scroll_y
                                            + overscroll.min(24.0))
                                        .min(max_scroll_y);
                                        state.current_scroll_y = next_y;
                                        state.target_scroll_y = next_y;
                                    }
                                    cx.notify();
                                    cx.stop_propagation();
                                    return;
                                }
                            };
                            state.output_selection_armed = !next_sel.is_empty();
                            state.selection = Some(next_sel);
                            if event.position.y < bounds.origin.y {
                                let overscroll =
                                    f64::from(f32::from(bounds.origin.y - event.position.y));
                                let next_y =
                                    (state.current_scroll_y - overscroll.min(24.0)).max(0.0);
                                state.current_scroll_y = next_y;
                                state.target_scroll_y = next_y;
                            } else if event.position.y > bounds.origin.y + bounds.size.height {
                                let overscroll = f64::from(f32::from(
                                    event.position.y - (bounds.origin.y + bounds.size.height),
                                ));
                                let next_y = (state.current_scroll_y + overscroll.min(24.0))
                                    .min(max_scroll_y);
                                state.current_scroll_y = next_y;
                                state.target_scroll_y = next_y;
                            }
                            let text_left = bounds.origin.x + px(HORIZONTAL_PAD);
                            if event.position.x < text_left {
                                let overscroll = f64::from(f32::from(text_left - event.position.x));
                                let next_x =
                                    (state.current_scroll_x - overscroll.min(24.0)).max(0.0);
                                state.current_scroll_x = next_x;
                                state.target_scroll_x = next_x;
                            } else if event.position.x > bounds.origin.x + bounds.size.width {
                                let overscroll = f64::from(f32::from(
                                    event.position.x - (bounds.origin.x + bounds.size.width),
                                ));
                                let next_x = (state.current_scroll_x + overscroll.min(24.0))
                                    .min(max_scroll_x);
                                state.current_scroll_x = next_x;
                                state.target_scroll_x = next_x;
                            }
                            cx.notify();
                            cx.stop_propagation();
                        });
                        return;
                    }
                }
            }

            let hovered_btn = if bounds.contains(&event.position) && !is_over_scrollbar {
                hit_test_header_button(event.position, bounds, &move_ranges, current_scroll_y)
            } else {
                None
            };

            let needs_update = {
                let v = view_move.read(cx);
                get_scroll_state(v).is_some_and(|s| {
                    s.is_hovering_scrollbar != is_over_scrollbar
                        || s.is_dragging_scrollbar
                        || s.hovered_button != hovered_btn
                })
            };

            if !needs_update {
                return;
            }

            view_move.update(cx, |this, cx| {
                let Some(state) = get_scroll_state_mut(this) else {
                    return;
                };
                let mut changed = false;
                let mut hover_btn_changed = false;
                if state.is_hovering_scrollbar != is_over_scrollbar {
                    state.is_hovering_scrollbar = is_over_scrollbar;
                    if is_over_scrollbar {
                        state.last_scroll_activity = Some(Instant::now());
                    }
                    changed = true;
                }
                if state.hovered_button != hovered_btn {
                    state.hovered_button = hovered_btn;
                    changed = true;
                    hover_btn_changed = true;
                }
                if state.is_dragging_scrollbar {
                    if !event.dragging() {
                        state.is_dragging_scrollbar = false;
                        state.last_scroll_activity = Some(Instant::now());
                        window.request_animation_frame();
                        return;
                    }
                    state.last_scroll_activity = Some(Instant::now());
                    let ev_y = f64::from(f32::from(event.position.y));
                    let desired_thumb_top = ev_y
                        - f64::from(f32::from(bounds.origin.y))
                        - state.scrollbar_drag_offset_y;
                    let ratio = clamp_finite_f64(desired_thumb_top / track_travel, 0.0, 1.0);
                    let next_pos = ratio * max_scroll_y;
                    state.target_scroll_y = next_pos;
                    state.current_scroll_y = next_pos;
                    state.stick_to_bottom = next_pos >= max_scroll_y - 2.0;
                    state.last_frame_time = None;
                    window.request_animation_frame();
                    cx.stop_propagation();
                    return;
                }
                if changed {
                    if hover_btn_changed {
                        cx.notify();
                    } else {
                        window.request_animation_frame();
                    }
                }
            });
        });

        let view_up = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view_up.update(cx, |this, cx| {
                    let Some(state) = get_scroll_state_mut(this) else {
                        return;
                    };
                    let mut changed = false;
                    if state.is_selecting {
                        state.is_selecting = false;
                        changed = true;
                    }
                    if state.is_dragging_scrollbar {
                        state.is_dragging_scrollbar = false;
                        state.last_scroll_activity = Some(Instant::now());
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                        cx.stop_propagation();
                    }
                });
            }
        });

        // 3. Smooth animation & scrollbar fade calculations
        let (
            current_scroll_y,
            current_scroll_x,
            is_animating,
            scrollbar_opacity,
            hovered_button,
            selection,
            shape_cache,
        ) = self.view.update(cx, |this, _| {
            let Some(state) = get_scroll_state_mut(this) else {
                return (
                    0.0,
                    0.0,
                    false,
                    0.0_f32,
                    None,
                    None,
                    Rc::new(RefCell::new(TerminalShapeCache::new())),
                );
            };
            let now = Instant::now();
            let dt = clamp_finite_f64(
                state
                    .last_frame_time
                    .map_or(1.0 / 120.0, |t| now.duration_since(t).as_secs_f64()),
                0.001,
                0.050,
            );
            state.last_frame_time = Some(now);

            let time_since_event = state
                .last_event_time
                .map_or(Duration::from_secs(10), |t| now.duration_since(t));
            let is_gesture_active = time_since_event < GESTURE_ACTIVE_TIMEOUT;

            let diff_y = state.target_scroll_y - state.current_scroll_y;
            let diff_x = state.target_scroll_x - state.current_scroll_x;
            let mut animating = false;

            if diff_y.abs() > 0.2 {
                let t = 1.0 - (-f64::from(DECAY_RATE) * dt).exp();
                state.current_scroll_y += diff_y * t;
                animating = true;
            } else {
                state.current_scroll_y = state.target_scroll_y;
            }

            if diff_x.abs() > 0.2 {
                let t = 1.0 - (-f64::from(DECAY_RATE) * dt).exp();
                state.current_scroll_x += diff_x * t;
                animating = true;
            } else {
                state.current_scroll_x = state.target_scroll_x;
            }

            if is_gesture_active {
                animating = true;
            }

            let sb_opacity = if state.is_dragging_scrollbar || state.is_hovering_scrollbar {
                1.0
            } else if let Some(last_act) = state.last_scroll_activity {
                let elapsed = now.duration_since(last_act);
                if elapsed < SCROLLBAR_IDLE_TIMEOUT {
                    animating = true;
                    1.0
                } else {
                    let fade_elapsed = (elapsed - SCROLLBAR_IDLE_TIMEOUT).as_secs_f32();
                    if fade_elapsed < SCROLLBAR_FADE_DURATION {
                        animating = true;
                        1.0 - (fade_elapsed / SCROLLBAR_FADE_DURATION)
                    } else {
                        0.0
                    }
                }
            } else {
                0.0
            };

            (
                state.current_scroll_y,
                state.current_scroll_x,
                animating,
                sb_opacity,
                state.hovered_button,
                state.selection,
                state.shape_cache.clone(),
            )
        });

        if is_animating {
            window.request_animation_frame();
        }

        // 4. Fill background
        window.paint_quad(fill(bounds, theme.background));

        // 5. Collect shaped visible headers and lines while holding immutable view borrow
        let viewport_top = current_scroll_y;
        let viewport_bottom = current_scroll_y + viewport_h;
        let first_block_pos = ranges_rc.partition_point(|r| r.y_end <= viewport_top);

        let term_font = font(TERM_FONT);
        let ui_font = font(".SystemUIFont");
        let mut prepared_headers: Vec<PreparedHeader> = Vec::new();
        let mut prepared_sticky: Option<PreparedHeader> = None;
        let mut prepared_lines: Vec<PreparedLine> = Vec::new();
        let mut prepared_borders: Vec<PreparedBorder> = Vec::new();
        let mut max_visible_w: f64 = 0.0;

        {
            let v = self.view.read(cx);
            let inline_slots = get_inline_slots(v);
            let search_state = get_scroll_state(v)
                .filter(|s| s.search_open && !s.search_matches.is_empty())
                .map(|s| (&s.search_matches[..], s.active_search_match));
            if let Some(session) = get_session(v) {
                let resolved_quote_highlights: Vec<ResolvedQuoteHighlight> = inline_slots
                    .iter()
                    .filter_map(|slot| {
                        let s_idx = session
                            .blocks
                            .iter()
                            .position(|b| b.id == slot.highlight.start_block_id)?;
                        let e_idx = session
                            .blocks
                            .iter()
                            .position(|b| b.id == slot.highlight.end_block_id)?;
                        ((s_idx, slot.highlight.start_line_idx)
                            <= (e_idx, slot.highlight.end_line_idx))
                        .then_some(ResolvedQuoteHighlight {
                            start_block_idx: s_idx,
                            start_line_idx: slot.highlight.start_line_idx,
                            start_col: slot.highlight.start_col,
                            end_block_idx: e_idx,
                            end_line_idx: slot.highlight.end_line_idx,
                            end_col: slot.highlight.end_col,
                        })
                    })
                    .collect();
                let mut cache_ref = shape_cache.borrow_mut();

                if let Some((sticky_range, offset_y)) =
                    sticky_header_range(&ranges_rc, current_scroll_y)
                    && let Some(block) = session.blocks.get(sticky_range.block_idx)
                {
                    let text_alpha =
                        clamp_finite_f32(1.0 + offset_y / HEADER_HEIGHT, 0.0, 1.0);
                    let status_key = match block.status {
                        BlockStatus::Running => 0,
                        BlockStatus::Success => 1,
                        BlockStatus::Failure => 2,
                        BlockStatus::Cancelled => 3,
                    };
                    let header_y = bounds.origin.y + px(offset_y);
                    if text_alpha >= 0.999
                        && block.status != BlockStatus::Running
                        && let Some(cached) = &cache_ref.sticky
                        && cached.block_id == block.id
                        && cached.status_key == status_key
                        && cached.is_dark == theme.is_dark
                    {
                        prepared_sticky = Some(PreparedHeader {
                            y_top: header_y,
                            is_collapsed: block.is_collapsed,
                            is_running: false,
                            collapse_hovered: hovered_button
                                == Some((block.id, HeaderButtonKind::Collapse)),
                            copy_hovered: hovered_button
                                == Some((block.id, HeaderButtonKind::Copy)),
                            text_alpha: 1.0,
                            folder_shaped: cached.folder_shaped.clone(),
                            cmd_shaped: cached.cmd_shaped.clone(),
                            status_shaped: cached.status_shaped.clone(),
                        });
                    } else {
                        let ph = prepare_header(
                            block,
                            header_y,
                            hovered_button,
                            text_alpha,
                            &term_font,
                            &ui_font,
                            &theme,
                            window,
                        );
                        if text_alpha >= 0.999 && block.status != BlockStatus::Running {
                            cache_ref.sticky = Some(StickyHeaderShapeCache {
                                block_id: block.id,
                                status_key,
                                is_dark: theme.is_dark,
                                folder_shaped: ph.folder_shaped.clone(),
                                cmd_shaped: ph.cmd_shaped.clone(),
                                status_shaped: ph.status_shaped.clone(),
                            });
                        }
                        prepared_sticky = Some(ph);
                    }
                }

                for range in &ranges_rc[first_block_pos..] {
                    if range.y_start >= viewport_bottom {
                        break;
                    }
                    let Some(block) = session.blocks.get(range.block_idx) else {
                        continue;
                    };

                    // Header (skip if covered by sticky header)
                    if range.y_start >= viewport_top
                        && range.y_start + f64::from(HEADER_HEIGHT) > viewport_top
                    {
                        let header_y =
                            bounds.origin.y + px((range.y_start - current_scroll_y) as f32);
                        prepared_headers.push(prepare_header(
                            block,
                            header_y,
                            hovered_button,
                            1.0,
                            &term_font,
                            &ui_font,
                            &theme,
                            window,
                        ));
                    }

                    // Body lines
                    if !block.is_collapsed && !block.lines.is_empty() {
                        let lines_y_start = range.y_start + f64::from(HEADER_HEIGHT + BODY_PAD_TOP);
                        let line_range = visible_line_range_in_block(
                            block,
                            viewport_top - lines_y_start,
                            viewport_bottom - lines_y_start,
                            inline_slots,
                        );

                        for line_idx in line_range {
                            let line = &block.lines[line_idx];
                            let shaped = if let Some(cached) =
                                cache_ref.get(block.id, line_idx, block.version, theme.is_dark)
                            {
                                cached.clone()
                            } else {
                                let s = shape_terminal_line(line, &term_font, &theme, window);
                                cache_ref.insert(
                                    block.id,
                                    line_idx,
                                    block.version,
                                    theme.is_dark,
                                    s.clone(),
                                );
                                s
                            };
                            max_visible_w = max_visible_w.max(f64::from(f32::from(shaped.width)));
                            let sel_x_range = selection.and_then(|sel| {
                                if sel.is_empty() {
                                    return None;
                                }
                                let (start, end) = sel.range();
                                let cur = (range.block_idx, line_idx);
                                if cur < (start.block_idx, start.line_idx)
                                    || cur > (end.block_idx, end.line_idx)
                                {
                                    return None;
                                }
                                let from_col = if cur == (start.block_idx, start.line_idx) {
                                    clamp_char_boundary(&line.raw_text, start.col)
                                } else {
                                    0
                                };
                                let to_col = if cur == (end.block_idx, end.line_idx) {
                                    clamp_char_boundary(&line.raw_text, end.col)
                                } else {
                                    line.raw_text.len()
                                };
                                let x1 = shaped.x_for_index(from_col);
                                let mut x2 = shaped.x_for_index(to_col);
                                if cur < (end.block_idx, end.line_idx) {
                                    x2 += px(6.0);
                                }
                                (x2 > x1).then_some((x1, x2))
                            });
                            let search_x_ranges = if let Some((matches, active_ix)) = search_state {
                                let mut xs = Vec::new();
                                for (m_ix, m) in matches.iter().enumerate() {
                                    if m.block_idx == range.block_idx && m.line_idx == line_idx {
                                        let from = clamp_char_boundary(&line.raw_text, m.start_col);
                                        let to = clamp_char_boundary(&line.raw_text, m.end_col);
                                        let x1 = shaped.x_for_index(from);
                                        let x2 = shaped.x_for_index(to);
                                        if x2 > x1 {
                                            xs.push((x1, x2, m_ix == active_ix));
                                        }
                                    }
                                }
                                xs
                            } else {
                                Vec::new()
                            };
                            let mut quote_x_ranges = Vec::new();
                            if !resolved_quote_highlights.is_empty() {
                                let cur = (range.block_idx, line_idx);
                                for qh in &resolved_quote_highlights {
                                    if cur < (qh.start_block_idx, qh.start_line_idx)
                                        || cur > (qh.end_block_idx, qh.end_line_idx)
                                    {
                                        continue;
                                    }
                                    let from_col =
                                        if cur == (qh.start_block_idx, qh.start_line_idx) {
                                            clamp_char_boundary(&line.raw_text, qh.start_col)
                                        } else {
                                            0
                                        };
                                    let to_col = if cur == (qh.end_block_idx, qh.end_line_idx) {
                                        clamp_char_boundary(&line.raw_text, qh.end_col)
                                    } else {
                                        line.raw_text.len()
                                    };
                                    let x1 = shaped.x_for_index(from_col);
                                    let mut x2 = shaped.x_for_index(to_col);
                                    if cur < (qh.end_block_idx, qh.end_line_idx) {
                                        x2 += px(6.0);
                                    }
                                    if x2 > x1 {
                                        quote_x_ranges.push((x1, x2));
                                    }
                                }
                            }
                            let line_y = bounds.origin.y
                                + px((range.y_start
                                    + line_y_offset_in_block(block, line_idx, inline_slots)
                                    - current_scroll_y)
                                    as f32);
                            prepared_lines.push(PreparedLine {
                                y_top: line_y,
                                shaped,
                                sel_x_range,
                                quote_x_ranges,
                                search_x_ranges,
                            });
                        }
                    }

                    // Bottom border
                    let border_y_abs = range.y_end - f64::from(BORDER_HEIGHT);
                    if border_y_abs >= viewport_top - 1.0 && border_y_abs <= viewport_bottom {
                        let border_y =
                            bounds.origin.y + px((border_y_abs - current_scroll_y) as f32);
                        prepared_borders.push(PreparedBorder { y_top: border_y });
                    }
                }
            }
        }

        // Update max_line_width if visible lines are wider than previously seen
        if max_visible_w > 0.0 {
            self.view.update(cx, |this, _| {
                if let Some(state) = get_scroll_state_mut(this)
                    && max_visible_w > state.max_line_width
                {
                    state.max_line_width = max_visible_w;
                }
            });
        }

        // 6. Paint clipped content
        let scroll_x_px = px(current_scroll_x as f32);
        let line_h = px(LINE_HEIGHT);

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            // Lines (+ search & selection highlight quads)
            for pl in &prepared_lines {
                let text_origin_x = bounds.origin.x + px(HORIZONTAL_PAD) - scroll_x_px;
                for &(x1, x2, is_active) in &pl.search_x_ranges {
                    let match_bounds =
                        Bounds::new(point(text_origin_x + x1, pl.y_top), size(x2 - x1, line_h));
                    if is_active {
                        window.paint_quad(gpui::quad(
                            match_bounds,
                            px(2.0),
                            theme.accent.alpha(0.65),
                            gpui::Edges::all(px(1.0)),
                            theme.accent,
                            gpui::BorderStyle::default(),
                        ));
                    } else {
                        window.paint_quad(gpui::quad(
                            match_bounds,
                            px(2.0),
                            theme.warning.alpha(0.38),
                            gpui::Edges::default(),
                            gpui::transparent_black(),
                            gpui::BorderStyle::default(),
                        ));
                    }
                }
                if let Some((x1, x2)) = pl.sel_x_range {
                    window.paint_quad(fill(
                        Bounds::new(point(text_origin_x + x1, pl.y_top), size(x2 - x1, line_h)),
                        theme.selection_background,
                    ));
                }
                for &(x1, x2) in &pl.quote_x_ranges {
                    let q_bounds =
                        Bounds::new(point(text_origin_x + x1, pl.y_top), size(x2 - x1, line_h));
                    window.paint_quad(fill(q_bounds, gpui::rgba(0xffc79936)));
                    let ul_bounds = Bounds::new(
                        point(text_origin_x + x1, pl.y_top + line_h - px(1.5)),
                        size(x2 - x1, px(1.5)),
                    );
                    window.paint_quad(fill(ul_bounds, gpui::rgba(0xffc799b8)));
                }
                let _ = pl.shaped.paint(
                    point(text_origin_x, pl.y_top),
                    line_h,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }

            // Inline quote slots + left `❝` marker (clipped below sticky header)
            if !prepaint_state.slots.is_empty() {
                let icon_run = TextRun {
                    len: "❝".len(),
                    font: ui_font.clone().bold(),
                    color: gpui::rgba(0xffc799ff).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let icon_shaped = window.text_system().shape_line(
                    SharedString::from("❝"),
                    px(11.0),
                    &[icon_run],
                    None,
                );
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: prepaint_state.slot_clip_bounds,
                    }),
                    |window| {
                        for slot in &mut prepaint_state.slots {
                            let _ = icon_shaped.paint(
                                slot.icon_origin,
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            slot.element.paint(window, cx);
                        }
                    },
                );
            }

            // Normal headers (painted after lines)
            for ph in &prepared_headers {
                paint_header(ph, bounds, &theme, window, cx);
            }

            // Borders
            for pb in &prepared_borders {
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.origin.x, pb.y_top),
                        size(bounds.size.width, px(BORDER_HEIGHT)),
                    ),
                    theme.header_border,
                ));
            }

            // Sticky header (overlays scrolled lines at top of viewport)
            if let Some(sh) = &prepared_sticky {
                paint_header(sh, bounds, &theme, window, cx);
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.origin.x, sh.y_top + px(HEADER_HEIGHT)),
                        size(bounds.size.width, px(BORDER_HEIGHT)),
                    ),
                    theme.header_border,
                ));
            }
        });

        // 7. Scrollbar thumb overlay
        if has_v_scroll && scrollbar_opacity > 0.01 {
            let progress = clamp_finite_f64(current_scroll_y / max_scroll_y, 0.0, 1.0);
            let thumb_top = f64::from(f32::from(bounds.origin.y)) + progress * track_travel;
            let mut thumb_color: gpui::Hsla = theme.foreground.into();
            thumb_color.a = 0.28 * scrollbar_opacity;
            let thumb_bounds = Bounds::new(
                point(track_x, px(thumb_top as f32)),
                size(px(SCROLLBAR_WIDTH), px(thumb_h as f32)),
            );
            window.paint_quad(gpui::quad(
                thumb_bounds,
                px(3.0),
                thumb_color,
                gpui::Edges::default(),
                gpui::transparent_black(),
                gpui::BorderStyle::default(),
            ));
        }
    }
}

fn shape_terminal_line(
    line: &BlockLine,
    term_font: &gpui::Font,
    theme: &TerminalTheme,
    window: &mut Window,
) -> ShapedLine {
    if line.spans.is_empty() {
        let run = TextRun {
            len: 0,
            font: term_font.clone(),
            color: theme.foreground.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        return window.text_system().shape_line(
            SharedString::from(""),
            px(FONT_SIZE),
            &[run],
            None,
        );
    }

    let mut runs = Vec::with_capacity(line.spans.len());

    for span in &line.spans {
        if span.range.is_empty() {
            continue;
        }
        let mut span_font = term_font.clone();
        if span.bold {
            span_font = span_font.bold();
        }
        if span.italic {
            span_font = span_font.italic();
        }
        let fg: gpui::Hsla = theme.resolve(span.fg, true).into();
        let bg = (span.bg != TerminalColor::Default).then(|| theme.resolve(span.bg, false).into());
        let underline = span.underline.then(|| gpui::UnderlineStyle {
            thickness: px(1.0),
            color: Some(fg),
            wavy: false,
        });
        runs.push(TextRun {
            len: span.range.len(),
            font: span_font,
            color: fg,
            background_color: bg,
            underline,
            strikethrough: None,
        });
    }

    if runs.is_empty() {
        runs.push(TextRun {
            len: 0,
            font: term_font.clone(),
            color: theme.foreground.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }

    window.text_system().shape_line(
        SharedString::from(line.raw_text.clone()),
        px(FONT_SIZE),
        &runs,
        None,
    )
}

fn paint_chevron(
    center: Point<Pixels>,
    is_collapsed: bool,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::stroke(px(1.4));
    if is_collapsed {
        builder.move_to(point(center.x - px(1.5), center.y - px(3.5)));
        builder.line_to(point(center.x + px(2.0), center.y));
        builder.line_to(point(center.x - px(1.5), center.y + px(3.5)));
    } else {
        builder.move_to(point(center.x - px(3.5), center.y - px(1.5)));
        builder.line_to(point(center.x, center.y + px(2.0)));
        builder.line_to(point(center.x + px(3.5), center.y - px(1.5)));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_copy_icon(origin: Point<Pixels>, color: gpui::Hsla, window: &mut Window) {
    // Two overlapping 7x8 squares inside the 20x20 copy button.
    let mut front = PathBuilder::stroke(px(1.2));
    let fx = origin.x + px(5.0);
    let fy = origin.y + px(7.0);
    front.move_to(point(fx, fy));
    front.line_to(point(fx + px(6.5), fy));
    front.line_to(point(fx + px(6.5), fy + px(7.5)));
    front.line_to(point(fx, fy + px(7.5)));
    front.close();
    if let Ok(path) = front.build() {
        window.paint_path(path, color);
    }

    let mut back = PathBuilder::stroke(px(1.2));
    let bx = origin.x + px(7.5);
    let by = origin.y + px(4.5);
    back.move_to(point(bx, by + px(2.0)));
    back.line_to(point(bx, by));
    back.line_to(point(bx + px(6.5), by));
    back.line_to(point(bx + px(6.5), by + px(7.5)));
    back.line_to(point(bx + px(4.5), by + px(7.5)));
    if let Ok(path) = back.build() {
        window.paint_path(path, color);
    }
}

struct PreparedHeader {
    y_top: Pixels,
    is_collapsed: bool,
    is_running: bool,
    collapse_hovered: bool,
    copy_hovered: bool,
    text_alpha: f32,
    folder_shaped: ShapedLine,
    cmd_shaped: ShapedLine,
    status_shaped: ShapedLine,
}

struct ResolvedQuoteHighlight {
    start_block_idx: usize,
    start_line_idx: usize,
    start_col: usize,
    end_block_idx: usize,
    end_line_idx: usize,
    end_col: usize,
}

struct PreparedLine {
    y_top: Pixels,
    shaped: ShapedLine,
    sel_x_range: Option<(Pixels, Pixels)>,
    quote_x_ranges: Vec<(Pixels, Pixels)>,
    search_x_ranges: Vec<(Pixels, Pixels, bool)>,
}

struct PreparedBorder {
    y_top: Pixels,
}

#[allow(clippy::too_many_arguments)]
fn prepare_header(
    block: &TerminalBlock,
    y_top: Pixels,
    hovered_button: Option<(u64, HeaderButtonKind)>,
    text_alpha: f32,
    term_font: &gpui::Font,
    ui_font: &gpui::Font,
    theme: &TerminalTheme,
    window: &mut Window,
) -> PreparedHeader {
    let mut folder_color: gpui::Hsla = theme.accent.into();
    folder_color.a *= text_alpha;
    let folder_name = block.folder_display_name();
    let folder_run = TextRun {
        len: folder_name.len(),
        font: ui_font.clone().bold(),
        color: folder_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let folder_shaped = window.text_system().shape_line(
        SharedString::from(folder_name),
        px(FONT_SIZE),
        &[folder_run],
        None,
    );

    let mut cmd_color: gpui::Hsla = theme.foreground.into();
    cmd_color.a *= text_alpha;
    let cmd_text = block.header_display_command();
    let cmd_run = TextRun {
        len: cmd_text.len(),
        font: term_font.clone(),
        color: cmd_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let cmd_shaped = window.text_system().shape_line(
        SharedString::from(cmd_text),
        px(FONT_SIZE),
        &[cmd_run],
        None,
    );

    let status_label = match block.status {
        BlockStatus::Running => "running...".to_owned(),
        BlockStatus::Success => block.duration_string(),
        BlockStatus::Failure => {
            if let Some(code) = block.exit_code {
                format!("exit {code} • {}", block.duration_string())
            } else {
                "failed".to_owned()
            }
        }
        BlockStatus::Cancelled => "cancelled".to_owned(),
    };
    let mut status_color: gpui::Hsla = if block.status == BlockStatus::Failure {
        theme.failure
    } else {
        theme.gutter_foreground
    }
    .into();
    status_color.a *= text_alpha;
    let status_run = TextRun {
        len: status_label.len(),
        font: ui_font.clone(),
        color: status_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let status_shaped = window.text_system().shape_line(
        SharedString::from(status_label),
        px(11.0),
        &[status_run],
        None,
    );

    PreparedHeader {
        y_top,
        is_collapsed: block.is_collapsed,
        is_running: block.status == BlockStatus::Running,
        collapse_hovered: hovered_button == Some((block.id, HeaderButtonKind::Collapse)),
        copy_hovered: hovered_button == Some((block.id, HeaderButtonKind::Copy)),
        text_alpha,
        folder_shaped,
        cmd_shaped,
        status_shaped,
    }
}

fn paint_header(
    ph: &PreparedHeader,
    bounds: Bounds<Pixels>,
    theme: &TerminalTheme,
    window: &mut Window,
    cx: &mut App,
) {
    let header_h = px(HEADER_HEIGHT);
    let h_bounds = Bounds::new(
        point(bounds.origin.x, ph.y_top),
        size(bounds.size.width, header_h),
    );
    window.paint_quad(fill(h_bounds, theme.header_background));
    if ph.text_alpha <= 0.01 {
        return;
    }

    // Collapse button
    let col_bounds = collapse_btn_bounds(h_bounds);
    let mut chevron_color: gpui::Hsla = if ph.collapse_hovered {
        theme.foreground
    } else {
        theme.gutter_foreground
    }
    .into();
    chevron_color.a *= ph.text_alpha;
    paint_chevron(
        point(col_bounds.origin.x + px(9.0), col_bounds.origin.y + px(9.0)),
        ph.is_collapsed,
        chevron_color,
        window,
    );

    // Right side: copy button + status label + running dot
    let cp_bounds = copy_btn_bounds(h_bounds);
    let mut copy_color: gpui::Hsla = if ph.copy_hovered {
        theme.foreground
    } else {
        theme.gutter_foreground
    }
    .into();
    copy_color.a *= ph.text_alpha;
    paint_copy_icon(cp_bounds.origin, copy_color, window);

    let status_x = cp_bounds.origin.x - px(8.0) - ph.status_shaped.width;
    let status_y = ph.y_top + px((HEADER_HEIGHT - 14.0) * 0.5);
    let _ = ph.status_shaped.paint(
        point(status_x, status_y),
        px(14.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );

    let mut left_limit_x = status_x - px(8.0);
    if ph.is_running {
        let dot_x = status_x - px(11.5);
        let dot_y = ph.y_top + px((HEADER_HEIGHT - 5.5) * 0.5);
        let mut dot_color: gpui::Hsla = theme.accent.into();
        dot_color.a *= ph.text_alpha;
        window.paint_quad(fill(
            Bounds::new(point(dot_x, dot_y), size(px(5.5), px(5.5))),
            dot_color,
        ));
        left_limit_x = dot_x - px(8.0);
    }

    // Folder + command on the left
    let folder_x = bounds.origin.x + px(34.0);
    let text_y = ph.y_top + px((HEADER_HEIGHT - 16.0) * 0.5);
    let _ = ph.folder_shaped.paint(
        point(folder_x, text_y),
        px(16.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );

    let cmd_x = folder_x + ph.folder_shaped.width + px(8.0);
    let cmd_avail_w = (left_limit_x - cmd_x).max(px(0.0));
    if cmd_avail_w > px(4.0) {
        let cmd_mask = ContentMask {
            bounds: Bounds::new(point(cmd_x, ph.y_top), size(cmd_avail_w, header_h)),
        };
        window.with_content_mask(Some(cmd_mask), |window| {
            let _ = ph.cmd_shaped.paint(
                point(cmd_x, text_y),
                px(16.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }
}

pub(crate) fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn word_range_at(s: &str, byte_offset: usize) -> Range<usize> {
    if s.is_empty() {
        return 0..0;
    }
    let idx = clamp_char_boundary(s, byte_offset);
    let mut target = idx;
    if target == s.len() && target > 0 {
        target = prev_char_boundary(s, target);
    } else if target > 0 {
        let cur_is_word = s[target..].chars().next().is_some_and(is_word_char);
        if !cur_is_word {
            let prev = prev_char_boundary(s, target);
            if s[prev..target].chars().next().is_some_and(is_word_char) {
                target = prev;
            }
        }
    }
    let ch = s[target..].chars().next().unwrap_or(' ');
    let target_is_word = is_word_char(ch);

    let mut start = target;
    while start > 0 {
        let prev = prev_char_boundary(s, start);
        let c = s[prev..start].chars().next().unwrap_or(' ');
        if is_word_char(c) != target_is_word || c.is_whitespace() != ch.is_whitespace() {
            break;
        }
        start = prev;
    }

    let mut end = next_char_boundary(s, target);
    while end < s.len() {
        let c = s[end..].chars().next().unwrap_or(' ');
        if is_word_char(c) != target_is_word || c.is_whitespace() != ch.is_whitespace() {
            break;
        }
        end = next_char_boundary(s, end);
    }
    start..end
}

#[allow(clippy::too_many_arguments)]
fn hit_test_terminal_position(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    ranges: &[BlockRange],
    session: &BlockTerminalSession,
    slots: &[TerminalInlineQuoteSlot],
    current_scroll_y: f64,
    current_scroll_x: f64,
    cache: &mut TerminalShapeCache,
    theme: &TerminalTheme,
    window: &mut Window,
    prefer_down: bool,
) -> Option<TerminalPoint> {
    if ranges.is_empty() || session.blocks.is_empty() {
        return None;
    }

    let rel_y = f64::from(f32::from(pos.y - bounds.origin.y)) + current_scroll_y;
    let raw_idx = ranges
        .partition_point(|r| r.y_end <= rel_y)
        .min(ranges.len() - 1);

    let has_lines = |idx: usize| {
        session
            .blocks
            .get(ranges[idx].block_idx)
            .is_some_and(|b| !b.is_collapsed && !b.lines.is_empty())
    };

    let range_idx = if has_lines(raw_idx) {
        raw_idx
    } else if prefer_down {
        ((raw_idx + 1)..ranges.len())
            .find(|&i| has_lines(i))
            .or_else(|| (0..raw_idx).rev().find(|&i| has_lines(i)))?
    } else {
        (0..raw_idx)
            .rev()
            .find(|&i| has_lines(i))
            .or_else(|| ((raw_idx + 1)..ranges.len()).find(|&i| has_lines(i)))?
    };

    let range = &ranges[range_idx];
    let block = session.blocks.get(range.block_idx)?;
    let lines_y_start = range.y_start + f64::from(HEADER_HEIGHT + BODY_PAD_TOP);
    let line_idx = if rel_y < lines_y_start {
        0
    } else {
        line_idx_for_body_y(block, rel_y - lines_y_start, slots)
    };

    let line = &block.lines[line_idx];
    let rel_x =
        (pos.x - (bounds.origin.x + px(HORIZONTAL_PAD) - px(current_scroll_x as f32))).max(px(0.0));

    let col = if let Some(shaped) = cache.get(block.id, line_idx, block.version, theme.is_dark) {
        shaped.closest_index_for_x(rel_x)
    } else {
        let term_font = font(TERM_FONT);
        let shaped = shape_terminal_line(line, &term_font, theme, window);
        let col = shaped.closest_index_for_x(rel_x);
        cache.insert(block.id, line_idx, block.version, theme.is_dark, shaped);
        col
    };

    Some(TerminalPoint::new(
        range.block_idx,
        line_idx,
        clamp_char_boundary(&line.raw_text, col),
    ))
}

