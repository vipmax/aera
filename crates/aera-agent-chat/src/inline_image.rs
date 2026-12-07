//! Inline image attachments: zoom math, zoom pill/container rendering, and PNG normalization.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Context, CursorStyle, FontWeight, Image, ImageFormat, MouseButton, PinchEvent,
    ScrollDelta, ScrollEvent, SharedString, Window, div, img, prelude::*, px, rgb, rgba,
};
#[cfg(test)]
use gpui::{Bounds, Pixels};

use crate::theme::ChatTheme;

pub const INLINE_IMAGE_MARKER: char = '\u{FFFC}';
pub const INLINE_IMAGE_MAX_W: f32 = 440.0;
pub const INLINE_IMAGE_MAX_H: f32 = 280.0;
pub const INLINE_IMAGE_FALLBACK_SIZE: (u32, u32) = (440, 248);
/// Anthropic / Zed pixel bound per dimension before upstream encoding.
pub const INLINE_IMAGE_MAX_DIM: u32 = 1568;
/// Hard cap on binary image payload size (5 MiB), matching Zed.
pub const INLINE_IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;
const MAX_IMAGE_DOWNSCALE_PASSES: usize = 8;

pub const INLINE_ZOOM_STEP: f32 = 1.25;
pub const INLINE_ZOOM_MIN: f32 = 0.5;
pub const INLINE_ZOOM_MAX: f32 = 4.0;
pub const INLINE_ZOOM_SNAP_CLICK: f32 = 0.08;
pub const INLINE_ZOOM_SNAP_GESTURE: f32 = 0.035;
const INLINE_ZOOM_MIN_PX: f32 = 48.0;
pub const INLINE_ZOOM_PILL_HIDE_DELAY: Duration = Duration::from_secs(1);

#[inline]
pub(crate) fn sanitized_inline_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    let clamped = zoom.clamp(INLINE_ZOOM_MIN, INLINE_ZOOM_MAX);
    if (clamped - 1.0).abs() < 0.005 {
        1.0
    } else {
        clamped
    }
}

#[inline]
pub(crate) fn persisted_inline_zoom(zoom: f32) -> Option<f32> {
    if !zoom.is_finite() {
        return None;
    }
    let clamped = zoom.clamp(INLINE_ZOOM_MIN, INLINE_ZOOM_MAX);
    ((clamped - 1.0).abs() >= 0.005).then_some(clamped)
}

#[derive(Default)]
pub(crate) struct ZoomPillTimer {
    active: Option<(u64, gpui::Task<()>)>,
}

impl ZoomPillTimer {
    pub(crate) fn is_visible(&self, id: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|(active_id, _)| *active_id == id)
    }

    pub(crate) fn clear(&mut self) {
        self.active = None;
    }

    pub(crate) fn clear_for(&mut self, id: u64) -> bool {
        if self.is_visible(id) {
            self.active = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn flash<T: 'static>(
        &mut self,
        id: u64,
        cx: &mut Context<T>,
        get_timer: fn(&mut T) -> &mut Self,
    ) {
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(INLINE_ZOOM_PILL_HIDE_DELAY)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if get_timer(this).clear_for(id) {
                    cx.notify();
                }
            });
        });
        self.active = Some((id, task));
    }
}

#[derive(Clone, Debug)]
pub struct NormalizedInlineImage {
    pub bytes: Vec<u8>,
    pub mime_type: SharedString,
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
}

pub fn fit_inline_image_size(width: u32, height: u32) -> (f32, f32) {
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    let scale = (INLINE_IMAGE_MAX_W / w)
        .min(INLINE_IMAGE_MAX_H / h)
        .min(1.0);
    ((w * scale).round(), (h * scale).round())
}

pub fn compute_inline_zoom_bounds(
    base_w: f32,
    base_h: f32,
    _nat_w: u32,
    nat_h: u32,
    avail_w: Option<f32>,
) -> (f32, f32) {
    let bw = base_w.max(1.0);
    let bh = base_h.max(1.0);
    let min_dim = bw.min(bh);
    let min_zoom = INLINE_ZOOM_MIN.max((INLINE_ZOOM_MIN_PX / min_dim).min(1.0));
    let max_w_zoom = avail_w
        .filter(|w| w.is_finite() && *w > 1.0)
        .map_or(3.5, |aw| (aw.max(120.0) / bw).max(1.0));
    let max_h_px = (nat_h.max(1) as f32 * 2.5).clamp(640.0, 1400.0);
    let max_h_zoom = (max_h_px / bh).max(1.0);
    let max_zoom = max_w_zoom.min(max_h_zoom).clamp(1.0, INLINE_ZOOM_MAX);
    (min_zoom, max_zoom)
}

