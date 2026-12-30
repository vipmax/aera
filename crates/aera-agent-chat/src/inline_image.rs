//! Inline image attachments: zoom math, zoom pill/container rendering, and PNG normalization.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Context, CursorStyle, EntityId, FontWeight, Image, ImageCacheError, ImageFormat,
    ImageSource, MouseButton, PinchEvent, RenderImage, ScrollDelta, ScrollEvent, SharedString,
    Task, Window, div, img, prelude::*, px, rgb, rgba,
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
        ScrollDelta::Pages(delta) => delta.y * 108.0,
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
        .cursor(CursorStyle::Arrow)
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
                d.cursor(CursorStyle::Arrow)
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
            .cursor(CursorStyle::Arrow)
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
                d.cursor(CursorStyle::Arrow)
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

/// Maximum number of decoded inline chat images retained in RAM + GPU atlas per `ChatView`.
/// Visible images are always protected from eviction; offscreen images beyond this cap are
/// evicted LRU and dropped from GPUI's GPU texture atlas via `cx.drop_image`.
pub(crate) const MAX_CACHED_INLINE_IMAGES: usize = 4;

/// Retina 2× dimensions matching the default `440×280` inline image container.
/// Decoding 1× chat previews to this cap shrinks decoded BGRA8 RAM + Metal VRAM by ~3–8×
/// while keeping inline previews razor-sharp on 2× `HiDPI` displays.
pub(crate) const INLINE_IMAGE_PREVIEW_MAX_W: u32 = 880;
pub(crate) const INLINE_IMAGE_PREVIEW_MAX_H: u32 = 560;
/// Zoom level above which inline chat/composer images upgrade to full native resolution.
pub(crate) const INLINE_IMAGE_FULL_QUALITY_ZOOM_THRESHOLD: f32 = 1.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum InlineImageQuality {
    /// Downscaled to fit `880×560` (2× Retina inline box).
    Preview,
    /// Full native image resolution (zoomed inline images and `ImageViewerModal`).
    Full,
}

impl InlineImageQuality {
    #[inline]
    pub(crate) fn for_inline_zoom(zoom: f32) -> Self {
        if zoom.is_finite() && zoom > INLINE_IMAGE_FULL_QUALITY_ZOOM_THRESHOLD {
            Self::Full
        } else {
            Self::Preview
        }
    }
}

fn decode_preview_from_decoder(
    mut decoder: impl image::ImageDecoder,
) -> Result<(Arc<RenderImage>, InlineImageQuality), ImageCacheError> {
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut dyn_img = image::DynamicImage::from_decoder(decoder).map_err(ImageCacheError::from)?;
    dyn_img.apply_orientation(orientation);

    let was_downscaled = dyn_img.width() > INLINE_IMAGE_PREVIEW_MAX_W
        || dyn_img.height() > INLINE_IMAGE_PREVIEW_MAX_H;
    if was_downscaled {
        dyn_img = dyn_img.resize(
            INLINE_IMAGE_PREVIEW_MAX_W,
            INLINE_IMAGE_PREVIEW_MAX_H,
            image::imageops::FilterType::Triangle,
        );
    }

    let mut rgba = dyn_img.into_rgba8();
    // GPUI's `RenderImage` stores pixels in BGRA8 order.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let quality = if was_downscaled {
        InlineImageQuality::Preview
    } else {
        InlineImageQuality::Full
    };
    Ok((
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            rgba
        )])),
        quality,
    ))
}

fn decode_preview_render_image(
    image: &Image,
) -> Result<Option<(Arc<RenderImage>, InlineImageQuality)>, ImageCacheError> {
    let format = image.format();
    if format == ImageFormat::PNG {
        let decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(image.bytes()))
            .map_err(ImageCacheError::from)?;
        if decoder.is_apng().unwrap_or(false) {
            return Ok(None);
        }
        decode_preview_from_decoder(decoder).map(Some)
    } else if format == ImageFormat::JPEG {
        let decoder = image::ImageReader::with_format(
            std::io::Cursor::new(image.bytes()),
            image::ImageFormat::Jpeg,
        )
        .into_decoder()
        .map_err(ImageCacheError::from)?;
        decode_preview_from_decoder(decoder).map(Some)
    } else if format == ImageFormat::WEBP {
        let Ok(decoder) =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(image.bytes()))
        else {
            return Ok(None);
        };
        if decoder.has_animation() {
            return Ok(None);
        }
        decode_preview_from_decoder(decoder).map(Some)
    } else {
        Ok(None)
    }
}

fn decode_inline_render_image(
    image: &Image,
    quality: InlineImageQuality,
    svg_renderer: gpui::SvgRenderer,
) -> Result<(Arc<RenderImage>, InlineImageQuality), ImageCacheError> {
    if quality == InlineImageQuality::Preview
        && let Some(decoded) = decode_preview_render_image(image)?
    {
        return Ok(decoded);
    }
    let render_img = image
        .to_image_data(svg_renderer)
        .map_err(ImageCacheError::from)?;
    Ok((render_img, InlineImageQuality::Full))
}

