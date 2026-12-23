//! Virtualized canvas element for `MultiBuffer` terminal blocks.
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

use aera_ui::{MONOSPACE_FONT as TERM_FONT, paint_chevron};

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

pub const SHAPE_CACHE_SLOTS: usize = 2048;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShapeCacheKey {
    block_id: u64,
    version: u64,
    line_idx: u32,
    flags: u8,
}

impl ShapeCacheKey {
    const OCCUPIED: u8 = 1 << 0;
    const DARK: u8 = 1 << 1;

    #[inline]
    const fn expected_flags(is_dark: bool) -> u8 {
        Self::OCCUPIED | if is_dark { Self::DARK } else { 0 }
    }
}

struct StickyHeaderShapeCache {
    block_id: u64,
    status_key: u8,
    is_dark: bool,
    font_size_bits: u32,
    folder_shaped: ShapedLine,
    cmd_shaped: ShapedLine,
    status_shaped: ShapedLine,
}

/// Direct-mapped `SoA` cache of shaped terminal output lines (lazily allocated on first use).
pub struct TerminalShapeCache {
    keys: Vec<ShapeCacheKey>,
    values: Vec<Option<ShapedLine>>,
    sticky: Option<StickyHeaderShapeCache>,
}

impl std::fmt::Debug for TerminalShapeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalShapeCache")
            .field("slots", &self.keys.len())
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
            keys: Vec::new(),
            values: Vec::new(),
            sticky: None,
        }
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.values.clear();
        self.sticky = None;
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
        if self.keys.is_empty() {
            return None;
        }
        let line_u32 = u32::try_from(line_idx).ok()?;
        let slot = Self::slot_index(block_id, line_idx);
        let key = self.keys[slot];
        if key.block_id == block_id
            && key.version == version
            && key.line_idx == line_u32
            && key.flags == ShapeCacheKey::expected_flags(is_dark)
        {
            return self.values[slot].as_ref();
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
        let Ok(line_u32) = u32::try_from(line_idx) else {
            return;
        };
        if self.keys.is_empty() {
            self.keys
                .resize(SHAPE_CACHE_SLOTS, ShapeCacheKey::default());
            self.values.resize_with(SHAPE_CACHE_SLOTS, || None);
        }
        let slot = Self::slot_index(block_id, line_idx);
        self.keys[slot] = ShapeCacheKey {
            block_id,
            version,
            line_idx: line_u32,
            flags: ShapeCacheKey::expected_flags(is_dark),
        };
        self.values[slot] = Some(shaped);
    }
}

mod helpers;
mod layout;
mod scroll_state;

