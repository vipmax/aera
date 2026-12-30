use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Bounds, ClipboardItem, Context, CursorStyle, EventEmitter, FocusHandle, Focusable, FontWeight,
    Image, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    PinchEvent, Pixels, Point, ScrollDelta, ScrollEvent, SharedString, Task, Window, canvas, div,
    img, prelude::*, px, rgba, svg,
};

use crate::inline_image::{BoundedInlineImageCache, INLINE_IMAGE_FALLBACK_SIZE};
use crate::theme::{CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, ChatTheme};

pub const MIN_IMAGE_ZOOM: f32 = 0.05;
pub const MAX_IMAGE_ZOOM: f32 = 8.0;
const ZOOM_STEP_FACTOR: f32 = 1.25;
const STAGE_PADDING_PX: f32 = 48.0;
const DRAG_THRESHOLD_PX: f32 = 4.0;
const PAN_KEY_STEP_PX: f32 = 48.0;
const COPIED_BADGE_DURATION: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug)]
pub struct ImageViewerItem {
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
    pub title: Option<SharedString>,
    pub source_path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct OpenImageViewerRequested {
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
    pub title: Option<SharedString>,
    pub items: Arc<[ImageViewerItem]>,
    pub current_index: usize,
}

impl OpenImageViewerRequested {
    pub fn single(image: Arc<Image>, width: u32, height: u32, title: Option<SharedString>) -> Self {
        let item = ImageViewerItem {
            image: image.clone(),
            width,
            height,
            title: title.clone(),
            source_path: None,
        };
        Self {
            image,
            width,
            height,
            title,
            items: Arc::from([item]),
            current_index: 0,
        }
    }

    pub fn with_source_path(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut items: Vec<ImageViewerItem> = self.items.iter().cloned().collect();
        if let Some(item) = items.get_mut(self.current_index) {
            item.source_path = Some(path);
        }
        self.items = Arc::from(items);
        self
    }