enum InlineImageEntryState {
    Loading {
        request_id: u64,
        target: InlineImageQuality,
        /// Previous preview kept visible during `Preview -> Full` upgrade to avoid blank flashes.
        fallback: Option<Arc<RenderImage>>,
        /// All views (including `CachedChatRowView` wrappers) that painted this entry while
        /// loading and must be notified once decoding finishes.
        waiting_views: smallvec::SmallVec<[EntityId; 2]>,
        #[allow(dead_code)]
        task: Task<()>,
    },
    Loaded {
        image: Arc<RenderImage>,
        quality: InlineImageQuality,
        /// Set when a `Preview -> Full` upgrade failed so subsequent renders keep showing
        /// the preview fallback instead of infinitely re-spawning decode tasks.
        full_failed: bool,
    },
    Failed(ImageCacheError),
}

impl InlineImageEntryState {
    fn into_render_image(self) -> Option<Arc<RenderImage>> {
        match self {
            Self::Loaded { image, .. } => Some(image),
            Self::Loading { fallback, .. } => fallback,
            Self::Failed(_) => None,
        }
    }
}

struct InlineImageEntry {
    last_used: u64,
    state: InlineImageEntryState,
}

/// Per-view bounded LRU cache for decoded inline `RenderImage`s.
///
/// Bypasses GPUI's unbounded global `App::loading_assets` table so scrolling past dozens
/// of screenshots does not permanently leak decoded bitmaps and Metal textures, supports
/// downscaled 2× Retina inline previews with seamless full-resolution upgrades on zoom,
/// and immediately drops all GPU textures when a session or modal closes.
#[derive(Default)]
pub(crate) struct BoundedInlineImageCache {
    entries: HashMap<u64, InlineImageEntry>,
    clock: u64,
}

impl std::fmt::Debug for BoundedInlineImageCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedInlineImageCache")
            .field("entries", &self.entries.len())
            .field("clock", &self.clock)
            .finish()
    }
}

