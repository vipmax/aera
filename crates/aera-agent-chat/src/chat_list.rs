use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, EntityId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, ListAlignment,
    ListOffset, ListScrollEvent, OngoingScroll, Overflow, Pixels, Point, ScrollEvent, Style,
    TouchPhase, Window, point, px, relative, size,
};

pub(crate) mod scroll_perf {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static ENABLED: OnceLock<bool> = OnceLock::new();
    static FRAME_SEQ: AtomicU64 = AtomicU64::new(0);
    static TAFFY_ON_MEASURED: AtomicUsize = AtomicUsize::new(0);
    static TAFFY_UNMEASURED: AtomicUsize = AtomicUsize::new(0);
    static SLOT_HITS: AtomicUsize = AtomicUsize::new(0);
    static SLOT_MISSES: AtomicUsize = AtomicUsize::new(0);
    static SLOT_UNCACHED: AtomicUsize = AtomicUsize::new(0);
    static GPUI_VIEW_RENDERS: AtomicUsize = AtomicUsize::new(0);
    static REPLAYED_TEXTS: AtomicUsize = AtomicUsize::new(0);

    #[inline]
    pub(crate) fn enabled() -> bool {
        *ENABLED.get_or_init(|| std::env::var_os("AERA_SCROLL_PERF_LOG").is_some())
    }

