//! Shared GPUI primitives used across Aera panels and components.

pub mod text_input;

pub use text_input::{SubmitPrompt, TextInput, TextInputTheme};

/// Registers global key bindings required by `aera_ui` components (such as [`TextInput`]).
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
}

use std::time::{Duration, Instant};

use aera_text::clamp_finite_f32;
use gpui::{
    App, BorderStyle, Bounds, Corners, Edges, Element, ElementId, Font, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, PathBuilder, Pixels, Point, Position, ScrollHandle, Style, Task,
    UniformListScrollHandle, Window, font, point, px, quad, size, transparent_black,
};

/// Platform-appropriate default monospace font family name.
#[cfg(target_os = "macos")]
pub const MONOSPACE_FONT: &str = "Menlo";
#[cfg(target_os = "windows")]
pub const MONOSPACE_FONT: &str = "Cascadia Code";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const MONOSPACE_FONT: &str = "DejaVu Sans Mono";

/// Returns a GPUI [`Font`] configured with [`MONOSPACE_FONT`].
pub fn monospace_font() -> Font {
    font(MONOSPACE_FONT)
}

const SCROLLBAR_HIDE_DELAY: Duration = Duration::from_millis(900);
const SCROLL_DELTA_EPSILON: f32 = 0.25;

#[inline]
fn compute_thumb_with(
    vp_f: f32,
    max_f: f32,
    raw_cur: f32,
    min_thumb_px: f32,
) -> Option<(f32, f32)> {
    if !vp_f.is_finite() || !max_f.is_finite() || max_f <= 0.5 || vp_f <= 16.0 {
        return None;
    }
    let cur_f = clamp_finite_f32(raw_cur, 0.0, max_f);
    let min_thumb = min_thumb_px.max(1.0).min(vp_f);
    let thumb_len = clamp_finite_f32(vp_f * (vp_f / (max_f + vp_f)), min_thumb, vp_f);
    let max_travel = (vp_f - thumb_len).max(0.0);
    let offset = clamp_finite_f32(cur_f / max_f, 0.0, 1.0) * max_travel;
    Some((offset, thumb_len))
}

/// Computes `(top_offset, thumb_height)` for a vertical overlay scrollbar with a custom
/// minimum thumb height, guarding against non-finite values, tiny viewports, and zero scroll range.
pub fn compute_vertical_thumb_with(
    vp_f: f32,
    max_f: f32,
    raw_cur: f32,
    min_thumb_px: f32,
) -> Option<(f32, f32)> {
    compute_thumb_with(vp_f, max_f, raw_cur, min_thumb_px)
}

/// Computes `(top_offset, thumb_height)` for a vertical overlay scrollbar,
/// guarding against non-finite values, tiny viewports, and zero scroll range.
pub fn compute_vertical_thumb(vp_f: f32, max_f: f32, raw_cur: f32) -> Option<(f32, f32)> {
    compute_thumb_with(vp_f, max_f, raw_cur, 28.0)
}

/// Computes `(left_offset, thumb_width)` for a horizontal overlay scrollbar with a custom
/// minimum thumb width, guarding against non-finite values, tiny viewports, and zero scroll range.
pub fn compute_horizontal_thumb_with(
    vp_f: f32,
    max_f: f32,
    raw_cur: f32,
    min_thumb_px: f32,
) -> Option<(f32, f32)> {
    compute_thumb_with(vp_f, max_f, raw_cur, min_thumb_px)
}

/// Computes `(left_offset, thumb_width)` for a horizontal overlay scrollbar,
/// guarding against non-finite values, tiny viewports, and zero scroll range.
pub fn compute_horizontal_thumb(vp_f: f32, max_f: f32, raw_cur: f32) -> Option<(f32, f32)> {
    compute_thumb_with(vp_f, max_f, raw_cur, 28.0)
}

/// Paints a vertical overlay scrollbar thumb into `window` for a container with `bounds`.
pub fn paint_vertical_scrollbar_thumb(
    bounds: Bounds<Pixels>,
    max_f: f32,
    raw_cur: f32,
    color: Hsla,
    window: &mut Window,
) {
    paint_vertical_scrollbar_thumb_styled(
        bounds, max_f, raw_cur, color, 6.0, 8.0, 0.0, 28.0, window,
    );
}