impl BoundedInlineImageCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn is_ready(&self, image_id: u64, required: InlineImageQuality) -> bool {
        match self.entries.get(&image_id).map(|entry| &entry.state) {
            Some(InlineImageEntryState::Loaded { quality, .. }) => *quality >= required,
            Some(InlineImageEntryState::Failed(_)) => true,
            Some(InlineImageEntryState::Loading { .. }) | None => false,
        }
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn contains_id(&self, id: u64) -> bool {
        self.entries.contains_key(&id)
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn loaded_render_image(&self, id: u64) -> Option<Arc<RenderImage>> {
        let entry = self.entries.get(&id)?;
        match &entry.state {
            InlineImageEntryState::Loaded { image, .. } => Some(Arc::clone(image)),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn loaded_quality_and_size(
        &self,
        id: u64,
    ) -> Option<(InlineImageQuality, u32, u32)> {
        let entry = self.entries.get(&id)?;
        match &entry.state {
            InlineImageEntryState::Loaded { image, quality, .. } => {
                let sz = image.size(0);
                Some((
                    *quality,
                    sz.width.0.max(0) as u32,
                    sz.height.0.max(0) as u32,
                ))
            }
            _ => None,
        }
    }

    #[inline]
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    pub(crate) fn image_source(
        cache: Rc<RefCell<Self>>,
        image: Arc<Image>,
        quality: InlineImageQuality,
    ) -> ImageSource {
        // GPUI's `ImageSource::Custom` wraps the single-threaded UI loader closure in `Arc`.
        #[allow(clippy::arc_with_non_send_sync)]
        ImageSource::Custom(Arc::new(move |window, cx| {
            let current_view = window.current_view();
            let image_id = image.id();
            let fallback: Option<Arc<RenderImage>>;
            let mut inherited_waiters: smallvec::SmallVec<[EntityId; 2]> =
                smallvec::SmallVec::new();
            {
                let mut guard = cache.borrow_mut();
                let tick = guard.tick();
                if let Some(entry) = guard.entries.get_mut(&image_id) {
                    entry.last_used = tick;
                    match &mut entry.state {
                        InlineImageEntryState::Loading {
                            target,
                            fallback,
                            waiting_views,
                            ..
                        } if *target >= quality => {
                            if !waiting_views.contains(&current_view) {
                                waiting_views.push(current_view);
                            }
                            return fallback.as_ref().map(|img| Ok(Arc::clone(img)));
                        }
                        InlineImageEntryState::Loaded {
                            image: render_img,
                            quality: loaded_q,
                            full_failed,
                        } if *loaded_q >= quality || *full_failed => {
                            return Some(Ok(Arc::clone(render_img)));
                        }
                        InlineImageEntryState::Failed(err) => {
                            return Some(Err(err.clone()));
                        }
                        InlineImageEntryState::Loaded {
                            image: render_img, ..
                        } => {
                            fallback = Some(Arc::clone(render_img));
                        }
                        InlineImageEntryState::Loading {
                            fallback: existing_fallback,
                            waiting_views,
                            ..
                        } => {
                            fallback = existing_fallback.clone();
                            inherited_waiters.extend(waiting_views.iter().copied());
                        }
                    }
                } else {
                    fallback = None;
                }
            }

            if !inherited_waiters.contains(&current_view) {
                inherited_waiters.push(current_view);
            }
            let request_id = cache.borrow_mut().tick();
            let svg_renderer = cx.svg_renderer();
            let image_for_bg = Arc::clone(&image);
            let cache_for_done = Rc::clone(&cache);
            let task = cx.spawn(async move |cx| {
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        decode_inline_render_image(&image_for_bg, quality, svg_renderer)
                    })
                    .await;
                cx.update(|cx| {
                    let mut views_to_notify: smallvec::SmallVec<[EntityId; 2]> =
                        smallvec::SmallVec::new();
                    let mut drop_images: Vec<Arc<RenderImage>> = Vec::new();
                    {
                        let mut guard = cache_for_done.borrow_mut();
                        let matches_active = matches!(
                            guard.entries.get(&image_id).map(|e| &e.state),
                            Some(InlineImageEntryState::Loading {
                                request_id: active_id,
                                ..
                            }) if *active_id == request_id
                        );
                        if matches_active {
                            if let Some(entry) = guard.entries.get_mut(&image_id) {
                                let prev = std::mem::replace(
                                    &mut entry.state,
                                    InlineImageEntryState::Failed(ImageCacheError::Asset(
                                        SharedString::new_static(""),
                                    )),
                                );
                                let (prev_fallback, prev_waiters) = match prev {
                                    InlineImageEntryState::Loading {
                                        fallback,
                                        waiting_views,
                                        ..
                                    } => (fallback, waiting_views),
                                    other => (other.into_render_image(), smallvec::SmallVec::new()),
                                };
                                match decoded {
                                    Ok((render_img, resolved_quality)) => {
                                        if let Some(old) = prev_fallback {
                                            drop_images.push(old);
                                        }
                                        entry.state = InlineImageEntryState::Loaded {
                                            image: render_img,
                                            quality: resolved_quality,
                                            full_failed: false,
                                        };
                                        views_to_notify = prev_waiters;
                                    }
                                    Err(err) => {
                                        if let Some(old) = prev_fallback {
                                            // Keep previous preview visible if upgrade failed and
                                            // do not retry Full decoding on subsequent renders.
                                            entry.state = InlineImageEntryState::Loaded {
                                                image: old,
                                                quality: InlineImageQuality::Preview,
                                                full_failed: true,
                                            };
                                        } else {
                                            entry.state = InlineImageEntryState::Failed(err);
                                            views_to_notify = prev_waiters;
                                        }
                                    }
                                }
                            }
                        } else if let Ok((render_img, _)) = decoded {
                            drop_images.push(render_img);
                        }
                    }
                    for render_img in drop_images {
                        cx.drop_image(render_img, None);
                    }
                    for view_id in views_to_notify {
                        cx.notify(view_id);
                    }
                });
            });

            let mut guard = cache.borrow_mut();
            let tick = guard.tick();
            guard.entries.insert(
                image_id,
                InlineImageEntry {
                    last_used: tick,
                    state: InlineImageEntryState::Loading {
                        request_id,
                        target: quality,
                        fallback: fallback.clone(),
                        waiting_views: inherited_waiters,
                        task,
                    },
                },
            );
            fallback.map(Ok)
        }))
    }

    /// Evicts oldest offscreen entries when the cache exceeds `MAX_CACHED_INLINE_IMAGES` and
    /// drops their GPU textures via `cx.drop_image`. Returns the evicted `gpui::Image::id()`s.
    pub(crate) fn prune_offscreen(
        &mut self,
        protected_image_ids: &HashSet<u64>,
        cx: &mut App,
    ) -> Vec<u64> {
        if self.entries.len() <= MAX_CACHED_INLINE_IMAGES {
            return Vec::new();
        }
        let target_drop = self.entries.len() - MAX_CACHED_INLINE_IMAGES;
        let mut evictable: Vec<(u64, u64)> = self
            .entries
            .iter()
            .filter(|(id, _)| !protected_image_ids.contains(id))
            .map(|(&id, entry)| (entry.last_used, id))
            .collect();
        if evictable.is_empty() {
            return Vec::new();
        }
        if target_drop < evictable.len() {
            evictable.select_nth_unstable_by_key(target_drop - 1, |&(age, _)| age);
        }
        let drop_n = target_drop.min(evictable.len());
        let mut evicted_ids = Vec::with_capacity(drop_n);
        let mut images_to_drop = Vec::new();
        for &(_, id) in &evictable[..drop_n] {
            if let Some(entry) = self.entries.remove(&id) {
                evicted_ids.push(id);
                if let Some(render_img) = entry.state.into_render_image() {
                    images_to_drop.push(render_img);
                }
            }
        }
        for render_img in images_to_drop {
            cx.drop_image(render_img, None);
        }
        evicted_ids
    }

    pub(crate) fn retain_where(&mut self, mut keep: impl FnMut(u64) -> bool, cx: &mut App) {
        let mut images_to_drop = Vec::new();
        self.entries.retain(|&id, entry| {
            if keep(id) {
                true
            } else {
                let prev = std::mem::replace(
                    &mut entry.state,
                    InlineImageEntryState::Failed(ImageCacheError::Asset(
                        SharedString::new_static(""),
                    )),
                );
                if let Some(render_img) = prev.into_render_image() {
                    images_to_drop.push(render_img);
                }
                false
            }
        });
        for render_img in images_to_drop {
            cx.drop_image(render_img, None);
        }
    }

    pub(crate) fn retain_ids(&mut self, active_ids: &HashSet<u64>, cx: &mut App) {
        self.retain_where(|id| active_ids.contains(&id), cx);
    }

    pub(crate) fn clear(&mut self, cx: Option<&mut App>) {
        self.clock = 0;
        if let Some(cx) = cx {
            for (_, entry) in self.entries.drain() {
                if let Some(render_img) = entry.state.into_render_image() {
                    cx.drop_image(render_img, None);
                }
            }
        } else {
            self.entries.clear();
        }
    }

    /// Moves decoded `Loaded` entries from `self` into `dest` without dropping their GPU
    /// textures, so moving an image from `PromptInput` into `ChatView` on submit renders on
    /// frame 0 with zero re-decode and zero flicker.
    pub(crate) fn transfer_loaded_into(&mut self, dest: &mut Self, cx: &mut App) {
        let mut to_transfer = Vec::new();
        for (&id, entry) in &self.entries {
            if matches!(entry.state, InlineImageEntryState::Loaded { .. }) {
                to_transfer.push(id);
            }
        }
        if to_transfer.is_empty() {
            return;
        }
        let mut drop_images = Vec::new();
        for id in to_transfer {
            let Some(entry) = self.entries.remove(&id) else {
                continue;
            };
            let InlineImageEntryState::Loaded {
                image,
                quality,
                full_failed,
            } = entry.state
            else {
                continue;
            };
            let dest_has_better_or_equal = matches!(
                dest.entries.get(&id).map(|e| &e.state),
                Some(InlineImageEntryState::Loaded {
                    quality: existing_q,
                    ..
                }) if *existing_q >= quality
            );
            if dest_has_better_or_equal {
                drop_images.push(image);
                continue;
            }
            let tick = dest.tick();
            if let Some(prev) = dest.entries.insert(
                id,
                InlineImageEntry {
                    last_used: tick,
                    state: InlineImageEntryState::Loaded {
                        image,
                        quality,
                        full_failed,
                    },
                },
            ) && let Some(old_img) = prev.state.into_render_image()
            {
                drop_images.push(old_img);
            }
        }
        for render_img in drop_images {
            cx.drop_image(render_img, None);
        }
    }
}

pub(crate) fn build_inline_image_container_with_source(
    img_id: impl Into<gpui::ElementId>,
    source: impl Into<ImageSource>,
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
        .child(
            img(source)
                .id(img_id)
                .size_full()
                .object_fit(gpui::ObjectFit::Contain),
        );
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

/// Hard cap on local or remote markdown image size (25 MiB) to guard against accidental huge reads.
pub const MAX_MARKDOWN_IMAGE_BYTES: u64 = 25 * 1024 * 1024;

/// File identity stamp `(modified_time, byte_len)` used to detect overwritten local images.
pub(crate) type LocalImageStamp = (std::time::SystemTime, u64);

fn eq_any_ascii_case(ext: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| ext.eq_ignore_ascii_case(c))
}

fn raster_image_spec_from_ext(ext: &str) -> Option<(&'static str, ImageFormat)> {
    if ext.eq_ignore_ascii_case("png") {
        Some(("image/png", ImageFormat::PNG))
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        Some(("image/jpeg", ImageFormat::JPEG))
    } else if ext.eq_ignore_ascii_case("webp") {
        Some(("image/webp", ImageFormat::WEBP))
    } else if ext.eq_ignore_ascii_case("gif") {
        Some(("image/gif", ImageFormat::GIF))
    } else if ext.eq_ignore_ascii_case("bmp") {
        Some(("image/bmp", ImageFormat::BMP))
    } else if ext.eq_ignore_ascii_case("ico") {
        Some(("image/x-icon", ImageFormat::ICO))
    } else if ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff") {
        Some(("image/tiff", ImageFormat::TIFF))
    } else {
        None
    }
}

