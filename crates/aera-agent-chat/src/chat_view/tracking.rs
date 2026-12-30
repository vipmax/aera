use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Corners, DispatchPhase, Edges, Element,
    ElementId, ElementInputHandler, Entity, Focusable as _, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Position, WeakEntity, Window, fill, point, px, size,
};

use crate::blocks_ui::AuraState;
use crate::chat_list::ChatListState;
use crate::chat_view::{ChatView, StickyAvatarState};
use crate::model::AuthorRole;
use crate::selection::{RenderedTextBlock, TextAnchor};
use crate::text_input::PromptInput;

type RowBoundsRegistry = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;
pub type QuoteBoundsRegistry = Rc<RefCell<Vec<(u64, Bounds<Pixels>)>>>;
type TextBlocksRegistry = Rc<RefCell<Vec<RenderedTextBlock>>>;
type MouseMoveCallback = Box<dyn FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static>;
type MouseDownCallback = Box<dyn FnMut(&MouseDownEvent, &mut Window, &mut App) + 'static>;
type MouseUpCallback = Box<dyn FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static>;
type MouseExitCallback = Box<dyn FnMut(&MouseExitEvent, &mut Window, &mut App) + 'static>;
type PrepaintCallback = Box<dyn FnMut(&mut Window, &mut App) + 'static>;

pub struct PrepaintReset {
    registry: TextBlocksRegistry,
    row_bounds: RowBoundsRegistry,
    quote_bounds: QuoteBoundsRegistry,
    composer_mounted: Rc<Cell<bool>>,
    on_move: Option<MouseMoveCallback>,
    on_up: Option<MouseUpCallback>,
    on_exit: Option<MouseExitCallback>,
}

impl std::fmt::Debug for PrepaintReset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepaintReset").finish_non_exhaustive()
    }
}

impl PrepaintReset {
    pub fn new(
        registry: TextBlocksRegistry,
        row_bounds: RowBoundsRegistry,
        quote_bounds: QuoteBoundsRegistry,
        composer_mounted: Rc<Cell<bool>>,
        on_move: impl FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static,
        on_up: impl FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static,
        on_exit: impl FnMut(&MouseExitEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            registry,
            row_bounds,
            quote_bounds,
            composer_mounted,
            on_move: Some(Box::new(on_move)),
            on_up: Some(Box::new(on_up)),
            on_exit: Some(Box::new(on_exit)),
        }
    }
}

impl Element for PrepaintReset {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(gpui::Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
        self.registry.borrow_mut().clear();
        self.row_bounds.borrow_mut().clear();
        self.quote_bounds.borrow_mut().clear();
        self.composer_mounted.set(false);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        if let Some(mut on_move) = self.on_move.take() {
            window.on_mouse_event::<MouseMoveEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    on_move(ev, window, cx);
                }
            });
        }
        if let Some(mut on_up) = self.on_up.take() {
            window.on_mouse_event::<MouseUpEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                    on_up(ev, window, cx);
                }
            });
        }
        if let Some(mut on_exit) = self.on_exit.take() {
            window.on_mouse_event::<MouseExitEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    on_exit(ev, window, cx);
                }
            });
        }
    }
}

pub struct PostListSync {
    on_prepaint: Option<PrepaintCallback>,
    on_mouse_down: Option<MouseDownCallback>,
    on_mouse_up: Option<MouseUpCallback>,
}

impl std::fmt::Debug for PostListSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostListSync").finish_non_exhaustive()
    }
}

impl PostListSync {
    pub fn new(
        on_prepaint: impl FnMut(&mut Window, &mut App) + 'static,
        on_mouse_down: impl FnMut(&MouseDownEvent, &mut Window, &mut App) + 'static,
        on_mouse_up: impl FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            on_prepaint: Some(Box::new(on_prepaint)),
            on_mouse_down: Some(Box::new(on_mouse_down)),
            on_mouse_up: Some(Box::new(on_mouse_up)),
        }
    }
}

impl Element for PostListSync {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(gpui::Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mut f) = self.on_prepaint.take() {
            f(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        if let Some(mut on_down) = self.on_mouse_down.take() {
            window.on_mouse_event::<MouseDownEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                    on_down(ev, window, cx);
                }
            });
        }
        if let Some(mut on_up) = self.on_mouse_up.take() {
            window.on_mouse_event::<MouseUpEvent>(move |ev, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                    on_up(ev, window, cx);
                }
            });
        }
    }
}

pub struct TrackRowBounds<E> {
    inner: E,
    row_id: u64,
    row_idx: usize,
    row_bounds: RowBoundsRegistry,
}

impl<E> std::fmt::Debug for TrackRowBounds<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackRowBounds")
            .field("row_id", &self.row_id)
            .field("row_idx", &self.row_idx)
            .finish_non_exhaustive()
    }
}

impl<E> TrackRowBounds<E> {
    pub fn new(row_id: u64, row_idx: usize, row_bounds: RowBoundsRegistry, inner: E) -> Self {
        Self {
            inner,
            row_id,
            row_idx,
            row_bounds,
        }
    }
}

