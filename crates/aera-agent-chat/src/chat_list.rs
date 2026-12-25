use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, EntityId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, ListAlignment,
    ListOffset, ListScrollEvent, OngoingScroll, Overflow, Pixels, Point, ScrollEvent, Style,
    TouchPhase, Window, point, px, relative, size,
};

const INTERACTIVE_SCROLL_COOLDOWN: Duration = Duration::from_millis(90);
const SCROLL_KEEP_ALIVE_WINDOW: Duration = Duration::from_millis(65);
const SCROLL_OWNERSHIP_TIMEOUT: Duration = Duration::from_millis(250);
const SCROLL_OWNERSHIP_MOVE_SLOP_SQ: f32 = 16.0;
const CURSOR_RESTORE_MOVE_SLOP_SQ: f32 = 1.0;
const FRAME_DT_120HZ_SECS: f32 = 1.0 / 120.0;
const SPARSE_GESTURE_GAP_MAX: Duration = Duration::from_millis(120);
// Trackpad `Started` flicks frequently begin at 7-15px; buffer up to 24px so
// frame 2 never freezes at 0px on a missed tick, while synthetic >=40px test jumps
// stay Immediate.
const SMOOTH_TAIL_MAX_DELTA_PX: f32 = 24.0;
const SMOOTH_SUBPIXEL_BUFFER_DELTA_PX: f32 = 2.5;
const SMOOTH_MIN_SUBPIXEL_WINDOW_SECS: f32 = FRAME_DT_120HZ_SECS * 2.2;
const SMOOTH_COALESCED_GAP_SECS: f32 = 0.014;
const SMOOTH_COALESCED_MIN_WINDOW_SECS: f32 = FRAME_DT_120HZ_SECS * 2.2;
const SMOOTH_TRAILING_MIN_WINDOW_SECS: f32 = FRAME_DT_120HZ_SECS * 2.2;
const SMOOTH_TAIL_BASE_MULT: f32 = 1.50;
const SMOOTH_TAIL_EXTRA_MULT: f32 = 0.95;
const SMOOTH_MAX_WINDOW_SECS: f32 = 0.042;
const SMOOTH_TAIL_MAX_WINDOW_SECS: f32 = 0.075;
const SMOOTH_ENDED_MAX_WINDOW_SECS: f32 = 0.028;
const SMOOTH_ENDED_SLOW_TAIL_WINDOW_SECS: f32 = 0.068;
const SMOOTH_ENDED_SLOW_TAIL_MAX_PX: f32 = 1.5;
const SMOOTH_SLOW_TAIL_MIN_GAP_SECS: f32 = 0.025;
const SMOOTH_MOUSE_WHEEL_WINDOW_SECS: f32 = 0.045;

/// Layout metadata passed to [`chat_list_with_metrics`] row builders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatListItemMetrics {
    pub index: usize,
    pub width: Pixels,
    pub measured_height: Option<Pixels>,
    pub is_scrolling: bool,
}

type RenderItemFn = dyn FnMut(ChatListItemMetrics, &mut Window, &mut App) -> AnyElement + 'static;
type ScrollHandler = dyn FnMut(&ListScrollEvent, &mut Window, &mut App) + 'static;

/// Construct a virtualized chat list element that exposes previously measured row
/// dimensions to the row builder so static rows can use view caching.
pub fn chat_list_with_metrics(
    state: ChatListState,
    render_item: impl FnMut(ChatListItemMetrics, &mut Window, &mut App) -> AnyElement + 'static,
) -> ChatList {
    ChatList {
        state,
        render_item: Box::new(render_item),
    }
}

/// Virtualized variable-height list that preserves previously measured row heights
/// as hints across width changes so resizing only re-layouts visible rows.
pub struct ChatList {
    state: ChatListState,
    render_item: Box<RenderItemFn>,
}

impl std::fmt::Debug for ChatList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatList")
            .field("item_count", &self.state.item_count())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct ChatListState(Rc<RefCell<StateInner>>, Rc<Cell<Bounds<Pixels>>>);

impl std::fmt::Debug for ChatListState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatListState")
            .field("item_count", &self.item_count())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollHandling {
    NoDelta,
    SmoothQueued,
    Immediate,
}

#[derive(Clone, Copy)]
struct PendingItemAnchor {
    item_ix: usize,
    offset_in_item: Pixels,
    viewport_y: Pixels,
}

#[derive(Clone, Copy)]
struct PendingUpwardAnchor {
    item_ix: usize,
    viewport_y: Pixels,
}

struct StateInner {
    items: Vec<RowHeight>,
    unmeasured_count: usize,
    prefix_heights: Vec<Pixels>,
    dirty_from: Option<usize>,
    base_default_height: Pixels,
    default_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    last_rem_size: Option<Pixels>,
    last_hitbox: Option<Hitbox>,
    last_prepaint_anchor: Option<ListOffset>,
    last_prepaint_vp: Option<Bounds<Pixels>>,
    last_prepaint_item_count: Option<usize>,
    last_prepaint_total_height: Option<Pixels>,
    #[cfg(test)]
    last_step_dy: f32,
    scroll_dirty: bool,
    smooth_scroll_enabled: bool,
    smooth_stepped_in_render: bool,
    interactive_scroll_until: Option<Instant>,
    pending_smooth_delta_y: f32,
    smooth_remaining_secs: f32,
    smooth_ema_gap_secs: f32,
    smooth_last_frame: Option<Instant>,
    last_wheel_event_at: Option<Instant>,
    last_handled_scroll_at: Option<Instant>,
    last_handled_scroll_pos: Option<Point<Pixels>>,
    suppress_cursor_on_scroll: bool,
    scroll_keep_alive_until: Option<Instant>,
    scroll_anchor: Option<ListOffset>,
    pending_anchor_clamp: bool,
    pending_reveal: Option<usize>,
    pending_item_anchor: Option<PendingItemAnchor>,
    pending_upward_anchor: Option<PendingUpwardAnchor>,
    alignment: ListAlignment,
    overdraw: Pixels,
    ongoing_scroll: OngoingScroll,
    scroll_handler: Option<Box<ScrollHandler>>,
}

#[derive(Clone, Copy)]
struct RowHeight {
    height: Pixels,
    measured: bool,
}

#[derive(Clone)]
pub(crate) struct SavedScrollGesture {
    interactive_scroll_until: Option<Instant>,
    pending_smooth_delta_y: f32,
    smooth_remaining_secs: f32,
    smooth_ema_gap_secs: f32,
    smooth_last_frame: Option<Instant>,
    last_wheel_event_at: Option<Instant>,
    last_handled_scroll_at: Option<Instant>,
    last_handled_scroll_pos: Option<Point<Pixels>>,
    suppress_cursor_on_scroll: bool,
    scroll_keep_alive_until: Option<Instant>,
    ongoing_scroll: OngoingScroll,
}

struct LayoutResponse {
    scroll_top: ListOffset,
    items: VecDeque<(usize, AnyElement, Pixels)>,
}

pub struct ChatListPrepaintState {
    hitbox: Hitbox,
    layout: LayoutResponse,
}

impl std::fmt::Debug for ChatListPrepaintState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatListPrepaintState")
            .field("rendered_items", &self.layout.items.len())
            .finish_non_exhaustive()
    }
}

impl ChatListState {
    pub fn new(item_count: usize, alignment: ListAlignment, overdraw: Pixels) -> Self {
        let state = Self(
            Rc::new(RefCell::new(StateInner {
                items: Vec::with_capacity(item_count),
                unmeasured_count: 0,
                prefix_heights: Vec::with_capacity(item_count + 1),
                dirty_from: Some(0),
                base_default_height: px(0.),
                default_height: px(0.),
                last_bounds: None,
                last_rem_size: None,
                last_hitbox: None,
                last_prepaint_anchor: None,
                last_prepaint_vp: None,
                last_prepaint_item_count: None,
                last_prepaint_total_height: None,
                #[cfg(test)]
                last_step_dy: 0.0,
                scroll_dirty: false,
                smooth_scroll_enabled: true,
                smooth_stepped_in_render: false,
                interactive_scroll_until: None,
                pending_smooth_delta_y: 0.0,
                smooth_remaining_secs: 0.0,
                smooth_ema_gap_secs: FRAME_DT_120HZ_SECS,
                smooth_last_frame: None,
                last_wheel_event_at: None,
                last_handled_scroll_at: None,
                last_handled_scroll_pos: None,
                suppress_cursor_on_scroll: false,
                scroll_keep_alive_until: None,
                scroll_anchor: None,
                pending_anchor_clamp: false,
                pending_reveal: None,
                pending_item_anchor: None,
                pending_upward_anchor: None,
                alignment,
                overdraw,
                ongoing_scroll: OngoingScroll::default(),
                scroll_handler: None,
            })),
            Rc::new(Cell::new(Bounds::default())),
        );
        state.splice(0..0, item_count);
        state
    }

    pub fn with_uniform_item_height(self, height: Pixels) -> Self {
        {
            let mut s = self.0.borrow_mut();
            s.base_default_height = height;
            s.default_height = height;
            let mut first_dirty: Option<usize> = None;
            for (ix, item) in s.items.iter_mut().enumerate() {
                if !item.measured && item.height == px(0.) {
                    item.height = height;
                    first_dirty.get_or_insert(ix);
                }
            }
            if let Some(ix) = first_dirty {
                s.mark_heights_dirty_from(ix);
            }
        }
        self
    }

    pub fn smooth_scroll_enabled(&self) -> bool {
        self.0.borrow().smooth_scroll_enabled
    }

    pub fn set_smooth_scroll_enabled(&self, enabled: bool) {
        let mut s = self.0.borrow_mut();
        if s.smooth_scroll_enabled == enabled {
            return;
        }
        s.smooth_scroll_enabled = enabled;
        if !enabled {
            s.clear_smooth_scroll();
            s.scroll_keep_alive_until = None;
            s.last_wheel_event_at = None;
        }
    }

    pub fn alignment(&self) -> ListAlignment {
        self.0.borrow().alignment
    }

    pub fn set_alignment(&self, alignment: ListAlignment) {
        let mut s = self.0.borrow_mut();
        if s.alignment == alignment {
            return;
        }
        s.alignment = alignment;
        if alignment == ListAlignment::Top {
            s.scroll_anchor = None;
            s.pending_anchor_clamp = false;
            s.pending_reveal = None;
            s.pending_item_anchor = None;
            s.pending_upward_anchor = None;
            s.clear_smooth_scroll();
        }
    }