    #[inline]
    pub(crate) fn reset_prepaint_counters() {
        if !enabled() {
            return;
        }
        TAFFY_ON_MEASURED.store(0, Ordering::Relaxed);
        TAFFY_UNMEASURED.store(0, Ordering::Relaxed);
        SLOT_HITS.store(0, Ordering::Relaxed);
        SLOT_MISSES.store(0, Ordering::Relaxed);
        SLOT_UNCACHED.store(0, Ordering::Relaxed);
        GPUI_VIEW_RENDERS.store(0, Ordering::Relaxed);
        REPLAYED_TEXTS.store(0, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn inc_taffy_on_measured() {
        if enabled() {
            TAFFY_ON_MEASURED.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn inc_taffy_unmeasured() {
        if enabled() {
            TAFFY_UNMEASURED.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn inc_slot_hit() {
        if enabled() {
            SLOT_HITS.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn inc_slot_miss() {
        if enabled() {
            SLOT_MISSES.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn inc_slot_uncached() {
        if enabled() {
            SLOT_UNCACHED.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn inc_gpui_view_render() {
        if enabled() {
            GPUI_VIEW_RENDERS.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn add_replayed_texts(n: usize) {
        if enabled() && n > 0 {
            REPLAYED_TEXTS.fetch_add(n, Ordering::Relaxed);
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) struct PrepaintMetrics {
        pub(crate) layout_us: u64,
        pub(crate) prepaint_us: u64,
        pub(crate) visible_items: usize,
        pub(crate) taffy_on_measured: usize,
        pub(crate) taffy_unmeasured: usize,
        pub(crate) slot_hits: usize,
        pub(crate) slot_misses: usize,
        pub(crate) slot_uncached: usize,
        pub(crate) gpui_view_renders: usize,
        pub(crate) replayed_texts: usize,
    }

    pub(crate) fn snapshot_prepaint(
        layout_us: u64,
        prepaint_us: u64,
        visible_items: usize,
    ) -> PrepaintMetrics {
        if !enabled() {
            return PrepaintMetrics::default();
        }
        PrepaintMetrics {
            layout_us,
            prepaint_us,
            visible_items,
            taffy_on_measured: TAFFY_ON_MEASURED.load(Ordering::Relaxed),
            taffy_unmeasured: TAFFY_UNMEASURED.load(Ordering::Relaxed),
            slot_hits: SLOT_HITS.load(Ordering::Relaxed),
            slot_misses: SLOT_MISSES.load(Ordering::Relaxed),
            slot_uncached: SLOT_UNCACHED.load(Ordering::Relaxed),
            gpui_view_renders: GPUI_VIEW_RENDERS.load(Ordering::Relaxed),
            replayed_texts: REPLAYED_TEXTS.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn next_frame_seq() -> u64 {
        FRAME_SEQ.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// Layout metadata passed to [`chat_list_with_metrics`] row builders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatListItemMetrics {
    pub index: usize,
    pub width: Pixels,
    pub measured_height: Option<Pixels>,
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

#[derive(Clone, Copy)]
struct PendingItemAnchor {
    item_ix: usize,
    offset_in_item: Pixels,
    viewport_y: Pixels,
}

struct StateInner {
    items: Vec<RowHeight>,
    unmeasured_count: usize,
    prefix_heights: Vec<Pixels>,
    dirty_from: Option<usize>,
    default_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    last_logged_scroll_top: Option<ListOffset>,
    scroll_anchor: Option<ListOffset>,
    pending_anchor_clamp: bool,
    pending_reveal: Option<usize>,
    pending_item_anchor: Option<PendingItemAnchor>,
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

struct LayoutResponse {
    scroll_top: ListOffset,
    items: VecDeque<(usize, AnyElement, Pixels)>,
}

pub struct ChatListPrepaintState {
    hitbox: Hitbox,
    layout: LayoutResponse,
    perf: scroll_perf::PrepaintMetrics,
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
                default_height: px(0.),
                last_bounds: None,
                last_logged_scroll_top: None,
                scroll_anchor: None,
                pending_anchor_clamp: false,
                pending_reveal: None,
                pending_item_anchor: None,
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

    pub fn reset(&self, element_count: usize) {
        let old_count = {
            let mut s = self.0.borrow_mut();
            s.scroll_anchor = None;
            s.pending_anchor_clamp = false;
            s.pending_reveal = None;
            s.pending_item_anchor = None;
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
        s.pending_reveal = None;
        s.pending_item_anchor = None;
        if s.last_bounds.is_some() {
            let cur_y = if s.scroll_anchor.is_none() && s.alignment == ListAlignment::Bottom {
                s.max_scroll_offset()
            } else {
                let cur = s.logical_scroll_top();
                s.height_before(cur.item_ix) + cur.offset_in_item
            };
            s.scroll_to_y(cur_y + distance);
        } else {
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
        self.0.borrow_mut().set_anchor(Some(scroll_top));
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

    pub fn set_offset_from_scrollbar(&self, pt: Point<Pixels>) {
        let mut s = self.0.borrow_mut();
        if s.last_bounds.is_some() {
            s.pending_reveal = None;
            s.pending_item_anchor = None;
            s.scroll_to_y(-pt.y);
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
}

impl StateInner {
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

    fn set_anchor(&mut self, pos: Option<ListOffset>) {
        self.pending_reveal = None;
        self.pending_item_anchor = None;
        self.pending_anchor_clamp = false;
        self.scroll_anchor = pos;
    }

    fn reveal_item(&mut self, ix: usize, set_pending: bool) {
        if ix >= self.items.len() {
            return;
        }
        let mut top = self.logical_scroll_top();
        let vp_h = self.last_bounds.map_or(px(0.), |b| b.size.height);
        if ix <= top.item_ix {
            top = ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            };
        } else {
            let goal = (self.height_before(ix + 1) - vp_h).max(px(0.));
            let cur_y = self.height_before(top.item_ix) + top.offset_in_item;
            if goal > cur_y {
                let (start_ix, offset_in_item) = self.index_for_y(goal, false);
                top = ListOffset {
                    item_ix: start_ix,
                    offset_in_item,
                };
            }
        }
        self.scroll_anchor = Some(top);
        self.pending_anchor_clamp = false;
        self.pending_item_anchor = None;
        if set_pending {
            self.pending_reveal = Some(ix);
        }
    }

    fn scroll_to_y(&mut self, target_y: Pixels) {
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
        self.pending_reveal = None;
        self.pending_item_anchor = None;
        let cur_y = self.height_before(scroll_top.item_ix) + scroll_top.offset_in_item;
        self.scroll_to_y(cur_y - delta.y);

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
            },
            window,
            cx,
        );
        let height = el.layout_as_root(avail, window, cx).height;
        self.set_measured_height(ix, height);
        height
    }

    fn layout_items(
        &mut self,
        bounds: Bounds<Pixels>,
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
            if visible_h >= bounds.size.height + self.overdraw {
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
                    },
                    window,
                    cx,
                );
                if measured_height.is_some() {
                    scroll_perf::inc_taffy_on_measured();
                } else {
                    scroll_perf::inc_taffy_unmeasured();
                }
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
                    },
                    window,
                    cx,
                );
                if measured_height.is_some() {
                    scroll_perf::inc_taffy_on_measured();
                } else {
                    scroll_perf::inc_taffy_unmeasured();
                }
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
        while leading < self.overdraw && overdraw_ix > 0 {
            overdraw_ix -= 1;
            leading += self.measure_height(overdraw_ix, bounds.size.width, render_item, window, cx);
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
        let perf_enabled = scroll_perf::enabled();
        scroll_perf::reset_prepaint_counters();
        let t_layout_start = perf_enabled.then(Instant::now);

        let mut s = self.state.0.borrow_mut();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        if s.last_bounds
            .is_none_or(|prev| prev.size.width != bounds.size.width)
        {
            for item in &mut s.items {
                item.measured = false;
            }
            s.unmeasured_count = s.items.len();
        }
        s.last_bounds = Some(bounds);
        self.state.1.set(bounds);

        if let Some(anchor) = s.pending_item_anchor.take()
            && anchor.item_ix < s.items.len()
            && bounds.size.height > px(1.)
        {
            s.measure_height(
                anchor.item_ix,
                bounds.size.width,
                &mut self.render_item,
                window,
                cx,
            );
            let target_y =
                s.height_before(anchor.item_ix) + anchor.offset_in_item - anchor.viewport_y;
            s.scroll_to_y(target_y);
        }

        let reveal_ix = s.pending_reveal.take();
        if let Some(ix) = reveal_ix
            && ix < s.items.len()
        {
            if !s.items[ix].measured {
                s.measure_height(ix, bounds.size.width, &mut self.render_item, window, cx);
            }
            let top = s.logical_scroll_top();
            if ix > top.item_ix && bounds.size.height > px(1.) {
                let mut acc = s.items[ix].height;
                let mut cur = ix;
                while acc < bounds.size.height && cur > 0 {
                    cur -= 1;
                    acc +=
                        s.measure_height(cur, bounds.size.width, &mut self.render_item, window, cx);
                }
            }
            s.reveal_item(ix, false);
        }

        let mut layout = s.layout_items(bounds, &mut self.render_item, window, cx);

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
                            &mut self.render_item,
                            window,
                            cx,
                        );
                    }
                }
                s.reveal_item(ix, false);
                layout = s.layout_items(bounds, &mut self.render_item, window, cx);
            }
        }
        drop(s);

        let layout_us = t_layout_start.map_or(0, |t| t.elapsed().as_micros() as u64);
        let t_prepaint_start = perf_enabled.then(Instant::now);

        if bounds.size.height > px(0.) {
            let mut origin = bounds.origin;
            origin.y -= layout.scroll_top.offset_in_item;
            for (_, el, h) in &mut layout.items {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    el.prepaint_at(origin, window, cx);
                });
                origin.y += *h;
            }
        } else {
            layout.items.clear();
        }

        let prepaint_us = t_prepaint_start.map_or(0, |t| t.elapsed().as_micros() as u64);
        let perf = scroll_perf::snapshot_prepaint(layout_us, prepaint_us, layout.items.len());

        ChatListPrepaintState {
            hitbox,
            layout,
            perf,
        }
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
        let scroll_top = prepaint.layout.scroll_top;
        let hitbox_id = prepaint.hitbox.id;
        let mut accumulated_y = px(0.);
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox_id.should_handle_scroll(window) {
                let mut event_delta = event.delta.pixel_delta(px(20.));
                let mut s = list_state.0.borrow_mut();
                if event.delta.precise() {
                    s.ongoing_scroll.filter(&mut event_delta, event.touch_phase);
                    if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
                        && event_delta.x.abs() > event_delta.y.abs()
                    {
                        event_delta.y = px(0.);
                    }
                } else if event_delta.x.abs() > event_delta.y.abs() {
                    event_delta.y = px(0.);
                }
                if event_delta.y == px(0.) {
                    return;
                }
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
        });

        let perf_enabled = scroll_perf::enabled();
        let t_paint_start = perf_enabled.then(Instant::now);

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (_, el, _) in &mut prepaint.layout.items {
                el.paint(window, cx);
            }
        });

        if perf_enabled {
            let paint_us = t_paint_start.map_or(0, |t| t.elapsed().as_micros() as u64);
            let p = prepaint.perf;
            let total_us = p.layout_us + p.prepaint_us + paint_us;
            let scrolled = {
                let mut s = self.state.0.borrow_mut();
                let prev = s.last_logged_scroll_top;
                let moved = prev.is_some_and(|p_off| {
                    p_off.item_ix != scroll_top.item_ix
                        || (p_off.offset_in_item - scroll_top.offset_in_item).abs() > px(0.01)
                });
                s.last_logged_scroll_top = Some(scroll_top);
                moved
            };
            if scrolled || p.gpui_view_renders > 0 || total_us >= 1500 {
                let frame = scroll_perf::next_frame_seq();
                let tag = if scrolled && p.slot_hits > 0 && p.gpui_view_renders > 0 {
                    " [CACHE_MISS_ON_SCROLL]"
                } else {
                    ""
                };
                eprintln!(
                    "[AERA_SCROLL_PERF] f={frame} scrolled={scrolled} top=({}, {:.1}px) vis={} | \
                     layout={}us prepaint={}us paint={}us (total={}us) | \
                     taffy_on_measured={} taffy_unmeasured={} | \
                     row_cache(hit={} miss={} uncached={}) | \
                     gpui_cached_view_renders={} replayed_texts={}{tag}",
                    scroll_top.item_ix,
                    f32::from(scroll_top.offset_in_item),
                    p.visible_items,
                    p.layout_us,
                    p.prepaint_us,
                    paint_us,
                    total_us,
                    p.taffy_on_measured,
                    p.taffy_unmeasured,
                    p.slot_hits,
                    p.slot_misses,
                    p.slot_uncached,
                    p.gpui_view_renders,
                    p.replayed_texts,
                );
            }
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
}
