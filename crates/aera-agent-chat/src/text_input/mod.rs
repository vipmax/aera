//! Rich composer input supporting plain text plus inline image attachments, zoom, and drag-and-drop.

mod element;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

pub use aera_ui::text_input::{
    Backspace, Copy, Cut, Delete, DeleteToNextWord, DeleteToPrevWord, Down, End, Home, Left,
    MoveToNextWord, MoveToPrevWord, Newline, Paste, Redo, Right, SelectAll, SelectLeft,
    SelectRight, SelectToNextWord, SelectToPrevWord, Submit, SubmitPrompt, Undo, Up,
};
use aera_ui::text_input::{
    TextEditCore,
    element::{TextSegmentLayout, cursor_screen_pos_in_segments, index_for_segment_mouse_position},
    sync_caret_blink,
};
use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle, EntityInputHandler,
    EventEmitter, ExternalPaths, FocusHandle, Focusable, Image, ImageFormat, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    PinchEvent, Pixels, Render, ScrollEvent, SharedString, StatefulInteractiveElement, Styled,
    Task, UTF16Selection, Window, canvas, div, point, prelude::FluentBuilder as _, px, rgb, size,
};

use self::element::{Segment, TextSegmentElement};
use crate::inline_image::{
    INLINE_IMAGE_MARKER, INLINE_IMAGE_MAX_BYTES, INLINE_IMAGE_MAX_DIM, INLINE_ZOOM_SNAP_CLICK,
    INLINE_ZOOM_SNAP_GESTURE, INLINE_ZOOM_STEP, InlineImage, NormalizedInlineImage, ZoomPillTimer,
    build_inline_image_container, canonical_mime_for_format, compute_inline_zoom_bounds,
    fit_inline_image_size, image_spec_from_path, inline_zoom_factor_from_pinch,
    inline_zoom_factor_from_scroll, normalize_inline_image, render_inline_image_zoom_pill,
    scaled_inline_image_size, step_inline_zoom,
};
use crate::theme::ChatTheme;

#[derive(Clone, Debug)]
pub enum PromptPart {
    Text(String),
    Image(InlineImage),
}

#[derive(Clone, Debug)]
pub struct OpenImageRequested {
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
    pub label: Option<String>,
}

pub fn bind_keys(cx: &mut App) {
    aera_ui::init(cx);
    aera_ui::text_input::bind_keys_for_context(cx, "PromptInput");
}

pub struct PromptInput {
    pub(super) focus_handle: FocusHandle,
    pub(super) core: TextEditCore<Vec<InlineImage>>,
    images: Vec<InlineImage>,
    image_zooms: HashMap<u64, f32>,
    zoom_pill: ZoomPillTimer,
    next_image_id: u64,
    pub(super) segment_layouts: Vec<TextSegmentLayout>,
    viewport_width: Rc<Cell<f32>>,
    layout_revision: u64,
    zoom_revision: u64,
    compact: bool,
    inline_line_height: Option<f32>,
    top_padding: Option<f32>,
    blink_task: Option<Task<()>>,
}

impl std::fmt::Debug for PromptInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptInput")
            .field("content_len", &self.core.content.len())
            .field("images", &self.images.len())
            .field("selected_range", &self.core.selected_range)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<SubmitPrompt> for PromptInput {}
impl EventEmitter<OpenImageRequested> for PromptInput {}