    /// Reconciles alignment/anchor synchronously after collapsing rows.
    ///
    /// Returns `true` if total list height fits within the viewport and the list
    /// switched to [`ListAlignment::Top`] in place without resetting cached heights.
    pub fn reconcile_after_collapse(&self, collapsed_group_idx: Option<usize>) -> bool {
        let mut s = self.0.borrow_mut();
        let Some(bounds) = s.last_bounds else {
            return false;
        };
        let vp_h = bounds.size.height;
        if vp_h <= px(1.) {
            return false;
        }
        let tolerance = if s.unmeasured_count == 0 {
            px(0.)
        } else if s.unmeasured_count == 1
            && let Some(ix) = collapsed_group_idx
            && s.items.get(ix).is_some_and(|r| !r.measured)
        {
            // A collapsed `ToolGroup` header retains its prior compact height (~23px)
            // within at most a 6px turn-end padding change.
            px(8.)
        } else {
            return false;
        };
        let len = s.items.len();
        let total_h = s.height_before(len);
        if total_h + tolerance <= vp_h {
            s.alignment = ListAlignment::Top;
            s.scroll_anchor = None;
            s.pending_anchor_clamp = false;
            s.pending_reveal = None;
            s.pending_item_anchor = None;
            s.pending_upward_anchor = None;
            return true;
        }
        if s.alignment == ListAlignment::Bottom
            && s.unmeasured_count == 0
            && let Some(anchor) = s.scroll_anchor
        {
            let anchor_y = s.height_before(anchor.item_ix) + anchor.offset_in_item;
            if total_h - anchor_y <= vp_h {
                s.scroll_anchor = None;
                s.pending_anchor_clamp = false;
            }
        }
        false
    }

    pub(crate) fn has_active_scroll_gesture(&self) -> bool {
        let s = self.0.borrow();
        let now = Instant::now();
        s.pending_smooth_delta_y.abs() > 0.005
            || s.scroll_keep_alive_until.is_some_and(|u| now < u)
            || s.interactive_scroll_until.is_some_and(|u| now < u)
    }

    pub(crate) fn snapshot_replay_state(
        &self,
    ) -> (
        Vec<(Pixels, bool)>,
        Option<Bounds<Pixels>>,
        SavedScrollGesture,
    ) {
        let s = self.0.borrow();
        let heights = s.items.iter().map(|r| (r.height, r.measured)).collect();
        let gesture = SavedScrollGesture {
            interactive_scroll_until: s.interactive_scroll_until,
            pending_smooth_delta_y: s.pending_smooth_delta_y,
            smooth_remaining_secs: s.smooth_remaining_secs,
            smooth_ema_gap_secs: s.smooth_ema_gap_secs,
            smooth_last_frame: s.smooth_last_frame,
            last_wheel_event_at: s.last_wheel_event_at,
            last_handled_scroll_at: s.last_handled_scroll_at,
            last_handled_scroll_pos: s.last_handled_scroll_pos,
            suppress_cursor_on_scroll: s.suppress_cursor_on_scroll,
            scroll_keep_alive_until: s.scroll_keep_alive_until,
            ongoing_scroll: s.ongoing_scroll,
        };
        (heights, s.last_bounds, gesture)
    }

    pub(crate) fn restore_replay_state(
        &self,
        scroll_top: Option<ListOffset>,
        matched_heights: &[(Pixels, bool)],
        prev_bounds: Option<Bounds<Pixels>>,
        gesture: Option<SavedScrollGesture>,
    ) {
        let mut s = self.0.borrow_mut();
        if s.last_bounds.is_none() {
            s.last_bounds = prev_bounds;
        }
        let limit = matched_heights.len().min(s.items.len());
        for (ix, &(height, measured)) in matched_heights[..limit].iter().enumerate() {
            if measured {
                s.set_measured_height(ix, height);
            }
        }
        if let Some(mut top) = scroll_top {
            if top.item_ix > s.items.len() {
                top.item_ix = s.items.len();
                top.offset_in_item = px(0.);
            }
            s.set_anchor(Some(top));
        }
        if let Some(g) = gesture {
            s.interactive_scroll_until = g.interactive_scroll_until;
            s.ongoing_scroll = g.ongoing_scroll;
            s.last_handled_scroll_at = g.last_handled_scroll_at;
            s.last_handled_scroll_pos = g.last_handled_scroll_pos;
            s.suppress_cursor_on_scroll = g.suppress_cursor_on_scroll;
            if s.smooth_scroll_enabled {
                s.pending_smooth_delta_y = g.pending_smooth_delta_y;
                s.smooth_remaining_secs = g.smooth_remaining_secs;
                s.smooth_ema_gap_secs = g.smooth_ema_gap_secs;
                s.smooth_last_frame = g.smooth_last_frame;
                s.last_wheel_event_at = g.last_wheel_event_at;
                s.scroll_keep_alive_until = g.scroll_keep_alive_until;

                if g.pending_smooth_delta_y.abs() > 0.005 {
                    s.scroll_dirty = true;
                }
            }
        }
    }

    pub fn reset(&self, element_count: usize) {
        let old_count = {
            let mut s = self.0.borrow_mut();
            s.scroll_anchor = None;
            s.last_hitbox = None;
            s.last_prepaint_anchor = None;
            s.last_prepaint_vp = None;
            s.last_prepaint_item_count = None;
            s.last_prepaint_total_height = None;
            #[cfg(test)]
            {
                s.last_step_dy = 0.0;
            }
            s.scroll_dirty = false;
            s.interactive_scroll_until = None;
            s.clear_smooth_scroll();
            s.last_wheel_event_at = None;
            s.last_handled_scroll_at = None;
            s.last_handled_scroll_pos = None;
            s.suppress_cursor_on_scroll = false;
            s.scroll_keep_alive_until = None;
            s.pending_anchor_clamp = false;
            s.pending_reveal = None;
            s.pending_item_anchor = None;
            s.pending_upward_anchor = None;
            s.ongoing_scroll = OngoingScroll::default();
            s.items.len()
        };
        self.splice(0..old_count, element_count);
    }

    pub(crate) fn set_pending_item_anchor(
        &self,
        item_ix: usize,
        offset_in_item: Pixels,
        viewport_y: Pixels,
    ) {
        let mut s = self.0.borrow_mut();
        if item_ix < s.items.len() {
            s.pending_upward_anchor = None;
            s.pending_item_anchor = Some(PendingItemAnchor {
                item_ix,
                offset_in_item,
                viewport_y,
            });
        }
    }

    pub(crate) fn pending_item_anchor(&self, item_ix: usize) -> Option<(Pixels, Pixels)> {
        self.0
            .borrow()
            .pending_item_anchor
            .filter(|anchor| anchor.item_ix == item_ix)
            .map(|anchor| (anchor.offset_in_item, anchor.viewport_y))
    }

    pub fn remeasure_items(&self, range: Range<usize>) {
        let mut s = self.0.borrow_mut();
        let start = range.start.min(s.items.len());
        let end = range.end.min(s.items.len());
        if start < end {
            if s.scroll_anchor
                .is_some_and(|a| (start..end).contains(&a.item_ix))
            {
                s.pending_anchor_clamp = true;
            }
            let mut newly_unmeasured = 0;
            for item in &mut s.items[start..end] {
                if item.measured {
                    item.measured = false;
                    newly_unmeasured += 1;
                }
            }
            s.unmeasured_count += newly_unmeasured;
        }
    }

    pub fn item_count(&self) -> usize {
        self.0.borrow().items.len()
    }

    pub fn splice(&self, old_range: Range<usize>, count: usize) {
        let mut s = self.0.borrow_mut();
        s.pending_item_anchor = None;
        let start = old_range.start.min(s.items.len());
        let end = old_range.end.min(s.items.len());
        let removed_unmeasured = s.items[start..end].iter().filter(|r| !r.measured).count();
        s.unmeasured_count = s.unmeasured_count - removed_unmeasured + count;
        let row = RowHeight {
            height: s.default_height,
            measured: false,
        };
        s.items.splice(start..end, std::iter::repeat_n(row, count));
        s.mark_heights_dirty_from(start);

        if let Some(a) = s.scroll_anchor.as_mut() {
            if (start..end).contains(&a.item_ix) {
                *a = ListOffset {
                    item_ix: start,
                    offset_in_item: px(0.),
                };
                s.pending_anchor_clamp = false;
            } else if end <= a.item_ix {
                a.item_ix = a.item_ix - (end - start) + count;
            }
        }
        if let Some(a) = s.pending_upward_anchor.as_mut() {
            if (start..end).contains(&a.item_ix) {
                s.pending_upward_anchor = None;
            } else if end <= a.item_ix {
                a.item_ix = a.item_ix - (end - start) + count;
            }
        }
        if let Some(ix) = s.pending_reveal {
            if (start..end).contains(&ix) {
                s.pending_reveal = Some(start);
            } else if end <= ix {
                s.pending_reveal = Some(ix - (end - start) + count);
            }
        }
    }

    pub fn set_scroll_handler(
        &self,
        handler: impl FnMut(&ListScrollEvent, &mut Window, &mut App) + 'static,
    ) {
        self.0.borrow_mut().scroll_handler = Some(Box::new(handler));
    }

    pub fn logical_scroll_top(&self) -> ListOffset {
        self.0.borrow().logical_scroll_top()
    }

    pub fn scroll_by(&self, distance: Pixels) {
        if distance == px(0.) {
            return;
        }
        let mut s = self.0.borrow_mut();
        s.clear_smooth_scroll();
        s.pending_reveal = None;
        s.pending_item_anchor = None;
        if s.last_bounds.is_some() {
            let cur_y = if s.scroll_anchor.is_none() && s.alignment == ListAlignment::Bottom {
                s.max_scroll_offset()
            } else {
                let cur = s.logical_scroll_top();
                s.height_before(cur.item_ix) + cur.offset_in_item
            };
            if distance < px(0.) && s.unmeasured_count > 0 {
                if let Some(anchor) = s.pending_upward_anchor.as_mut() {
                    anchor.viewport_y -= distance;
                } else {
                    let (cur_ix, cur_off) = s.index_for_y(cur_y, true);
                    if cur_ix > 0 || cur_off > px(0.) {
                        s.pending_upward_anchor = Some(PendingUpwardAnchor {
                            item_ix: cur_ix,
                            viewport_y: -cur_off - distance,
                        });
                    }
                }
            } else {
                s.pending_upward_anchor = None;
            }
            let moved = s.scroll_to_y(cur_y + distance);
            if moved || s.pending_upward_anchor.is_some() {
                s.scroll_dirty = true;
            }
        } else {
            s.pending_upward_anchor = None;
            let cur = s.logical_scroll_top();
            let y = (s.height_before(cur.item_ix) + cur.offset_in_item + distance).max(px(0.));
            let (item_ix, offset_in_item) = s.index_for_y(y, true);
            s.set_anchor(Some(ListOffset {
                item_ix,
                offset_in_item,
            }));
        }
    }

    pub fn scroll_to(&self, scroll_top: ListOffset) {
        let mut s = self.0.borrow_mut();
        s.clear_smooth_scroll();
        s.set_anchor(Some(scroll_top));
    }

    pub fn scroll_to_reveal_item(&self, ix: usize) {
        self.0.borrow_mut().reveal_item(ix, true);
    }