#[allow(clippy::too_many_arguments)]
pub fn step_inline_zoom(
    current: f32,
    factor: f32,
    base_w: f32,
    base_h: f32,
    nat_w: u32,
    nat_h: u32,
    avail_w: Option<f32>,
    snap_threshold: f32,
) -> f32 {
    if !factor.is_finite() || factor <= 0.0 {
        return current;
    }
    let (min_z, max_z) = compute_inline_zoom_bounds(base_w, base_h, nat_w, nat_h, avail_w);
    let cur = if current.is_finite() {
        current.clamp(min_z, max_z)
    } else {
        1.0
    };
    let mut next = (cur * factor).clamp(min_z, max_z);
    if snap_threshold > 0.0 && (cur - 1.0).abs() > 0.001 {
        let crossed = (cur < 1.0 && next > 1.0) || (cur > 1.0 && next < 1.0);
        if (next - 1.0).abs() <= snap_threshold || (crossed && snap_threshold >= 0.05) {
            next = 1.0;
        }
    }
    next
}

pub fn scaled_inline_image_size(
    nat_w: u32,
    nat_h: u32,
    zoom: f32,
    avail_w: Option<f32>,
) -> (f32, f32) {
    let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
    let (min_z, max_z) = compute_inline_zoom_bounds(base_w, base_h, nat_w, nat_h, avail_w);
    let z = if zoom.is_finite() {
        zoom.clamp(min_z, max_z)
    } else {
        1.0
    };
    let aspect = (base_w / base_h.max(1.0)).max(0.01);
    let mut disp_w = (base_w * z).round().max(1.0);
    let mut disp_h = (base_h * z).round().max(1.0);
    if let Some(aw) = avail_w.filter(|w| w.is_finite() && *w > 1.0)
        && disp_w > aw
    {
        disp_w = aw.floor().max(1.0);
        disp_h = (disp_w / aspect).round().max(1.0);
    }
    (disp_w, disp_h)
}

pub fn inline_zoom_factor_from_scroll(ev: &ScrollEvent) -> Option<f32> {
    if !ev.modifiers.platform && !ev.modifiers.control {
        return None;
    }
    let dy = match ev.delta {
        ScrollDelta::Lines(delta) => delta.y * 36.0,
        ScrollDelta::Pixels(delta) => f32::from(delta.y),
    };
    if dy.abs() < 0.01 {
        return None;
    }
    Some(1.0035_f32.powf(dy).clamp(0.5, 2.0))
}

pub fn inline_zoom_factor_from_pinch(ev: &PinchEvent) -> Option<f32> {
    if ev.delta.abs() < 0.0005 {
        return None;
    }
    Some((1.0 + ev.delta).clamp(0.5, 2.0))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_inline_image_zoom_pill(
    id_prefix: &'static str,
    target_id: u64,
    show_pill: bool,
    zoom: f32,
    can_zoom_out: bool,
    can_zoom_in: bool,
    theme: &ChatTheme,
    on_zoom_out: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_reset: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_zoom_in: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let pct = (zoom * 100.0).round() as u32;
    let hover_btn = rgba(0xFFFFFF26);
    let disabled_fg = rgba(0xFFFFFF59);
    let fg = rgb(0xFFFFFF);

    let (out_prefix, reset_prefix, in_prefix) = match id_prefix {
        "chat-img-zoom-pill" => (
            "chat-img-zoom-out",
            "chat-img-zoom-reset",
            "chat-img-zoom-in",
        ),
        _ => (
            "prompt-img-zoom-out",
            "prompt-img-zoom-reset",
            "prompt-img-zoom-in",
        ),
    };

    let pill = div()
        .id((id_prefix, target_id))
        .block_mouse_except_scroll()
        .absolute()
        .bottom(px(6.))
        .right(px(6.))
        .h(px(22.))
        .px(px(2.))
        .rounded(px(6.))
        .bg(theme.overlay_scrim)
        .items_center()
        .gap(px(1.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation());

    let pill = if show_pill {
        pill.flex().opacity(1.0)
    } else {
        pill.flex().opacity(0.0).hover(|s| s.opacity(1.0))
    };

    pill.child(
        div()
            .id((out_prefix, target_id))
            .w(px(18.))
            .h(px(18.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if can_zoom_out { fg } else { disabled_fg })
            .when(can_zoom_out, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(hover_btn))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |ev, win, cx| {
                        cx.stop_propagation();
                        on_zoom_out(ev, win, cx);
                    })
            })
            .child("−"),
    )
    .child(
        div()
            .id((reset_prefix, target_id))
            .h(px(18.))
            .px(px(4.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .cursor(CursorStyle::PointingHand)
            .hover(move |s| s.bg(hover_btn))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |ev, win, cx| {
                cx.stop_propagation();
                on_reset(ev, win, cx);
            })
            .child(format!("{pct}%")),
    )
    .child(
        div()
            .id((in_prefix, target_id))
            .w(px(18.))
            .h(px(18.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if can_zoom_in { fg } else { disabled_fg })
            .when(can_zoom_in, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(hover_btn))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |ev, win, cx| {
                        cx.stop_propagation();
                        on_zoom_in(ev, win, cx);
                    })
            })
            .child("+"),
    )
}