impl Focusable for PromptInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PromptInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            core: TextEditCore::new(placeholder),
            images: Vec::new(),
            image_zooms: HashMap::new(),
            zoom_pill: ZoomPillTimer::default(),
            next_image_id: 1,
            segment_layouts: Vec::new(),
            viewport_width: Rc::new(Cell::new(0.0)),
            layout_revision: 0,
            zoom_revision: 0,
            compact: false,
            inline_line_height: None,
            top_padding: None,
            blink_task: None,
        }
    }

    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn with_inline_line_height(mut self, line_height: f32) -> Self {
        self.inline_line_height = Some(line_height);
        self
    }

    pub fn set_top_padding(&mut self, top_padding: Option<f32>, cx: &mut Context<Self>) {
        let changed = self.top_padding != top_padding;
        self.top_padding = top_padding;
        if changed {
            self.layout_revision = self.layout_revision.wrapping_add(1);
            cx.notify();
        }
    }

    #[inline]
    pub(crate) fn effective_line_height(&self) -> Pixels {
        px(self.inline_line_height.unwrap_or(20.))
    }

    pub fn layout_revision(&self) -> u64 {
        self.layout_revision
    }

    pub const fn content_revision(&self) -> u64 {
        self.core.content_revision()
    }

    pub fn zoom_revision(&self) -> u64 {
        self.zoom_revision
    }

    pub fn image_zoom(&self, image_id: u64) -> f32 {
        self.image_zooms.get(&image_id).copied().unwrap_or(1.0)
    }

    pub fn image_zoom_pill_visible(&self, image_id: u64) -> bool {
        self.zoom_pill.is_visible(image_id)
    }

    fn avail_image_width(&self) -> Option<f32> {
        let h_pad = if self.inline_line_height.is_some() {
            4.0
        } else if self.compact {
            2.0
        } else {
            6.0
        };
        let measured_w = self.viewport_width.get();
        (measured_w > 1.0).then(|| (measured_w - h_pad * 2.0).max(120.0))
    }

    fn prune_image_zooms(&mut self) {
        if !self.image_zooms.is_empty() {
            self.image_zooms
                .retain(|id, _| self.images.iter().any(|img| img.id == *id));
        }
    }

    pub fn zoom_image_by(
        &mut self,
        image_id: u64,
        factor: f32,
        snap_threshold: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(img) = self.images.iter().find(|img| img.id == image_id) else {
            return;
        };
        let (base_w, base_h) = fit_inline_image_size(img.width, img.height);
        let avail_w = self.avail_image_width();
        let cur = self.image_zoom(image_id);
        let next = step_inline_zoom(
            cur,
            factor,
            base_w,
            base_h,
            img.width,
            img.height,
            avail_w,
            snap_threshold,
        );
        if (next - cur).abs() < 0.001 {
            return;
        }
        if (next - 1.0).abs() < 0.005 {
            self.image_zooms.remove(&image_id);
        } else {
            self.image_zooms.insert(image_id, next);
        }
        self.zoom_revision = self.zoom_revision.wrapping_add(1);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.zoom_pill.flash(image_id, cx, |i| &mut i.zoom_pill);
        cx.notify();
    }

    pub fn reset_image_zoom(&mut self, image_id: u64, cx: &mut Context<Self>) {
        let removed_zoom = self.image_zooms.remove(&image_id).is_some();
        let removed_timer = self.zoom_pill.clear_for(image_id);
        if removed_zoom || removed_timer {
            if removed_zoom {
                self.zoom_revision = self.zoom_revision.wrapping_add(1);
                self.layout_revision = self.layout_revision.wrapping_add(1);
            }
            cx.notify();
        }
    }

    fn drain_images_in_range(&mut self, range: &Range<usize>) {
        let img_start = self.core.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_imgs = self.core.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_imgs > 0 {
            let end = (img_start + removed_imgs).min(self.images.len());
            self.images.drain(img_start..end);
            self.prune_image_zooms();
        }
    }

    pub fn value(&self) -> &str {
        &self.core.content
    }

    pub fn images(&self) -> &[InlineImage] {
        &self.images
    }

    pub fn sync_from_peer(
        &mut self,
        value: &str,
        images: &[InlineImage],
        cx: &mut Context<Self>,
    ) -> bool {
        let same_text = self.core.content.as_ref() == value;
        let same_images = self.images.len() == images.len()
            && self.images.iter().zip(images.iter()).all(|(a, b)| {
                a.id == b.id && (Arc::ptr_eq(&a.bytes, &b.bytes) || a.bytes == b.bytes)
            });
        if same_text && same_images {
            return false;
        }
        let next: SharedString = value.to_string().into();
        let len = next.len();
        self.core.content = next;
        self.core.bump_content_revision();
        self.images = images.to_vec();
        self.prune_image_zooms();
        self.core.selected_range = len..len;
        self.core.selection_reversed = false;
        self.core.marked_range = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.core.reset_cursor_blink();
        cx.notify();
        true
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if self.core.set_placeholder(placeholder) {
            cx.notify();
        }
    }

    pub fn insert_text_at_cursor(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let range = self.core.selected_range.clone();
        let images = &self.images;
        self.core.push_undo_with(
            TextEditCore::<Vec<InlineImage>>::is_typing_burst(&range, text),
            || images.clone(),
        );
        self.drain_images_in_range(&range);
        self.core.apply_replace(range, text);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    pub fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.images.clear();
        self.image_zooms.clear();
        self.zoom_pill.clear();
        self.core.reset_value(value);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    pub fn set_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        let mut content = String::new();
        let mut images = Vec::new();
        for part in parts {
            match part {
                PromptPart::Text(text) => {
                    if !content.is_empty() && !content.ends_with('\n') {
                        content.push('\n');
                    }
                    content.push_str(&text);
                }
                PromptPart::Image(img) => {
                    content.push(INLINE_IMAGE_MARKER);
                    images.push(img);
                }
            }
        }
        if !self.core.content.is_empty() || !self.images.is_empty() {
            self.core.push_undo(false, self.images.clone());
        } else {
            self.core.clear_history();
        }
        let len = content.len();
        self.core.content = content.into();
        self.core.bump_content_revision();
        self.images = images;
        self.image_zooms.clear();
        self.zoom_pill.clear();
        self.core.selected_range = len..len;
        self.core.selection_reversed = false;
        self.core.marked_range = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.core.reset_cursor_blink();
        cx.notify();
    }

    /// Allocation-free check matching `!self.parts().is_empty()`.
    pub fn has_sendable_content(&self) -> bool {
        let has_images = !self.images.is_empty();
        for ch in self.core.content.chars() {
            if ch == INLINE_IMAGE_MARKER {
                if has_images {
                    return true;
                }
            } else if !ch.is_whitespace() {
                return true;
            }
        }
        false
    }

    pub fn parts(&self) -> Vec<PromptPart> {
        let mut out = Vec::new();
        let mut text_start = 0usize;
        let mut img_ix = 0usize;
        for (byte_ix, ch) in self.core.content.char_indices() {
            if ch == INLINE_IMAGE_MARKER {
                let slice = self.core.content[text_start..byte_ix].trim();
                if !slice.is_empty() {
                    out.push(PromptPart::Text(slice.to_string()));
                }
                if let Some(img) = self.images.get(img_ix) {
                    out.push(PromptPart::Image(img.clone()));
                }
                img_ix += 1;
                text_start = byte_ix + ch.len_utf8();
            }
        }
        if text_start < self.core.content.len() {
            let slice = self.core.content[text_start..].trim();
            if !slice.is_empty() {
                out.push(PromptPart::Text(slice.to_string()));
            }
        }
        out
    }

    #[allow(clippy::unused_self)]
    pub fn insert_image_paths(
        &mut self,
        paths: &ExternalPaths,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let specs: Vec<(PathBuf, &'static str, ImageFormat)> = paths
            .paths()
            .iter()
            .filter_map(|path| {
                image_spec_from_path(path).map(|(mime, fmt)| (path.clone(), mime, fmt))
            })
            .collect();
        if specs.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let normalized = cx
                .background_executor()
                .spawn(async move {
                    let mut out = Vec::with_capacity(specs.len());
                    for (path, mime, fmt) in specs {
                        if let Ok(bytes) = std::fs::read(&path)
                            && let Some(img) = normalize_inline_image(bytes, mime, fmt)
                        {
                            out.push(img);
                        }
                    }
                    out
                })
                .await;
            if normalized.is_empty() {
                return;
            }
            let _ = this.update(cx, |input, cx| {
                for img in normalized {
                    input.insert_normalized_image(img, cx);
                }
            });
        })
        .detach();
    }

    pub fn insert_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
        format: ImageFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = window;
        if let Some(normalized) = normalize_inline_image(bytes, mime_type, format) {
            self.insert_normalized_image(normalized, cx);
        }
    }

    fn insert_normalized_image(
        &mut self,
        normalized: NormalizedInlineImage,
        cx: &mut Context<Self>,
    ) {
        let gpui_image = Arc::new(Image::from_bytes(
            normalized.format,
            normalized.bytes.clone(),
        ));
        let id = self.next_image_id;
        self.next_image_id += 1;

        self.core.push_undo(false, self.images.clone());
        let range = self.core.selected_range.clone();
        let img_insert_ix = self.core.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        self.drain_images_in_range(&range);

        let inline_img = InlineImage {
            id,
            bytes: normalized.bytes.into(),
            mime_type: normalized.mime_type,
            width: normalized.width,
            height: normalized.height,
            gpui_image,
        };
        self.images
            .insert(img_insert_ix.min(self.images.len()), inline_img);

        let mut marker_buf = [0u8; 4];
        let marker = INLINE_IMAGE_MARKER.encode_utf8(&mut marker_buf);
        self.core.apply_replace(range, marker);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    fn remove_image_at(&mut self, byte_offset: usize, image_ix: usize, cx: &mut Context<Self>) {
        let mut marker_buf = [0u8; 4];
        let marker = INLINE_IMAGE_MARKER.encode_utf8(&mut marker_buf);
        let marker_len = marker.len();
        if self.core.content.get(byte_offset..byte_offset + marker_len) == Some(marker) {
            self.core.push_undo(false, self.images.clone());
            let prefix = &self.core.content[..byte_offset];
            let suffix = &self.core.content[byte_offset + marker_len..];
            let mut next = String::with_capacity(prefix.len() + suffix.len());
            next.push_str(prefix);
            next.push_str(suffix);
            self.core.content = next.into();
            self.core.bump_content_revision();
            if image_ix < self.images.len() {
                let removed = self.images.remove(image_ix);
                self.image_zooms.remove(&removed.id);
                self.zoom_pill.clear_for(removed.id);
            }
            let clamp_end = self.core.content.len();
            let start = self.core.selected_range.start.min(clamp_end);
            let end = self.core.selected_range.end.min(clamp_end);
            self.core.selected_range = start..end;
            self.layout_revision = self.layout_revision.wrapping_add(1);
            self.core.reset_cursor_blink();
            cx.notify();
        }
    }

    fn segments(&self) -> Vec<Segment> {
        let mut segs = Vec::new();
        let mut text_start = 0usize;
        let mut img_ix = 0usize;
        for (byte_ix, ch) in self.core.content.char_indices() {
            if ch == INLINE_IMAGE_MARKER {
                segs.push(Segment::Text {
                    byte_range: text_start..byte_ix,
                });
                segs.push(Segment::Image {
                    byte_offset: byte_ix,
                    image_ix: img_ix,
                });
                img_ix += 1;
                text_start = byte_ix + ch.len_utf8();
            }
        }
        segs.push(Segment::Text {
            byte_range: text_start..self.core.content.len(),
        });
        segs
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.core.move_to(offset);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.core.select_to(offset);
        cx.notify();
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.core.selected_range.is_empty() {
            let prev = self.core.prev_boundary(self.core.cursor_offset());
            self.move_to(prev, cx);
        } else {
            self.move_to(self.core.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.core.selected_range.is_empty() {
            let next = self.core.next_boundary(self.core.cursor_offset());
            self.move_to(next, cx);
        } else {
            self.move_to(self.core.selected_range.end, cx);
        }
    }

    fn move_to_prev_word(&mut self, _: &MoveToPrevWord, _: &mut Window, cx: &mut Context<Self>) {
        let base = if self.core.selected_range.is_empty() {
            self.core.cursor_offset()
        } else {
            self.core.selected_range.start
        };
        let target = self
            .core
            .prev_word_boundary(base, Some(INLINE_IMAGE_MARKER));
        self.move_to(target, cx);
    }

    fn move_to_next_word(&mut self, _: &MoveToNextWord, _: &mut Window, cx: &mut Context<Self>) {
        let base = if self.core.selected_range.is_empty() {
            self.core.cursor_offset()
        } else {
            self.core.selected_range.end
        };
        let target = self
            .core
            .next_word_boundary(base, Some(INLINE_IMAGE_MARKER));
        self.move_to(target, cx);
    }

    fn up(&mut self, _: &Up, _window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.effective_line_height();
        let cur = self.core.cursor_offset();
        if let Some((cur_x, cur_y)) =
            cursor_screen_pos_in_segments(&self.segment_layouts, cur, line_height)
        {
            let target_y = cur_y - line_height * 0.5;
            let next = index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                gpui::point(cur_x, target_y),
                line_height,
            );
            self.move_to(next, cx);
        } else {
            self.move_to(0, cx);
        }
    }

    fn down(&mut self, _: &Down, _window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.effective_line_height();
        let cur = self.core.cursor_offset();
        if let Some((cur_x, cur_y)) =
            cursor_screen_pos_in_segments(&self.segment_layouts, cur, line_height)
        {
            let target_y = cur_y + line_height * 1.5;
            let next = index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                gpui::point(cur_x, target_y),
                line_height,
            );
            self.move_to(next, cx);
        } else {
            self.move_to(self.core.content.len(), cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let prev = self.core.prev_boundary(self.core.cursor_offset());
        self.select_to(prev, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.core.next_boundary(self.core.cursor_offset());
        self.select_to(next, cx);
    }

    fn select_to_prev_word(
        &mut self,
        _: &SelectToPrevWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self
            .core
            .prev_word_boundary(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER));
        self.select_to(prev, cx);
    }

    fn select_to_next_word(
        &mut self,
        _: &SelectToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self
            .core
            .next_word_boundary(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER));
        self.select_to(next, cx);
    }

    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.core.select_all();
        cx.notify();
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all_text(cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.core.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() == 0 {
                return;
            }
            let prev = self.core.prev_boundary(self.core.cursor_offset());
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() >= self.core.content.len() {
                return;
            }
            let next = self.core.next_boundary(self.core.cursor_offset());
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_prev_word(
        &mut self,
        _: &DeleteToPrevWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() == 0 {
                return;
            }
            let prev = self
                .core
                .prev_word_boundary(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER));
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_next_word(
        &mut self,
        _: &DeleteToNextWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() >= self.core.content.len() {
                return;
            }
            let next = self
                .core
                .next_word_boundary(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER));
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(images) = self.core.undo(self.images.clone()) {
            self.images = images;
            self.prune_image_zooms();
            self.layout_revision = self.layout_revision.wrapping_add(1);
            cx.notify();
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(images) = self.core.redo(self.images.clone()) {
            self.images = images;
            self.prune_image_zooms();
            self.layout_revision = self.layout_revision.wrapping_add(1);
            cx.notify();
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(img) => {
                    let bytes = img.bytes().to_vec();
                    let format = img.format();
                    let mime = canonical_mime_for_format(format, "image/png");
                    let is_fast_small = bytes.len() <= INLINE_IMAGE_MAX_BYTES
                        && image::ImageReader::new(std::io::Cursor::new(&bytes))
                            .with_guessed_format()
                            .ok()
                            .and_then(|r| r.into_dimensions().ok())
                            .is_some_and(|(w, h)| {
                                w <= INLINE_IMAGE_MAX_DIM && h <= INLINE_IMAGE_MAX_DIM
                            });
                    if is_fast_small {
                        self.insert_image_bytes(bytes, &mime, format, window, cx);
                    } else {
                        cx.spawn(async move |this, cx| {
                            let normalized = cx
                                .background_executor()
                                .spawn(async move { normalize_inline_image(bytes, &mime, format) })
                                .await;
                            if let Some(normalized) = normalized {
                                let _ = this.update(cx, |input, cx| {
                                    input.insert_normalized_image(normalized, cx);
                                });
                            }
                        })
                        .detach();
                    }
                    return;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    if paths
                        .paths()
                        .iter()
                        .any(|path| image_spec_from_path(path).is_some())
                    {
                        self.insert_image_paths(paths, window, cx);
                        return;
                    }
                }
                ClipboardEntry::String(text) => {
                    self.replace_text_in_range(None, text.text(), window, cx);
                    return;
                }
            }
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            let text = self.core.content[self.core.selected_range.clone()]
                .replace(INLINE_IMAGE_MARKER, "");
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            let text = self.core.content[self.core.selected_range.clone()]
                .replace(INLINE_IMAGE_MARKER, "");
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    #[allow(clippy::unused_self)]
    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SubmitPrompt);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        let idx = index_for_segment_mouse_position(
            &self.core.content,
            &self.segment_layouts,
            event.position,
            self.effective_line_height(),
        );
        self.core
            .begin_mouse_selection(idx, event.click_count, event.modifiers.shift);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.core.end_mouse_selection();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.core.is_selecting {
            let idx = index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                event.position,
                self.effective_line_height(),
            );
            self.core.drag_mouse_selection(idx);
            cx.notify();
        }
    }
}