    pub fn bounds_for_item(&self, ix: usize) -> Option<Bounds<Pixels>> {
        let mut s = self.0.borrow_mut();
        let bounds = s.last_bounds?;
        let top_off = s.logical_scroll_top();
        if ix < top_off.item_ix {
            return None;
        }
        let scroll_y = s.height_before(top_off.item_ix) + top_off.offset_in_item;
        let item_y = s.height_before(ix);
        let item = s.items.get(ix).filter(|r| r.measured)?;
        let y = bounds.top() + item_y - scroll_y;
        Some(Bounds::from_corners(
            point(bounds.left(), y),
            point(bounds.right(), y + item.height),
        ))
    }

    /// Advance pending smooth scroll once for the current render frame so callers
    /// (e.g., sticky avatar layout) observe the exact scroll offset that
    /// `ChatList::prepaint` will lay out and paint.
    pub fn step_smooth_scroll_for_frame(&self, window: &mut Window) {
        let mut s = self.0.borrow_mut();
        if s.last_bounds.is_none() {
            return;
        }
        let now = Instant::now();
        let smooth_continues = s.step_smooth_scroll(now);
        let keep_alive = smooth_continues
            || (s.smooth_scroll_enabled
                && s.scroll_keep_alive_until.is_some_and(|until| now < until));
        if keep_alive {
            window.request_animation_frame();
        }
        s.smooth_stepped_in_render = true;
    }