/// Paints a horizontal overlay scrollbar thumb into `window` for a container with `bounds`.
pub fn paint_horizontal_scrollbar_thumb(
    bounds: Bounds<Pixels>,
    max_f: f32,
    raw_cur: f32,
    color: Hsla,
    window: &mut Window,
) {
    paint_horizontal_scrollbar_thumb_styled(
        bounds, max_f, raw_cur, color, 6.0, 8.0, 0.0, 28.0, window,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_vertical_scrollbar_thumb_styled(
    bounds: Bounds<Pixels>,
    max_f: f32,
    raw_cur: f32,
    color: Hsla,
    thumb_width: f32,
    inset_right: f32,
    inset_vertical: f32,
    min_thumb: f32,
    window: &mut Window,
) {
    let vp_f = f32::from(bounds.size.height) - 2.0 * inset_vertical;
    let Some((top_off, thumb_h)) = compute_thumb_with(vp_f, max_f, raw_cur, min_thumb) else {
        return;
    };
    let thumb_bounds = Bounds::new(
        point(
            bounds.right() - px(inset_right),
            bounds.top() + px(inset_vertical + top_off),
        ),
        size(px(thumb_width), px(thumb_h)),
    );
    window.paint_quad(quad(
        thumb_bounds,
        Corners::all(px(thumb_width * 0.5)),
        color,
        Edges::default(),
        transparent_black(),
        BorderStyle::default(),
    ));
}

#[allow(clippy::too_many_arguments)]
fn paint_horizontal_scrollbar_thumb_styled(
    bounds: Bounds<Pixels>,
    max_f: f32,
    raw_cur: f32,
    color: Hsla,
    thumb_height: f32,
    inset_bottom: f32,
    inset_horizontal: f32,
    min_thumb: f32,
    window: &mut Window,
) {
    let vp_f = f32::from(bounds.size.width) - 2.0 * inset_horizontal;
    let Some((left_off, thumb_w)) = compute_thumb_with(vp_f, max_f, raw_cur, min_thumb) else {
        return;
    };
    let thumb_bounds = Bounds::new(
        point(
            bounds.left() + px(inset_horizontal + left_off),
            bounds.bottom() - px(inset_bottom),
        ),
        size(px(thumb_w), px(thumb_height)),
    );
    window.paint_quad(quad(
        thumb_bounds,
        Corners::all(px(thumb_height * 0.5)),
        color,
        Edges::default(),
        transparent_black(),
        BorderStyle::default(),
    ));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ScrollAxis {
    #[default]
    Vertical,
    Horizontal,
}

type ScrollMetricsFn = Box<dyn FnMut() -> (f32, f32)>;

enum ScrollSource {
    Scroll(ScrollHandle),
    Uniform(UniformListScrollHandle),
    Custom(ScrollMetricsFn),
}

impl ScrollSource {
    fn metrics(&mut self, axis: ScrollAxis) -> (f32, f32) {
        match self {
            Self::Scroll(handle) => match axis {
                ScrollAxis::Vertical => (
                    f32::from(handle.max_offset().y),
                    -f32::from(handle.offset().y),
                ),
                ScrollAxis::Horizontal => (
                    f32::from(handle.max_offset().x),
                    -f32::from(handle.offset().x),
                ),
            },
            Self::Uniform(handle) => {
                let base = &handle.0.borrow().base_handle;
                match axis {
                    ScrollAxis::Vertical => {
                        (f32::from(base.max_offset().y), -f32::from(base.offset().y))
                    }
                    ScrollAxis::Horizontal => {
                        (f32::from(base.max_offset().x), -f32::from(base.offset().x))
                    }
                }
            }
            Self::Custom(f) => f(),
        }
    }
}

#[derive(Default)]
struct OverlayScrollbarState {
    last_cur: Option<f32>,
    hide_at: Option<Instant>,
    hide_task: Option<Task<()>>,
}

impl OverlayScrollbarState {
    /// Advances auto-hide state for one frame; returns `(should_paint, needs_timer)`.
    fn step(&mut self, max_f: f32, raw_cur: f32, now: Instant) -> (bool, bool) {
        if !max_f.is_finite() || max_f <= 0.5 {
            self.last_cur = Some(0.0);
            self.hide_at = None;
            self.hide_task = None;
            return (false, false);
        }
        let cur_f = clamp_finite_f32(raw_cur, 0.0, max_f);
        let moved = self
            .last_cur
            .is_some_and(|prev| (cur_f - prev).abs() > SCROLL_DELTA_EPSILON);
        self.last_cur = Some(cur_f);

        if moved {
            self.hide_at = Some(now + SCROLLBAR_HIDE_DELAY);
            return (true, true);
        }

        if let Some(deadline) = self.hide_at {
            if now < deadline {
                return (true, false);
            }
            self.hide_at = None;
            self.hide_task = None;
        }
        (false, false)
    }
}

/// Self-contained auto-hiding overlay scrollbar element (vertical or horizontal).
///
/// Tracks scroll offset changes between frames in GPUI element state and manages
/// a 900 ms hide timer internally so views do not store scrollbar visibility state.
pub struct OverlayScrollbar {
    id: ElementId,
    axis: ScrollAxis,
    source: ScrollSource,
    color: Hsla,
    thumb_width: f32,
    inset_edge: f32,
    inset_along: f32,
    min_thumb: f32,
}

impl std::fmt::Debug for OverlayScrollbar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayScrollbar")
            .field("id", &self.id)
            .field("axis", &self.axis)
            .field("color", &self.color)
            .finish_non_exhaustive()
    }
}

impl OverlayScrollbar {
    fn new(id: impl Into<ElementId>, axis: ScrollAxis, source: ScrollSource, color: Hsla) -> Self {
        Self {
            id: id.into(),
            axis,
            source,
            color,
            thumb_width: 6.0,
            inset_edge: 8.0,
            inset_along: 0.0,
            min_thumb: 28.0,
        }
    }

    /// Creates a vertical auto-hiding overlay scrollbar bound to a [`ScrollHandle`].
    pub fn scroll(id: impl Into<ElementId>, handle: ScrollHandle, color: Hsla) -> Self {
        Self::new(
            id,
            ScrollAxis::Vertical,
            ScrollSource::Scroll(handle),
            color,
        )
    }

    /// Creates a horizontal auto-hiding overlay scrollbar bound to a [`ScrollHandle`].
    pub fn scroll_x(id: impl Into<ElementId>, handle: ScrollHandle, color: Hsla) -> Self {
        Self::new(
            id,
            ScrollAxis::Horizontal,
            ScrollSource::Scroll(handle),
            color,
        )
    }

    /// Creates a vertical auto-hiding overlay scrollbar bound to a [`UniformListScrollHandle`].
    pub fn uniform(id: impl Into<ElementId>, handle: UniformListScrollHandle, color: Hsla) -> Self {
        Self::new(
            id,
            ScrollAxis::Vertical,
            ScrollSource::Uniform(handle),
            color,
        )
    }

    /// Creates a vertical auto-hiding overlay scrollbar driven by a lazy `(max_offset, cur_offset)` closure.
    pub fn custom(
        id: impl Into<ElementId>,
        color: Hsla,
        metrics: impl FnMut() -> (f32, f32) + 'static,
    ) -> Self {
        Self::new(
            id,
            ScrollAxis::Vertical,
            ScrollSource::Custom(Box::new(metrics)),
            color,
        )
    }

    /// Creates a horizontal auto-hiding overlay scrollbar driven by a lazy `(max_offset, cur_offset)` closure.
    pub fn custom_x(
        id: impl Into<ElementId>,
        color: Hsla,
        metrics: impl FnMut() -> (f32, f32) + 'static,
    ) -> Self {
        Self::new(
            id,
            ScrollAxis::Horizontal,
            ScrollSource::Custom(Box::new(metrics)),
            color,
        )
    }

    /// Switches this overlay scrollbar to horizontal orientation.
    pub fn horizontal(mut self) -> Self {
        self.axis = ScrollAxis::Horizontal;
        self
    }

    /// Sets the thumb thickness (width for vertical, height for horizontal).
    pub fn thumb_width(mut self, width: f32) -> Self {
        self.thumb_width = width;
        self
    }

    /// Sets distance from the right edge (vertical scrollbar).
    pub fn inset_right(mut self, inset: f32) -> Self {
        self.inset_edge = inset;
        self
    }

    /// Sets distance from the bottom edge (horizontal scrollbar).
    pub fn inset_bottom(mut self, inset: f32) -> Self {
        self.inset_edge = inset;
        self
    }

    /// Sets top/bottom track padding (vertical scrollbar).
    pub fn inset_vertical(mut self, inset: f32) -> Self {
        self.inset_along = inset;
        self
    }

    /// Sets left/right track padding (horizontal scrollbar).
    pub fn inset_horizontal(mut self, inset: f32) -> Self {
        self.inset_along = inset;
        self
    }

    /// Sets minimum thumb length in pixels.
    pub fn min_thumb(mut self, min_thumb: f32) -> Self {
        self.min_thumb = min_thumb;
        self
    }
}

impl Element for OverlayScrollbar {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.0).into()),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (max_f, raw_cur) = self.source.metrics(self.axis);
        let should_paint = window.with_optional_element_state::<OverlayScrollbarState, _>(
            global_id,
            |prev_state, window| {
                let mut state = prev_state.flatten().unwrap_or_default();
                let (should_paint, needs_timer) = state.step(max_f, raw_cur, Instant::now());
                if needs_timer {
                    let current_view = window.current_view();
                    state.hide_task = Some(window.spawn(cx, async move |cx| {
                        cx.background_executor().timer(SCROLLBAR_HIDE_DELAY).await;
                        let _ = cx.update(move |_, cx| {
                            cx.notify(current_view);
                        });
                    }));
                }
                (should_paint, Some(state))
            },
        );
        if should_paint {
            match self.axis {
                ScrollAxis::Vertical => paint_vertical_scrollbar_thumb_styled(
                    bounds,
                    max_f,
                    raw_cur,
                    self.color,
                    self.thumb_width,
                    self.inset_edge,
                    self.inset_along,
                    self.min_thumb,
                    window,
                ),
                ScrollAxis::Horizontal => paint_horizontal_scrollbar_thumb_styled(
                    bounds,
                    max_f,
                    raw_cur,
                    self.color,
                    self.thumb_width,
                    self.inset_edge,
                    self.inset_along,
                    self.min_thumb,
                    window,
                ),
            }
        }
    }
}

