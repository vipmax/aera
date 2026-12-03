use gpui::{Pixels, ScrollHandle, SharedString, point, px};

pub const MERMAID_MIN_ZOOM: f32 = 0.25;
pub const MERMAID_MAX_ZOOM: f32 = 4.0;
pub const MERMAID_ZOOM_STEP: f32 = 1.25;
pub const MERMAID_ZOOM_SNAP_CLICK: f32 = 0.05;
pub const MERMAID_ZOOM_SNAP_GESTURE: f32 = 0.02;

/// Vertical zoom anchor metrics computed in logical CSS pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchoredZoomY {
    /// Normalized `[0.0, 1.0]` vertical coordinate within the diagram image under the cursor.
    pub norm_y: f32,
    /// Diagram image height before the zoom step.
    pub old_img_h: f32,
    /// Diagram image height after the zoom step.
    pub new_img_h: f32,
    /// Downward shift (`norm_y * (new_img_h - old_img_h)`) of the anchored point in document space.
    pub delta_y: f32,
}

/// Clamps `zoom` to the valid Mermaid zoom range, falling back to `1.0` for non-finite inputs.
#[inline]
pub fn sanitize_mermaid_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(MERMAID_MIN_ZOOM, MERMAID_MAX_ZOOM)
    } else {
        1.0
    }
}

/// Converts a Mermaid zoom scale factor to a display percentage clamped to `[25, 400]`.
#[inline]
pub fn mermaid_zoom_percent(zoom: f32) -> u32 {
    let pct = (sanitize_mermaid_zoom(zoom) * 100.0).round();
    if pct.is_finite() {
        pct.clamp(25.0, 400.0) as u32
    } else {
        100
    }
}

/// Formats a clamped zoom percentage as a [`SharedString`] without allocating for common zoom presets.
#[inline]
pub fn mermaid_zoom_label(pct: u32) -> SharedString {
    match pct {
        25 => SharedString::new_static("25%"),
        32 => SharedString::new_static("32%"),
        41 => SharedString::new_static("41%"),
        51 => SharedString::new_static("51%"),
        64 => SharedString::new_static("64%"),
        80 => SharedString::new_static("80%"),
        100 => SharedString::new_static("100%"),
        125 => SharedString::new_static("125%"),
        156 => SharedString::new_static("156%"),
        195 => SharedString::new_static("195%"),
        244 => SharedString::new_static("244%"),
        305 => SharedString::new_static("305%"),
        381 => SharedString::new_static("381%"),
        400 => SharedString::new_static("400%"),
        _ => SharedString::from(format!("{pct}%")),
    }
}

/// Applies a multiplicative `factor` to `current`, snapping back to `1.0` only when returning
/// from a zoomed state (`|current - 1.0| > 0.001`) so small trackpad pinches starting from `1.0`
/// are never swallowed by a sticky deadzone.
#[inline]
pub fn step_mermaid_zoom(current: f32, factor: f32, snap_threshold: f32) -> f32 {
    let cur = sanitize_mermaid_zoom(current);
    if !factor.is_finite() || factor <= 0.0 {
        return cur;
    }
    let mut next = (cur * factor).clamp(MERMAID_MIN_ZOOM, MERMAID_MAX_ZOOM);
    if snap_threshold > 0.0 && (cur - 1.0).abs() > 0.001 {
        let crossed = (cur < 1.0 && next > 1.0) || (cur > 1.0 && next < 1.0);
        if (next - 1.0).abs() <= snap_threshold || (crossed && snap_threshold >= 0.05) {
            next = 1.0;
        }
    }
    next
}

/// Computes a multiplicative zoom factor from a GPUI [`gpui::PinchEvent::delta`].
#[inline]
pub fn zoom_factor_from_pinch(delta: f32) -> Option<f32> {
    if !delta.is_finite() || delta.abs() < 0.0005 {
        return None;
    }
    Some((1.0 + delta).clamp(0.5, 2.0))
}

/// Computes a multiplicative zoom factor from a vertical pixel scroll delta (`Cmd/Ctrl + Scroll`).
#[inline]
pub fn zoom_factor_from_scroll_pixels(delta_y: f32) -> Option<f32> {
    if !delta_y.is_finite() || delta_y.abs() < 0.01 {
        return None;
    }
    Some(1.0035_f32.powf(delta_y).clamp(0.5, 2.0))
}