    pub fn gallery(items: impl Into<Arc<[ImageViewerItem]>>, current_index: usize) -> Option<Self> {
        let items: Arc<[ImageViewerItem]> = items.into();
        if items.is_empty() {
            return None;
        }
        let idx = current_index.min(items.len() - 1);
        let cur = &items[idx];
        Some(Self {
            image: cur.image.clone(),
            width: cur.width,
            height: cur.height,
            title: cur.title.clone(),
            items,
            current_index: idx,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageViewerClosed;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomMode {
    Fit,
    Custom(f32),
}

pub fn resolve_image_dimensions(image: &Image, width: u32, height: u32) -> (u32, u32) {
    if width > 0 && height > 0 {
        return (width, height);
    }
    if !image.bytes.is_empty()
        && let Ok(reader) = image::ImageReader::new(Cursor::new(&image.bytes)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
        && w > 0
        && h > 0
    {
        return (w, h);
    }
    INLINE_IMAGE_FALLBACK_SIZE
}

pub fn compute_fit_scale(stage_w: f32, stage_h: f32, nat_w: f32, nat_h: f32) -> f32 {
    if !stage_w.is_finite()
        || !stage_h.is_finite()
        || !nat_w.is_finite()
        || !nat_h.is_finite()
        || stage_w <= 1.0
        || stage_h <= 1.0
        || nat_w <= 0.0
        || nat_h <= 0.0
    {
        return 1.0;
    }
    let avail_w = (stage_w - STAGE_PADDING_PX).max(32.0);
    let avail_h = (stage_h - STAGE_PADDING_PX).max(32.0);
    (avail_w / nat_w)
        .min(avail_h / nat_h)
        .min(1.0)
        .clamp(MIN_IMAGE_ZOOM, MAX_IMAGE_ZOOM)
}

pub fn clamp_pan(
    pan: Point<f32>,
    disp_w: f32,
    disp_h: f32,
    stage_w: f32,
    stage_h: f32,
) -> Point<f32> {
    if !stage_w.is_finite() || !stage_h.is_finite() || stage_w <= 1.0 || stage_h <= 1.0 {
        return Point::default();
    }
    let margin = 24.0;
    let max_x = if disp_w > stage_w - STAGE_PADDING_PX {
        ((disp_w - stage_w) * 0.5 + margin).max(0.0)
    } else {
        0.0
    };
    let max_y = if disp_h > stage_h - STAGE_PADDING_PX {
        ((disp_h - stage_h) * 0.5 + margin).max(0.0)
    } else {
        0.0
    };
    Point::new(pan.x.clamp(-max_x, max_x), pan.y.clamp(-max_y, max_y))
}

pub fn zoom_pan_around_cursor(
    old_pan: Point<f32>,
    old_scale: f32,
    new_scale: f32,
    cursor_rel_stage_center: Point<f32>,
) -> Point<f32> {
    let ratio = new_scale / old_scale.max(0.001);
    Point::new(
        cursor_rel_stage_center.x - (cursor_rel_stage_center.x - old_pan.x) * ratio,
        cursor_rel_stage_center.y - (cursor_rel_stage_center.y - old_pan.y) * ratio,
    )
}

pub struct ImageViewerModal {
    focus_handle: FocusHandle,
    items: Arc<[ImageViewerItem]>,
    current_index: usize,
    nat_width: u32,
    nat_height: u32,
    title_label: SharedString,
    counter_label: Option<SharedString>,
    dims_label: SharedString,
    theme: ChatTheme,
    zoom_mode: ZoomMode,
    pan: Point<f32>,
    stage_bounds: Rc<Cell<Bounds<Pixels>>>,
    drag_start: Option<Point<Pixels>>,
    drag_last: Option<Point<Pixels>>,
    drag_moved: bool,
    drag_started_on_image: bool,
    seen_single_mouse_down: bool,
    copied: bool,
    copied_seq: u64,
    copied_path: bool,
    copied_path_seq: u64,
    needs_initial_focus: bool,
    pub previous_focus: Option<FocusHandle>,
    copied_task: Option<Task<()>>,
    copied_path_task: Option<Task<()>>,
    image_cache: Rc<RefCell<BoundedInlineImageCache>>,
}

impl std::fmt::Debug for ImageViewerModal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageViewerModal")
            .field("current_index", &self.current_index)
            .field("image_count", &self.items.len())
            .field("nat_width", &self.nat_width)
            .field("nat_height", &self.nat_height)
            .field("title", &self.current_item().title)
            .field("zoom_mode", &self.zoom_mode)
            .field("pan", &self.pan)
            .field("copied", &self.copied)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<ImageViewerClosed> for ImageViewerModal {}

impl Focusable for ImageViewerModal {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ImageViewerModal {
    pub fn new(req: OpenImageViewerRequested, theme: ChatTheme, cx: &mut Context<Self>) -> Self {
        let (items, current_index) = if req.items.is_empty() {
            (
                Arc::from([ImageViewerItem {
                    image: req.image,
                    width: req.width,
                    height: req.height,
                    title: req.title,
                    source_path: None,
                }]),
                0,
            )
        } else {
            let idx = req.current_index.min(req.items.len() - 1);
            (req.items, idx)
        };
        let cur = &items[current_index];
        let (nat_width, nat_height) = resolve_image_dimensions(&cur.image, cur.width, cur.height);
        let (title_label, counter_label, dims_label) =
            Self::build_labels(cur, current_index, items.len(), nat_width, nat_height);
        cx.on_release(|this: &mut Self, cx| {
            this.image_cache.borrow_mut().clear(Some(cx));
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            items,
            current_index,
            nat_width,
            nat_height,
            title_label,
            counter_label,
            dims_label,
            theme,
            zoom_mode: ZoomMode::Fit,
            pan: Point::default(),
            stage_bounds: Rc::new(Cell::new(Bounds::default())),
            drag_start: None,
            drag_last: None,
            drag_moved: false,
            drag_started_on_image: false,
            seen_single_mouse_down: false,
            copied: false,
            copied_seq: 0,
            copied_path: false,
            copied_path_seq: 0,
            needs_initial_focus: true,
            previous_focus: None,
            copied_task: None,
            copied_path_task: None,
            image_cache: Rc::new(RefCell::new(BoundedInlineImageCache::new())),
        }
    }

    fn build_labels(
        item: &ImageViewerItem,
        current_index: usize,
        total: usize,
        nat_width: u32,
        nat_height: u32,
    ) -> (SharedString, Option<SharedString>, SharedString) {
        let title_label = item
            .title
            .clone()
            .unwrap_or_else(|| SharedString::new_static("Image"));
        let counter_label =
            (total > 1).then(|| SharedString::from(format!("{} / {}", current_index + 1, total)));
        let dims_label = SharedString::from(format!("{nat_width} × {nat_height}"));
        (title_label, counter_label, dims_label)
    }

    fn current_item(&self) -> &ImageViewerItem {
        &self.items[self.current_index]
    }

    pub fn image_count(&self) -> usize {
        self.items.len()
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    pub fn current_title(&self) -> Option<&str> {
        self.current_item().title.as_deref()
    }

    pub fn has_prev(&self) -> bool {
        self.current_index > 0
    }

    pub fn has_next(&self) -> bool {
        self.current_index + 1 < self.items.len()
    }

    pub fn show_index(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if index >= self.items.len() || index == self.current_index {
            return false;
        }
        self.current_index = index;
        let item = &self.items[index];
        let active_id = item.image.id();
        self.image_cache
            .borrow_mut()
            .retain_where(|id| id == active_id, cx);
        let (nat_width, nat_height) =
            resolve_image_dimensions(&item.image, item.width, item.height);
        let (title_label, counter_label, dims_label) =
            Self::build_labels(item, index, self.items.len(), nat_width, nat_height);
        self.nat_width = nat_width;
        self.nat_height = nat_height;
        self.title_label = title_label;
        self.counter_label = counter_label;
        self.dims_label = dims_label;
        self.zoom_mode = ZoomMode::Fit;
        self.pan = Point::default();
        self.drag_start = None;
        self.drag_last = None;
        self.drag_moved = false;
        self.drag_started_on_image = false;
        self.copied = false;
        self.copied_seq = self.copied_seq.wrapping_add(1);
        self.copied_task = None;
        cx.notify();
        true
    }

    pub fn prev_image(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(prev) = self.current_index.checked_sub(1) {
            self.show_index(prev, cx)
        } else {
            false
        }
    }

    pub fn next_image(&mut self, cx: &mut Context<Self>) -> bool {
        self.current_index + 1 < self.items.len() && self.show_index(self.current_index + 1, cx)
    }

    pub fn set_theme(&mut self, theme: ChatTheme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn zoom_mode(&self) -> ZoomMode {
        self.zoom_mode
    }

    pub fn pan(&self) -> Point<f32> {
        self.pan
    }

    pub fn natural_size(&self) -> (u32, u32) {
        (self.nat_width, self.nat_height)
    }

    pub fn is_copied(&self) -> bool {
        self.copied
    }

    pub fn current_scale(&self) -> f32 {
        let bounds = self.stage_bounds.get();
        let stage_w: f32 = bounds.size.width.into();
        let stage_h: f32 = bounds.size.height.into();
        let nat_w = self.nat_width.max(1) as f32;
        let nat_h = self.nat_height.max(1) as f32;
        match self.zoom_mode {
            ZoomMode::Fit => compute_fit_scale(stage_w, stage_h, nat_w, nat_h),
            ZoomMode::Custom(scale) => scale.clamp(MIN_IMAGE_ZOOM, MAX_IMAGE_ZOOM),
        }
    }

    fn stage_size_f32(&self) -> (f32, f32) {
        let bounds = self.stage_bounds.get();
        (bounds.size.width.into(), bounds.size.height.into())
    }

    fn current_image_rect(&self) -> Option<Bounds<Pixels>> {
        let bounds = self.stage_bounds.get();
        let stage_w: f32 = bounds.size.width.into();
        let stage_h: f32 = bounds.size.height.into();
        if stage_w <= 1.0 || stage_h <= 1.0 {
            return None;
        }
        let scale = self.current_scale();
        let disp_w = self.nat_width.max(1) as f32 * scale;
        let disp_h = self.nat_height.max(1) as f32 * scale;
        let clamped = clamp_pan(self.pan, disp_w, disp_h, stage_w, stage_h);
        let center_x = f32::from(bounds.origin.x) + stage_w * 0.5 + clamped.x;
        let center_y = f32::from(bounds.origin.y) + stage_h * 0.5 + clamped.y;
        Some(Bounds::new(
            Point::new(px(center_x - disp_w * 0.5), px(center_y - disp_h * 0.5)),
            gpui::size(px(disp_w), px(disp_h)),
        ))
    }

    pub fn set_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom_mode = ZoomMode::Fit;
        self.pan = Point::default();
        cx.notify();
    }

    pub fn set_actual_size(&mut self, cx: &mut Context<Self>) {
        self.zoom_mode = ZoomMode::Custom(1.0);
        self.pan = Point::default();
        cx.notify();
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.zoom_by_factor_at(ZOOM_STEP_FACTOR, None, cx);
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.zoom_by_factor_at(1.0 / ZOOM_STEP_FACTOR, None, cx);
    }

    pub fn zoom_by_factor_at(
        &mut self,
        factor: f32,
        cursor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let old_scale = self.current_scale();
        let new_scale = (old_scale * factor).clamp(MIN_IMAGE_ZOOM, MAX_IMAGE_ZOOM);
        let (stage_w, stage_h) = self.stage_size_f32();
        let nat_w = self.nat_width.max(1) as f32;
        let nat_h = self.nat_height.max(1) as f32;
        let old_disp_w = nat_w * old_scale;
        let old_disp_h = nat_h * old_scale;
        let clamped_old_pan = clamp_pan(self.pan, old_disp_w, old_disp_h, stage_w, stage_h);

        let new_pan = if let Some(pos) = cursor_pos
            && stage_w > 1.0
            && stage_h > 1.0
        {
            let bounds = self.stage_bounds.get();
            let center_x = f32::from(bounds.origin.x) + stage_w * 0.5;
            let center_y = f32::from(bounds.origin.y) + stage_h * 0.5;
            let rel = Point::new(f32::from(pos.x) - center_x, f32::from(pos.y) - center_y);
            zoom_pan_around_cursor(clamped_old_pan, old_scale, new_scale, rel)
        } else {
            let ratio = new_scale / old_scale.max(0.001);
            Point::new(clamped_old_pan.x * ratio, clamped_old_pan.y * ratio)
        };

        self.zoom_mode = ZoomMode::Custom(new_scale);
        self.pan = clamp_pan(
            new_pan,
            nat_w * new_scale,
            nat_h * new_scale,
            stage_w,
            stage_h,
        );
        cx.notify();
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let (stage_w, stage_h) = self.stage_size_f32();
        let scale = self.current_scale();
        let disp_w = self.nat_width.max(1) as f32 * scale;
        let disp_h = self.nat_height.max(1) as f32 * scale;
        self.pan = clamp_pan(
            Point::new(self.pan.x + dx, self.pan.y + dy),
            disp_w,
            disp_h,
            stage_w,
            stage_h,
        );
        cx.notify();
    }

    pub fn copy_image(&mut self, cx: &mut Context<Self>) {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_image(&self.current_item().image),
        );
        self.copied = true;
        self.copied_seq = self.copied_seq.wrapping_add(1);
        let seq = self.copied_seq;
        self.copied_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_BADGE_DURATION).await;
            let _ = this.update(cx, |viewer, cx| {
                if viewer.copied_seq == seq {
                    viewer.copied = false;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub fn close(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let (Some(win), Some(prev)) = (window, self.previous_focus.take()) {
            win.focus(&prev, cx);
        }
        cx.emit(ImageViewerClosed);
    }

    const EXTERNAL_OPEN_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M5 11L11 5"/><path d="M6.2 5H11V9.8"/></svg>"#;
    const COPY_PATH_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><rect x="5.2" y="5.2" width="8.3" height="8.3" rx="1.6"/><path d="M10.8 5.2V3.9a1.4 1.4 0 0 0-1.4-1.4H3.9a1.4 1.4 0 0 0-1.4 1.4v5.5a1.4 1.4 0 0 0 1.4 1.4h1.3"/></svg>"#;

    pub fn copy_path(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.current_item().source_path.as_ref() else {
            return;
        };
        let text = path.to_string_lossy().into_owned();
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(text),
        );
        self.copied_path = true;
        self.copied_path_seq = self.copied_path_seq.wrapping_add(1);
        let seq = self.copied_path_seq;
        self.copied_path_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_BADGE_DURATION).await;
            let _ = this.update(cx, |viewer, cx| {
                if viewer.copied_path_seq == seq {
                    viewer.copied_path = false;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub fn reveal_current(&self, cx: &mut Context<Self>) {
        if let Some(path) = self.current_item().source_path.as_ref()
            && path.exists()
        {
            cx.reveal_path(path);
        }
    }

    pub fn open_current_with_system(&self, cx: &mut Context<Self>) {
        if let Some(path) = self.current_item().source_path.as_ref()
            && path.is_file()
        {
            cx.open_with_system(path);
        }
    }

    fn toggle_double_click_zoom(&mut self, cursor_pos: Point<Pixels>, cx: &mut Context<Self>) {
        let (stage_w, stage_h) = self.stage_size_f32();
        let fit_scale = compute_fit_scale(
            stage_w,
            stage_h,
            self.nat_width.max(1) as f32,
            self.nat_height.max(1) as f32,
        );
        if matches!(self.zoom_mode, ZoomMode::Fit) {
            let target = if fit_scale < 0.98 { 1.0 } else { 2.0 };
            let factor = target / fit_scale.max(0.001);
            self.zoom_by_factor_at(factor, Some(cursor_pos), cx);
        } else {
            self.set_fit(cx);
        }
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let mods = &ks.modifiers;
        let no_primary = !mods.control && !mods.alt;
        match ks.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close(Some(window), cx);
            }
            "=" | "+" if no_primary => {
                cx.stop_propagation();
                self.zoom_in(cx);
            }
            "-" | "_" if no_primary => {
                cx.stop_propagation();
                self.zoom_out(cx);
            }
            "0" if no_primary => {
                cx.stop_propagation();
                self.set_fit(cx);
            }
            "1" if no_primary => {
                cx.stop_propagation();
                self.set_actual_size(cx);
            }
            "c" if aera_ui::is_primary_modifier(mods) && mods.shift && !mods.alt => {
                cx.stop_propagation();
                self.copy_path(cx);
            }
            "c" if aera_ui::is_primary_modifier(mods) && !mods.alt => {
                cx.stop_propagation();
                self.copy_image(cx);
            }
            "r" if aera_ui::is_primary_modifier(mods) && mods.shift && !mods.alt => {
                cx.stop_propagation();
                self.reveal_current(cx);
            }
            "left" if !mods.modified() => {
                cx.stop_propagation();
                if self.items.len() > 1 {
                    self.prev_image(cx);
                } else {
                    self.pan_by(PAN_KEY_STEP_PX, 0.0, cx);
                }
            }
            "right" if !mods.modified() => {
                cx.stop_propagation();
                if self.items.len() > 1 {
                    self.next_image(cx);
                } else {
                    self.pan_by(-PAN_KEY_STEP_PX, 0.0, cx);
                }
            }
            "up" if !mods.modified() => {
                cx.stop_propagation();
                self.pan_by(0.0, PAN_KEY_STEP_PX, cx);
            }
            "down" if !mods.modified() => {
                cx.stop_propagation();
                self.pan_by(0.0, -PAN_KEY_STEP_PX, cx);
            }
            _ => {}
        }
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let zoom_modifier = ev.modifiers.platform || ev.modifiers.control;
        if let ScrollDelta::Pixels(delta) = ev.delta
            && !zoom_modifier
        {
            let dx = f32::from(delta.x);
            let dy = f32::from(delta.y);
            if dx.is_finite() && dy.is_finite() && (dx.abs() >= 0.01 || dy.abs() >= 0.01) {
                self.pan_by(dx, dy, cx);
            }
            return;
        }
        let dy = match ev.delta {
            ScrollDelta::Lines(delta) => delta.y * 36.0,
            ScrollDelta::Pixels(delta) => f32::from(delta.y),
            ScrollDelta::Pages(delta) => delta.y * 108.0,
        };
        if !dy.is_finite() || dy.abs() < 0.01 {
            return;
        }
        let factor = 1.0035_f32.powf(dy).clamp(0.5, 2.0);
        self.zoom_by_factor_at(factor, Some(ev.position), cx);
    }

    fn handle_pinch(&mut self, ev: &PinchEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if ev.delta.abs() < 0.0005 {
            return;
        }
        let factor = (1.0 + ev.delta).clamp(0.5, 2.0);
        self.zoom_by_factor_at(factor, Some(ev.position), cx);
    }

    fn can_pan_with_drag(&self) -> bool {
        let (stage_w, stage_h) = self.stage_size_f32();
        if stage_w <= 1.0 || stage_h <= 1.0 {
            return false;
        }
        let scale = self.current_scale();
        let disp_w = self.nat_width.max(1) as f32 * scale;
        let disp_h = self.nat_height.max(1) as f32 * scale;
        disp_w > stage_w - STAGE_PADDING_PX || disp_h > stage_h - STAGE_PADDING_PX
    }

    fn toolbar_btn(
        &self,
        id: &'static str,
        label: impl Into<gpui::SharedString>,
        width: Pixels,
        active: bool,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let t = &self.theme;
        let hover_bg = if active {
            t.accent_tint_hover_bg
        } else {
            t.hover
        };
        div()
            .id(id)
            .w(width)
            .h(px(26.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .whitespace_nowrap()
            .text_size(px(12.))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .bg(if active { t.accent_tint_bg } else { t.control })
            .text_color(if active { t.accent } else { t.fg })
            .cursor(CursorStyle::PointingHand)
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(on_click))
            .child(label.into())
    }

    fn nav_arrow_btn(
        &self,
        id: &'static str,
        icon_svg: &'static [u8],
        enabled: bool,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let t = &self.theme;
        let hover_bg = t.hover;
        let icon_color = if enabled { t.fg } else { t.dim };
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .w(px(36.))
            .h(px(36.))
            .rounded_full()
            .bg(t.surface_elevated)
            .border_1()
            .border_color(t.border)
            .shadow_md()
            .flex()
            .items_center()
            .justify_center()
            .when(!enabled, |d| d.opacity(0.45))
            .cursor(if enabled {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            })
            .when(enabled, |d| d.hover(move |s| s.bg(hover_bg)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(enabled, |d| d.on_click(cx.listener(on_click)))
            .when(!enabled, |d| {
                d.on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .child(
                svg()
                    .data(icon_svg)
                    .size(aera_ui::icon_px(16.))
                    .text_color(icon_color),
            )
    }
}

impl Render for ImageViewerModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_initial_focus {
            self.needs_initial_focus = false;
            self.previous_focus = window.focused(cx);
            window.focus(&self.focus_handle, cx);
        }

        let t = &self.theme;
        let bounds = self.stage_bounds.get();
        let stage_w: f32 = bounds.size.width.into();
        let stage_h: f32 = bounds.size.height.into();
        let has_stage = stage_w > 1.0 && stage_h > 1.0;

        let scale = self.current_scale();
        let zoom_pct = (scale * 100.0).round() as u32;
        let nat_w = self.nat_width.max(1) as f32;
        let nat_h = self.nat_height.max(1) as f32;
        let disp_w = nat_w * scale;
        let disp_h = nat_h * scale;
        let clamped_pan = clamp_pan(self.pan, disp_w, disp_h, stage_w, stage_h);

        let is_fit = matches!(self.zoom_mode, ZoomMode::Fit);
        let is_actual = !is_fit && (scale - 1.0).abs() < 0.005;
        let can_pan = self.can_pan_with_drag();
        let stage_cursor = if self.drag_last.is_some() && can_pan {
            CursorStyle::ClosedHand
        } else if can_pan {
            CursorStyle::OpenHand
        } else {
            CursorStyle::Arrow
        };

        let current_image = self.current_item().image.clone();
        let title_label = self.title_label.clone();
        let counter_label = self.counter_label.clone();
        let dims_label = self.dims_label.clone();
        let reveal_path = self.current_item().source_path.clone();
        let copy_label = if self.copied { "Copied ✓" } else { "Copy" };

        let stage_bounds_cell = self.stage_bounds.clone();
        let weak_for_bounds = cx.weak_entity();
        let measure_canvas = canvas(
            move |measured_bounds, window, _| {
                let prev = stage_bounds_cell.get();
                stage_bounds_cell.set(measured_bounds);
                if (f32::from(prev.size.width) - f32::from(measured_bounds.size.width)).abs() > 0.5
                    || (f32::from(prev.size.height) - f32::from(measured_bounds.size.height)).abs()
                        > 0.5
                {
                    let weak = weak_for_bounds.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();

        let current_image_id = current_image.id();
        let image_source = BoundedInlineImageCache::image_source(
            Rc::clone(&self.image_cache),
            current_image,
            crate::inline_image::InlineImageQuality::Full,
        );
        let fallback_bg = t.surface_elevated;
        let fallback_border = t.border;
        let fallback_fg = t.muted;
        let make_fallback = move || {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(fallback_bg)
                .border_1()
                .border_color(fallback_border)
                .text_size(px(12.5))
                .text_color(fallback_fg)
                .child("Failed to decode image")
                .into_any_element()
        };
        let image_surface = if has_stage || !is_fit {
            div()
                .id("image-viewer-frame")
                .relative()
                .flex_none()
                .left(px(clamped_pan.x))
                .top(px(clamped_pan.y))
                .w(px(disp_w.max(1.0)))
                .h(px(disp_h.max(1.0)))
                .rounded(px(6.))
                .overflow_hidden()
                .cursor(if can_pan {
                    if self.drag_last.is_some() {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    }
                } else {
                    CursorStyle::Arrow
                })
                .child(
                    img(image_source)
                        .id(("image-viewer-img", current_image_id))
                        .size_full()
                        .object_fit(ObjectFit::Fill)
                        .with_fallback(make_fallback),
                )
                .into_any_element()
        } else {
            div()
                .id("image-viewer-frame")
                .size_full()
                .p(px(STAGE_PADDING_PX * 0.5))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(image_source)
                        .id(("image-viewer-img", current_image_id))
                        .w_full()
                        .h_full()
                        .max_w(px(nat_w))
                        .max_h(px(nat_h))
                        .object_fit(ObjectFit::Contain)
                        .with_fallback(make_fallback),
                )
                .into_any_element()
        };

        let toolbar = div()
            .id("image-viewer-toolbar")
            .w_full()
            .flex_none()
            .px(px(16.))
            .pt(px(14.))
            .pb(px(10.))
            .flex()
            .items_center()
            .justify_end()
            .gap(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("image-viewer-toolbar-pill")
                    .debug_selector(|| "image-viewer-toolbar-pill".to_string())
                    .px(px(6.))
                    .h(px(34.))
                    .rounded(px(9.))
                    .bg(t.surface_elevated)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .pl(px(6.))
                            .pr(px(2.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.fg)
                                    .child(title_label),
                            )
                            .when_some(counter_label, |row, counter| {
                                row.child(
                                    div()
                                        .id("image-viewer-counter")
                                        .whitespace_nowrap()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text)
                                        .child(counter),
                                )
                            })
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_size(px(11.5))
                                    .text_color(t.muted)
                                    .child(dims_label),
                            ),
                    )
                    .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                    .child(self.toolbar_btn(
                        "image-viewer-zoom-out",
                        "−",
                        px(26.),
                        false,
                        |this, _, _, cx| this.zoom_out(cx),
                        cx,
                    ))
                    .child(
                        div()
                            .id("image-viewer-zoom-pct")
                            .w(px(48.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text)
                            .child(format!("{zoom_pct}%")),
                    )
                    .child(self.toolbar_btn(
                        "image-viewer-zoom-in",
                        "+",
                        px(26.),
                        false,
                        |this, _, _, cx| this.zoom_in(cx),
                        cx,
                    ))
                    .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                    .child(self.toolbar_btn(
                        "image-viewer-fit",
                        "Fit",
                        px(38.),
                        is_fit,
                        |this, _, _, cx| this.set_fit(cx),
                        cx,
                    ))
                    .child(self.toolbar_btn(
                        "image-viewer-1to1",
                        "1:1",
                        px(38.),
                        is_actual,
                        |this, _, _, cx| this.set_actual_size(cx),
                        cx,
                    ))
                    .child(div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(t.border))
                    .when_some(reveal_path, |pill, path| {
                        let hover_bg = t.hover;
                        let icon_color = t.fg;
                        let open_path = path.clone();
                        let copy_path_active = self.copied_path;
                        let copy_path_color = if copy_path_active { t.success } else { t.fg };
                        pill.child(
                            div()
                                .id("image-viewer-copy-path")
                                .w(px(28.))
                                .h(px(26.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(if copy_path_active {
                                    t.success_bg
                                } else {
                                    gpui::transparent_black()
                                })
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(hover_bg))
                                .tooltip(|_, cx| {
                                    crate::agent_panel::HeaderTooltip::new("Copy Path", cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_path(cx);
                                }))
                                .child(
                                    svg()
                                        .data(Self::COPY_PATH_SVG)
                                        .size(aera_ui::icon_px(13.))
                                        .flex_shrink_0()
                                        .text_color(copy_path_color),
                                ),
                        )
                        .child(
                            div()
                                .id("image-viewer-reveal")
                                .w(px(28.))
                                .h(px(26.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(hover_bg))
                                .tooltip(|_, cx| {
                                    crate::agent_panel::HeaderTooltip::new(
                                        crate::chat_view::reveal_in_file_manager_label(),
                                        cx,
                                    )
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    if path.exists() {
                                        cx.reveal_path(&path);
                                    }
                                })
                                .child(
                                    svg()
                                        .data(crate::inline_file::FOLDER_PILL_SVG)
                                        .size(aera_ui::icon_px(14.))
                                        .flex_shrink_0()
                                        .text_color(icon_color),
                                ),
                        )
                        .child(
                            div()
                                .id("image-viewer-open-external")
                                .px(px(8.))
                                .h(px(26.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .bg(t.control)
                                .text_color(t.fg)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    if open_path.is_file() {
                                        cx.open_with_system(&open_path);
                                    }
                                })
                                .child("Open")
                                .child(
                                    svg()
                                        .data(Self::EXTERNAL_OPEN_SVG)
                                        .size(aera_ui::icon_px(12.))
                                        .flex_shrink_0()
                                        .text_color(t.muted),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("image-viewer-copy")
                            .w(px(76.))
                            .h(px(26.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .bg(if self.copied { t.success_bg } else { t.control })
                            .text_color(if self.copied { t.success } else { t.fg })
                            .cursor(CursorStyle::PointingHand)
                            .hover({
                                let hover_bg = if self.copied { t.success_bg } else { t.hover };
                                move |s| s.bg(hover_bg)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy_image(cx);
                            }))
                            .child(copy_label),
                    )
                    .child(
                        div()
                            .id("image-viewer-close")
                            .w(px(26.))
                            .h(px(26.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .text_color(t.muted)
                            .cursor(CursorStyle::PointingHand)
                            .hover({
                                let hover_bg = t.hover;
                                let fg = t.fg;
                                move |s| s.bg(hover_bg).text_color(fg)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close(Some(window), cx);
                            }))
                            .child("✕"),
                    ),
            );

        div()
            .id("image-viewer-modal")
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.focus_handle)
            .key_context("ImageViewer")
            .bg(rgba(0x0A0B0DE0))
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.handle_scroll(ev, cx);
            }))
            .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                this.handle_pinch(ev, cx);
            }))
            .child(toolbar)
            .child(
                div()
                    .id("image-viewer-stage")
                    .relative()
                    .flex_1()
                    .w_full()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor(stage_cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus_handle, cx);
                            let on_image = this
                                .current_image_rect()
                                .is_some_and(|rect| rect.contains(&ev.position));
                            if ev.click_count >= 2 {
                                this.drag_start = None;
                                this.drag_last = None;
                                this.drag_moved = false;
                                this.drag_started_on_image = false;
                                if on_image && this.seen_single_mouse_down {
                                    this.toggle_double_click_zoom(ev.position, cx);
                                }
                                return;
                            }
                            this.seen_single_mouse_down = true;
                            this.drag_start = Some(ev.position);
                            this.drag_last = Some(ev.position);
                            this.drag_moved = false;
                            this.drag_started_on_image = on_image;
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        let Some(last) = this.drag_last else {
                            return;
                        };
                        if let Some(start) = this.drag_start
                            && !this.drag_moved
                        {
                            let ddx = f32::from(ev.position.x - start.x);
                            let ddy = f32::from(ev.position.y - start.y);
                            if ddx * ddx + ddy * ddy > DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
                                this.drag_moved = true;
                            }
                        }
                        let dx = f32::from(ev.position.x - last.x);
                        let dy = f32::from(ev.position.y - last.y);
                        this.drag_last = Some(ev.position);
                        if this.drag_started_on_image || this.can_pan_with_drag() {
                            this.pan_by(dx, dy, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                            cx.stop_propagation();
                            let had_drag_start = this.drag_start.is_some();
                            let moved = this.drag_moved;
                            let on_image = this.drag_started_on_image;
                            this.drag_start = None;
                            this.drag_last = None;
                            this.drag_moved = false;
                            this.drag_started_on_image = false;
                            if had_drag_start && ev.click_count <= 1 && !moved && !on_image {
                                this.close(Some(window), cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.drag_start = None;
                            this.drag_last = None;
                            this.drag_moved = false;
                            this.drag_started_on_image = false;
                            cx.notify();
                        }),
                    )
                    .child(measure_canvas)
                    .child(image_surface)
                    .when(self.items.len() > 1, |stage| {
                        let has_prev = self.has_prev();
                        let has_next = self.has_next();
                        stage
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(px(16.))
                                    .flex()
                                    .items_center()
                                    .child(self.nav_arrow_btn(
                                        "image-viewer-prev",
                                        CHEVRON_LEFT_SVG,
                                        has_prev,
                                        |this, _, window, cx| {
                                            window.focus(&this.focus_handle, cx);
                                            this.prev_image(cx);
                                        },
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right(px(16.))
                                    .flex()
                                    .items_center()
                                    .child(self.nav_arrow_btn(
                                        "image-viewer-next",
                                        CHEVRON_RIGHT_SVG,
                                        has_next,
                                        |this, _, window, cx| {
                                            window.focus(&this.focus_handle, cx);
                                            this.next_image(cx);
                                        },
                                        cx,
                                    )),
                            )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ImageFormat;

    fn sample_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([64, 140, 220, 255]));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    }

    #[test]
    fn resolve_image_dimensions_uses_explicit_or_decodes_bytes() {
        let png = sample_png_bytes(32, 18);
        let img = Image::from_bytes(ImageFormat::PNG, png);
        assert_eq!(resolve_image_dimensions(&img, 100, 50), (100, 50));
        assert_eq!(resolve_image_dimensions(&img, 0, 0), (32, 18));

        let empty = Image::from_bytes(ImageFormat::PNG, Vec::new());
        assert_eq!(
            resolve_image_dimensions(&empty, 0, 0),
            INLINE_IMAGE_FALLBACK_SIZE
        );
    }

    #[test]
    fn compute_fit_scale_caps_at_actual_size_and_shrinks_large_images() {
        assert!((compute_fit_scale(1000.0, 800.0, 200.0, 100.0) - 1.0).abs() < 1e-4);
        // Available = (1000 - 48, 800 - 48) = (952, 752); 1904x752 -> 0.5
        assert!((compute_fit_scale(1000.0, 800.0, 1904.0, 752.0) - 0.5).abs() < 1e-4);
        assert!((compute_fit_scale(0.0, 0.0, 500.0, 500.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn clamp_pan_centers_small_images_and_bounds_large_images() {
        let small = clamp_pan(Point::new(120.0, -80.0), 300.0, 200.0, 800.0, 600.0);
        assert_eq!(small, Point::default());

        let large = clamp_pan(Point::new(500.0, -500.0), 1200.0, 1000.0, 800.0, 600.0);
        // max_x = (1200 - 800)/2 + 24 = 224; max_y = (1000 - 600)/2 + 24 = 224
        assert!((large.x - 224.0).abs() < 1e-4);
        assert!((large.y + 224.0).abs() < 1e-4);
    }

    #[test]
    fn zoom_pan_around_cursor_keeps_cursor_anchor_fixed() {
        // Cursor at +100px right of stage center, initial pan 0, zooming 1x -> 2x
        // should shift image center left by 100px so the point under cursor stays put.
        let pan = zoom_pan_around_cursor(Point::new(0.0, 0.0), 1.0, 2.0, Point::new(100.0, -40.0));
        assert!((pan.x + 100.0).abs() < 1e-4);
        assert!((pan.y - 40.0).abs() < 1e-4);
    }

    #[test]
    fn open_image_viewer_requested_gallery_clamps_index_and_rejects_empty() {
        assert!(OpenImageViewerRequested::gallery(Vec::new(), 0).is_none());

        let img1 = Arc::new(Image::from_bytes(
            ImageFormat::PNG,
            sample_png_bytes(40, 20),
        ));
        let img2 = Arc::new(Image::from_bytes(
            ImageFormat::PNG,
            sample_png_bytes(80, 60),
        ));
        let req = OpenImageViewerRequested::gallery(
            vec![
                ImageViewerItem {
                    image: img1,
                    width: 40,
                    height: 20,
                    title: Some(SharedString::new_static("First")),
                    source_path: None,
                },
                ImageViewerItem {
                    image: img2,
                    width: 80,
                    height: 60,
                    title: Some(SharedString::new_static("Second")),
                    source_path: None,
                },
            ],
            99,
        )
        .expect("non-empty gallery");

        assert_eq!(req.current_index, 1);
        assert_eq!(req.items.len(), 2);
        assert_eq!((req.width, req.height), (80, 60));
        assert_eq!(req.title.as_deref(), Some("Second"));
    }

    #[gpui::test]
    fn image_viewer_cache_evicts_previous_gallery_image_and_clears_on_release(
        cx: &mut gpui::TestAppContext,
    ) {
        let img1 = Arc::new(Image::from_bytes(
            ImageFormat::PNG,
            sample_png_bytes(40, 20),
        ));
        let img2 = Arc::new(Image::from_bytes(
            ImageFormat::PNG,
            sample_png_bytes(80, 60),
        ));
        let id1 = img1.id();
        let id2 = img2.id();
        let req = OpenImageViewerRequested::gallery(
            vec![
                ImageViewerItem {
                    image: img1,
                    width: 40,
                    height: 20,
                    title: Some(SharedString::new_static("First")),
                    source_path: None,
                },
                ImageViewerItem {
                    image: img2,
                    width: 80,
                    height: 60,
                    title: Some(SharedString::new_static("Second")),
                    source_path: None,
                },
            ],
            0,
        )
        .expect("gallery request");

        let (modal, mut window_cx) =
            cx.add_window_view(|_, cx| ImageViewerModal::new(req, ChatTheme::default(), cx));
        let window_cx = &mut window_cx;
        let cache_handle = window_cx.read_entity(&modal, |m, _| Rc::clone(&m.image_cache));

        window_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 1);
        assert!(cache_handle.borrow().contains_id(id1));

        window_cx.update(|window, cx| {
            modal.update(cx, ImageViewerModal::next_image);
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 1);
        assert!(!cache_handle.borrow().contains_id(id1));
        assert!(cache_handle.borrow().contains_id(id2));

        window_cx.update(|window, _| {
            window.remove_window();
        });
        drop(modal);
        cx.update(|_| {});
        cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 0);
    }

    fn sample_animated_gif_bytes(w: u32, h: u32, delay_ms: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            let delay = image::Delay::from_numer_denom_ms(delay_ms, 1);
            let frame0 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(w, h, image::Rgba([125, 126, 126, 255])),
                0,
                0,
                delay,
            );
            let frame1 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(w, h, image::Rgba([40, 180, 250, 255])),
                0,
                0,
                delay,
            );
            encoder
                .encode_frames([frame0, frame1])
                .expect("encode animated gif");
        }
        out
    }

    #[gpui::test]
    fn image_viewer_animates_multiframe_gif_past_frame_zero(cx: &mut gpui::TestAppContext) {
        let gif_bytes = sample_animated_gif_bytes(32, 24, 10);
        let gif = Arc::new(Image::from_bytes(ImageFormat::GIF, gif_bytes));
        let gif_id = gif.id();
        let req = OpenImageViewerRequested::single(
            gif,
            32,
            24,
            Some(SharedString::new_static("anim.gif")),
        );

        let (modal, mut window_cx) =
            cx.add_window_view(|_, cx| ImageViewerModal::new(req, ChatTheme::default(), cx));
        let window_cx = &mut window_cx;
        let cache_handle = window_cx.read_entity(&modal, |m, _| Rc::clone(&m.image_cache));

        // First draw triggers async decode; wait for decode completion.
        window_cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();

        let render_img = cache_handle
            .borrow()
            .loaded_render_image(gif_id)
            .expect("GIF should decode into RenderImage");
        assert_eq!(render_img.frame_count(), 2);

        // Draw frame 0 (initializes ImgState.last_frame_time and schedules animation frame).
        window_cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                window.has_image_frame_atlas_entry(render_img.id, 0),
                "frame 0 should be painted"
            );
        });

        // Wait longer than the 10ms frame delay, then run the scheduled animation frame.
        std::thread::sleep(Duration::from_millis(25));
        window_cx.update(|window, cx| {
            assert!(
                window.run_next_frame_callbacks(cx) > 0,
                "animated GIF must schedule a next-frame callback via stateful img(.id(...))"
            );
            window.draw(cx).clear(cx);
            assert!(
                window.has_image_frame_atlas_entry(render_img.id, 1),
                "animated GIF must advance to and paint frame 1"
            );
        });

        window_cx.update(|window, _| {
            window.remove_window();
        });
        drop(modal);
    }
}