#[cfg(test)]
thread_local! {
    static TEST_RECORDED_IMAGE_BOUNDS: std::cell::RefCell<Vec<Bounds<Pixels>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn clear_recorded_image_bounds() {
    TEST_RECORDED_IMAGE_BOUNDS.with(|b| b.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn take_recorded_image_bounds() -> Vec<Bounds<Pixels>> {
    TEST_RECORDED_IMAGE_BOUNDS.with(|b| std::mem::take(&mut *b.borrow_mut()))
}

pub(crate) fn build_inline_image_container(
    image: Arc<Image>,
    disp_w: f32,
    disp_h: f32,
) -> gpui::Div {
    let aspect = (disp_w / disp_h.max(1.0)).max(0.01);
    let container = div()
        .relative()
        .w(px(disp_w))
        .max_w_full()
        .aspect_ratio(aspect)
        .rounded(px(8.))
        .overflow_hidden()
        .child(img(image).size_full().object_fit(gpui::ObjectFit::Contain));
    #[cfg(test)]
    let container = container.child(
        gpui::canvas(
            |_, _, _| {},
            |bounds, (), _, _| {
                TEST_RECORDED_IMAGE_BOUNDS.with(|b| b.borrow_mut().push(bounds));
            },
        )
        .absolute()
        .inset_0(),
    );
    container
}

#[derive(Clone, Debug)]
pub struct InlineImage {
    pub id: u64,
    pub bytes: Arc<[u8]>,
    pub mime_type: SharedString,
    pub gpui_image: Arc<Image>,
    pub width: u16,
    pub height: u16,
    pub zoom: f32,
}

pub(crate) fn image_spec_from_path(path: &Path) -> Option<(&'static str, ImageFormat)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(("image/png", ImageFormat::Png)),
        "jpg" | "jpeg" => Some(("image/jpeg", ImageFormat::Jpeg)),
        "webp" => Some(("image/webp", ImageFormat::Webp)),
        "gif" => Some(("image/gif", ImageFormat::Gif)),
        _ => None,
    }
}

pub(crate) fn canonical_mime_for_format(format: ImageFormat, fallback: &str) -> SharedString {
    match format {
        ImageFormat::Png => SharedString::new_static("image/png"),
        ImageFormat::Jpeg => SharedString::new_static("image/jpeg"),
        ImageFormat::Webp => SharedString::new_static("image/webp"),
        ImageFormat::Gif => SharedString::new_static("image/gif"),
        ImageFormat::Svg => SharedString::new_static("image/svg+xml"),
        _ => fallback.to_string().into(),
    }
}

fn encode_png_bytes(img: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

pub fn normalize_inline_image(
    bytes: Vec<u8>,
    mime_type: &str,
    format: ImageFormat,
) -> Option<NormalizedInlineImage> {
    normalize_inline_image_with_limit(
        bytes,
        mime_type,
        format,
        INLINE_IMAGE_MAX_DIM,
        INLINE_IMAGE_MAX_BYTES,
    )
}

fn normalize_inline_image_with_limit(
    bytes: Vec<u8>,
    mime_type: &str,
    format: ImageFormat,
    max_dim: u32,
    max_bytes: usize,
) -> Option<NormalizedInlineImage> {
    if bytes.is_empty() {
        return None;
    }

    if let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
        && w <= max_dim
        && h <= max_dim
        && bytes.len() <= max_bytes
    {
        return Some(NormalizedInlineImage {
            bytes,
            mime_type: canonical_mime_for_format(format, mime_type),
            format,
            width: w.max(1),
            height: h.max(1),
        });
    }

    let Ok(decoded) = image::load_from_memory(&bytes) else {
        if bytes.len() <= max_bytes && matches!(format, ImageFormat::Gif | ImageFormat::Svg) {
            return Some(NormalizedInlineImage {
                bytes,
                mime_type: canonical_mime_for_format(format, mime_type),
                format,
                width: INLINE_IMAGE_FALLBACK_SIZE.0,
                height: INLINE_IMAGE_FALLBACK_SIZE.1,
            });
        }
        return None;
    };

    let mut processed = if decoded.width() > max_dim || decoded.height() > max_dim {
        decoded.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };

    let mut encoded_png = encode_png_bytes(&processed)?;
    for _pass in 0..MAX_IMAGE_DOWNSCALE_PASSES {
        if encoded_png.len() <= max_bytes {
            break;
        }
        let width = processed.width();
        let height = processed.height();
        if width <= 1 || height <= 1 {
            break;
        }
        let new_width = (width.saturating_mul(85).saturating_add(50) / 100).max(1);
        let new_height = (height.saturating_mul(85).saturating_add(50) / 100).max(1);
        processed = processed.resize(new_width, new_height, image::imageops::FilterType::Triangle);
        encoded_png = encode_png_bytes(&processed)?;
    }

    if encoded_png.len() > max_bytes {
        return None;
    }

    Some(NormalizedInlineImage {
        bytes: encoded_png,
        mime_type: SharedString::new_static("image/png"),
        format: ImageFormat::Png,
        width: processed.width().max(1),
        height: processed.height().max(1),
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        INLINE_IMAGE_FALLBACK_SIZE, INLINE_IMAGE_MAX_DIM, INLINE_IMAGE_MAX_H, INLINE_IMAGE_MAX_W,
        INLINE_ZOOM_SNAP_CLICK, INLINE_ZOOM_SNAP_GESTURE, INLINE_ZOOM_STEP,
        canonical_mime_for_format, compute_inline_zoom_bounds, fit_inline_image_size,
        image_spec_from_path, inline_zoom_factor_from_pinch, inline_zoom_factor_from_scroll,
        normalize_inline_image, normalize_inline_image_with_limit, scaled_inline_image_size,
        step_inline_zoom,
    };
    use gpui::{
        ImageFormat, Modifiers, PinchEvent, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase,
        point, px,
    };

    #[allow(clippy::many_single_char_names)]
    fn encode_test_png(w: u32, h: u32, noisy: bool) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            if noisy {
                let r = ((x.wrapping_mul(73) ^ y.wrapping_mul(151)) & 0xFF) as u8;
                let g = ((x.wrapping_mul(197) ^ y.wrapping_mul(37)) & 0xFF) as u8;
                let b = ((x.wrapping_mul(29) ^ y.wrapping_mul(211)) & 0xFF) as u8;
                image::Rgba([r, g, b, 255])
            } else {
                image::Rgba([255, 199, 153, 255])
            }
        });
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode test png");
        out
    }

    fn encode_test_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([120, 180, 240]));
        let mut out = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut out),
            image::ImageFormat::Jpeg,
        )
        .expect("encode test jpeg");
        out
    }

    #[test]
    fn fit_inline_image_size_preserves_aspect_and_caps_bounds() {
        assert_eq!(fit_inline_image_size(200, 100), (200.0, 100.0));
        assert_eq!(fit_inline_image_size(880, 140), (INLINE_IMAGE_MAX_W, 70.0));
        assert_eq!(
            fit_inline_image_size(560, 560),
            (INLINE_IMAGE_MAX_H, INLINE_IMAGE_MAX_H)
        );
        assert_eq!(fit_inline_image_size(0, 0), (1.0, 1.0));
    }

    #[test]
    fn inline_zoom_bounds_step_snap_and_clamp() {
        let (base_w, base_h) = fit_inline_image_size(800, 600);
        let (min_z, max_z) = compute_inline_zoom_bounds(base_w, base_h, 800, 600, Some(720.0));
        assert!((min_z - 0.5).abs() < 0.001);
        assert!((max_z - 720.0 / base_w).abs() < 0.01);

        // Continuous gesture from 1.0 escapes cleanly without snapping back to 1.0.
        let z1 = step_inline_zoom(
            1.0,
            1.03,
            base_w,
            base_h,
            800,
            600,
            Some(720.0),
            INLINE_ZOOM_SNAP_GESTURE,
        );
        assert!(z1 > 1.02);

        // Returning close to 1.0 snaps cleanly to 1.0.
        let snapped = step_inline_zoom(
            1.06,
            0.95,
            base_w,
            base_h,
            800,
            600,
            Some(720.0),
            INLINE_ZOOM_SNAP_GESTURE,
        );
        assert_eq!(snapped, 1.0);

        // Discrete step crossing 1.0 snaps to 1.0.
        let click_snapped = step_inline_zoom(
            1.12,
            1.0 / INLINE_ZOOM_STEP,
            base_w,
            base_h,
            800,
            600,
            Some(720.0),
            INLINE_ZOOM_SNAP_CLICK,
        );
        assert_eq!(click_snapped, 1.0);

        // Scaled size clamps to avail_w and preserves aspect ratio.
        let (sw, sh) = scaled_inline_image_size(800, 600, 10.0, Some(720.0));
        assert!((sw - 720.0).abs() <= 1.0);
        assert!((sh / sw - base_h / base_w).abs() < 0.01);
    }

    #[test]
    fn inline_zoom_events_require_modifiers_for_scroll() {
        let plain_scroll = ScrollEvent {
            position: point(px(10.), px(10.)),
            delta: ScrollDelta::Lines(point(0.0, 2.0)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };
        assert!(inline_zoom_factor_from_scroll(&plain_scroll).is_none());

        let cmd_scroll = ScrollEvent {
            modifiers: Modifiers {
                platform: true,
                ..Modifiers::default()
            },
            ..plain_scroll.clone()
        };
        assert!(inline_zoom_factor_from_scroll(&cmd_scroll).is_some_and(|f| f > 1.0));

        let ctrl_scroll = ScrollEvent {
            delta: ScrollDelta::Lines(point(0.0, -2.0)),
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            ..plain_scroll
        };
        assert!(inline_zoom_factor_from_scroll(&ctrl_scroll).is_some_and(|f| f < 1.0));

        let pinch_in = PinchEvent {
            position: point(px(10.), px(10.)),
            delta: 0.2,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        };
        assert!(inline_zoom_factor_from_pinch(&pinch_in).is_some_and(|f| (f - 1.2).abs() < 0.001));
    }

    #[test]
    fn normalize_keeps_small_images_untouched_and_downscales_oversized_dimensions() {
        let jpeg = encode_test_jpeg(320, 180);
        let kept = normalize_inline_image(jpeg.clone(), "image/jpeg", ImageFormat::Jpeg)
            .expect("small jpeg should pass through");
        assert_eq!(kept.bytes, jpeg);
        assert_eq!(kept.mime_type, "image/jpeg");
        assert_eq!(kept.format, ImageFormat::Jpeg);
        assert_eq!((kept.width, kept.height), (320, 180));

        let big_png = encode_test_png(3136, 1568, false);
        let resized = normalize_inline_image(big_png, "image/png", ImageFormat::Png)
            .expect("oversized png should downscale");
        assert_eq!((resized.width, resized.height), (INLINE_IMAGE_MAX_DIM, 784));
        assert_eq!(resized.mime_type, "image/png");
    }

    #[test]
    fn normalize_iteratively_downscales_to_satisfy_byte_cap() {
        let noisy_png = encode_test_png(240, 240, true);
        let raw_len = noisy_png.len();
        assert!(raw_len > 20_000);

        let capped = normalize_inline_image_with_limit(
            noisy_png.clone(),
            "image/png",
            ImageFormat::Png,
            1568,
            raw_len / 2,
        )
        .expect("should shrink under half byte budget within 8 passes");
        assert!(capped.bytes.len() <= raw_len / 2);
        assert!(capped.width < 240 && capped.height < 240);

        let impossible =
            normalize_inline_image_with_limit(noisy_png, "image/png", ImageFormat::Png, 1568, 64);
        assert!(impossible.is_none());
    }

    #[test]
    fn image_spec_from_path_and_canonical_mime_cover_all_formats() {
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/a.png")),
            Some(("image/png", ImageFormat::Png))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/photo.JPG")),
            Some(("image/jpeg", ImageFormat::Jpeg))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/photo.jpeg")),
            Some(("image/jpeg", ImageFormat::Jpeg))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/anim.webp")),
            Some(("image/webp", ImageFormat::Webp))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/cat.gif")),
            Some(("image/gif", ImageFormat::Gif))
        );
        assert_eq!(image_spec_from_path(Path::new("/tmp/notes.txt")), None);
        assert_eq!(image_spec_from_path(Path::new("/tmp/README")), None);

        assert_eq!(
            canonical_mime_for_format(ImageFormat::Webp, "fallback"),
            "image/webp"
        );
        assert_eq!(
            canonical_mime_for_format(ImageFormat::Gif, "fallback"),
            "image/gif"
        );
        assert_eq!(
            canonical_mime_for_format(ImageFormat::Svg, "fallback"),
            "image/svg+xml"
        );
        assert_eq!(
            canonical_mime_for_format(ImageFormat::Tiff, "image/tiff"),
            "image/tiff"
        );
    }

    #[test]
    fn zoom_helpers_handle_non_finite_tiny_deltas_and_pixel_scrolls() {
        let (base_w, base_h) = fit_inline_image_size(400, 200);
        assert_eq!(
            step_inline_zoom(1.5, f32::NAN, base_w, base_h, 400, 200, Some(500.0), 0.05),
            1.5
        );
        assert_eq!(
            step_inline_zoom(1.5, 0.0, base_w, base_h, 400, 200, Some(500.0), 0.05),
            1.5
        );
        assert_eq!(
            step_inline_zoom(1.5, -1.0, base_w, base_h, 400, 200, Some(500.0), 0.05),
            1.5
        );
        let from_nan = step_inline_zoom(
            f32::NAN,
            INLINE_ZOOM_STEP,
            base_w,
            base_h,
            400,
            200,
            Some(500.0),
            0.0,
        );
        assert!((from_nan - INLINE_ZOOM_STEP).abs() < 0.001);

        assert_eq!(
            scaled_inline_image_size(400, 200, f32::NAN, None),
            (400.0, 200.0)
        );
        let (clamped_w, clamped_h) = scaled_inline_image_size(400, 200, 1.0, Some(100.0));
        assert_eq!((clamped_w, clamped_h), (100.0, 50.0));

        let px_scroll = ScrollEvent {
            position: point(px(5.), px(5.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(24.))),
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };
        assert!(inline_zoom_factor_from_scroll(&px_scroll).is_some_and(|f| f > 1.0));

        let tiny_scroll = ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.), px(0.001))),
            ..px_scroll
        };
        assert!(inline_zoom_factor_from_scroll(&tiny_scroll).is_none());

        let tiny_pinch = PinchEvent {
            position: point(px(5.), px(5.)),
            delta: 0.0001,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        };
        assert!(inline_zoom_factor_from_pinch(&tiny_pinch).is_none());
    }

    #[test]
    fn normalize_rejects_empty_and_corrupt_raster_but_allows_gif_svg_fallback() {
        assert!(normalize_inline_image(Vec::new(), "image/png", ImageFormat::Png).is_none());
        assert!(
            normalize_inline_image(b"not-a-png".to_vec(), "image/png", ImageFormat::Png).is_none()
        );

        let raw_gif = normalize_inline_image(b"GIF-stub".to_vec(), "image/gif", ImageFormat::Gif)
            .expect("gif fallback");
        assert_eq!((raw_gif.width, raw_gif.height), INLINE_IMAGE_FALLBACK_SIZE);
        assert_eq!(raw_gif.mime_type, "image/gif");

        let raw_svg =
            normalize_inline_image(b"<svg></svg>".to_vec(), "image/svg+xml", ImageFormat::Svg)
                .expect("svg fallback");
        assert_eq!(raw_svg.mime_type, "image/svg+xml");

        // 1x1 image exceeding an impossible byte cap breaks cleanly on width <= 1.
        let one_by_one = encode_test_png(1, 1, false);
        assert!(
            normalize_inline_image_with_limit(one_by_one, "image/png", ImageFormat::Png, 1568, 1)
                .is_none()
        );
    }
}