pub(crate) fn image_spec_from_path(path: &Path) -> Option<(&'static str, ImageFormat)> {
    raster_image_spec_from_ext(path.extension()?.to_str()?)
}

/// Returns `true` if `path` has a recognized raster image extension (excludes `.svg` so text
/// links to SVGs can still open in the editor).
#[must_use]
pub fn is_raster_image_path(path: &Path) -> bool {
    image_spec_from_path(path).is_some()
}

/// Returns `true` if `path` has a recognized binary image extension (all raster formats
/// decoded in-app plus `.heic`/`.heif`/`.avif`, excluding `.svg` which is readable as XML text).
#[must_use]
pub fn is_binary_image_path(path: &Path) -> bool {
    if is_raster_image_path(path) {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| eq_any_ascii_case(ext, &["heic", "heif", "avif"]))
}

/// Returns `true` if `path` has a recognized video file extension.
#[must_use]
pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            eq_any_ascii_case(
                ext,
                &[
                    "mp4", "m4v", "mov", "webm", "mkv", "avi", "mpeg", "mpg", "ogv", "3gp",
                ],
            )
        })
}

/// Returns `true` if `path` uses a video container natively supported by macOS `AVFoundation`.
#[must_use]
pub fn is_native_macos_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| eq_any_ascii_case(ext, &["mp4", "m4v", "mov", "3gp"]))
}

/// Returns `true` if `path` has a recognized audio file extension.
#[must_use]
pub fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            eq_any_ascii_case(
                ext,
                &[
                    "mp3", "wav", "m4a", "aac", "flac", "aiff", "aif", "caf", "ogg", "opus",
                ],
            )
        })
}

/// Returns `true` if `path` uses an audio format natively supported by macOS `AVFoundation`.
#[must_use]
pub fn is_native_macos_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            eq_any_ascii_case(
                ext,
                &["mp3", "wav", "m4a", "aac", "flac", "aiff", "aif", "caf"],
            )
        })
}