impl EntityInputHandler for PromptInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.core.range_from_utf16(&range_utf16);
        actual_range.replace(self.core.range_to_utf16(&range));
        Some(self.core.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.core.range_to_utf16(&self.core.selected_range),
            reversed: self.core.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.core
            .marked_range
            .as_ref()
            .map(|r| self.core.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.core.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.core.range_from_utf16(r))
            .or(self.core.marked_range.clone())
            .unwrap_or(self.core.selected_range.clone());

        let images = &self.images;
        self.core.push_undo_with(
            TextEditCore::<Vec<InlineImage>>::is_typing_burst(&range, new_text),
            || images.clone(),
        );
        self.drain_images_in_range(&range);
        self.core.apply_replace(range, new_text);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.core.range_from_utf16(r))
            .or(self.core.marked_range.clone())
            .unwrap_or(self.core.selected_range.clone());

        if self.core.marked_range.is_none() {
            self.core.push_undo(false, self.images.clone());
        }
        self.drain_images_in_range(&range);
        self.core
            .apply_replace_and_mark(range, new_text, new_selected_range_utf16);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.core.range_from_utf16(&range_utf16);
        let line_height = self
            .segment_layouts
            .first()
            .filter(|s| s.line_height > px(0.))
            .map_or_else(|| self.effective_line_height(), |s| s.line_height);
        let (x, y) =
            cursor_screen_pos_in_segments(&self.segment_layouts, range.start, line_height)?;
        Some(Bounds::new(point(x, y), size(px(2.), line_height)))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = index_for_segment_mouse_position(
            &self.core.content,
            &self.segment_layouts,
            point,
            self.effective_line_height(),
        );
        Some(self.core.offset_to_utf16(offset))
    }
}