/// Pure horizontal zoom-anchor solver.
///
/// Computes the next `ScrollHandle::offset().x` (in `[-new_max_x, 0.0]`) so that the diagram
/// point under `anchor_window_x` remains horizontally stationary across `old_zoom -> new_zoom`.
/// Handles centered narrow diagrams (`old_content_w <= vp_w`), overflowing scrolled diagrams,
/// symmetric wrapper padding (`pad_x`), and narrow <-> wide transitions before `prepaint`.
#[allow(clippy::too_many_arguments)]
pub fn solve_anchored_scroll_x_for_zoom(
    vp_left: f32,
    vp_w: f32,
    cur_offset_x: f32,
    anchor_window_x: f32,
    base_w: f32,
    pad_x: f32,
    old_zoom: f32,
    new_zoom: f32,
) -> Option<f32> {
    if !vp_left.is_finite()
        || !vp_w.is_finite()
        || !cur_offset_x.is_finite()
        || !anchor_window_x.is_finite()
        || !base_w.is_finite()
        || !pad_x.is_finite()
        || !old_zoom.is_finite()
        || !new_zoom.is_finite()
    {
        return None;
    }
    if vp_w <= 1.0 || base_w <= 0.0 || pad_x < 0.0 || old_zoom <= 0.0 || new_zoom <= 0.0 {
        return None;
    }
    if (new_zoom - old_zoom).abs() <= f32::EPSILON {
        return None;
    }

    let old_img_w = (base_w * old_zoom).max(1.0);
    let new_img_w = (base_w * new_zoom).max(1.0);
    let pad_total = 2.0 * pad_x;
    let old_content_w = old_img_w + pad_total;
    let new_content_w = new_img_w + pad_total;
    let new_max_x = (new_content_w - vp_w).max(0.0);
    if new_max_x <= 0.0 {
        return Some(0.0);
    }

    let old_max_x = (old_content_w - vp_w).max(0.0);
    let old_child_left_in_vp = if old_max_x <= 0.0 {
        (vp_w - old_content_w) * 0.5
    } else {
        cur_offset_x.clamp(-old_max_x, 0.0)
    };
    let old_img_left_in_vp = old_child_left_in_vp + pad_x;

    let cursor_in_vp = (anchor_window_x - vp_left).clamp(0.0, vp_w);
    let norm_x = ((cursor_in_vp - old_img_left_in_vp) / old_img_w).clamp(0.0, 1.0);
    let desired_offset_x = cursor_in_vp - pad_x - norm_x * new_img_w;
    let clamped = desired_offset_x.clamp(-new_max_x, 0.0);
    clamped.is_finite().then_some(clamped)
}

/// Computes the anchored vertical point and document-space shift for a diagram zoom step.
pub fn solve_anchored_y_for_zoom(
    img_top_window_y: f32,
    anchor_window_y: f32,
    base_h: f32,
    old_zoom: f32,
    new_zoom: f32,
) -> Option<AnchoredZoomY> {
    if !img_top_window_y.is_finite()
        || !anchor_window_y.is_finite()
        || !base_h.is_finite()
        || !old_zoom.is_finite()
        || !new_zoom.is_finite()
    {
        return None;
    }
    if base_h <= 0.0 || old_zoom <= 0.0 || new_zoom <= 0.0 {
        return None;
    }
    if (new_zoom - old_zoom).abs() <= f32::EPSILON {
        return None;
    }

    let old_img_h = (base_h * old_zoom).max(1.0);
    let new_img_h = (base_h * new_zoom).max(1.0);
    let norm_y = ((anchor_window_y - img_top_window_y) / old_img_h).clamp(0.0, 1.0);
    let delta_y = norm_y * (new_img_h - old_img_h);
    delta_y.is_finite().then_some(AnchoredZoomY {
        norm_y,
        old_img_h,
        new_img_h,
        delta_y,
    })
}