/// Encodes raw 8-bit `RGBA` pixel bytes into a PNG byte vector.
#[must_use]
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let buf = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    image::DynamicImage::ImageRgba8(buf)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

pub(crate) fn gpui_format_from_mime(mime: &str) -> Option<ImageFormat> {
    let base = mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => Some(ImageFormat::PNG),
        "image/jpeg" | "image/jpg" => Some(ImageFormat::JPEG),
        "image/webp" => Some(ImageFormat::WEBP),
        "image/gif" => Some(ImageFormat::GIF),
        "image/bmp" | "image/x-ms-bmp" => Some(ImageFormat::BMP),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some(ImageFormat::ICO),
        "image/tiff" => Some(ImageFormat::TIFF),
        "image/svg+xml" => Some(ImageFormat::SVG),
        _ => None,
    }
}

fn gpui_format_from_image_crate(fmt: image::ImageFormat) -> Option<ImageFormat> {
    match fmt {
        image::ImageFormat::Png => Some(ImageFormat::PNG),
        image::ImageFormat::Jpeg => Some(ImageFormat::JPEG),
        image::ImageFormat::WebP => Some(ImageFormat::WEBP),
        image::ImageFormat::Gif => Some(ImageFormat::GIF),
        image::ImageFormat::Bmp => Some(ImageFormat::BMP),
        image::ImageFormat::Ico => Some(ImageFormat::ICO),
        image::ImageFormat::Tiff => Some(ImageFormat::TIFF),
        _ => None,
    }
}

pub(crate) fn image_format_from_mime_and_bytes(mime_type: &str, bytes: &[u8]) -> ImageFormat {
    gpui_format_from_mime(mime_type)
        .or_else(|| {
            image::guess_format(bytes)
                .ok()
                .and_then(gpui_format_from_image_crate)
        })
        .unwrap_or(ImageFormat::PNG)
}

/// Validates and measures raw image bytes (capped at [`MAX_MARKDOWN_IMAGE_BYTES`]) without
/// decoding the full bitmap on the calling thread.
pub fn decode_image_bytes(
    bytes: Vec<u8>,
    path_hint: Option<&Path>,
    mime_hint: Option<&str>,
) -> Result<(Arc<Image>, u32, u32), String> {
    if bytes.is_empty() {
        return Err("Image file is empty".to_string());
    }
    if bytes.len() as u64 > MAX_MARKDOWN_IMAGE_BYTES {
        return Err("Image file is too large".to_string());
    }

    let is_svg = mime_hint
        .and_then(gpui_format_from_mime)
        .is_some_and(|fmt| fmt == ImageFormat::SVG)
        || path_hint
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    if is_svg {
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Err("Invalid SVG image".to_string());
        };
        if !text.contains("<svg") {
            return Err("Invalid SVG image".to_string());
        }
        let (w, h) = INLINE_IMAGE_FALLBACK_SIZE;
        return Ok((Arc::new(Image::from_bytes(ImageFormat::SVG, bytes)), w, h));
    }

    let format = image::guess_format(&bytes)
        .ok()
        .and_then(gpui_format_from_image_crate)
        .or_else(|| mime_hint.and_then(gpui_format_from_mime))
        .or_else(|| path_hint.and_then(image_spec_from_path).map(|(_, f)| f))
        .ok_or_else(|| "Unsupported image format".to_string())?;
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| "Invalid image data".to_string())?
        .into_dimensions()
        .map_err(|_| "Invalid image data".to_string())?;
    Ok((
        Arc::new(Image::from_bytes(format, bytes)),
        w.max(1),
        h.max(1),
    ))
}

pub(crate) fn local_image_stamp(path: &Path) -> Option<LocalImageStamp> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file()
        .then(|| meta.modified().ok().map(|m| (m, meta.len())))
        .flatten()
}