impl Render for PromptInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_caret_blink(
            &mut self.blink_task,
            &self.focus_handle,
            &mut self.core,
            window,
            cx,
            |this| (&mut this.core, &mut this.blink_task),
        );
        let theme = ChatTheme::global(cx);
        let segs = self.segments();
        let is_empty = self.core.content.is_empty();
        let avail_w = self.avail_image_width();
        let viewport_width = Rc::clone(&self.viewport_width);
        let line_height = self.effective_line_height();
        let mut children: Vec<gpui::AnyElement> = Vec::new();
        let mut text_slot = 0usize;

        for (seg_ix, seg) in segs.into_iter().enumerate() {
            match seg {
                Segment::Text { byte_range } => {
                    let is_tail_after_image = seg_ix > 0
                        && byte_range.is_empty()
                        && self.core.cursor_offset() < byte_range.start;
                    if byte_range.is_empty() && !is_empty && seg_ix > 0 && is_tail_after_image {
                        continue;
                    }
                    let slot = text_slot;
                    text_slot += 1;
                    let show_placeholder = is_empty && seg_ix == 0;
                    children.push(
                        TextSegmentElement {
                            input: cx.entity().clone(),
                            byte_range,
                            show_placeholder,
                            register_input_handler: seg_ix == 0,
                            segment_slot: slot,
                        }
                        .into_any_element(),
                    );
                }
                Segment::Image {
                    byte_offset,
                    image_ix,
                } => {
                    if let Some(inline_img) = self.images.get(image_ix) {
                        let img_id = inline_img.id;
                        let nat_w = inline_img.width;
                        let nat_h = inline_img.height;
                        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
                        let (min_z, max_z) =
                            compute_inline_zoom_bounds(base_w, base_h, nat_w, nat_h, avail_w);
                        let zoom = self.image_zoom(img_id).clamp(min_z, max_z);
                        let (disp_w, disp_h) =
                            scaled_inline_image_size(nat_w, nat_h, zoom, avail_w);
                        let can_zoom_out = zoom > min_z + 0.01;
                        let can_zoom_in = zoom < max_z - 0.01;
                        let show_pill = self.image_zoom_pill_visible(img_id);
                        let click_img = inline_img.gpui_image.clone();
                        children.push(
                            build_inline_image_container(
                                inline_img.gpui_image.clone(),
                                disp_w,
                                disp_h,
                            )
                            .id(("prompt-img", img_id))
                            .on_pinch(cx.listener(move |this, ev: &PinchEvent, _, cx| {
                                if let Some(factor) = inline_zoom_factor_from_pinch(ev) {
                                    cx.stop_propagation();
                                    this.zoom_image_by(
                                        img_id,
                                        factor,
                                        INLINE_ZOOM_SNAP_GESTURE,
                                        cx,
                                    );
                                }
                            }))
                            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                                if let Some(factor) = inline_zoom_factor_from_scroll(ev) {
                                    cx.stop_propagation();
                                    this.zoom_image_by(
                                        img_id,
                                        factor,
                                        INLINE_ZOOM_SNAP_GESTURE,
                                        cx,
                                    );
                                }
                            }))
                            .child(
                                div()
                                    .id(("prompt-img-open", img_id))
                                    .absolute()
                                    .inset_0()
                                    .cursor(CursorStyle::PointingHand)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(OpenImageRequested {
                                            image: click_img.clone(),
                                            width: nat_w,
                                            height: nat_h,
                                            label: Some("Prompt attachment".to_string()),
                                        });
                                    })),
                            )
                            .when(disp_w >= 84.0, |d| {
                                d.child(render_inline_image_zoom_pill(
                                    "prompt-img-zoom-pill",
                                    img_id,
                                    show_pill,
                                    zoom,
                                    can_zoom_out,
                                    can_zoom_in,
                                    &theme,
                                    cx.listener(move |this, _, _, cx| {
                                        this.zoom_image_by(
                                            img_id,
                                            1.0 / INLINE_ZOOM_STEP,
                                            INLINE_ZOOM_SNAP_CLICK,
                                            cx,
                                        );
                                    }),
                                    cx.listener(move |this, _, _, cx| {
                                        this.reset_image_zoom(img_id, cx);
                                    }),
                                    cx.listener(move |this, _, _, cx| {
                                        this.zoom_image_by(
                                            img_id,
                                            INLINE_ZOOM_STEP,
                                            INLINE_ZOOM_SNAP_CLICK,
                                            cx,
                                        );
                                    }),
                                ))
                            })
                            .child(
                                div()
                                    .id(("prompt-img-rm", img_id))
                                    .occlude()
                                    .absolute()
                                    .top(px(4.))
                                    .right(px(4.))
                                    .w(px(18.))
                                    .h(px(18.))
                                    .rounded_full()
                                    .bg(theme.overlay_scrim)
                                    .hover(|s| s.bg(theme.danger))
                                    .cursor(CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .text_color(rgb(0xFFFFFF))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.remove_image_at(byte_offset, image_ix, cx);
                                    }))
                                    .child("×"),
                            )
                            .into_any_element(),
                        );
                    }
                }
            }
        }

        self.segment_layouts.truncate(text_slot);

        div()
            .id("prompt-input")
            .relative()
            .key_context("PromptInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                cx.stop_propagation();
                this.insert_image_paths(paths, window, cx);
            }))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_to_prev_word))
            .on_action(cx.listener(Self::delete_to_next_word))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::move_to_prev_word))
            .on_action(cx.listener(Self::move_to_next_word))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_to_prev_word))
            .on_action(cx.listener(Self::select_to_next_word))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::newline))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .min_w_0()
            .pt(px(self.top_padding.unwrap_or(
                if self.inline_line_height.is_some() {
                    0.
                } else if self.compact {
                    1.
                } else {
                    6.
                },
            )))
            .pb(px(if self.inline_line_height.is_some() {
                0.
            } else if self.compact {
                1.
            } else {
                6.
            }))
            .px(px(if self.inline_line_height.is_some() {
                4.
            } else if self.compact {
                2.
            } else {
                6.
            }))
            .text_size(px(if self.inline_line_height.is_some() {
                12.5
            } else {
                13.5
            }))
            .line_height(line_height)
            .flex()
            .flex_col()
            .gap(px(if self.inline_line_height.is_some() {
                0.
            } else {
                6.
            }))
            .child(
                canvas(
                    move |bounds, _, _| {
                        let w: f32 = bounds.size.width.into();
                        if w > 1.0 {
                            viewport_width.set(w);
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(children)
    }
}
