use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels, Window,
};

use crate::selection::RenderedTextBlock;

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
        on_move: impl FnMut(&MouseMoveEvent, &mut Window, &mut App) + 'static,
        on_up: impl FnMut(&MouseUpEvent, &mut Window, &mut App) + 'static,
        on_exit: impl FnMut(&MouseExitEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            registry,
            row_bounds,
            quote_bounds,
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
