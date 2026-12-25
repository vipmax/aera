//! Shared GPUI primitives used across Aera panels and components.

pub mod platform;
pub mod text_input;

pub use platform::{
    abbreviate_home_path, adapt_test_keystrokes, canonicalize_path, expand_tilde,
    expand_tilde_with_home, has_tilde_prefix, hide_console_window, home_dir, home_dir_string,
    is_primary_modifier, is_primary_modifier_only, is_word_modifier, key_binding,
    primary_keystroke, primary_keystroke_modifier, primary_shortcut_symbol,
    word_keystroke_modifier,
};
pub use text_input::{SubmitPrompt, TextInput, TextInputTheme};

/// Registers global key bindings required by `aera_ui` components (such as [`TextInput`]).
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
}

/// Default GPUI root `rem` size in logical pixels at 100% zoom (`1.0`).
pub const DEFAULT_REM_SIZE: f32 = 16.0;

static ICON_SCALE_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());

/// Sets the global UI icon scale multiplier (combining user icon size and UI zoom).
pub fn set_icon_scale(scale: f32) {
    let sanitized = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.4, 4.0)
    } else {
        1.0
    };
    ICON_SCALE_BITS.store(sanitized.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// Returns the active UI icon scale multiplier (`1.0` at default icon size and 100% zoom).
#[inline]
pub fn icon_scale() -> f32 {
    let scale = f32::from_bits(ICON_SCALE_BITS.load(std::sync::atomic::Ordering::Relaxed));
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Scales an icon dimension (defined at default icon size / 100% zoom) into logical pixels.
#[inline]
pub fn icon_px(px_at_default: f32) -> gpui::Pixels {
    gpui::px(px_at_default * icon_scale())
}

/// Converts a logical pixel size at 100% zoom into [`gpui::Rems`] so it scales
/// automatically with [`gpui::Window::set_rem_size`].
///
/// Because `16.0` is an exact power of two (`2^4`), `(px / 16.0) * 16.0 == px`
/// bit-for-bit at 100% zoom.
#[inline]
pub const fn rem_px(px_at_default_zoom: f32) -> gpui::Rems {
    gpui::rems(px_at_default_zoom / DEFAULT_REM_SIZE)
}

/// Returns the active UI zoom multiplier derived from `window.rem_size()`.
#[inline]
pub fn rem_scale(window: &Window) -> f32 {
    let scale = f32::from(window.rem_size()) / DEFAULT_REM_SIZE;
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use aera_text::clamp_finite_f32;
use gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId, Font,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point,
    Position, ScrollHandle, Style, Task, UniformListScrollHandle, Window, font, point, px, quad,
    size, transparent_black,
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

/// Payload carried while dragging a file or folder row from the Files tree.
/// Uses `Arc<Path>` so initiating or cloning drags incurs zero path heap allocations
/// and fits within a single 64-byte L1 cache line.
#[derive(Clone, Debug)]
pub struct DraggedFileEntry {
    pub full_path: std::sync::Arc<std::path::Path>,
    pub name: gpui::SharedString,
    pub is_dir: bool,
}

const _: () = assert!(std::mem::size_of::<DraggedFileEntry>() <= 64);

const SCROLLBAR_HIDE_DELAY: Duration = Duration::from_millis(900);
const SCROLL_DELTA_EPSILON: f32 = 0.25;
const TRACK_HIT_PADDING: f32 = 4.0;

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

#[inline]
fn compute_scroll_from_pointer(
    pointer_pos: f32,
    track_start: f32,
    vp_f: f32,
    thumb_len: f32,
    drag_offset: f32,
    max_f: f32,
) -> f32 {
    if !pointer_pos.is_finite()
        || !track_start.is_finite()
        || !vp_f.is_finite()
        || !thumb_len.is_finite()
        || !max_f.is_finite()
        || max_f <= 0.5
        || vp_f <= 16.0
    {
        return 0.0;
    }
    let max_travel = vp_f - thumb_len;
    if max_travel <= 0.5 {
        return 0.0;
    }
    let clamped_offset = clamp_finite_f32(drag_offset, 0.0, thumb_len);
    let desired_thumb_start = pointer_pos - track_start - clamped_offset;
    let ratio = clamp_finite_f32(desired_thumb_start / max_travel, 0.0, 1.0);
    clamp_finite_f32(ratio * max_f, 0.0, max_f)
}

#[inline]
fn track_hit_bounds(
    axis: ScrollAxis,
    bounds: Bounds<Pixels>,
    thumb_width: f32,
    inset_edge: f32,
    inset_along: f32,
) -> Bounds<Pixels> {
    match axis {
        ScrollAxis::Vertical => {
            let thumb_left = bounds.right() - px(inset_edge);
            let thumb_right = thumb_left + px(thumb_width);
            let left = (thumb_left - px(TRACK_HIT_PADDING))
                .max(bounds.left())
                .min(bounds.right());
            let right = (thumb_right + px(TRACK_HIT_PADDING))
                .min(bounds.right())
                .max(left);
            let top = (bounds.top() + px(inset_along)).min(bounds.bottom());
            let bottom = (bounds.bottom() - px(inset_along)).max(top);
            Bounds::from_corners(point(left, top), point(right, bottom))
        }
        ScrollAxis::Horizontal => {
            let thumb_top = bounds.bottom() - px(inset_edge);
            let thumb_bottom = thumb_top + px(thumb_width);
            let top = (thumb_top - px(TRACK_HIT_PADDING))
                .max(bounds.top())
                .min(bounds.bottom());
            let bottom = (thumb_bottom + px(TRACK_HIT_PADDING))
                .min(bounds.bottom())
                .max(top);
            let left = (bounds.left() + px(inset_along)).min(bounds.right());
            let right = (bounds.right() - px(inset_along)).max(left);
            Bounds::from_corners(point(left, top), point(right, bottom))
        }
    }
}

#[inline]
fn axis_viewport(axis: ScrollAxis, bounds: Bounds<Pixels>, inset_along: f32) -> (f32, f32) {
    match axis {
        ScrollAxis::Vertical => (
            f32::from(bounds.top()) + inset_along,
            f32::from(bounds.size.height) - 2.0 * inset_along,
        ),
        ScrollAxis::Horizontal => (
            f32::from(bounds.left()) + inset_along,
            f32::from(bounds.size.width) - 2.0 * inset_along,
        ),
    }
}

#[inline]
fn axis_coord(axis: ScrollAxis, pos: Point<Pixels>) -> f32 {
    match axis {
        ScrollAxis::Vertical => f32::from(pos.y),
        ScrollAxis::Horizontal => f32::from(pos.x),
    }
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
type ScrollSetFn = Box<dyn FnMut(f32, &mut Window, &mut App)>;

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

    fn apply_scroll_builtin(&self, axis: ScrollAxis, next_cur: f32) {
        match self {
            Self::Scroll(handle) => {
                let cur = handle.offset();
                let next = match axis {
                    ScrollAxis::Vertical => point(cur.x, px(-next_cur)),
                    ScrollAxis::Horizontal => point(px(-next_cur), cur.y),
                };
                handle.set_offset(next);
            }
            Self::Uniform(handle) => {
                let base = &handle.0.borrow().base_handle;
                let cur = base.offset();
                let next = match axis {
                    ScrollAxis::Vertical => point(cur.x, px(-next_cur)),
                    ScrollAxis::Horizontal => point(px(-next_cur), cur.y),
                };
                base.set_offset(next);
            }
            Self::Custom(_) => {}
        }
    }
}

#[derive(Default)]
struct OverlayScrollbarState {
    last_cur: Option<f32>,
    hide_at: Option<Instant>,
    hide_task: Option<Task<()>>,
    is_hovered: bool,
    is_dragging: bool,
    drag_offset: f32,
    pending_hide_timer: bool,
}

impl OverlayScrollbarState {
    /// Advances auto-hide state for one frame; returns `(should_paint, needs_timer)`.
    fn step(&mut self, max_f: f32, raw_cur: f32, now: Instant) -> (bool, bool) {
        if !max_f.is_finite() || max_f <= 0.5 {
            self.last_cur = Some(0.0);
            self.hide_at = None;
            self.hide_task = None;
            self.is_hovered = false;
            self.is_dragging = false;
            self.pending_hide_timer = false;
            return (false, false);
        }
        let cur_f = clamp_finite_f32(raw_cur, 0.0, max_f);
        let moved = self
            .last_cur
            .is_some_and(|prev| (cur_f - prev).abs() > SCROLL_DELTA_EPSILON);
        self.last_cur = Some(cur_f);

        if self.is_dragging || self.is_hovered {
            self.hide_at = None;
            self.hide_task = None;
            self.pending_hide_timer = false;
            return (true, false);
        }

        if moved {
            self.hide_at = Some(now + SCROLLBAR_HIDE_DELAY);
            self.pending_hide_timer = false;
            return (true, true);
        }

        if self.pending_hide_timer {
            self.pending_hide_timer = false;
            if self.hide_at.is_some_and(|deadline| now < deadline) {
                return (true, true);
            }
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

    fn step_with_visibility(
        &mut self,
        max_f: f32,
        raw_cur: f32,
        always_visible: bool,
        now: Instant,
    ) -> (bool, bool) {
        let (step_paint, needs_timer) = self.step(max_f, raw_cur, now);
        if always_visible {
            let paint = max_f.is_finite() && max_f > 0.5;
            self.hide_at = None;
            self.hide_task = None;
            self.pending_hide_timer = false;
            (paint, false)
        } else {
            (step_paint, needs_timer)
        }
    }

    fn set_hovered(&mut self, hovered: bool, now: Instant) -> bool {
        if self.is_hovered == hovered {
            return false;
        }
        self.is_hovered = hovered;
        if hovered {
            self.hide_at = None;
            self.hide_task = None;
            self.pending_hide_timer = false;
        } else if !self.is_dragging {
            self.hide_at = Some(now + SCROLLBAR_HIDE_DELAY);
            self.hide_task = None;
            self.pending_hide_timer = true;
        }
        true
    }

    fn start_drag(&mut self, drag_offset: f32) {
        self.is_dragging = true;
        self.drag_offset = drag_offset;
        self.hide_at = None;
        self.hide_task = None;
        self.pending_hide_timer = false;
    }

    fn end_drag(&mut self, hovered: bool, now: Instant) {
        self.is_dragging = false;
        self.is_hovered = hovered;
        if hovered {
            self.hide_at = None;
            self.hide_task = None;
            self.pending_hide_timer = false;
        } else {
            self.hide_at = Some(now + SCROLLBAR_HIDE_DELAY);
            self.hide_task = None;
            self.pending_hide_timer = true;
        }
    }
}

#[derive(Default)]
struct OverlayScrollbarRuntime {
    auto_hide: OverlayScrollbarState,
    source: Option<ScrollSource>,
    on_scroll: Option<ScrollSetFn>,
    axis: ScrollAxis,
    inset_along: f32,
    min_thumb: f32,
    bounds: Bounds<Pixels>,
}

impl OverlayScrollbarRuntime {
    fn metrics(&mut self) -> (f32, f32) {
        let Some(mut source) = self.source.take() else {
            return (0.0, 0.0);
        };
        let metrics = source.metrics(self.axis);
        self.source = Some(source);
        metrics
    }

    fn apply_scroll(runtime: &Rc<RefCell<Self>>, next_cur: f32, window: &mut Window, cx: &mut App) {
        let (axis, is_custom, mut on_scroll) = {
            let mut inner = runtime.borrow_mut();
            inner.auto_hide.last_cur = Some(next_cur);
            if let Some(source) = inner.source.as_ref() {
                source.apply_scroll_builtin(inner.axis, next_cur);
            }
            let is_custom = matches!(inner.source, Some(ScrollSource::Custom(_)));
            let on_scroll = if is_custom {
                inner.on_scroll.take()
            } else {
                None
            };
            (inner.axis, is_custom, on_scroll)
        };
        let _ = axis;
        if is_custom && let Some(ref mut cb) = on_scroll {
            cb(next_cur, window, cx);
        }
        if is_custom {
            runtime.borrow_mut().on_scroll = on_scroll;
        }
    }
}

/// Shared element state handle for [`OverlayScrollbar`].
#[derive(Default)]
struct OverlayScrollbarHandle(Rc<RefCell<OverlayScrollbarRuntime>>);

/// Prepaint payload for [`OverlayScrollbar`].
pub struct OverlayScrollbarPrepaint {
    hitbox: Option<Hitbox>,
    max_f: f32,
    raw_cur: f32,
}

impl std::fmt::Debug for OverlayScrollbarPrepaint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayScrollbarPrepaint")
            .field("has_hitbox", &self.hitbox.is_some())
            .field("max_f", &self.max_f)
            .field("raw_cur", &self.raw_cur)
            .finish()
    }
}

/// Self-contained auto-hiding overlay scrollbar element (vertical or horizontal).
///
/// Tracks scroll offset changes between frames in GPUI element state, manages
/// a 900 ms hide timer internally, and supports mouse hover, track-click jump,
/// and thumb dragging.
pub struct OverlayScrollbar {
    id: ElementId,
    axis: ScrollAxis,
    source: Option<ScrollSource>,
    on_scroll: Option<ScrollSetFn>,
    color: Hsla,
    thumb_width: f32,
    inset_edge: f32,
    inset_along: f32,
    min_thumb: f32,
    always_visible: bool,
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
            source: Some(source),
            on_scroll: None,
            color,
            thumb_width: 6.0,
            inset_edge: 8.0,
            inset_along: 0.0,
            min_thumb: 28.0,
            always_visible: false,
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

    /// Registers a callback invoked with the target scroll offset (in `[0.0, max_offset]`)
    /// when the user clicks or drags a [`Self::custom`] / [`Self::custom_x`] scrollbar.
    pub fn on_scroll(
        mut self,
        on_scroll: impl FnMut(f32, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_scroll = Some(Box::new(on_scroll));
        self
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

    /// Keeps the thumb visible whenever content overflows instead of auto-hiding.
    pub fn always_visible(mut self, always: bool) -> Self {
        self.always_visible = always;
        self
    }

    #[inline]
    fn is_interactive(&self) -> bool {
        match self.source.as_ref() {
            Some(ScrollSource::Scroll(_) | ScrollSource::Uniform(_)) => true,
            Some(ScrollSource::Custom(_)) => self.on_scroll.is_some(),
            None => false,
        }
    }
}

impl Element for OverlayScrollbar {
    type RequestLayoutState = ();
    type PrepaintState = OverlayScrollbarPrepaint;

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
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let (max_f, raw_cur) = self
            .source
            .as_mut()
            .map_or((0.0, 0.0), |source| source.metrics(self.axis));
        let (_, vp_f) = axis_viewport(self.axis, bounds, self.inset_along);
        let has_thumb = compute_thumb_with(vp_f, max_f, raw_cur, self.min_thumb).is_some();
        let hitbox = if has_thumb && self.is_interactive() {
            let track_bounds = track_hit_bounds(
                self.axis,
                bounds,
                self.thumb_width,
                self.inset_edge,
                self.inset_along,
            );
            Some(window.insert_hitbox(track_bounds, HitboxBehavior::Normal))
        } else {
            None
        };
        OverlayScrollbarPrepaint {
            hitbox,
            max_f,
            raw_cur,
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let max_f = prepaint.max_f;
        let raw_cur = prepaint.raw_cur;
        let source = self.source.take();
        let on_scroll = self.on_scroll.take();
        let axis = self.axis;
        let inset_along = self.inset_along;
        let min_thumb = self.min_thumb;
        let always_visible = self.always_visible;
        let current_view = window.current_view();

        let (runtime_rc, should_paint, is_hovered, is_dragging) = window
            .with_optional_element_state::<OverlayScrollbarHandle, _>(
                global_id,
                |prev_state, window| {
                    let handle = prev_state.flatten().unwrap_or_default();
                    let (should_paint, is_hovered, is_dragging) = {
                        let mut inner = handle.0.borrow_mut();
                        inner.source = source;
                        inner.on_scroll = on_scroll;
                        inner.axis = axis;
                        inner.inset_along = inset_along;
                        inner.min_thumb = min_thumb;
                        inner.bounds = bounds;
                        let (should_paint, needs_timer) = inner.auto_hide.step_with_visibility(
                            max_f,
                            raw_cur,
                            always_visible,
                            Instant::now(),
                        );
                        if needs_timer {
                            inner.auto_hide.hide_task = Some(window.spawn(cx, async move |cx| {
                                cx.background_executor().timer(SCROLLBAR_HIDE_DELAY).await;
                                let _ = cx.update(move |_, cx| {
                                    cx.notify(current_view);
                                });
                            }));
                        }
                        (
                            should_paint,
                            inner.auto_hide.is_hovered,
                            inner.auto_hide.is_dragging,
                        )
                    };
                    (
                        (Rc::clone(&handle.0), should_paint, is_hovered, is_dragging),
                        Some(handle),
                    )
                },
            );

        if let Some(hb) = prepaint.hitbox.as_ref() {
            window.set_cursor_style(CursorStyle::Arrow, hb);
            let hb_down = hb.clone();
            let rt_down = Rc::clone(&runtime_rc);
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || ev.button != MouseButton::Left
                    || !hb_down.is_hovered(window)
                {
                    return;
                }
                let (cur_max_f, cur_raw, axis, pos_start, vp_f, min_thumb) = {
                    let mut inner = rt_down.borrow_mut();
                    let axis = inner.axis;
                    let (pos_start, vp_f) = axis_viewport(axis, inner.bounds, inner.inset_along);
                    let min_thumb = inner.min_thumb;
                    let (cur_max_f, cur_raw) = inner.metrics();
                    (cur_max_f, cur_raw, axis, pos_start, vp_f, min_thumb)
                };
                let Some((thumb_off, thumb_len)) =
                    compute_thumb_with(vp_f, cur_max_f, cur_raw, min_thumb)
                else {
                    return;
                };
                let ev_pos = axis_coord(axis, ev.position);
                let thumb_start = pos_start + thumb_off;
                let thumb_end = thumb_start + thumb_len;
                if ev_pos >= thumb_start && ev_pos <= thumb_end {
                    rt_down
                        .borrow_mut()
                        .auto_hide
                        .start_drag(ev_pos - thumb_start);
                } else {
                    let drag_offset = thumb_len * 0.5;
                    rt_down.borrow_mut().auto_hide.start_drag(drag_offset);
                    let next_cur = compute_scroll_from_pointer(
                        ev_pos,
                        pos_start,
                        vp_f,
                        thumb_len,
                        drag_offset,
                        cur_max_f,
                    );
                    OverlayScrollbarRuntime::apply_scroll(&rt_down, next_cur, window, cx);
                }
                cx.notify(current_view);
                cx.stop_propagation();
            });

            let hb_move = hb.clone();
            let rt_move = Rc::clone(&runtime_rc);
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let over = hb_move.is_hovered(window);
                let (was_dragging, was_hovered) = {
                    let inner = rt_move.borrow();
                    (inner.auto_hide.is_dragging, inner.auto_hide.is_hovered)
                };
                if !was_dragging && !was_hovered && !over {
                    return;
                }
                if was_dragging {
                    if !ev.dragging() {
                        rt_move
                            .borrow_mut()
                            .auto_hide
                            .end_drag(over, Instant::now());
                        cx.notify(current_view);
                        return;
                    }
                    let (cur_max_f, axis, pos_start, vp_f, min_thumb, drag_offset) = {
                        let mut inner = rt_move.borrow_mut();
                        let axis = inner.axis;
                        let (pos_start, vp_f) =
                            axis_viewport(axis, inner.bounds, inner.inset_along);
                        let min_thumb = inner.min_thumb;
                        let drag_offset = inner.auto_hide.drag_offset;
                        let (cur_max_f, _) = inner.metrics();
                        (cur_max_f, axis, pos_start, vp_f, min_thumb, drag_offset)
                    };
                    if let Some((_, thumb_len)) =
                        compute_thumb_with(vp_f, cur_max_f, 0.0, min_thumb)
                    {
                        let ev_pos = axis_coord(axis, ev.position);
                        let next_cur = compute_scroll_from_pointer(
                            ev_pos,
                            pos_start,
                            vp_f,
                            thumb_len,
                            drag_offset,
                            cur_max_f,
                        );
                        OverlayScrollbarRuntime::apply_scroll(&rt_move, next_cur, window, cx);
                    }
                    cx.notify(current_view);
                    cx.stop_propagation();
                    return;
                }
                if rt_move
                    .borrow_mut()
                    .auto_hide
                    .set_hovered(over, Instant::now())
                {
                    cx.notify(current_view);
                }
            });

            let hb_up = hb.clone();
            let rt_up = Rc::clone(&runtime_rc);
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                    return;
                }
                let mut inner = rt_up.borrow_mut();
                if !inner.auto_hide.is_dragging {
                    return;
                }
                let over = hb_up.is_hovered(window);
                inner.auto_hide.end_drag(over, Instant::now());
                drop(inner);
                cx.notify(current_view);
                cx.stop_propagation();
            });

            if is_hovered && !is_dragging {
                let rt_exit = Rc::clone(&runtime_rc);
                window.on_mouse_event(move |_ev: &MouseExitEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let mut inner = rt_exit.borrow_mut();
                    if !inner.auto_hide.is_dragging
                        && inner.auto_hide.set_hovered(false, Instant::now())
                    {
                        drop(inner);
                        cx.notify(current_view);
                    }
                });
            }
        }

        if should_paint {
            let paint_color = if is_dragging {
                Hsla {
                    a: (self.color.a * 2.0).clamp(0.45, 0.95),
                    ..self.color
                }
            } else if is_hovered {
                Hsla {
                    a: (self.color.a * 1.5).clamp(0.35, 0.85),
                    ..self.color
                }
            } else {
                self.color
            };
            match self.axis {
                ScrollAxis::Vertical => paint_vertical_scrollbar_thumb_styled(
                    bounds,
                    max_f,
                    raw_cur,
                    paint_color,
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
                    paint_color,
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
    let s = icon_scale();
    let mut builder = PathBuilder::stroke(px(1.4 * s));
    if is_collapsed {
        builder.move_to(point(center.x - px(1.5 * s), center.y - px(3.5 * s)));
        builder.line_to(point(center.x + px(2.0 * s), center.y));
        builder.line_to(point(center.x - px(1.5 * s), center.y + px(3.5 * s)));
    } else {
        builder.move_to(point(center.x - px(3.5 * s), center.y - px(1.5 * s)));
        builder.line_to(point(center.x, center.y + px(2.0 * s)));
        builder.line_to(point(center.x + px(3.5 * s), center.y - px(1.5 * s)));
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

    #[test]
    fn overlay_scrollbar_always_visible_paints_only_when_overflowing() {
        let mut state = OverlayScrollbarState::default();
        let t0 = Instant::now();

        // Overflowing at offset 0 paints immediately without spawning a hide timer.
        assert_eq!(
            state.step_with_visibility(500.0, 0.0, true, t0),
            (true, false)
        );

        // Scrolling keeps it painted without scheduling a timer.
        assert_eq!(
            state.step_with_visibility(500.0, 120.0, true, t0 + Duration::from_millis(50)),
            (true, false)
        );

        // No overflow or non-finite max hides even when always_visible is true.
        assert_eq!(
            state.step_with_visibility(0.2, 0.0, true, t0),
            (false, false)
        );
        assert_eq!(
            state.step_with_visibility(f32::NAN, 0.0, true, t0),
            (false, false)
        );
    }

    #[test]
    fn overlay_scrollbar_state_stays_visible_while_hovered_or_dragged() {
        let mut state = OverlayScrollbarState::default();
        let t0 = Instant::now();
        assert_eq!(state.step(500.0, 0.0, t0), (false, false));

        assert!(state.set_hovered(true, t0 + Duration::from_millis(10)));
        assert_eq!(
            state.step(500.0, 0.0, t0 + Duration::from_secs(5)),
            (true, false)
        );

        state.start_drag(12.0);
        assert!(state.set_hovered(false, t0 + Duration::from_secs(6)));
        assert_eq!(
            state.step(500.0, 0.0, t0 + Duration::from_secs(10)),
            (true, false)
        );

        let release_t = t0 + Duration::from_secs(11);
        state.end_drag(false, release_t);
        assert_eq!(
            state.step(500.0, 0.0, release_t + Duration::from_millis(10)),
            (true, true)
        );
        assert_eq!(
            state.step(500.0, 0.0, release_t + Duration::from_millis(950)),
            (false, false)
        );
    }

    #[test]
    fn compute_scroll_from_pointer_maps_and_clamps() {
        // vp=200, max=600 -> thumb_len=50, max_travel=150.
        assert!(
            (compute_scroll_from_pointer(10.0, 10.0, 200.0, 50.0, 0.0, 600.0) - 0.0).abs() < 0.01
        );
        assert!(
            (compute_scroll_from_pointer(110.0, 10.0, 200.0, 50.0, 25.0, 600.0) - 300.0).abs()
                < 0.01
        );
        assert!(
            (compute_scroll_from_pointer(500.0, 10.0, 200.0, 50.0, 25.0, 600.0) - 600.0).abs()
                < 0.01
        );
        assert!(
            (compute_scroll_from_pointer(f32::NAN, 10.0, 200.0, 50.0, 0.0, 600.0) - 0.0).abs()
                < f32::EPSILON
        );
        // Zero travel (thumb fills viewport) and out-of-range drag_offset clamp safely.
        assert!(
            (compute_scroll_from_pointer(100.0, 10.0, 200.0, 200.0, 10.0, 600.0) - 0.0).abs()
                < f32::EPSILON
        );
        assert!(
            (compute_scroll_from_pointer(10.0, 10.0, 200.0, 50.0, -50.0, 600.0) - 0.0).abs()
                < f32::EPSILON
        );
        assert!(
            (compute_scroll_from_pointer(160.0, 10.0, 200.0, 50.0, 999.0, 600.0) - 400.0).abs()
                < 0.01
        );
    }

    #[test]
    fn overlay_scrollbar_state_resets_drag_and_hover_when_overflow_disappears() {
        let mut state = OverlayScrollbarState::default();
        let t0 = Instant::now();
        assert!(state.set_hovered(true, t0));
        state.start_drag(8.0);
        assert!(state.is_hovered);
        assert!(state.is_dragging);

        // Overflow disappears mid-drag (e.g., collapse or resize).
        assert_eq!(
            state.step(0.0, 0.0, t0 + Duration::from_millis(16)),
            (false, false)
        );
        assert!(!state.is_hovered);
        assert!(!state.is_dragging);
    }

    #[test]
    fn track_hit_bounds_respects_insets_and_clamps_small_bounds() {
        let vp = Bounds::new(point(px(10.0), px(20.0)), size(px(300.0), px(400.0)));
        let v_hit = track_hit_bounds(ScrollAxis::Vertical, vp, 6.0, 8.0, 12.0);
        assert_eq!(v_hit.left(), px(298.0));
        assert_eq!(v_hit.right(), px(310.0));
        assert_eq!(v_hit.top(), px(32.0));
        assert_eq!(v_hit.bottom(), px(408.0));

        let h_hit = track_hit_bounds(ScrollAxis::Horizontal, vp, 4.0, 6.0, 10.0);
        assert_eq!(h_hit.left(), px(20.0));
        assert_eq!(h_hit.right(), px(300.0));
        assert_eq!(h_hit.top(), px(410.0));
        assert_eq!(h_hit.bottom(), px(420.0));

        // Tiny bounds with huge insets must clamp without inverted corners.
        let tiny = Bounds::new(point(px(0.0), px(0.0)), size(px(8.0), px(8.0)));
        let clamped = track_hit_bounds(ScrollAxis::Vertical, tiny, 6.0, 20.0, 30.0);
        assert!(clamped.left() <= clamped.right());
        assert!(clamped.top() <= clamped.bottom());
    }
}