impl<E: Element> Element for TrackRowBounds<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(("chat-row", self.row_id).into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self
            .inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.row_bounds.borrow_mut().push((self.row_idx, bounds));
        state
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

pub struct TrackQuoteBounds<E> {
    inner: E,
    draft_id: u64,
    quote_bounds: QuoteBoundsRegistry,
}

impl<E> std::fmt::Debug for TrackQuoteBounds<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackQuoteBounds")
            .field("draft_id", &self.draft_id)
            .finish_non_exhaustive()
    }
}

impl<E> TrackQuoteBounds<E> {
    pub fn new(draft_id: u64, quote_bounds: QuoteBoundsRegistry, inner: E) -> Self {
        Self {
            inner,
            draft_id,
            quote_bounds,
        }
    }
}

impl<E: Element> Element for TrackQuoteBounds<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self
            .inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.quote_bounds.borrow_mut().push((self.draft_id, bounds));
        state
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

pub struct MarkComposerMounted<E> {
    inner: E,
    mounted: Rc<Cell<bool>>,
}

impl<E> std::fmt::Debug for MarkComposerMounted<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkComposerMounted")
            .finish_non_exhaustive()
    }
}

impl<E> MarkComposerMounted<E> {
    pub fn new(mounted: Rc<Cell<bool>>, inner: E) -> Self {
        Self { inner, mounted }
    }
}

impl<E: Element> Element for MarkComposerMounted<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.mounted.set(true);
        self.inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

/// Keeps a focused bottom composer responsive to keyboard actions and IME/text input even
/// when the virtualized `chat_list` unmounts the composer row after the user scrolls up.
///
/// The action proxy is constructed lazily inside `prepaint` ONLY when the composer row was
/// actually unmounted, avoiding ~36 action-closure allocations and a Taffy layout pass on
/// every normal frame when the composer is mounted on screen.
pub struct OffscreenComposerBridge {
    composer_mounted: Rc<Cell<bool>>,
    input_state: Entity<PromptInput>,
    proxy: Option<AnyElement>,
}

impl std::fmt::Debug for OffscreenComposerBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OffscreenComposerBridge")
            .finish_non_exhaustive()
    }
}

impl OffscreenComposerBridge {
    pub fn new(composer_mounted: Rc<Cell<bool>>, input_state: Entity<PromptInput>) -> Self {
        Self {
            composer_mounted,
            input_state,
            proxy: None,
        }
    }
}

impl Element for OffscreenComposerBridge {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = gpui::Style {
            position: Position::Absolute,
            size: gpui::Size {
                width: px(0.).into(),
                height: px(0.).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let active =
            !self.composer_mounted.get() && self.input_state.focus_handle(cx).is_focused(window);
        if active {
            let mut proxy = PromptInput::render_offscreen_focus_proxy(&self.input_state, cx);
            proxy.prepaint_as_root(
                Point::default(),
                size(
                    AvailableSpace::Definite(px(0.)),
                    AvailableSpace::Definite(px(0.)),
                ),
                window,
                cx,
            );
            self.proxy = Some(proxy);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(proxy) = self.proxy.as_mut() {
            proxy.paint(window, cx);
            let focus = self.input_state.focus_handle(cx);
            window.handle_input(
                &focus,
                ElementInputHandler::new(Bounds::default(), self.input_state.clone()),
                cx,
            );
        }
    }
}

/// Paints the blinking text caret quad as a lightweight overlay after `chat_list` so
/// caret blinks and text-caret movement never invalidate `ChatRowCache` or rebuild
/// cached row subtrees.
pub struct ChatCaretOverlay {
    rendered_texts: TextBlocksRegistry,
    row_bounds: RowBoundsRegistry,
    list_state: ChatListState,
    item_idx: usize,
    anchor: TextAnchor,
    color: Hsla,
}

impl std::fmt::Debug for ChatCaretOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatCaretOverlay")
            .field("item_idx", &self.item_idx)
            .field("anchor", &self.anchor)
            .finish_non_exhaustive()
    }
}

impl ChatCaretOverlay {
    pub fn new(
        rendered_texts: TextBlocksRegistry,
        row_bounds: RowBoundsRegistry,
        list_state: ChatListState,
        item_idx: usize,
        anchor: TextAnchor,
        color: Hsla,
    ) -> Self {
        Self {
            rendered_texts,
            row_bounds,
            list_state,
            item_idx,
            anchor,
            color,
        }
    }
}