    /// Returns the effective top `(item_ix, offset_in_item)` for the current frame.
    /// In bottom-pinned mode (`scroll_anchor == None && alignment == Bottom`), returns
    /// `Some` only when every item from the computed top through the end of the list
    /// is measured; otherwise returns `None` so callers fall back to prepainted bounds.
    pub fn resolved_scroll_top(&self) -> Option<ListOffset> {
        let mut s = self.0.borrow_mut();
        s.last_bounds?;
        if let Some(anchor) = s.scroll_anchor {
            if anchor.item_ix <= s.items.len() && s.all_measured(anchor.item_ix..s.items.len()) {
                let anchor_y = s.height_before(anchor.item_ix) + anchor.offset_in_item;
                let max_y = s.max_scroll_offset();
                if anchor_y > max_y {
                    let (item_ix, offset_in_item) = s.index_for_y(max_y, true);
                    if item_ix < s.items.len() && s.all_measured(item_ix..s.items.len()) {
                        return Some(ListOffset {
                            item_ix,
                            offset_in_item,
                        });
                    }
                }
            }
            return Some(anchor);
        }
        match s.alignment {
            ListAlignment::Top => Some(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            }),
            ListAlignment::Bottom => {
                let max_y = s.max_scroll_offset();
                let (item_ix, offset_in_item) = s.index_for_y(max_y, true);
                let tail_measured =
                    item_ix < s.items.len() && s.all_measured(item_ix..s.items.len());
                tail_measured.then_some(ListOffset {
                    item_ix,
                    offset_in_item,
                })
            }
        }
    }

    /// Returns the viewport bounds of item `ix` relative to `top_off`, including items
    /// scrolled above `top_off.item_ix`, provided `ix` and every item between `ix` and
    /// `top_off.item_ix` are measured.
    pub fn unclipped_bounds_for_item_at(
        &self,
        top_off: ListOffset,
        ix: usize,
    ) -> Option<Bounds<Pixels>> {
        let mut s = self.0.borrow_mut();
        let bounds = s.last_bounds?;
        if top_off.item_ix >= s.items.len() {
            return None;
        }
        let item_height = s.items.get(ix).filter(|r| r.measured)?.height;
        let between = if ix < top_off.item_ix {
            ix..top_off.item_ix
        } else {
            top_off.item_ix..ix
        };
        if !s.all_measured(between) {
            return None;
        }
        let scroll_y = s.height_before(top_off.item_ix) + top_off.offset_in_item;
        let item_y = s.height_before(ix);
        let y = bounds.top() + item_y - scroll_y;
        Some(Bounds::from_corners(
            point(bounds.left(), y),
            point(bounds.right(), y + item_height),
        ))
    }

    /// Returns the sum of measured heights for `range`, or `None` if out of bounds or
    /// any item in `range` is not yet measured.
    pub fn measured_range_height(&self, range: Range<usize>) -> Option<Pixels> {
        let mut s = self.0.borrow_mut();
        if range.start > range.end || range.end > s.items.len() {
            return None;
        }
        if !s.all_measured(range.clone()) {
            return None;
        }
        Some(s.height_before(range.end) - s.height_before(range.start))
    }

    pub fn set_offset_from_scrollbar(&self, pt: Point<Pixels>) {
        let mut s = self.0.borrow_mut();
        s.clear_smooth_scroll();
        if s.last_bounds.is_some() {
            s.pending_reveal = None;
            s.pending_item_anchor = None;
            s.pending_upward_anchor = None;
            if s.scroll_to_y(-pt.y) {
                s.scroll_dirty = true;
            }
        }
    }

    pub fn max_offset_for_scrollbar(&self) -> Point<Pixels> {
        point(Pixels::ZERO, self.0.borrow_mut().max_scroll_offset())
    }

    pub fn scroll_px_offset_for_scrollbar(&self) -> Point<Pixels> {
        let mut s = self.0.borrow_mut();
        if s.scroll_anchor.is_none() && s.alignment == ListAlignment::Bottom {
            return Point::new(px(0.), -s.max_scroll_offset());
        }
        let top = s.logical_scroll_top();
        Point::new(px(0.), -(s.height_before(top.item_ix) + top.offset_in_item))
    }

    pub fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.1.get()
    }

    /// Returns `true` while this list owns an active vertical scroll gesture (drag,
    /// trackpad momentum, or continuous wheel stream) at the same cursor position, so
    /// embedded scrollables (such as tool-call `MultiBuffer`s) defer vertical scrolling
    /// instead of hijacking momentum mid-scroll.
    pub fn owns_vertical_scroll(&self, event: &ScrollEvent) -> bool {
        if matches!(event.touch_phase, TouchPhase::Started) {
            return false;
        }
        let s = self.0.borrow();
        let Some(last_at) = s.last_handled_scroll_at else {
            return false;
        };
        if Instant::now().saturating_duration_since(last_at) > SCROLL_OWNERSHIP_TIMEOUT {
            return false;
        }
        if let Some(last_pos) = s.last_handled_scroll_pos {
            let dx = f32::from(event.position.x - last_pos.x);
            let dy = f32::from(event.position.y - last_pos.y);
            if dx * dx + dy * dy > SCROLL_OWNERSHIP_MOVE_SLOP_SQ {
                return false;
            }
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn is_cursor_suppressed_on_scroll_for_test(&self) -> bool {
        self.0.borrow().suppress_cursor_on_scroll
    }

    pub fn is_viewport_hovered(&self, window: &Window) -> bool {
        self.0
            .borrow()
            .last_hitbox
            .as_ref()
            .is_some_and(|hb| hb.is_hovered(window))
    }

    pub fn has_hitbox(&self) -> bool {
        self.0.borrow().last_hitbox.is_some()
    }

    #[cfg(test)]
    pub(crate) fn unmeasured_count_for_test(&self) -> usize {
        self.0.borrow().unmeasured_count
    }

    #[cfg(test)]
    pub(crate) fn expire_interactive_scroll_cooldown_for_test(&self) {
        self.0.borrow_mut().interactive_scroll_until = None;
    }
}

impl StateInner {
    #[inline]
    fn all_measured(&self, range: Range<usize>) -> bool {
        if self.unmeasured_count == 0 || range.is_empty() {
            return true;
        }
        let slice = &self.items[range];
        // Check the tail first so streaming updates at the end of a long list exit in O(1).
        slice.last().is_some_and(|r| r.measured) && slice.iter().all(|r| r.measured)
    }

    #[inline]
    fn mark_heights_dirty_from(&mut self, ix: usize) {
        self.dirty_from = Some(self.dirty_from.map_or(ix, |prev| prev.min(ix)));
    }

    #[inline]
    fn set_measured_height(&mut self, ix: usize, height: Pixels) {
        if !self.items[ix].measured {
            self.unmeasured_count -= 1;
        }
        if self.items[ix].height != height {
            self.mark_heights_dirty_from(ix);
        }
        self.items[ix] = RowHeight {
            height,
            measured: true,
        };
    }

    fn height_before(&mut self, ix: usize) -> Pixels {
        if let Some(dirty) = self.dirty_from.take() {
            let start = dirty.min(self.items.len());
            if start == 0 || self.prefix_heights.len() <= start {
                self.prefix_heights.clear();
                self.prefix_heights.reserve(self.items.len() + 1);
                let mut acc = px(0.);
                self.prefix_heights.push(acc);
                for item in &self.items {
                    acc += item.height;
                    self.prefix_heights.push(acc);
                }
            } else {
                self.prefix_heights.truncate(start + 1);
                let extra = self.items.len().saturating_sub(start);
                self.prefix_heights.reserve(extra);
                let mut acc = self.prefix_heights[start];
                for item in &self.items[start..] {
                    acc += item.height;
                    self.prefix_heights.push(acc);
                }
            }
        }
        self.prefix_heights
            .get(ix.min(self.items.len()))
            .copied()
            .unwrap_or(px(0.))
    }

    fn index_for_y(&mut self, y: Pixels, include_equal: bool) -> (usize, Pixels) {
        let _ = self.height_before(self.items.len());
        let next = if include_equal {
            self.prefix_heights.partition_point(|&h| h <= y)
        } else {
            self.prefix_heights.partition_point(|&h| h < y)
        };
        let ix = next.saturating_sub(1).min(self.items.len());
        let start_y = self.prefix_heights.get(ix).copied().unwrap_or(px(0.));
        (ix, (y - start_y).max(px(0.)))
    }

    fn max_scroll_offset(&mut self) -> Pixels {
        let vp_h = self.last_bounds.map_or(px(0.), |b| b.size.height);
        (self.height_before(self.items.len()) - vp_h).max(px(0.))
    }

    fn logical_scroll_top(&self) -> ListOffset {
        self.scroll_anchor.unwrap_or_else(|| match self.alignment {
            ListAlignment::Top => ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            },
            ListAlignment::Bottom => ListOffset {
                item_ix: self.items.len(),
                offset_in_item: px(0.),
            },
        })
    }

    fn anchors_differ(a: Option<ListOffset>, b: Option<ListOffset>) -> bool {
        match (a, b) {
            (None, None) => false,
            (Some(a), Some(b)) => {
                a.item_ix != b.item_ix || (a.offset_in_item - b.offset_in_item).abs() > px(0.01)
            }
            _ => true,
        }
    }

    fn set_anchor(&mut self, pos: Option<ListOffset>) {
        let changed = Self::anchors_differ(self.scroll_anchor, pos);
        self.pending_reveal = None;
        self.pending_item_anchor = None;
        self.pending_upward_anchor = None;
        self.pending_anchor_clamp = false;
        if changed {
            self.scroll_dirty = true;
        }
        self.scroll_anchor = pos;
    }

    fn reveal_item(&mut self, ix: usize, set_pending: bool) {
        if ix >= self.items.len() {
            return;
        }
        let Some(bounds) = self.last_bounds else {
            let prev_anchor = self.scroll_anchor;
            self.scroll_anchor = Some(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            self.pending_anchor_clamp = false;
            self.pending_item_anchor = None;
            self.pending_upward_anchor = None;
            if Self::anchors_differ(prev_anchor, self.scroll_anchor) {
                self.scroll_dirty = true;
            }
            if set_pending {
                self.pending_reveal = Some(ix);
            }
            return;
        };

        let vp_h = bounds.size.height;
        let top = if self.scroll_anchor.is_none() && self.alignment == ListAlignment::Bottom {
            let max_y = self.max_scroll_offset();
            let (item_ix, offset_in_item) = self.index_for_y(max_y, true);
            ListOffset {
                item_ix,
                offset_in_item,
            }
        } else {
            self.logical_scroll_top()
        };
        let cur_y = self.height_before(top.item_ix) + top.offset_in_item;
        let item_top = self.height_before(ix);
        let item_bottom = self.height_before(ix + 1);

        let already_visible = ix >= top.item_ix
            && self.all_measured(top.item_ix..ix + 1)
            && item_top >= cur_y
            && item_bottom <= cur_y + vp_h;
        if already_visible {
            return;
        }

        let moved = if item_top < cur_y {
            self.scroll_to_y(item_top)
        } else {
            item_bottom > cur_y + vp_h && self.scroll_to_y((item_bottom - vp_h).max(px(0.)))
        };
        self.pending_item_anchor = None;
        self.pending_upward_anchor = None;
        if moved {
            self.scroll_dirty = true;
        }
        if set_pending {
            self.pending_reveal = Some(ix);
        }
    }

    fn scroll_to_y(&mut self, target_y: Pixels) -> bool {
        let prev_anchor = self.scroll_anchor;
        let max_y = self.max_scroll_offset();
        let clamped = target_y.max(px(0.)).min(max_y);
        if self.alignment == ListAlignment::Bottom && clamped == max_y {
            self.scroll_anchor = None;
        } else {
            let (item_ix, offset_in_item) = self.index_for_y(clamped, true);
            self.scroll_anchor = Some(ListOffset {
                item_ix,
                offset_in_item,
            });
        }
        self.pending_anchor_clamp = false;
        Self::anchors_differ(prev_anchor, self.scroll_anchor)
    }

    fn apply_scroll_delta(
        &mut self,
        scroll_top: &ListOffset,
        delta_y: Pixels,
        now: Instant,
    ) -> Pixels {
        self.pending_reveal = None;
        self.pending_item_anchor = None;
        let mut moved = false;
        if delta_y > px(0.)
            && self.unmeasured_count > 0
            && (scroll_top.item_ix > 0 || scroll_top.offset_in_item > px(0.))
        {
            if let Some(anchor) = self.pending_upward_anchor.as_mut() {
                anchor.viewport_y += delta_y;
            } else {
                self.pending_upward_anchor = Some(PendingUpwardAnchor {
                    item_ix: scroll_top.item_ix,
                    viewport_y: -scroll_top.offset_in_item + delta_y,
                });
            }
            moved = true;
        } else {
            self.pending_upward_anchor = None;
        }
        let cur_y = self.height_before(scroll_top.item_ix) + scroll_top.offset_in_item;
        moved |= self.scroll_to_y(cur_y - delta_y);
        if moved {
            self.scroll_dirty = true;
            self.interactive_scroll_until = Some(now + INTERACTIVE_SCROLL_COOLDOWN);
        }
        cur_y
    }

    fn clear_smooth_scroll(&mut self) {
        self.pending_smooth_delta_y = 0.0;
        self.smooth_remaining_secs = 0.0;
        self.smooth_ema_gap_secs = FRAME_DT_120HZ_SECS;
        self.smooth_last_frame = None;
        self.smooth_stepped_in_render = false;
    }

    fn clamp_smooth_ended(&mut self) {
        if self.pending_smooth_delta_y.abs() <= 0.005 {
            return;
        }
        let cap = if self.pending_smooth_delta_y.abs() <= SMOOTH_ENDED_SLOW_TAIL_MAX_PX
            && self.smooth_ema_gap_secs >= SMOOTH_SLOW_TAIL_MIN_GAP_SECS
        {
            SMOOTH_ENDED_SLOW_TAIL_WINDOW_SECS
        } else {
            SMOOTH_ENDED_MAX_WINDOW_SECS
        };
        self.smooth_remaining_secs = self.smooth_remaining_secs.min(cap);
    }

    fn process_scroll_input(
        &mut self,
        dy: f32,
        precise: bool,
        touch_phase: TouchPhase,
        now: Instant,
    ) -> ScrollHandling {
        if !self.smooth_scroll_enabled {
            self.clear_smooth_scroll();
            self.scroll_keep_alive_until = None;
            self.last_wheel_event_at = None;
            if !dy.is_finite() || dy == 0.0 {
                return ScrollHandling::NoDelta;
            }
            self.interactive_scroll_until = Some(now + INTERACTIVE_SCROLL_COOLDOWN);
            return ScrollHandling::Immediate;
        }
        let is_started = matches!(touch_phase, TouchPhase::Started);
        let is_ended = matches!(touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
        if is_started {
            self.scroll_keep_alive_until = Some(now + SCROLL_KEEP_ALIVE_WINDOW);
            self.smooth_ema_gap_secs = FRAME_DT_120HZ_SECS;
            self.last_wheel_event_at = Some(now);
            if dy == 0.0 || !dy.is_finite() {
                self.clear_smooth_scroll();
            } else if self.pending_smooth_delta_y.abs() > 0.005 {
                self.smooth_remaining_secs = self
                    .smooth_remaining_secs
                    .min(SMOOTH_MIN_SUBPIXEL_WINDOW_SECS);
            }
        } else if is_ended {
            self.scroll_keep_alive_until = None;
            self.clamp_smooth_ended();
        }

        if !dy.is_finite() || dy == 0.0 {
            return ScrollHandling::NoDelta;
        }

        let event_gap = if is_started {
            None
        } else {
            self.last_wheel_event_at.map(|t| now.duration_since(t))
        };
        self.last_wheel_event_at = Some(now);
        if !is_ended {
            self.scroll_keep_alive_until = Some(now + SCROLL_KEEP_ALIVE_WINDOW);
        }

        let sparse_pause = event_gap.is_some_and(|g| g > SPARSE_GESTURE_GAP_MAX);
        let gap_secs = event_gap.map_or(0.0, |g| g.as_secs_f32());
        if let Some(gap) = event_gap {
            if sparse_pause {
                self.smooth_ema_gap_secs = FRAME_DT_120HZ_SECS;
            } else if gap >= Duration::from_millis(3) {
                let alpha = if gap_secs > self.smooth_ema_gap_secs {
                    0.55
                } else {
                    0.35
                };
                self.smooth_ema_gap_secs += (gap_secs - self.smooth_ema_gap_secs) * alpha;
            }
        }

        let treat_as_start = is_started || sparse_pause || event_gap.is_none();
        // Keep all continuous trackpad ticks (`!treat_as_start`, including fast
        // momentum) in buffered pacing with a ~1.2-frame lookahead so a missed
        // 8.33ms tick followed by a coalesced 16.7ms 2x delta never produces a
        // 0px freeze frame + 2x teleport jump.
        let smooth_tail_tick = !precise || !treat_as_start || dy.abs() <= SMOOTH_TAIL_MAX_DELTA_PX;

        if smooth_tail_tick {
            let target_window = if !precise {
                SMOOTH_MOUSE_WHEEL_WINDOW_SECS
            } else if treat_as_start {
                SMOOTH_MIN_SUBPIXEL_WINDOW_SECS
            } else if dy.abs() <= SMOOTH_SUBPIXEL_BUFFER_DELTA_PX {
                let eff_gap = if gap_secs >= SMOOTH_COALESCED_GAP_SECS {
                    self.smooth_ema_gap_secs.max(gap_secs)
                } else {
                    self.smooth_ema_gap_secs
                };
                if eff_gap >= SMOOTH_COALESCED_GAP_SECS {
                    let prev_same_dir = if self.pending_smooth_delta_y * dy > 0.0 {
                        self.pending_smooth_delta_y
                    } else {
                        0.0
                    };
                    let pending_after = (prev_same_dir + dy).abs();
                    let buf_ratio = (pending_after / dy.abs().max(0.5) - 1.0).clamp(0.0, 1.0);
                    let mult = SMOOTH_TAIL_BASE_MULT + SMOOTH_TAIL_EXTRA_MULT * buf_ratio;
                    (eff_gap * mult)
                        .clamp(SMOOTH_MIN_SUBPIXEL_WINDOW_SECS, SMOOTH_TAIL_MAX_WINDOW_SECS)
                } else {
                    self.smooth_ema_gap_secs
                        .max(SMOOTH_MIN_SUBPIXEL_WINDOW_SECS)
                }
            } else if gap_secs >= SMOOTH_COALESCED_GAP_SECS {
                (gap_secs * 1.05).clamp(SMOOTH_COALESCED_MIN_WINDOW_SECS, SMOOTH_MAX_WINDOW_SECS)
            } else {
                self.smooth_ema_gap_secs
                    .clamp(SMOOTH_TRAILING_MIN_WINDOW_SECS, SMOOTH_MAX_WINDOW_SECS)
            };

            self.queue_smooth_scroll(dy, target_window);
            if is_started {
                self.smooth_remaining_secs = self.smooth_remaining_secs.min(target_window);
            }
            if is_ended {
                self.clamp_smooth_ended();
            }
            self.interactive_scroll_until = Some(now + INTERACTIVE_SCROLL_COOLDOWN);
            ScrollHandling::SmoothQueued
        } else {
            if self.pending_smooth_delta_y * dy < 0.0 {
                self.pending_smooth_delta_y = 0.0;
                self.smooth_remaining_secs = 0.0;
                self.smooth_last_frame = None;
            }
            self.interactive_scroll_until = Some(now + INTERACTIVE_SCROLL_COOLDOWN);
            ScrollHandling::Immediate
        }
    }

    fn queue_smooth_scroll(&mut self, dy: f32, target_window_secs: f32) {
        if !dy.is_finite() || dy == 0.0 {
            return;
        }
        if self.pending_smooth_delta_y * dy < 0.0 {
            self.pending_smooth_delta_y = 0.0;
            self.smooth_remaining_secs = 0.0;
            self.smooth_last_frame = None;
        }
        self.pending_smooth_delta_y += dy;
        self.smooth_remaining_secs = self.smooth_remaining_secs.max(target_window_secs);
    }

    fn step_smooth_scroll(&mut self, now: Instant) -> bool {
        #[cfg(test)]
        {
            self.last_step_dy = 0.0;
        }
        if !self.smooth_scroll_enabled
            || !self.pending_smooth_delta_y.is_finite()
            || self.pending_smooth_delta_y.abs() <= 0.005
        {
            self.pending_smooth_delta_y = 0.0;
            self.smooth_remaining_secs = 0.0;
            self.smooth_last_frame = None;
            return false;
        }
        let dt = self
            .smooth_last_frame
            .map_or(FRAME_DT_120HZ_SECS, |t| now.duration_since(t).as_secs_f32())
            .clamp(0.001, 0.033);
        self.smooth_last_frame = Some(now);

        let keep_alive_active = self
            .scroll_keep_alive_until
            .is_some_and(|until| now < until);
        let multi_frame_stalled = dt > FRAME_DT_120HZ_SECS * 1.35;
        let remaining = self.pending_smooth_delta_y;
        let drain_all = remaining.abs() <= 0.05
            || (self.smooth_remaining_secs <= dt * 1.05
                && !(multi_frame_stalled && keep_alive_active && remaining.abs() > 2.0));
        let step = if drain_all {
            self.pending_smooth_delta_y = 0.0;
            self.smooth_remaining_secs = 0.0;
            self.smooth_last_frame = None;
            remaining
        } else {
            let frac = if multi_frame_stalled {
                let single_step_frac = (FRAME_DT_120HZ_SECS
                    / self.smooth_remaining_secs.max(FRAME_DT_120HZ_SECS))
                .clamp(0.0, 0.85);
                let steps = dt / FRAME_DT_120HZ_SECS;
                (1.0 - (1.0 - single_step_frac).powf(steps)).clamp(0.0, 0.92)
            } else {
                (dt / self.smooth_remaining_secs).clamp(0.0, 1.0)
            };
            let s = remaining * frac;
            let next = remaining - s;
            if next.abs() <= 0.005 {
                self.pending_smooth_delta_y = 0.0;
                self.smooth_remaining_secs = 0.0;
                self.smooth_last_frame = None;
                remaining
            } else {
                self.pending_smooth_delta_y = next;
                let rem_dec = if multi_frame_stalled && keep_alive_active {
                    FRAME_DT_120HZ_SECS
                } else {
                    dt
                };
                let min_rem = if multi_frame_stalled && keep_alive_active {
                    FRAME_DT_120HZ_SECS
                } else {
                    0.0
                };
                self.smooth_remaining_secs = (self.smooth_remaining_secs - rem_dec).max(min_rem);
                s
            }
        };

        #[cfg(test)]
        {
            self.last_step_dy = step;
        }
        let scroll_top = if self.scroll_anchor.is_none() && self.alignment == ListAlignment::Bottom
        {
            let max_y = self.max_scroll_offset();
            let (item_ix, offset_in_item) = self.index_for_y(max_y, true);
            ListOffset {
                item_ix,
                offset_in_item,
            }
        } else {
            self.logical_scroll_top()
        };
        let cur_y = self.apply_scroll_delta(&scroll_top, px(step), now);
        let hit_top =
            step > 0.0 && cur_y - px(step) <= px(0.) && self.pending_upward_anchor.is_none();
        let hit_bottom = step < 0.0
            && self.last_bounds.is_some()
            && cur_y - px(step) >= self.max_scroll_offset();
        if hit_top || hit_bottom {
            self.pending_smooth_delta_y = 0.0;
            self.smooth_remaining_secs = 0.0;
            self.smooth_last_frame = None;
            return false;
        }
        self.pending_smooth_delta_y.abs() > 0.005
    }

    fn scroll(
        &mut self,
        scroll_top: &ListOffset,
        height: Pixels,
        delta: Point<Pixels>,
        current_view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
        if delta.y == px(0.) {
            return;
        }
        let cur_y = self.apply_scroll_delta(scroll_top, delta.y, Instant::now());

        let count = self.items.len();
        let (end_ix, _) = self.index_for_y(cur_y + height, false);
        let is_scrolled = self.scroll_anchor.is_some();
        if let Some(handler) = self.scroll_handler.as_mut() {
            handler(
                &ListScrollEvent {
                    visible_range: scroll_top.item_ix..(end_ix + 1).min(count),
                    count,
                    is_scrolled,
                    is_following_tail: false,
                },
                window,
                cx,
            );
        }
        cx.notify(current_view);
    }

    fn measure_height(
        &mut self,
        ix: usize,
        width: Pixels,
        is_scrolling: bool,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        if self.items[ix].measured {
            return self.items[ix].height;
        }
        let avail = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let mut el = render_item(
            ChatListItemMetrics {
                index: ix,
                width,
                measured_height: None,
                is_scrolling,
            },
            window,
            cx,
        );
        let height = el.layout_as_root(avail, window, cx).height;
        self.set_measured_height(ix, height);
        height
    }

    fn sync_layout_env(&mut self, bounds: Bounds<Pixels>, rem_size: Pixels) -> f32 {
        let raw_rem = f32::from(rem_size);
        let rem_px = if raw_rem.is_finite() && raw_rem > 0.0 {
            raw_rem
        } else {
            aera_ui::DEFAULT_REM_SIZE
        };
        let rem_scale = (rem_px / aera_ui::DEFAULT_REM_SIZE).clamp(0.25, 4.0);
        let width_changed = self
            .last_bounds
            .is_none_or(|prev| prev.size.width != bounds.size.width);
        let prev_rem = self.last_rem_size.map(f32::from);
        let rem_changed = prev_rem.is_some_and(|prev| (prev - rem_px).abs() > 0.01);

        if rem_changed && let Some(prev_rem_px) = prev_rem {
            let ratio = (rem_px / prev_rem_px).clamp(0.25, 4.0);
            for item in &mut self.items {
                item.height *= ratio;
                item.measured = false;
            }
            if self.base_default_height > px(0.) {
                self.default_height = self.base_default_height * rem_scale;
            }
            if let Some(anchor) = self.scroll_anchor.as_mut() {
                anchor.offset_in_item *= ratio;
                self.pending_anchor_clamp = true;
            }
            self.mark_heights_dirty_from(0);
            self.unmeasured_count = self.items.len();
        } else {
            if prev_rem.is_none() && self.base_default_height > px(0.) {
                let scaled_default = self.base_default_height * rem_scale;
                if (f32::from(scaled_default) - f32::from(self.default_height)).abs() > 0.01 {
                    let old_default = self.default_height;
                    self.default_height = scaled_default;
                    let mut first_dirty: Option<usize> = None;
                    for (ix, item) in self.items.iter_mut().enumerate() {
                        if !item.measured && item.height == old_default {
                            item.height = scaled_default;
                            first_dirty.get_or_insert(ix);
                        }
                    }
                    if let Some(ix) = first_dirty {
                        self.mark_heights_dirty_from(ix);
                    }
                }
            }
            if width_changed {
                if self.last_bounds.is_some() && self.scroll_anchor.is_some() {
                    self.pending_anchor_clamp = true;
                }
                for item in &mut self.items {
                    item.measured = false;
                }
                self.unmeasured_count = self.items.len();
            }
        }

        self.last_bounds = Some(bounds);
        self.last_rem_size = Some(px(rem_px));
        rem_scale
    }

    fn layout_items(
        &mut self,
        bounds: Bounds<Pixels>,
        effective_overdraw: Pixels,
        is_scrolling: bool,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) -> LayoutResponse {
        let mut items = VecDeque::new();
        let mut rendered_h = px(0.);
        let mut scroll_top = self.logical_scroll_top();
        let avail = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let start_ix = scroll_top.item_ix.min(self.items.len());

        for ix in start_ix..self.items.len() {
            let visible_h = rendered_h - scroll_top.offset_in_item;
            if visible_h >= bounds.size.height + effective_overdraw {
                break;
            }
            let height = if visible_h >= bounds.size.height && self.items[ix].measured {
                self.items[ix].height
            } else {
                let measured_height = self.items[ix].measured.then_some(self.items[ix].height);
                let mut el = render_item(
                    ChatListItemMetrics {
                        index: ix,
                        width: bounds.size.width,
                        measured_height,
                        is_scrolling,
                    },
                    window,
                    cx,
                );
                let h = el.layout_as_root(avail, window, cx).height;
                if ix == scroll_top.item_ix && self.pending_anchor_clamp {
                    self.pending_anchor_clamp = false;
                    scroll_top.offset_in_item = scroll_top.offset_in_item.min(h);
                    self.scroll_anchor = Some(scroll_top);
                }
                if visible_h < bounds.size.height {
                    items.push_back((ix, el, h));
                }
                self.set_measured_height(ix, h);
                h
            };
            rendered_h += height;
        }

        let mut cursor_ix = start_ix;
        if rendered_h - scroll_top.offset_in_item < bounds.size.height {
            while rendered_h < bounds.size.height && cursor_ix > 0 {
                cursor_ix -= 1;
                let measured_height = self.items[cursor_ix]
                    .measured
                    .then_some(self.items[cursor_ix].height);
                let mut el = render_item(
                    ChatListItemMetrics {
                        index: cursor_ix,
                        width: bounds.size.width,
                        measured_height,
                        is_scrolling,
                    },
                    window,
                    cx,
                );
                let h = el.layout_as_root(avail, window, cx).height;
                rendered_h += h;
                self.set_measured_height(cursor_ix, h);
                items.push_front((cursor_ix, el, h));
            }
            if bounds.size.height > px(1.) && cursor_ix == 0 && rendered_h <= bounds.size.height {
                scroll_top = ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                };
                self.alignment = ListAlignment::Top;
                self.scroll_anchor = None;
                self.pending_anchor_clamp = false;
            } else {
                scroll_top = ListOffset {
                    item_ix: cursor_ix,
                    offset_in_item: rendered_h - bounds.size.height,
                };
                match self.alignment {
                    ListAlignment::Top => {
                        scroll_top.offset_in_item = scroll_top.offset_in_item.max(px(0.));
                        self.scroll_anchor = Some(scroll_top);
                    }
                    ListAlignment::Bottom => self.scroll_anchor = None,
                }
            }
        }

        let mut leading = scroll_top.offset_in_item;
        let mut overdraw_ix = cursor_ix;
        while leading < effective_overdraw && overdraw_ix > 0 {
            overdraw_ix -= 1;
            leading += self.measure_height(
                overdraw_ix,
                bounds.size.width,
                is_scrolling,
                render_item,
                window,
                cx,
            );
        }

        LayoutResponse { scroll_top, items }
    }
}

impl Element for ChatList {
    type RequestLayoutState = ();
    type PrepaintState = ChatListPrepaintState;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            min_size: size(px(0.).into(), px(0.).into()),
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mut s = self.state.0.borrow_mut();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        let rem_scale = s.sync_layout_env(bounds, window.rem_size());
        let effective_overdraw = s.overdraw * rem_scale.clamp(1.0, 2.5);
        self.state.1.set(bounds);

        if !std::mem::take(&mut s.smooth_stepped_in_render) {
            let now = Instant::now();
            let smooth_continues = s.step_smooth_scroll(now);
            let keep_alive = smooth_continues
                || (s.smooth_scroll_enabled
                    && s.scroll_keep_alive_until.is_some_and(|until| now < until));
            if keep_alive {
                window.request_animation_frame();
            }
        }

        let scroll_mutated = std::mem::take(&mut s.scroll_dirty);
        let in_interactive_cooldown = s.interactive_scroll_until.is_some_and(|until| {
            if Instant::now() < until {
                true
            } else {
                s.interactive_scroll_until = None;
                false
            }
        });

        if let Some(anchor) = s.pending_item_anchor.take()
            && anchor.item_ix < s.items.len()
            && bounds.size.height > px(1.)
        {
            s.measure_height(
                anchor.item_ix,
                bounds.size.width,
                false,
                &mut self.render_item,
                window,
                cx,
            );
            let target_y =
                s.height_before(anchor.item_ix) + anchor.offset_in_item - anchor.viewport_y;
            s.scroll_to_y(target_y);
        }

        if let Some(anchor) = s.pending_upward_anchor.take()
            && anchor.item_ix <= s.items.len()
            && anchor.viewport_y > px(0.)
            && bounds.size.height > px(1.)
        {
            if anchor.item_ix < s.items.len() && !s.items[anchor.item_ix].measured {
                s.measure_height(
                    anchor.item_ix,
                    bounds.size.width,
                    true,
                    &mut self.render_item,
                    window,
                    cx,
                );
            }
            let mut cur = anchor.item_ix;
            let mut acc = px(0.);
            while acc < anchor.viewport_y && cur > 0 {
                cur -= 1;
                acc += s.measure_height(
                    cur,
                    bounds.size.width,
                    true,
                    &mut self.render_item,
                    window,
                    cx,
                );
            }
            if acc >= anchor.viewport_y {
                s.scroll_anchor = Some(ListOffset {
                    item_ix: cur,
                    offset_in_item: acc - anchor.viewport_y,
                });
            } else {
                s.scroll_anchor = Some(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
            }
            s.pending_anchor_clamp = false;
        }

        let reveal_ix = s.pending_reveal.take();
        if let Some(ix) = reveal_ix
            && ix < s.items.len()
        {
            if !s.items[ix].measured {
                s.measure_height(
                    ix,
                    bounds.size.width,
                    true,
                    &mut self.render_item,
                    window,
                    cx,
                );
            }
            let top = s.logical_scroll_top();
            if ix > top.item_ix && bounds.size.height > px(1.) {
                let mut acc = s.items[ix].height;
                let mut cur = ix;
                while acc < bounds.size.height && cur > 0 {
                    cur -= 1;
                    acc += s.measure_height(
                        cur,
                        bounds.size.width,
                        true,
                        &mut self.render_item,
                        window,
                        cx,
                    );
                }
            }
            s.reveal_item(ix, false);
        }

        let item_count = s.items.len();
        let cur_total_h = s.height_before(item_count);
        let is_scrolling = in_interactive_cooldown
            || (s.last_prepaint_vp.is_some()
                && (scroll_mutated
                    || StateInner::anchors_differ(s.last_prepaint_anchor, s.scroll_anchor)
                    || s.last_prepaint_vp != Some(bounds)
                    || s.last_prepaint_item_count != Some(item_count)
                    || s.last_prepaint_total_height != Some(cur_total_h)));

        let mut layout = s.layout_items(
            bounds,
            effective_overdraw,
            is_scrolling,
            &mut self.render_item,
            window,
            cx,
        );

        if let Some(ix) = reveal_ix
            && ix < s.items.len()
            && bounds.size.height > px(1.)
        {
            let needs_adjust = layout
                .items
                .iter()
                .find(|(item_ix, _, _)| *item_ix == ix)
                .is_none_or(|(_, _, h)| {
                    let top = s.height_before(ix)
                        - (s.height_before(layout.scroll_top.item_ix)
                            + layout.scroll_top.offset_in_item);
                    let fits_or_covers = (top >= px(0.) && top + *h <= bounds.size.height)
                        || (top <= px(0.) && top + *h >= bounds.size.height);
                    !fits_or_covers
                });
            if needs_adjust {
                let top = s.logical_scroll_top();
                if ix > top.item_ix {
                    let mut acc = s.items[ix].height;
                    let mut cur = ix;
                    while acc < bounds.size.height && cur > 0 {
                        cur -= 1;
                        acc += s.measure_height(
                            cur,
                            bounds.size.width,
                            is_scrolling,
                            &mut self.render_item,
                            window,
                            cx,
                        );
                    }
                }
                s.reveal_item(ix, false);
                layout = s.layout_items(
                    bounds,
                    effective_overdraw,
                    is_scrolling,
                    &mut self.render_item,
                    window,
                    cx,
                );
            }
        }
        s.last_prepaint_anchor = s.scroll_anchor;
        s.last_prepaint_vp = Some(bounds);
        let post_item_count = s.items.len();
        s.last_prepaint_item_count = Some(post_item_count);
        s.last_prepaint_total_height = Some(s.height_before(post_item_count));
        s.last_hitbox = Some(hitbox.clone());
        drop(s);

        if bounds.size.height > px(0.) {
            let mut origin = bounds.origin;
            origin.y -= layout.scroll_top.offset_in_item;
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for (_, el, h) in &mut layout.items {
                    el.prepaint_at(origin, window, cx);
                    origin.y += *h;
                }
            });
        } else {
            layout.items.clear();
        }

        ChatListPrepaintState { hitbox, layout }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let current_view = window.current_view();
        let list_state = self.state.clone();
        let height = bounds.size.height;
        let viewport_size = bounds.size;
        let scroll_top = prepaint.layout.scroll_top;
        let hitbox_id = prepaint.hitbox.id;
        let mut accumulated_y = px(0.);
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && matches!(event.touch_phase, TouchPhase::Started)
                && hitbox_id.should_handle_scroll(window)
            {
                list_state.0.borrow_mut().last_handled_scroll_at = None;
                return;
            }
            if phase == DispatchPhase::Bubble && hitbox_id.should_handle_scroll(window) {
                let mut event_delta = event.delta.pixel_delta(px(20.), viewport_size);
                let mut s = list_state.0.borrow_mut();
                let now = Instant::now();
                let is_ended =
                    matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                let precise = event.delta.precise();

                if precise {
                    s.ongoing_scroll.filter(&mut event_delta, event.touch_phase);
                    if is_ended && event_delta.x.abs() > event_delta.y.abs() {
                        event_delta.y = px(0.);
                    }
                } else if event_delta.x.abs() > event_delta.y.abs() {
                    event_delta.y = px(0.);
                }

                let dy = f32::from(event_delta.y);
                let handling = s.process_scroll_input(dy, precise, event.touch_phase, now);

                if !matches!(handling, ScrollHandling::NoDelta) {
                    s.last_handled_scroll_at = Some(now);
                    s.last_handled_scroll_pos = Some(event.position);
                    s.suppress_cursor_on_scroll = true;
                }

                match handling {
                    ScrollHandling::NoDelta => {}
                    ScrollHandling::SmoothQueued => {
                        cx.notify(current_view);
                    }
                    ScrollHandling::Immediate => {
                        accumulated_y += event_delta.y;
                        s.scroll(
                            &scroll_top,
                            height,
                            point(px(0.), accumulated_y),
                            current_view,
                            window,
                            cx,
                        );
                    }
                }
            }
        });

        let suppress_cursor = self.state.0.borrow().suppress_cursor_on_scroll;
        if suppress_cursor {
            let list_state_move = self.state.clone();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let mut s = list_state_move.0.borrow_mut();
                    if s.suppress_cursor_on_scroll {
                        let moved = s.last_handled_scroll_pos.is_none_or(|p| {
                            let dx = f32::from(event.position.x - p.x);
                            let dy = f32::from(event.position.y - p.y);
                            dx * dx + dy * dy > CURSOR_RESTORE_MOVE_SLOP_SQ
                        });
                        if moved {
                            s.suppress_cursor_on_scroll = false;
                            cx.notify(current_view);
                        }
                    }
                }
            });

            let list_state_down = self.state.clone();
            window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let mut s = list_state_down.0.borrow_mut();
                    if s.suppress_cursor_on_scroll {
                        s.suppress_cursor_on_scroll = false;
                        cx.notify(current_view);
                    }
                }
            });
        }

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (_, el, _) in &mut prepaint.layout.items {
                el.paint(window, cx);
            }
        });

        if suppress_cursor && prepaint.hitbox.bounds.contains(&window.mouse_position()) {
            window.set_window_cursor_style(gpui::CursorStyle::Arrow);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_measured_height_only_dirties_prefix_heights_on_change() {
        let state =
            ChatListState::new(3, ListAlignment::Top, px(120.)).with_uniform_item_height(px(40.));
        {
            let mut s = state.0.borrow_mut();
            assert_eq!(s.height_before(3), px(120.));
            assert_eq!(s.dirty_from, None);
            assert_eq!(s.unmeasured_count, 3);

            // Measuring to the same height leaves prefix_heights valid.
            s.set_measured_height(1, px(40.));
            assert_eq!(s.dirty_from, None);
            assert!(s.items[1].measured);
            assert_eq!(s.unmeasured_count, 2);

            // Changing a row height invalidates prefix_heights only from that index.
            s.set_measured_height(1, px(75.));
            assert_eq!(s.dirty_from, Some(1));
            assert_eq!(s.height_before(3), px(155.));
            assert_eq!(s.dirty_from, None);
            assert_eq!(s.unmeasured_count, 2);

            // Re-measuring with unchanged height keeps prefix_heights clean.
            s.set_measured_height(1, px(75.));
            assert_eq!(s.dirty_from, None);
            assert_eq!(s.unmeasured_count, 2);
        }
    }

    #[test]
    fn height_before_only_recomputes_from_dirty_index() {
        let state =
            ChatListState::new(5, ListAlignment::Top, px(100.)).with_uniform_item_height(px(20.));
        {
            let mut s = state.0.borrow_mut();
            assert_eq!(s.height_before(5), px(100.));
            assert_eq!(
                s.prefix_heights,
                vec![px(0.), px(20.), px(40.), px(60.), px(80.), px(100.)]
            );

            // Sentinel values on prefix_heights[..=3] verify height_before does not clear
            // and recompute the already-valid prefix before dirty_from.
            s.prefix_heights[1] = px(21.);
            s.set_measured_height(3, px(50.));
            assert_eq!(s.dirty_from, Some(3));
            assert_eq!(s.height_before(5), px(130.));
            assert_eq!(s.prefix_heights[1], px(21.));
            assert_eq!(s.prefix_heights[3..], [px(60.), px(110.), px(130.)]);
        }

        // Tail splice preserves prior prefix heights and shifts totals accurately.
        state.splice(4..5, 2);
        {
            let mut s = state.0.borrow_mut();
            assert_eq!(s.dirty_from, Some(4));
            assert_eq!(s.height_before(6), px(150.));
        }
    }

    #[test]
    fn unmeasured_count_tracks_splice_remeasure_and_reset() {
        let state = ChatListState::new(5, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(30.));
        {
            let mut s = state.0.borrow_mut();
            assert_eq!(s.unmeasured_count, 5);
            for ix in 0..5 {
                s.set_measured_height(ix, px(30.));
            }
            assert_eq!(s.unmeasured_count, 0);
        }

        // Removing measured items and remeasuring one leaves unmeasured_count exact.
        state.splice(1..4, 0);
        state.remeasure_items(0..1);
        assert_eq!(state.0.borrow().unmeasured_count, 1);

        // Inserting unmeasured items updates unmeasured_count accurately.
        state.splice(1..1, 4);
        assert_eq!(state.0.borrow().unmeasured_count, 5);

        state.reset(2);
        assert_eq!(state.0.borrow().unmeasured_count, 2);
    }

    #[test]
    fn set_alignment_and_reconcile_preserve_cached_heights_and_bounds() {
        let state = ChatListState::new(4, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(50.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(300.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..4 {
                s.set_measured_height(ix, px(60.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(10.),
        });

        // After collapsing to 2 items (120px < 300px), reconcile switches to Top in place.
        state.splice(1..3, 0);
        assert!(state.reconcile_after_collapse(None));
        assert_eq!(state.alignment(), ListAlignment::Top);
        {
            let s = state.0.borrow();
            assert!(s.last_bounds.is_some());
            assert!(s.scroll_anchor.is_none());
            assert!(s.items.iter().all(|r| r.measured && r.height == px(60.)));
        }

        // Switching back to Bottom preserves measured heights too.
        state.set_alignment(ListAlignment::Bottom);
        assert_eq!(state.alignment(), ListAlignment::Bottom);
        assert!(state.0.borrow().items.iter().all(|r| r.measured));
    }

    #[test]
    fn upward_scroll_by_with_unmeasured_rows_records_exact_anchor() {
        let state = ChatListState::new(6, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(48.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(100.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            s.set_measured_height(4, px(50.));
            s.set_measured_height(5, px(60.));
        }
        // Viewport top at (item 4, 10px): item 4 top is at -10px in viewport.
        state.scroll_to(ListOffset {
            item_ix: 4,
            offset_in_item: px(10.),
        });
        // Scrolling up by 30px across unmeasured items 0..4 records anchor at item 4 -> +20px.
        state.scroll_by(px(-30.));
        {
            let s = state.0.borrow();
            let anchor = s
                .pending_upward_anchor
                .expect("upward scroll with unmeasured items must record anchor");
            assert_eq!(anchor.item_ix, 4);
            assert_eq!(anchor.viewport_y, px(20.));
        }
        // Cumulative upward scroll before prepaint accumulates cleanly.
        state.scroll_by(px(-25.));
        {
            let s = state.0.borrow();
            let anchor = s.pending_upward_anchor.expect("cumulative upward anchor");
            assert_eq!(anchor.item_ix, 4);
            assert_eq!(anchor.viewport_y, px(45.));
        }
    }

    #[test]
    fn smooth_scroll_conserves_distance_without_drift() {
        let state = ChatListState::new(10, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..10 {
                s.set_measured_height(ix, px(100.));
            }
        }

        // Start at y = 500px and queue a 36px upward tail delta.
        state.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(0.),
        });

        let mut now = Instant::now();
        {
            let mut s = state.0.borrow_mut();
            s.queue_smooth_scroll(36.0, 0.032);
            while s.step_smooth_scroll(now) {
                now += Duration::from_micros(8_333);
            }
            assert_eq!(s.pending_smooth_delta_y, 0.0);
            assert_eq!(s.smooth_remaining_secs, 0.0);
            assert!(s.smooth_last_frame.is_none());
        }

        let top = state.logical_scroll_top();
        let end_y = {
            let mut s = state.0.borrow_mut();
            s.height_before(top.item_ix) + top.offset_in_item
        };
        assert!((f32::from(end_y) - 464.0).abs() < 0.01, "end_y={end_y:?}");
    }

    #[test]
    fn smooth_scroll_stops_at_bounds_and_clears_on_explicit_scroll() {
        let state = ChatListState::new(5, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..5 {
                s.set_measured_height(ix, px(100.));
            }
        }

        // At bottom (max_scroll = 300px), downward tail stops on first step.
        {
            let mut s = state.0.borrow_mut();
            s.queue_smooth_scroll(-24.0, 0.032);
            let continues = s.step_smooth_scroll(Instant::now());
            assert!(!continues);
            assert_eq!(s.pending_smooth_delta_y, 0.0);
            assert_eq!(s.smooth_remaining_secs, 0.0);
        }

        // Explicit scroll_by, scroll_to, set_offset_from_scrollbar, and reset clear pending tail.
        for clear_fn in [
            Box::new(|st: &ChatListState| st.scroll_by(px(-10.))) as Box<dyn Fn(&ChatListState)>,
            Box::new(|st: &ChatListState| {
                st.scroll_to(ListOffset {
                    item_ix: 1,
                    offset_in_item: px(0.),
                });
            }),
            Box::new(|st: &ChatListState| st.set_offset_from_scrollbar(point(px(0.), px(-50.)))),
            Box::new(|st: &ChatListState| st.reset(5)),
        ] {
            {
                let mut s = state.0.borrow_mut();
                s.queue_smooth_scroll(15.0, 0.025);
                s.smooth_last_frame = Some(Instant::now());
            }
            clear_fn(&state);
            let s = state.0.borrow();
            assert_eq!(s.pending_smooth_delta_y, 0.0);
            assert_eq!(s.smooth_remaining_secs, 0.0);
            assert!(s.smooth_last_frame.is_none());
        }
    }

    #[test]
    fn smooth_scroll_upward_accumulates_pending_upward_anchor() {
        let state = ChatListState::new(6, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(48.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(100.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            s.set_measured_height(4, px(50.));
            s.set_measured_height(5, px(60.));
        }
        state.scroll_to(ListOffset {
            item_ix: 4,
            offset_in_item: px(10.),
        });

        let mut now = Instant::now();
        {
            let mut s = state.0.borrow_mut();
            s.queue_smooth_scroll(20.0, 0.025);
            while s.step_smooth_scroll(now) {
                now += Duration::from_micros(8_333);
            }
            let anchor = s
                .pending_upward_anchor
                .expect("upward smooth scroll across unmeasured rows must keep anchor");
            assert_eq!(anchor.item_ix, 4);
            assert!((f32::from(anchor.viewport_y) - 10.0).abs() < 0.01);
        }
    }

    #[test]
    fn smooth_scroll_60hz_momentum_paces_uniformly_at_120hz() {
        let state = ChatListState::new(10, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..10 {
                s.set_measured_height(ix, px(100.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(0.),
        });

        let mut now = Instant::now();
        let frame_dt = Duration::from_micros(8_333);
        let window_60hz = 1.0 / 60.0;
        let mut steps = Vec::new();
        {
            let mut s = state.0.borrow_mut();
            for tick in 0..12 {
                if tick % 2 == 0 {
                    s.queue_smooth_scroll(2.0, window_60hz);
                }
                s.step_smooth_scroll(now);
                steps.push(s.last_step_dy);
                now += frame_dt;
            }
            while s.step_smooth_scroll(now) {
                steps.push(s.last_step_dy);
                now += frame_dt;
            }
        }

        // Steady-state 60Hz ticks of +2px should pace ~1.0px per 120Hz frame without sawtooth.
        for &step in &steps[2..12] {
            assert!(
                (step - 1.0).abs() < 0.12,
                "expected near-uniform 1.0px step at 120Hz, got {step:.4} in {steps:?}"
            );
        }
        let total: f32 = steps.iter().sum();
        assert!((total - 12.0).abs() < 0.01, "total={total}");
    }

    #[test]
    fn smooth_scroll_widening_tail_avoids_zero_freeze_and_ended_surge() {
        let state = ChatListState::new(10, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..10 {
                s.set_measured_height(ix, px(100.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(0.),
        });

        // Replay the exact deceleration tail from macOS:
        // 6x 16.7ms dy=1 -> 3x 33.3ms dy=1 -> 1x 66.7ms dy=1 + Ended(dy=0).
        let frame_dt = Duration::from_micros(8_333);
        let mut now = Instant::now();
        let mut steps = Vec::new();
        {
            let mut s = state.0.borrow_mut();
            let schedule_frames = [
                (0, true, 1.0, TouchPhase::Moved),
                (2, true, 1.0, TouchPhase::Moved),
                (4, true, 1.0, TouchPhase::Moved),
                (6, true, 1.0, TouchPhase::Moved),
                (8, true, 1.0, TouchPhase::Moved),
                (10, true, 1.0, TouchPhase::Moved),
                (14, true, 1.0, TouchPhase::Moved),
                (18, true, 1.0, TouchPhase::Moved),
                (22, true, 1.0, TouchPhase::Moved),
                (30, true, 1.0, TouchPhase::Moved),
            ];
            let mut ev_ix = 0;
            for frame in 0..50 {
                while ev_ix < schedule_frames.len() && schedule_frames[ev_ix].0 == frame {
                    let (_, precise, dy, phase) = schedule_frames[ev_ix];
                    let handling = s.process_scroll_input(dy, precise, phase, now);
                    assert_eq!(handling, ScrollHandling::SmoothQueued);
                    if frame == 30 {
                        let end_h = s.process_scroll_input(0.0, true, TouchPhase::Ended, now);
                        assert_eq!(end_h, ScrollHandling::NoDelta);
                    }
                    ev_ix += 1;
                }
                let continues = s.step_smooth_scroll(now);
                steps.push(s.last_step_dy);
                if !continues && frame >= 30 {
                    break;
                }
                now += frame_dt;
            }
        }

        // Between frame 2 and the arrival of the final 66.7ms tick (frame 30),
        // steps must remain non-zero (no 33ms stall) and never surge at the end.
        assert!(
            steps[2..30].iter().all(|&step| step > 0.05),
            "expected no mid-tail freeze frames, got {steps:?}"
        );
        let end_peak = steps[30..].iter().copied().fold(0.0_f32, f32::max);
        assert!(
            end_peak <= 0.24,
            "expected smooth easing at Ended without surge, got peak={end_peak:.4} in {steps:?}"
        );
        let total: f32 = steps.iter().sum();
        assert!((total - 10.0).abs() < 0.02, "total={total}");
    }

    #[test]
    fn coalesced_16ms_medium_tick_paces_smoothly_and_overscroll_keeps_cooldown() {
        let state = ChatListState::new(10, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..10 {
                s.set_measured_height(ix, px(100.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(0.),
        });

        let frame_dt = Duration::from_micros(8_333);
        let mut now = Instant::now();
        let mut steps = Vec::new();
        {
            let mut s = state.0.borrow_mut();
            // Steady 7px/frame at 120Hz -> 1 frame missed -> 16.7ms coalesced 12px -> 5px/frame
            let _ = s.process_scroll_input(7.0, true, TouchPhase::Started, now);
            s.step_smooth_scroll(now);
            now += frame_dt;
            let _ = s.process_scroll_input(7.0, true, TouchPhase::Moved, now);
            s.step_smooth_scroll(now);
            now += frame_dt;
            s.step_smooth_scroll(now);
            now += frame_dt;
            let h = s.process_scroll_input(12.0, true, TouchPhase::Moved, now);
            assert_eq!(h, ScrollHandling::SmoothQueued);
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);
            now += frame_dt;
            let h2 = s.process_scroll_input(5.0, true, TouchPhase::Moved, now);
            assert_eq!(h2, ScrollHandling::SmoothQueued);
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);

            // Fast initial overscroll (Immediate) still refreshes interactive_scroll_until.
            s.interactive_scroll_until = None;
            now += frame_dt;
            let h3 = s.process_scroll_input(-40.0, true, TouchPhase::Started, now);
            assert_eq!(h3, ScrollHandling::Immediate);
            assert!(
                s.interactive_scroll_until.is_some_and(|until| until > now),
                "Immediate overscroll must keep interactive_scroll_until active"
            );
        }

        // Coalesced 12px event splits cleanly instead of teleporting 12px in 1 frame.
        assert!(
            steps[0] < 8.5 && steps[1] < 8.5,
            "expected coalesced 12px to split cleanly, got {steps:?}"
        );
    }

    #[test]
    fn fast_scroll_coalesced_16ms_ticks_avoid_zero_freeze_and_2x_jump() {
        let state = ChatListState::new(30, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(400.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..30 {
                s.set_measured_height(ix, px(100.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 15,
            offset_in_item: px(0.),
        });

        // Replay a fast swipe starting at dy=-4.0 that accelerates to ~59px/frame,
        // drops a 120Hz event before frame 9, and receives a coalesced -113px tick on frame 10.
        let frame_dt = Duration::from_micros(8_333);
        let mut now = Instant::now();
        let mut steps = Vec::new();
        let mut expected_total = 0.0_f32;
        {
            let mut s = state.0.borrow_mut();
            let schedule = [
                (0, TouchPhase::Started, -4.0_f32),
                (1, TouchPhase::Moved, -13.0),
                (2, TouchPhase::Moved, -22.0),
                (3, TouchPhase::Moved, -35.0),
                (4, TouchPhase::Moved, -51.0),
                (5, TouchPhase::Moved, -62.0),
                (6, TouchPhase::Moved, -60.0),
                (7, TouchPhase::Moved, -59.0),
                (8, TouchPhase::Moved, -59.0),
                // Frame 9: no OS event arrives (16.7ms coalescing gap).
                (10, TouchPhase::Moved, -113.0),
                (11, TouchPhase::Moved, -55.0),
                (12, TouchPhase::Moved, -53.0),
            ];
            let mut ev_ix = 0;
            for frame in 0..25 {
                while ev_ix < schedule.len() && schedule[ev_ix].0 == frame {
                    let (_, phase, dy) = schedule[ev_ix];
                    expected_total += dy;
                    let handling = s.process_scroll_input(dy, true, phase, now);
                    assert_eq!(handling, ScrollHandling::SmoothQueued);
                    ev_ix += 1;
                }
                let continues = s.step_smooth_scroll(now);
                steps.push(s.last_step_dy);
                if !continues && frame >= 12 {
                    break;
                }
                now += frame_dt;
            }
        }

        // Frame 9 (missed OS tick) must NOT freeze at 0px, and frame 10 (-113px coalesced)
        // must NOT spike near 2x (~113px).
        let f9 = -steps[9];
        let f10 = -steps[10];
        let f11 = -steps[11];
        assert!(
            (40.0..=72.0).contains(&f9),
            "expected missed frame 9 to keep scrolling smoothly (~59px), got {f9:.2} in {steps:?}"
        );
        assert!(
            (40.0..=72.0).contains(&f10) && (40.0..=72.0).contains(&f11),
            "expected coalesced frame 10/11 to stay ~56px without 2x spike, got f10={f10:.2}, f11={f11:.2} in {steps:?}"
        );
        let actual_total: f32 = steps.iter().sum();
        assert!(
            (actual_total - expected_total).abs() < 0.02,
            "expected={expected_total}, actual={actual_total}"
        );
    }

    #[test]
    fn started_fast_trackpad_flick_buffers_smoothly_without_frame2_freeze() {
        let state = ChatListState::new(10, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..10 {
                s.set_measured_height(ix, px(100.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(0.),
        });

        let frame_dt = Duration::from_micros(8_333);
        let mut now = Instant::now();
        let mut steps = Vec::new();
        {
            let mut s = state.0.borrow_mut();
            // Frame 0: Started(dy=-9.0) followed by a missed OS frame, then coalesced Moved(-25.0).
            let h0 = s.process_scroll_input(-9.0, true, TouchPhase::Started, now);
            assert_eq!(h0, ScrollHandling::SmoothQueued);
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);

            // Frame 1: no OS event arrives.
            now += frame_dt;
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);

            // Frame 2: Moved(-25.0) arrives.
            now += frame_dt;
            let h2 = s.process_scroll_input(-25.0, true, TouchPhase::Moved, now);
            assert_eq!(h2, ScrollHandling::SmoothQueued);
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);
        }

        // Frame 1 must not freeze at 0px!
        assert!(
            -steps[1] >= 2.0,
            "expected smooth carry-over on frame 2 without 0px freeze, got {steps:?}"
        );
    }

    #[test]
    fn stalled_16ms_frame_with_coalesced_ticks_does_not_drain_lookahead_buffer() {
        let state = ChatListState::new(30, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(400.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..30 {
                s.set_measured_height(ix, px(100.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 15,
            offset_in_item: px(0.),
        });

        let frame_dt = Duration::from_micros(8_333);
        let mut now = Instant::now();
        let mut steps = Vec::new();
        {
            let mut s = state.0.borrow_mut();
            let _ = s.process_scroll_input(120.0, true, TouchPhase::Moved, now);
            let _ = s.process_scroll_input(115.0, true, TouchPhase::Moved, now + frame_dt);
            now += frame_dt;
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);

            // Simulate an 8ms paint stall -> next frame fires 16.3ms later while 2 ticks arrived.
            let _ = s.process_scroll_input(
                111.0,
                true,
                TouchPhase::Moved,
                now + Duration::from_millis(9),
            );
            let _ = s.process_scroll_input(
                100.0,
                true,
                TouchPhase::Moved,
                now + Duration::from_millis(16),
            );
            now += Duration::from_micros(16_310);
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);

            // Next normal 8.3ms frame receives +95px: must not crater to ~60px.
            now += frame_dt;
            let _ = s.process_scroll_input(95.0, true, TouchPhase::Moved, now);
            s.step_smooth_scroll(now);
            steps.push(s.last_step_dy);
        }

        assert!(
            steps[1] < 265.0 && steps[2] >= 80.0,
            "stalled 16ms frame over-drained lookahead buffer and cratered next frame: {steps:?}"
        );
    }

    #[test]
    fn replay_restore_preserves_smooth_scroll_gesture_and_matched_heights() {
        let state = ChatListState::new(6, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(48.));
        let bounds = Bounds::from_corners(point(px(0.), px(0.)), point(px(500.), px(200.)));
        {
            let mut s = state.0.borrow_mut();
            s.last_bounds = Some(bounds);
            for ix in 0..6 {
                s.set_measured_height(ix, px(80. + ix as f32 * 10.));
            }
        }
        state.scroll_to(ListOffset {
            item_ix: 3,
            offset_in_item: px(12.),
        });
        let now = Instant::now();
        {
            let mut s = state.0.borrow_mut();
            let h = s.process_scroll_input(20.0, true, TouchPhase::Moved, now);
            assert_eq!(h, ScrollHandling::SmoothQueued);
        }

        let (prev_heights, prev_bounds, gesture) = state.snapshot_replay_state();
        let saved_top = Some(state.logical_scroll_top());
        state.reset(6);
        state.restore_replay_state(saved_top, &prev_heights, prev_bounds, Some(gesture));

        let mut s = state.0.borrow_mut();
        assert_eq!(s.unmeasured_count, 0);
        assert!((s.pending_smooth_delta_y - 20.0).abs() < 0.01);
        assert!(s.last_wheel_event_at.is_some());
        let h_next = s.process_scroll_input(
            35.0,
            true,
            TouchPhase::Moved,
            now + Duration::from_micros(8_333),
        );
        assert_eq!(h_next, ScrollHandling::SmoothQueued);
    }

    #[test]
    fn disabling_smooth_scroll_uses_immediate_handling_and_clears_pending_buffer() {
        let state = ChatListState::new(10, ListAlignment::Bottom, px(100.))
            .with_uniform_item_height(px(100.));
        assert!(state.smooth_scroll_enabled());
        let now = Instant::now();

        {
            let mut s = state.0.borrow_mut();
            let h = s.process_scroll_input(8.0, true, TouchPhase::Moved, now);
            assert_eq!(h, ScrollHandling::SmoothQueued);
            assert!(s.pending_smooth_delta_y > 0.0);
            assert!(s.scroll_keep_alive_until.is_some());
        }

        state.set_smooth_scroll_enabled(false);
        assert!(!state.smooth_scroll_enabled());

        {
            let mut s = state.0.borrow_mut();
            assert_eq!(s.pending_smooth_delta_y, 0.0);
            assert!(s.scroll_keep_alive_until.is_none());
            assert!(s.last_wheel_event_at.is_none());

            let t1 = now + Duration::from_millis(8);
            assert_eq!(
                s.process_scroll_input(4.0, true, TouchPhase::Moved, t1),
                ScrollHandling::Immediate
            );
            assert_eq!(
                s.process_scroll_input(-20.0, false, TouchPhase::Moved, t1),
                ScrollHandling::Immediate
            );
            assert_eq!(
                s.process_scroll_input(0.0, true, TouchPhase::Ended, t1),
                ScrollHandling::NoDelta
            );
            assert_eq!(s.pending_smooth_delta_y, 0.0);
            assert!(s.scroll_keep_alive_until.is_none());
            assert!(s.interactive_scroll_until.is_some_and(|until| until > t1));
            assert!(!s.step_smooth_scroll(t1));
        }

        state.set_smooth_scroll_enabled(true);
        assert!(state.smooth_scroll_enabled());
        {
            let mut s = state.0.borrow_mut();
            let t2 = now + Duration::from_millis(20);
            assert_eq!(
                s.process_scroll_input(4.0, true, TouchPhase::Moved, t2),
                ScrollHandling::SmoothQueued
            );
        }
    }
}
