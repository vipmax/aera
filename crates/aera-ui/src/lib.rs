//! Shared GPUI primitives used across Aera panels and components.

use aera_text::clamp_finite_f32;
use gpui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, Font, Hsla, IntoElement, PathBuilder, Pixels,
    Point, ScrollHandle, Styled as _, UniformListScrollHandle, Window, canvas, font, point, px,
    quad, size, transparent_black,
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

/// Computes `(top_offset, thumb_height)` for a vertical overlay scrollbar,
/// guarding against non-finite values, tiny viewports, and zero scroll range.
pub fn compute_vertical_thumb(vp_f: f32, max_f: f32, raw_cur: f32) -> Option<(f32, f32)> {
    if !vp_f.is_finite() || !max_f.is_finite() || max_f <= 0.5 || vp_f <= 16.0 {
        return None;
    }
    let cur_f = clamp_finite_f32(raw_cur, 0.0, max_f);
    let min_thumb = 28.0_f32.min(vp_f);
    let thumb_h = clamp_finite_f32(vp_f * (vp_f / (max_f + vp_f)), min_thumb, vp_f);
    let max_travel = (vp_f - thumb_h).max(0.0);
    let top_off = clamp_finite_f32(cur_f / max_f, 0.0, 1.0) * max_travel;
    Some((top_off, thumb_h))
}

/// Paints a vertical overlay scrollbar thumb into `window` for a container with `bounds`.
pub fn paint_vertical_scrollbar_thumb(
    bounds: Bounds<Pixels>,
    max_f: f32,
    raw_cur: f32,
    color: Hsla,
    window: &mut Window,
) {
    let vp_f = f32::from(bounds.size.height);
    let Some((top_off, thumb_h)) = compute_vertical_thumb(vp_f, max_f, raw_cur) else {
        return;
    };
    let thumb_bounds = Bounds::new(
        point(bounds.right() - px(8.0), bounds.top() + px(top_off)),
        size(px(6.0), px(thumb_h)),
    );
    window.paint_quad(quad(
        thumb_bounds,
        Corners::all(px(3.0)),
        color,
        Edges::default(),
        transparent_black(),
        BorderStyle::default(),
    ));
}

/// Renders a vertical overlay scrollbar bound to a [`ScrollHandle`].
pub fn render_scroll_overlay(handle: ScrollHandle, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let max_f = f32::from(handle.max_offset().y);
            let raw_cur = -f32::from(handle.offset().y);
            paint_vertical_scrollbar_thumb(bounds, max_f, raw_cur, color, window);
        },
    )
    .absolute()
    .inset_0()
}

/// Renders a vertical overlay scrollbar bound to a [`UniformListScrollHandle`].
pub fn render_uniform_scrollbar_overlay(
    handle: UniformListScrollHandle,
    color: Hsla,
) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let base = &handle.0.borrow().base_handle;
            let max_f = f32::from(base.max_offset().y);
            let raw_cur = -f32::from(base.offset().y);
            paint_vertical_scrollbar_thumb(bounds, max_f, raw_cur, color, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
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
}