pub(crate) use helpers::clamp_char_boundary;
pub use helpers::word_range_at;
use helpers::{
    PreparedBorder, PreparedHeader, PreparedLine, ResolvedQuoteHighlight,
    hit_test_terminal_position, paint_header, prepare_header, shape_terminal_line,
};
use layout::{
    BlockActionCallback, SlotResizeCallback, collapse_btn_bounds,
    compute_block_ranges_with_metrics, copy_btn_bounds, hit_test_header_button,
    line_idx_for_body_y_with_metrics, line_y_offset_in_block_with_metrics,
    slot_y_offset_in_block_with_metrics, slots_geometry_hash, sticky_header_range,
    visible_line_range_in_block,
};
pub use layout::{BlockFontMetrics, BlockRange, BlockRangesCache};
#[cfg(test)]
pub use layout::{
    compute_block_ranges_with_slots, line_idx_for_body_y, line_y_offset_in_block,
    slot_y_offset_in_block,
};
pub use scroll_state::TerminalScrollState;
#[cfg(test)]
pub use scroll_state::TerminalSearchMatch;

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
    pub metrics: BlockFontMetrics,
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

        let (
            ranges_rc,
            total_content_h,
            ranges_key,
            ranges_miss,
            current_scroll_y,
            slot_specs,
            metrics,
            has_session,
        ) = {
            let v = self.view.read(cx);
            let metrics = get_scroll_state(v)
                .map_or_else(BlockFontMetrics::default, TerminalScrollState::metrics);
            let Some(session) = get_session(v) else {
                return TerminalBlocksPrepaintState {
                    hitbox,
                    slot_clip_bounds: bounds,
                    slots: Vec::new(),
                    ranges: Rc::new(Vec::new()),
                    total_content_h: 0.0,
                    metrics,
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
                metrics.font_size.to_bits(),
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
                    compute_block_ranges_with_metrics(&session.blocks, inline_slots, metrics);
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
                    let y_rel = slot_y_offset_in_block_with_metrics(
                        block,
                        slot_idx,
                        inline_slots,
                        metrics,
                    )?;
                    Some((
                        slot.block.id,
                        range.y_start + y_rel,
                        slot.block.height_in_lines.max(1),
                        slot.render.clone(),
                    ))
                })
                .collect();

            (
                ranges_rc, total_h, key, miss, scroll_y, specs, metrics, true,
            )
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
            sticky_header_range(&ranges_rc, current_scroll_y, metrics)
        {
            let clip_top = (sticky_offset_y + metrics.header_height + BORDER_HEIGHT).max(0.0);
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
                let slot_h_f = height_in_lines as f32 * metrics.line_height;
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
                    ((f32::from(measured.height) / metrics.line_height).ceil() as usize).max(1);
                if needed_lines != height_in_lines {
                    resized.push((slot_id, needed_lines));
                }

                let alloc_h = px(slot_h_f);
                let origin = point(slot_x, bounds.origin.y + px(slot_y as f32));
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: slot_clip_bounds,
                    }),
                    |window| {
                        el.prepaint_as_root(
                            origin,
                            size(
                                AvailableSpace::Definite(slot_width),
                                AvailableSpace::Definite(alloc_h),
                            ),
                            window,
                            cx,
                        );
                    },
                );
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
            metrics,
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
        let metrics = prepaint_state.metrics;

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
                    f64::from(pt.x * metrics.line_height * 3.0),
                    f64::from(pt.y * metrics.line_height * 3.0),
                ),
                ScrollDelta::Pages(pt) => (
                    f64::from(pt.x) * code_viewport_w,
                    f64::from(pt.y) * viewport_h,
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
                    let next_y =
                        clamp_finite_f64(state.target_scroll_y - delta_y, 0.0, max_scroll_y);
                    state.target_scroll_y = next_y;
                    if is_pixel_delta {
                        state.current_scroll_y = next_y;
                    }
                    state.stick_to_bottom = next_y >= max_scroll_y - 2.0;
                }
                if can_scroll_x {
                    let next_x =
                        clamp_finite_f64(state.target_scroll_x - delta_x, 0.0, max_scroll_x);
                    state.target_scroll_x = next_x;
                    if is_pixel_delta {
                        state.current_scroll_x = next_x;
                    }
                }

                state.last_event_time = Some(now);
                state.last_scroll_activity = Some(now);
                cx.notify();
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
            if let Some((block_id, kind)) = hit_test_header_button(
                event.position,
                bounds,
                &down_ranges,
                current_scroll_y,
                metrics,
            ) {
                view_down.update(cx, |this, cx| {
                    cx.stop_propagation();
                    match kind {
                        HeaderButtonKind::Collapse => {
                            on_toggle_collapse(this, block_id, window, cx);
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
                            metrics,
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
                                metrics,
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
                hit_test_header_button(
                    event.position,
                    bounds,
                    &move_ranges,
                    current_scroll_y,
                    metrics,
                )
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
                }
                if state.is_dragging_scrollbar {
                    if !event.dragging() {
                        state.is_dragging_scrollbar = false;
                        state.last_scroll_activity = Some(Instant::now());
                        cx.notify();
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
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if changed {
                    cx.notify();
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
                    let fade_elapsed = elapsed.saturating_sub(SCROLLBAR_IDLE_TIMEOUT).as_secs_f32();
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

        let mut term_font = font(TERM_FONT);
        term_font.weight = metrics.font_weight;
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
                    sticky_header_range(&ranges_rc, current_scroll_y, metrics)
                    && let Some(block) = session.blocks.get(sticky_range.block_idx)
                {
                    let text_alpha =
                        clamp_finite_f32(1.0 + offset_y / metrics.header_height, 0.0, 1.0);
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
                        && cached.font_size_bits == metrics.font_size.to_bits()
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
                            metrics,
                            window,
                        );
                        if text_alpha >= 0.999 && block.status != BlockStatus::Running {
                            cache_ref.sticky = Some(StickyHeaderShapeCache {
                                block_id: block.id,
                                status_key,
                                is_dark: theme.is_dark,
                                font_size_bits: metrics.font_size.to_bits(),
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
                        && range.y_start + f64::from(metrics.header_height) > viewport_top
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
                            metrics,
                            window,
                        ));
                    }

                    // Body lines
                    if !block.is_collapsed && !block.lines.is_empty() {
                        let lines_y_start =
                            range.y_start + f64::from(metrics.header_height + BODY_PAD_TOP);
                        let line_range = visible_line_range_in_block(
                            block,
                            viewport_top - lines_y_start,
                            viewport_bottom - lines_y_start,
                            inline_slots,
                            metrics,
                        );
                        let mut match_cursor = search_state.map_or(0, |(matches, _)| {
                            matches.partition_point(|m| {
                                (m.block_idx, m.line_idx) < (range.block_idx, line_range.start)
                            })
                        });

                        for line_idx in line_range {
                            let line = &block.lines[line_idx];
                            let shaped = if let Some(cached) =
                                cache_ref.get(block.id, line_idx, block.version, theme.is_dark)
                            {
                                cached.clone()
                            } else {
                                let s = shape_terminal_line(
                                    line,
                                    &term_font,
                                    &theme,
                                    metrics.font_size,
                                    window,
                                );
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
                                while match_cursor < matches.len()
                                    && (
                                        matches[match_cursor].block_idx,
                                        matches[match_cursor].line_idx,
                                    ) < (range.block_idx, line_idx)
                                {
                                    match_cursor += 1;
                                }
                                let mut xs = Vec::new();
                                while match_cursor < matches.len()
                                    && matches[match_cursor].block_idx == range.block_idx
                                    && matches[match_cursor].line_idx == line_idx
                                {
                                    let m = &matches[match_cursor];
                                    let from = clamp_char_boundary(&line.raw_text, m.start_col);
                                    let to = clamp_char_boundary(&line.raw_text, m.end_col);
                                    let x1 = shaped.x_for_index(from);
                                    let x2 = shaped.x_for_index(to);
                                    if x2 > x1 {
                                        xs.push((x1, x2, match_cursor == active_ix));
                                    }
                                    match_cursor += 1;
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
                                    let from_col = if cur == (qh.start_block_idx, qh.start_line_idx)
                                    {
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
                                    + line_y_offset_in_block_with_metrics(
                                        block,
                                        line_idx,
                                        inline_slots,
                                        metrics,
                                    )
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
        let line_h = px(metrics.line_height);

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
                    px(metrics.status_font_size),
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
                paint_header(ph, bounds, &theme, metrics, window, cx);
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
                paint_header(sh, bounds, &theme, metrics, window, cx);
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.origin.x, sh.y_top + px(metrics.header_height)),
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