/// Paints a small collapsible chevron (`>` when collapsed, `v` when expanded) centered at `center`.
pub fn paint_chevron(center: Point<Pixels>, is_collapsed: bool, color: Hsla, window: &mut Window) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_thumb_handles_nan_and_small_viewports() {
        assert_eq!(compute_vertical_thumb(f32::NAN, 100.0, 0.0), None);
        assert_eq!(compute_vertical_thumb(100.0, f32::NAN, 0.0), None);
        assert_eq!(compute_vertical_thumb(12.0, 100.0, 0.0), None);
        assert_eq!(compute_vertical_thumb(200.0, 0.2, 0.0), None);

        let (top, h) = compute_vertical_thumb(200.0, 600.0, f32::NAN).expect("thumb");
        assert!((top - 0.0).abs() < f32::EPSILON);
        assert!((h - 50.0).abs() < 0.01);

        let (top_end, h_end) = compute_vertical_thumb(200.0, 600.0, 9999.0).expect("thumb end");
        assert!((h_end - 50.0).abs() < 0.01);
        assert!((top_end - 150.0).abs() < 0.01);
    }

    #[test]
    fn horizontal_thumb_handles_nan_and_small_viewports() {
        assert_eq!(compute_horizontal_thumb(f32::NAN, 100.0, 0.0), None);
        assert_eq!(compute_horizontal_thumb(100.0, f32::NAN, 0.0), None);
        assert_eq!(compute_horizontal_thumb(12.0, 100.0, 0.0), None);
        assert_eq!(compute_horizontal_thumb(200.0, 0.2, 0.0), None);

        let (left, w) = compute_horizontal_thumb(200.0, 600.0, f32::NAN).expect("thumb");
        assert!((left - 0.0).abs() < f32::EPSILON);
        assert!((w - 50.0).abs() < 0.01);

        let (left_end, w_end) = compute_horizontal_thumb(200.0, 600.0, 9999.0).expect("thumb end");
        assert!((w_end - 50.0).abs() < 0.01);
        assert!((left_end - 150.0).abs() < 0.01);
    }

    #[test]
    fn overlay_scrollbar_state_flashes_on_move_and_expires() {
        let mut state = OverlayScrollbarState::default();
        let t0 = Instant::now();

        // Initial render at offset 0 must not flash.
        assert_eq!(state.step(500.0, 0.0, t0), (false, false));

        // Scrolling flashes and requests a hide timer.
        assert_eq!(
            state.step(500.0, 40.0, t0 + Duration::from_millis(10)),
            (true, true)
        );

        // Before 900 ms, stays visible without spawning another timer.
        assert_eq!(
            state.step(500.0, 40.0, t0 + Duration::from_millis(500)),
            (true, false)
        );

        // After 900 ms, hides automatically.
        assert_eq!(
            state.step(500.0, 40.0, t0 + Duration::from_millis(910)),
            (false, false)
        );

        // Shrinking max_f below threshold hides immediately.
        assert_eq!(
            state.step(500.0, 80.0, t0 + Duration::from_millis(920)),
            (true, true)
        );
        assert_eq!(
            state.step(0.0, 0.0, t0 + Duration::from_millis(930)),
            (false, false)
        );
    }
}