/// Computes an updated horizontal scroll offset keeping the diagram point under `anchor_window_x`
/// stationary across `old_zoom -> new_zoom`.
pub fn anchored_scroll_offset_x_for_zoom(
    scroll_handle: &ScrollHandle,
    anchor_window_x: Pixels,
    base_w: f32,
    pad_x: f32,
    old_zoom: f32,
    new_zoom: f32,
) -> Option<Pixels> {
    let bounds = scroll_handle.bounds();
    solve_anchored_scroll_x_for_zoom(
        f32::from(bounds.left()),
        f32::from(bounds.size.width),
        f32::from(scroll_handle.offset().x),
        f32::from(anchor_window_x),
        base_w,
        pad_x,
        old_zoom,
        new_zoom,
    )
    .map(px)
}

/// Applies [`anchored_scroll_offset_x_for_zoom`] to `scroll_handle` if applicable.
pub fn apply_anchored_scroll_x_for_zoom(
    scroll_handle: &ScrollHandle,
    anchor_window_x: Option<Pixels>,
    base_w: f32,
    pad_x: f32,
    old_zoom: f32,
    new_zoom: f32,
) {
    let Some(anchor_x) = anchor_window_x else {
        return;
    };
    if let Some(next_x) = anchored_scroll_offset_x_for_zoom(
        scroll_handle,
        anchor_x,
        base_w,
        pad_x,
        old_zoom,
        new_zoom,
    ) {
        let cur_y = scroll_handle.offset().y;
        scroll_handle.set_offset(point(next_x, cur_y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pinch_starting_from_1_0_does_not_stick_at_1_0() {
        let z1 = step_mermaid_zoom(1.0, 1.015, MERMAID_ZOOM_SNAP_GESTURE);
        assert!(
            (z1 - 1.015).abs() < 0.0001,
            "expected smooth move off 1.0, got {z1}"
        );
        let z2 = step_mermaid_zoom(1.0, 0.985, MERMAID_ZOOM_SNAP_GESTURE);
        assert!(
            (z2 - 0.985).abs() < 0.0001,
            "expected smooth zoom out from 1.0, got {z2}"
        );

        // Returning from zoomed state snaps cleanly into 1.0.
        let snapped = step_mermaid_zoom(1.25, 0.805, MERMAID_ZOOM_SNAP_GESTURE);
        assert!(
            (snapped - 1.0).abs() < f32::EPSILON,
            "expected snap to 1.0, got {snapped}"
        );
    }

    #[test]
    fn zoom_factors_guard_nan_tiny_and_extreme_deltas() {
        assert_eq!(zoom_factor_from_pinch(f32::NAN), None);
        assert_eq!(zoom_factor_from_pinch(0.0001), None);
        assert_eq!(zoom_factor_from_pinch(0.2), Some(1.2));
        assert_eq!(zoom_factor_from_pinch(5.0), Some(2.0));
        assert_eq!(zoom_factor_from_pinch(-0.9), Some(0.5));

        assert_eq!(zoom_factor_from_scroll_pixels(f32::INFINITY), None);
        assert_eq!(zoom_factor_from_scroll_pixels(0.001), None);
        assert!(zoom_factor_from_scroll_pixels(100.0).is_some_and(|f| f > 1.3 && f < 1.6));
        assert_eq!(zoom_factor_from_scroll_pixels(10_000.0), Some(2.0));
        assert_eq!(zoom_factor_from_scroll_pixels(-10_000.0), Some(0.5));
    }

    #[test]
    fn sanitize_and_percent_handle_non_finite_and_bounds() {
        assert_eq!(sanitize_mermaid_zoom(f32::NAN), 1.0);
        assert_eq!(sanitize_mermaid_zoom(0.01), MERMAID_MIN_ZOOM);
        assert_eq!(sanitize_mermaid_zoom(99.0), MERMAID_MAX_ZOOM);
        assert_eq!(mermaid_zoom_percent(f32::NAN), 100);
        assert_eq!(mermaid_zoom_percent(0.25), 25);
        assert_eq!(mermaid_zoom_percent(4.0), 400);
        assert_eq!(mermaid_zoom_label(100), "100%");
        assert_eq!(mermaid_zoom_label(137), "137%");
    }

    #[test]
    fn anchored_x_scrolls_rightward_when_zooming_in_centered_diagram_on_right_side() {
        // vp_w = 800, base_w = 400, pad_x = 12 => centered at offset 0: img spans [200, 600] in vp.
        // Cursor at 560 (norm_x = 0.90). Zoom 1.0 -> 2.5 => img_w = 1000, new_max_x = 224.
        let next = solve_anchored_scroll_x_for_zoom(
            100.0,
            800.0,
            0.0,
            100.0 + 560.0,
            400.0,
            12.0,
            1.0,
            2.5,
        )
        .expect("offset");
        assert_eq!(next, -224.0);

        // Cursor at 440 (norm_x = 0.60). Zoom 1.0 -> 2.2 => img_w = 880, new_max_x = 104.
        // desired = 440 - 12 - 0.60 * 880 = -100.0 (exact inside [-104, 0]).
        let next_exact = solve_anchored_scroll_x_for_zoom(
            100.0,
            800.0,
            0.0,
            100.0 + 440.0,
            400.0,
            12.0,
            1.0,
            2.2,
        )
        .expect("offset");
        assert!((next_exact - (-100.0)).abs() < 0.01, "got {next_exact}");
        let visual_x = next_exact + 12.0 + 0.60 * 880.0;
        assert!((visual_x - 440.0).abs() < 0.01);

        // Cursor near left side (220, norm_x = 0.05) stays clamped at left edge 0.0 while expanding right.
        let next_left = solve_anchored_scroll_x_for_zoom(
            100.0,
            800.0,
            0.0,
            100.0 + 220.0,
            400.0,
            12.0,
            1.0,
            2.2,
        )
        .expect("offset");
        assert_eq!(next_left, 0.0);
    }

    #[test]
    fn anchored_x_handles_centered_middle_overflow_and_rapid_steps_without_prepaint() {
        // Cursor in the exact middle of viewport (400) on centered diagram -> middle stays at 400.
        let mut offset = 0.0;
        let mut zoom = 1.0;
        for next_zoom in [1.25, 1.6, 2.0, 2.5, 2.0, 1.4] {
            offset = solve_anchored_scroll_x_for_zoom(
                50.0,
                800.0,
                offset,
                50.0 + 400.0,
                500.0,
                12.0,
                zoom,
                next_zoom,
            )
            .expect("step offset");
            zoom = next_zoom;
            let content_w = 500.0 * zoom + 24.0;
            let max_x = (content_w - 800.0).max(0.0);
            if max_x > 0.0 {
                assert!(
                    (offset - (-max_x * 0.5)).abs() < 0.05,
                    "center zoom must split overflow evenly at zoom {zoom}: offset={offset}, max_x={max_x}"
                );
            } else {
                assert_eq!(offset, 0.0);
            }
        }
    }

    #[test]
    fn anchored_x_and_y_preserve_exact_point_when_already_overflowing() {
        // Wide scrolled diagram: vp_w = 600, base_w = 1000, pad_x = 12, offset = -200, cursor_in_vp = 500.
        let next_x =
            solve_anchored_scroll_x_for_zoom(0.0, 600.0, -200.0, 500.0, 1000.0, 12.0, 1.0, 0.8)
                .expect("offset");
        // old_img_left = -200 + 12 = -188; norm_x = (500 - (-188)) / 1000 = 0.688
        // desired = 500 - 12 - 0.688 * 800 = -62.4
        assert!((next_x - (-62.4)).abs() < 0.01, "got {next_x}");

        let y = solve_anchored_y_for_zoom(100.0, 400.0, 400.0, 1.0, 1.5).expect("y anchor");
        assert!((y.norm_y - 0.75).abs() < 0.001);
        assert!((y.delta_y - 150.0).abs() < 0.01);

        // Non-finite and invalid inputs return None.
        assert_eq!(
            solve_anchored_scroll_x_for_zoom(f32::NAN, 800.0, 0.0, 100.0, 400.0, 12.0, 1.0, 1.5),
            None
        );
        assert_eq!(
            solve_anchored_scroll_x_for_zoom(0.0, 0.0, 0.0, 100.0, 400.0, 12.0, 1.0, 1.5),
            None
        );
        assert_eq!(
            solve_anchored_y_for_zoom(f32::NAN, 100.0, 200.0, 1.0, 1.5),
            None
        );
        assert_eq!(solve_anchored_y_for_zoom(0.0, 100.0, 0.0, 1.0, 1.5), None);
    }
}