impl Element for ChatCaretOverlay {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = gpui::Style {
            position: Position::Absolute,
            size: gpui::Size {
                width: px(0.).into(),
                height: px(0.).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let blocks = self.rendered_texts.borrow();
        let start = blocks.partition_point(|b| b.idx < self.item_idx);
        let mut fallback: Option<(&RenderedTextBlock, usize)> = None;
        let mut rect = None;
        for blk in &blocks[start..] {
            if blk.idx != self.item_idx {
                break;
            }
            if blk.item_id != self.anchor.item_id {
                continue;
            }
            let seg_end = blk.base_offset + blk.plain.len();
            if self.anchor.offset >= blk.base_offset && self.anchor.offset <= seg_end {
                rect = blk
                    .layout
                    .caret_rect_for_index(self.anchor.offset - blk.base_offset);
                break;
            }
            if self.anchor.offset > seg_end {
                fallback = Some((blk, blk.plain.len()));
            } else if fallback.is_none() {
                fallback = Some((blk, 0));
            }
        }
        let rect = rect.or_else(|| {
            fallback.and_then(|(blk, local_off)| blk.layout.caret_rect_for_index(local_off))
        });
        drop(blocks);

        let Some(rect) = rect else {
            return;
        };
        let mut clip = window.content_mask().bounds;
        let vp = self.list_state.viewport_bounds();
        if vp.size.width > px(1.) && vp.size.height > px(1.) {
            clip = clip.intersect(&vp);
        }
        if let Some((_, rb)) = self
            .row_bounds
            .borrow()
            .iter()
            .find(|(ix, _)| *ix == self.item_idx)
        {
            clip = clip.intersect(rb);
        }
        if clip.size.width <= px(0.) || clip.size.height <= px(0.) {
            return;
        }
        let visible_rect = rect.intersect(&clip);
        if visible_rect.size.width <= px(0.) || visible_rect.size.height <= px(0.) {
            return;
        }
        let mut quad = fill(visible_rect, self.color);
        quad.corner_radii = Corners::all(px(1.));
        window.paint_quad(quad);
    }
}

/// Wraps a turn's inline avatar and defers its visibility decision to `paint()` so
/// `StickyAvatarOverlay::prepaint()` (running after `ChatList::prepaint()`) can
/// toggle between inline and sticky avatars within the same frame with zero 1-frame lag.
pub struct InlineAvatarSlot {
    turn_id: i32,
    frame_sticky: Rc<RefCell<StickyAvatarState>>,
    inner: AnyElement,
}

impl std::fmt::Debug for InlineAvatarSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineAvatarSlot")
            .field("turn_id", &self.turn_id)
            .finish_non_exhaustive()
    }
}

impl InlineAvatarSlot {
    pub fn new(
        turn_id: i32,
        frame_sticky: Rc<RefCell<StickyAvatarState>>,
        inner: AnyElement,
    ) -> Self {
        Self {
            turn_id,
            frame_sticky,
            inner,
        }
    }
}

impl Element for InlineAvatarSlot {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hidden = {
            let sticky = self.frame_sticky.borrow();
            sticky.is_sticking && sticky.active_turn_id == Some(self.turn_id)
        };
        if !hidden {
            self.inner.paint(window, cx);
        }
    }
}

/// Computes and paints the sticky turn avatar after `ChatList::prepaint()` so
/// single-frame row height changes (e.g. inline image zoom, expand/collapse,
/// streaming growth) never cause the inline avatar to jump above `sticky_top`
/// or lag a frame behind the list's updated layout.
pub struct StickyAvatarOverlay {
    chat_view: WeakEntity<ChatView>,
}

impl std::fmt::Debug for StickyAvatarOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StickyAvatarOverlay")
            .finish_non_exhaustive()
    }
}

impl StickyAvatarOverlay {
    pub fn new(chat_view: WeakEntity<ChatView>) -> Self {
        Self { chat_view }
    }
}

impl Element for StickyAvatarOverlay {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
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
        let style = gpui::Style {
            position: Position::Absolute,
            inset: Edges {
                top: px(0.).into(),
                right: px(0.).into(),
                bottom: px(0.).into(),
                left: px(0.).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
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
        let view = self.chat_view.upgrade()?;
        let built = view.update(cx, |this, cx| {
            let sticky = this.compute_sticky_avatar();
            *this.scroll.frame_sticky.borrow_mut() = sticky.clone();
            this.scroll.last_render_sticky = sticky.clone();
            if !sticky.is_sticking {
                return None;
            }
            let sticky_aura_state = if sticky.active_role == AuthorRole::Agent {
                if this.model.active_streaming_turn_id().is_some()
                    && sticky.active_turn_id == this.model.active_streaming_turn_id()
                {
                    AuraState::Active
                } else if this.overlays.fading_aura_turn.is_some()
                    && sticky.active_turn_id == this.overlays.fading_aura_turn
                {
                    AuraState::Fading
                } else {
                    AuraState::Hidden
                }
            } else {
                AuraState::Hidden
            };
            let el = this.render_avatar_with_aura_for_turn(
                sticky.active_role,
                sticky.active_turn_id,
                sticky_aura_state,
                "chat-sticky-aura",
                cx,
            );
            Some((sticky.sticky_y, el))
        });
        let (sticky_y, mut el) = built?;
        let avail = size(AvailableSpace::MinContent, AvailableSpace::MinContent);
        el.layout_as_root(avail, window, cx);
        let origin = bounds.origin + point(px(18.), sticky_y);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            el.prepaint_at(origin, window, cx);
        });
        Some(el)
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
        if let Some(el) = prepaint.as_mut() {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                el.paint(window, cx);
            });
        }
    }
}