pub(crate) fn load_local_image_with_stamp(
    path: &Path,
) -> Result<(Arc<Image>, u32, u32, Option<LocalImageStamp>), String> {
    use std::io::Read as _;

    let file = std::fs::File::open(path).map_err(|_| "Image not found".to_string())?;
    let meta = file
        .metadata()
        .map_err(|_| "Failed to inspect image".to_string())?;
    if !meta.is_file() {
        return Err("Image path is not a file".to_string());
    }
    if meta.len() == 0 {
        return Err("Image file is empty".to_string());
    }
    if meta.len() > MAX_MARKDOWN_IMAGE_BYTES {
        return Err("Image file is too large".to_string());
    }
    let stamp = meta.modified().ok().map(|m| (m, meta.len()));
    let cap = usize::try_from(meta.len().min(MAX_MARKDOWN_IMAGE_BYTES)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_MARKDOWN_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Failed to read image".to_string())?;
    let (image, w, h) = decode_image_bytes(bytes, Some(path), None)?;
    Ok((image, w, h, stamp))
}

/// Reads a local image file from disk (capped at [`MAX_MARKDOWN_IMAGE_BYTES`]) and measures its
/// pixel dimensions without decoding the full bitmap on the calling thread.
pub fn load_local_image(path: &Path) -> Result<(Arc<Image>, u32, u32), String> {
    let (image, w, h, _) = load_local_image_with_stamp(path)?;
    Ok((image, w, h))
}

pub(crate) fn canonical_mime_for_format(format: &ImageFormat, fallback: &str) -> SharedString {
    if *format == ImageFormat::PNG {
        SharedString::new_static("image/png")
    } else if *format == ImageFormat::JPEG {
        SharedString::new_static("image/jpeg")
    } else if *format == ImageFormat::WEBP {
        SharedString::new_static("image/webp")
    } else if *format == ImageFormat::GIF {
        SharedString::new_static("image/gif")
    } else if *format == ImageFormat::BMP {
        SharedString::new_static("image/bmp")
    } else if *format == ImageFormat::ICO {
        SharedString::new_static("image/x-icon")
    } else if *format == ImageFormat::TIFF {
        SharedString::new_static("image/tiff")
    } else if *format == ImageFormat::SVG {
        SharedString::new_static("image/svg+xml")
    } else if *format == ImageFormat::PNM {
        fallback.to_string().into()
    } else {
        let mime = format.mime_type();
        if mime.is_empty() {
            fallback.to_string().into()
        } else {
            SharedString::from(mime.to_string())
        }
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
            mime_type: canonical_mime_for_format(&format, mime_type),
            format,
            width: w.max(1),
            height: h.max(1),
        });
    }

    let Ok(decoded) = image::load_from_memory(&bytes) else {
        if bytes.len() <= max_bytes && (format == ImageFormat::GIF || format == ImageFormat::SVG) {
            return Some(NormalizedInlineImage {
                bytes,
                mime_type: canonical_mime_for_format(&format, mime_type),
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
        format: ImageFormat::PNG,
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
        let kept = normalize_inline_image(jpeg.clone(), "image/jpeg", ImageFormat::JPEG)
            .expect("small jpeg should pass through");
        assert_eq!(kept.bytes, jpeg);
        assert_eq!(kept.mime_type, "image/jpeg");
        assert_eq!(kept.format, ImageFormat::JPEG);
        assert_eq!((kept.width, kept.height), (320, 180));

        let big_png = encode_test_png(3136, 1568, false);
        let resized = normalize_inline_image(big_png, "image/png", ImageFormat::PNG)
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
            ImageFormat::PNG,
            1568,
            raw_len / 2,
        )
        .expect("should shrink under half byte budget within 8 passes");
        assert!(capped.bytes.len() <= raw_len / 2);
        assert!(capped.width < 240 && capped.height < 240);

        let impossible =
            normalize_inline_image_with_limit(noisy_png, "image/png", ImageFormat::PNG, 1568, 64);
        assert!(impossible.is_none());
    }

    #[test]
    fn image_spec_from_path_and_canonical_mime_cover_all_formats() {
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/a.png")),
            Some(("image/png", ImageFormat::PNG))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/photo.JPG")),
            Some(("image/jpeg", ImageFormat::JPEG))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/photo.jpeg")),
            Some(("image/jpeg", ImageFormat::JPEG))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/anim.webp")),
            Some(("image/webp", ImageFormat::WEBP))
        );
        assert_eq!(
            image_spec_from_path(Path::new("/tmp/cat.gif")),
            Some(("image/gif", ImageFormat::GIF))
        );
        assert_eq!(image_spec_from_path(Path::new("/tmp/notes.txt")), None);
        assert_eq!(image_spec_from_path(Path::new("/tmp/README")), None);

        assert_eq!(
            canonical_mime_for_format(&ImageFormat::WEBP, "fallback"),
            "image/webp"
        );
        assert_eq!(
            canonical_mime_for_format(&ImageFormat::GIF, "fallback"),
            "image/gif"
        );
        assert_eq!(
            canonical_mime_for_format(&ImageFormat::SVG, "fallback"),
            "image/svg+xml"
        );
        assert_eq!(
            canonical_mime_for_format(&ImageFormat::TIFF, "image/tiff"),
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
        assert!(normalize_inline_image(Vec::new(), "image/png", ImageFormat::PNG).is_none());
        assert!(
            normalize_inline_image(b"not-a-png".to_vec(), "image/png", ImageFormat::PNG).is_none()
        );

        let raw_gif = normalize_inline_image(b"GIF-stub".to_vec(), "image/gif", ImageFormat::GIF)
            .expect("gif fallback");
        assert_eq!((raw_gif.width, raw_gif.height), INLINE_IMAGE_FALLBACK_SIZE);
        assert_eq!(raw_gif.mime_type, "image/gif");

        let raw_svg =
            normalize_inline_image(b"<svg></svg>".to_vec(), "image/svg+xml", ImageFormat::SVG)
                .expect("svg fallback");
        assert_eq!(raw_svg.mime_type, "image/svg+xml");

        // 1x1 image exceeding an impossible byte cap breaks cleanly on width <= 1.
        let one_by_one = encode_test_png(1, 1, false);
        assert!(
            normalize_inline_image_with_limit(one_by_one, "image/png", ImageFormat::PNG, 1568, 1)
                .is_none()
        );
    }

    #[gpui::test]
    fn bounded_inline_image_cache_evicts_oldest_offscreen_entries_and_protects_visible(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{
            BoundedInlineImageCache, InlineImageEntry, InlineImageEntryState,
            MAX_CACHED_INLINE_IMAGES,
        };
        use gpui::{ImageCacheError, SharedString};
        use std::collections::HashSet;

        let mut cache = BoundedInlineImageCache::new();
        let mut ids = Vec::new();
        let dummy_err = ImageCacheError::Asset(SharedString::new_static("test"));
        for i in 0..(MAX_CACHED_INLINE_IMAGES + 5) {
            let id = (i as u64) + 100;
            let tick = cache.tick();
            cache.entries.insert(
                id,
                InlineImageEntry {
                    last_used: tick,
                    state: InlineImageEntryState::Failed(dummy_err.clone()),
                },
            );
            ids.push(id);
        }
        assert_eq!(cache.entry_count(), MAX_CACHED_INLINE_IMAGES + 5);

        // Protect the oldest entry (ids[0]) as if it were still visible in the viewport.
        let mut protected = HashSet::new();
        protected.insert(ids[0]);
        let evicted = cx.update(|cx| cache.prune_offscreen(&protected, cx));
        assert_eq!(evicted.len(), 5);
        assert_eq!(cache.entry_count(), MAX_CACHED_INLINE_IMAGES);
        assert!(
            cache.entries.contains_key(&ids[0]),
            "visible protected image must never be evicted"
        );
        for evicted_id in &evicted {
            assert!(!cache.entries.contains_key(evicted_id));
        }

        cx.update(|cx| cache.clear(Some(cx)));
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn preview_decode_downscales_large_images_to_bgra8_and_marks_small_as_full() {
        use super::{
            INLINE_IMAGE_PREVIEW_MAX_H, INLINE_IMAGE_PREVIEW_MAX_W, InlineImageQuality,
            decode_preview_render_image,
        };
        use gpui::Image;

        // Solid RGBA = (R=10, G=120, B=240, A=255) -> expected BGRA = (240, 120, 10, 255).
        let large_rgba = image::RgbaImage::from_pixel(1568, 1000, image::Rgba([10, 120, 240, 255]));
        let mut large_png = Vec::new();
        large_rgba
            .write_to(
                &mut std::io::Cursor::new(&mut large_png),
                image::ImageFormat::Png,
            )
            .expect("encode large png");
        let large_img = Image::from_bytes(ImageFormat::PNG, large_png);

        let (render_img, quality) = decode_preview_render_image(&large_img)
            .expect("decode preview")
            .expect("handled png");
        assert_eq!(quality, InlineImageQuality::Preview);
        let sz = render_img.size(0);
        assert!(sz.width.0 > 0 && sz.width.0 <= INLINE_IMAGE_PREVIEW_MAX_W as i32);
        assert!(sz.height.0 > 0 && sz.height.0 <= INLINE_IMAGE_PREVIEW_MAX_H as i32);
        assert_eq!(sz.height.0, INLINE_IMAGE_PREVIEW_MAX_H as i32);
        let bytes = render_img.as_bytes(0).expect("bgra bytes");
        assert_eq!(&bytes[..4], &[240, 120, 10, 255]);

        let small_png = encode_test_png(300, 200, false);
        let small_img = Image::from_bytes(ImageFormat::PNG, small_png);
        let (small_render, small_q) = decode_preview_render_image(&small_img)
            .expect("decode small")
            .expect("handled small png");
        assert_eq!(small_q, InlineImageQuality::Full);
        assert_eq!(small_render.size(0).width.0, 300);
        assert_eq!(small_render.size(0).height.0, 200);
    }

    #[gpui::test]
    fn bounded_cache_upgrades_preview_to_full_without_blank_frame(cx: &mut gpui::TestAppContext) {
        use super::{BoundedInlineImageCache, InlineImageQuality};
        use gpui::{Image, ImageSource, Render, div, img, prelude::*, px};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;

        struct TestImageView {
            cache: Rc<RefCell<BoundedInlineImageCache>>,
            image: Arc<Image>,
            quality: InlineImageQuality,
            last_probe: Rc<RefCell<Option<(i32, i32)>>>,
        }

        impl Render for TestImageView {
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let source = BoundedInlineImageCache::image_source(
                    Rc::clone(&self.cache),
                    Arc::clone(&self.image),
                    self.quality,
                );
                let probe = match &source {
                    ImageSource::Custom(loader) => loader(window, cx).and_then(|res| {
                        res.ok().map(|img| {
                            let sz = img.size(0);
                            (sz.width.0, sz.height.0)
                        })
                    }),
                    _ => None,
                };
                *self.last_probe.borrow_mut() = probe;
                div().w(px(200.)).h(px(200.)).child(img(source))
            }
        }

        let large_png = encode_test_png(1200, 800, false);
        let image = Arc::new(Image::from_bytes(ImageFormat::PNG, large_png));
        let image_id = image.id();
        let cache = Rc::new(RefCell::new(BoundedInlineImageCache::new()));
        let last_probe = Rc::new(RefCell::new(None));

        let (view, mut window_cx) = cx.add_window_view(|_, _| TestImageView {
            cache: Rc::clone(&cache),
            image: Arc::clone(&image),
            quality: InlineImageQuality::Preview,
            last_probe: Rc::clone(&last_probe),
        });
        let window_cx = &mut window_cx;

        // 1. Preview quality decodes in background to downscaled 2x Retina size.
        window_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();

        let (q, w, h) = cache
            .borrow()
            .loaded_quality_and_size(image_id)
            .expect("loaded preview");
        assert_eq!(q, InlineImageQuality::Preview);
        assert_eq!((w, h), (840, 560));

        // 2. Request Full quality (as when zoomed > 1x) -> must immediately return the
        //    existing preview fallback (no blank flash!) while Full decodes in background.
        window_cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.quality = InlineImageQuality::Full;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            *last_probe.borrow(),
            Some((840, 560)),
            "preview fallback must stay visible while full resolution decodes"
        );

        window_cx.run_until_parked();
        let (q_full, w_full, h_full) = cache
            .borrow()
            .loaded_quality_and_size(image_id)
            .expect("upgraded full");
        assert_eq!(q_full, InlineImageQuality::Full);
        assert_eq!((w_full, h_full), (1200, 800));

        window_cx.update(|_, cx| cache.borrow_mut().clear(Some(cx)));
        assert_eq!(cache.borrow().entry_count(), 0);
    }

    #[gpui::test]
    fn bounded_cache_does_not_retry_failed_full_upgrade_on_every_render(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{
            BoundedInlineImageCache, InlineImageEntry, InlineImageEntryState, InlineImageQuality,
        };
        use gpui::{Image, Render, div, img, prelude::*, px};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;

        struct ZoomedImageView {
            cache: Rc<RefCell<BoundedInlineImageCache>>,
            image: Arc<Image>,
        }
        impl Render for ZoomedImageView {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let source = BoundedInlineImageCache::image_source(
                    Rc::clone(&self.cache),
                    Arc::clone(&self.image),
                    InlineImageQuality::Full,
                );
                div().w(px(200.)).h(px(200.)).child(img(source))
            }
        }

        // Valid preview render image, paired with corrupted source bytes so `Full` decode fails.
        let valid_png = encode_test_png(120, 80, false);
        let valid_img = Image::from_bytes(ImageFormat::PNG, valid_png);
        let (preview_render, _) = super::decode_preview_render_image(&valid_img)
            .expect("decode valid preview")
            .expect("preview image");

        let broken_image = Arc::new(Image::from_bytes(
            ImageFormat::PNG,
            b"not-a-valid-png".to_vec(),
        ));
        let broken_id = broken_image.id();
        let cache = Rc::new(RefCell::new(BoundedInlineImageCache::new()));
        cache.borrow_mut().entries.insert(
            broken_id,
            InlineImageEntry {
                last_used: 1,
                state: InlineImageEntryState::Loaded {
                    image: preview_render,
                    quality: InlineImageQuality::Preview,
                    full_failed: false,
                },
            },
        );

        let (view, mut window_cx) = cx.add_window_view(|_, _| ZoomedImageView {
            cache: Rc::clone(&cache),
            image: Arc::clone(&broken_image),
        });
        let window_cx = &mut window_cx;

        // First render attempts Full upgrade, which fails and keeps Preview fallback.
        window_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();

        // Second render must NOT spawn another failing Full decode task.
        window_cx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.draw(cx).clear(cx);
        });
        let is_loading_again = matches!(
            cache.borrow().entries.get(&broken_id).map(|e| &e.state),
            Some(InlineImageEntryState::Loading { .. })
        );
        assert!(
            !is_loading_again,
            "failed Full upgrade must not infinitely re-spawn decode tasks on every render"
        );

        window_cx.update(|_, cx| cache.borrow_mut().clear(Some(cx)));
    }

    #[gpui::test]
    fn inline_image_container_animates_multiframe_gif_in_preview_quality(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{
            BoundedInlineImageCache, InlineImageQuality, build_inline_image_container_with_source,
        };
        use gpui::{Image, Render, prelude::*};
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;
        use std::time::Duration;

        struct InlineGifView {
            cache: Rc<RefCell<BoundedInlineImageCache>>,
            image: Arc<Image>,
        }
        impl Render for InlineGifView {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let id = self.image.id();
                let source = BoundedInlineImageCache::image_source(
                    Rc::clone(&self.cache),
                    Arc::clone(&self.image),
                    InlineImageQuality::Preview,
                );
                build_inline_image_container_with_source(("inline-gif", id), source, 64.0, 48.0)
            }
        }

        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            let delay = image::Delay::from_numer_denom_ms(10, 1);
            let frame0 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(32, 24, image::Rgba([125, 126, 126, 255])),
                0,
                0,
                delay,
            );
            let frame1 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(32, 24, image::Rgba([40, 180, 250, 255])),
                0,
                0,
                delay,
            );
            encoder
                .encode_frames([frame0, frame1])
                .expect("encode animated gif");
        }

        let gif = Arc::new(Image::from_bytes(ImageFormat::GIF, gif_bytes));
        let gif_id = gif.id();
        let cache = Rc::new(RefCell::new(BoundedInlineImageCache::new()));
        let (view, mut window_cx) = cx.add_window_view(|_, _| InlineGifView {
            cache: Rc::clone(&cache),
            image: Arc::clone(&gif),
        });
        let window_cx = &mut window_cx;

        window_cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();

        let render_img = cache
            .borrow()
            .loaded_render_image(gif_id)
            .expect("GIF should decode into RenderImage");
        assert_eq!(render_img.frame_count(), 2);

        window_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.has_image_frame_atlas_entry(render_img.id, 0));
        });

        std::thread::sleep(Duration::from_millis(25));
        window_cx.update(|window, cx| {
            assert!(
                window.run_next_frame_callbacks(cx) > 0,
                "inline animated GIF must schedule a next-frame callback"
            );
            window.draw(cx).clear(cx);
            assert!(
                window.has_image_frame_atlas_entry(render_img.id, 1),
                "inline animated GIF must advance to and paint frame 1"
            );
        });

        window_cx.update(|window, cx| {
            cache.borrow_mut().clear(Some(cx));
            window.remove_window();
        });
        drop(view);
    }
}
