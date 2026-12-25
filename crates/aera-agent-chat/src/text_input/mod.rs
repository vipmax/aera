//! Rich composer input supporting plain text plus inline image attachments, zoom, and drag-and-drop.

mod element;

use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

pub use aera_ui::text_input::{
    Backspace, Copy, Cut, Delete, DeleteToLineEnd, DeleteToLineStart, DeleteToNextWord,
    DeleteToPrevWord, Down, End, Home, Left, MoveToDocEnd, MoveToDocStart, MoveToLineEnd,
    MoveToLineStart, MoveToNextWord, MoveToPrevWord, Newline, Paste, Redo, Right, SelectAll,
    SelectDown, SelectLeft, SelectRight, SelectToDocEnd, SelectToDocStart, SelectToLineEnd,
    SelectToLineStart, SelectToNextWord, SelectToPrevWord, SelectUp, Submit, SubmitPrompt, Undo,
    Up,
};
use aera_ui::text_input::{
    CaretBlinkState, TextEditCore, TextSelectionMode,
    element::{
        TextSegmentLayout, TextSegmentLayoutCache, cursor_screen_pos_in_segments,
        index_for_segment_mouse_position, index_for_single_segment_mouse_position,
    },
    normalize_line_endings, resume_caret_blink, sync_caret_blink,
};
use gpui::{
    Anchor, AnyElement, App, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle,
    EntityInputHandler, EventEmitter, ExternalPaths, FocusHandle, Focusable, Image, ImageFormat,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PinchEvent, Pixels, Point, Render, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, UTF16Selection, Window, actions, anchored, deferred, div,
    point, prelude::FluentBuilder as _, px, rgb, size,
};
use smallvec::SmallVec;

use self::element::{ImageSegmentLayout, Segment, TextSegmentElement};
use crate::image_viewer::ImageViewerItem;
use crate::inline_image::{
    BoundedInlineImageCache, INLINE_IMAGE_FALLBACK_SIZE, INLINE_IMAGE_MARKER,
    INLINE_IMAGE_MAX_BYTES, INLINE_IMAGE_MAX_DIM, INLINE_ZOOM_SNAP_CLICK, INLINE_ZOOM_SNAP_GESTURE,
    INLINE_ZOOM_STEP, InlineImage, NormalizedInlineImage, ZoomPillTimer,
    build_inline_image_container_with_source, canonical_mime_for_format,
    compute_inline_zoom_bounds, fit_inline_image_size, image_format_from_mime_and_bytes,
    image_spec_from_path, inline_zoom_factor_from_pinch, inline_zoom_factor_from_scroll,
    normalize_inline_image, persisted_inline_zoom, render_inline_image_zoom_pill,
    sanitized_inline_zoom, step_inline_zoom,
};
use crate::model::{PersistedComposerDraft, PersistedDraftImage, PersistedImage, decode_base64};
use crate::theme::ChatTheme;

actions!(prompt_input, [PastePlainText]);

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
    pub label: Option<SharedString>,
    pub items: Arc<[ImageViewerItem]>,
    pub current_index: usize,
}

pub fn bind_keys(cx: &mut App) {
    aera_ui::init(cx);
    aera_ui::text_input::bind_keys_for_context(cx, "PromptInput");
    cx.bind_keys([aera_ui::key_binding(
        cx,
        "secondary-shift-v",
        PastePlainText,
        Some("PromptInput"),
    )]);
}

pub struct PromptInput {
    pub(super) focus_handle: FocusHandle,
    pub(super) core: TextEditCore<Vec<InlineImage>>,
    images: Vec<InlineImage>,
    image_cache: Rc<RefCell<BoundedInlineImageCache>>,
    pub(super) segment_layouts: Vec<TextSegmentLayout>,
    image_layouts: Vec<ImageSegmentLayout>,
    segment_caches: Vec<TextSegmentLayoutCache>,
    zoom_pill: ZoomPillTimer,
    pub(super) blink: CaretBlinkState,
    next_image_id: u64,
    layout_revision: u64,
    zoom_revision: u64,
    /// Inner text-column width captured during prepaint (`0.0` until first prepaint).
    pub(super) content_width: f32,
    /// `NaN` represents `None` (default 20px line height).
    inline_line_height: f32,
    /// `NaN` represents `None`.
    top_padding: f32,
    context_menu: Option<Point<Pixels>>,
    compact: bool,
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
        cx.on_release(|this: &mut Self, cx| {
            this.image_cache.borrow_mut().clear(Some(cx));
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            core: TextEditCore::new(placeholder),
            images: Vec::new(),
            image_cache: Rc::new(RefCell::new(BoundedInlineImageCache::new())),
            segment_layouts: Vec::new(),
            image_layouts: Vec::new(),
            segment_caches: Vec::new(),
            zoom_pill: ZoomPillTimer::default(),
            blink: CaretBlinkState::default(),
            next_image_id: 1,
            layout_revision: 0,
            zoom_revision: 0,
            content_width: 0.0,
            inline_line_height: f32::NAN,
            top_padding: f32::NAN,
            context_menu: None,
            compact: false,
        }
    }

    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn with_inline_line_height(mut self, line_height: f32) -> Self {
        self.inline_line_height = line_height;
        self
    }

    #[inline]
    fn has_inline_line_height(&self) -> bool {
        self.inline_line_height.is_finite() && self.inline_line_height > 0.0
    }

    pub fn set_top_padding(&mut self, top_padding: Option<f32>, cx: &mut Context<Self>) {
        let next = top_padding.unwrap_or(f32::NAN);
        if self.top_padding.to_bits() != next.to_bits() {
            self.top_padding = next;
            self.layout_revision = self.layout_revision.wrapping_add(1);
            cx.notify();
        }
    }

    #[inline]
    pub(crate) fn effective_line_height(&self) -> Pixels {
        if self.has_inline_line_height() {
            return px(self.inline_line_height);
        }
        self.segment_layouts
            .first()
            .filter(|s| s.line_height > px(0.))
            .map_or(px(20.), |s| s.line_height)
    }

    #[inline]
    pub fn layout_revision(&self) -> u64 {
        self.layout_revision
    }

    #[inline]
    pub const fn content_revision(&self) -> u64 {
        self.core.content_revision()
    }

    #[inline]
    pub fn zoom_revision(&self) -> u64 {
        self.zoom_revision
    }

    #[inline]
    pub const fn draft_revision(&self) -> (u64, u64) {
        (self.core.content_revision(), self.zoom_revision)
    }

    #[inline]
    #[must_use]
    pub fn has_draft_content(&self) -> bool {
        !self.core.content.is_empty() || !self.images.is_empty()
    }

    #[must_use]
    pub fn to_persisted_draft(&self) -> Option<PersistedComposerDraft> {
        if !self.has_draft_content() {
            return None;
        }
        let images = self
            .images
            .iter()
            .map(|img| PersistedDraftImage {
                image: Some(Arc::clone(&img.gpui_image)),
                data: PersistedImage {
                    data: String::new(),
                    mime_type: img.mime_type.to_string(),
                    hash: None,
                },
                size: Some((u32::from(img.width), u32::from(img.height))),
                zoom: persisted_inline_zoom(img.zoom),
            })
            .collect();
        Some(PersistedComposerDraft {
            text: self.core.content.to_string(),
            images,
        })
    }

    pub fn restore_persisted_draft(
        &mut self,
        draft: &PersistedComposerDraft,
        cx: &mut Context<Self>,
    ) {
        let mut decoded_images: Vec<Option<InlineImage>> = Vec::with_capacity(draft.images.len());
        let mut next_image_id = self.next_image_id;
        for persisted in &draft.images {
            let raw_bytes: Option<Vec<u8>> = persisted
                .image
                .as_ref()
                .map(|img| img.bytes().to_vec())
                .filter(|b| !b.is_empty())
                .or_else(|| decode_base64(&persisted.data.data).filter(|b| !b.is_empty()));
            let Some(bytes) = raw_bytes else {
                decoded_images.push(None);
                continue;
            };
            let format = image_format_from_mime_and_bytes(&persisted.data.mime_type, &bytes);
            let mime_type = canonical_mime_for_format(&format, &persisted.data.mime_type);
            let (width, height) = persisted
                .size
                .filter(|(w, h)| *w > 0 && *h > 0)
                .or_else(|| {
                    image::ImageReader::new(std::io::Cursor::new(&bytes))
                        .with_guessed_format()
                        .ok()
                        .and_then(|reader| reader.into_dimensions().ok())
                        .map(|(w, h)| (w.max(1), h.max(1)))
                })
                .unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
            let gpui_image = persisted
                .image
                .clone()
                .unwrap_or_else(|| Arc::new(Image::from_bytes(format, bytes.clone())));
            let id = next_image_id;
            next_image_id += 1;
            decoded_images.push(Some(InlineImage {
                id,
                bytes: bytes.into(),
                mime_type,
                gpui_image,
                width: u16::try_from(width.max(1)).unwrap_or(u16::MAX),
                height: u16::try_from(height.max(1)).unwrap_or(u16::MAX),
                zoom: persisted.zoom.map_or(1.0, sanitized_inline_zoom),
            }));
        }

        let mut final_images = Vec::with_capacity(decoded_images.len());
        let mut final_text = String::with_capacity(draft.text.len());
        let mut img_ix = 0usize;
        for ch in draft.text.chars() {
            if ch == INLINE_IMAGE_MARKER {
                if let Some(Some(img)) = decoded_images.get_mut(img_ix).map(Option::take) {
                    final_images.push(img);
                    final_text.push(ch);
                }
                img_ix += 1;
            } else {
                final_text.push(ch);
            }
        }
        // If any decoded images had no matching marker in `draft.text`, append them cleanly.
        for maybe_img in decoded_images.into_iter().skip(img_ix).flatten() {
            final_images.push(maybe_img);
            final_text.push(INLINE_IMAGE_MARKER);
        }

        self.next_image_id = next_image_id;
        let has_custom_zoom = final_images
            .iter()
            .any(|img| (sanitized_inline_zoom(img.zoom) - 1.0).abs() >= 0.005);
        self.images = final_images;
        self.prune_unused_cached_images(cx);
        self.zoom_pill.clear();
        self.context_menu = None;
        self.core.reset_value(final_text);
        if has_custom_zoom {
            self.zoom_revision = self.zoom_revision.wrapping_add(1);
        }
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    /// Total text-shaping passes executed across all segment caches.
    pub fn shape_count(&self) -> u64 {
        self.segment_caches
            .iter()
            .map(TextSegmentLayoutCache::shape_count)
            .sum()
    }

    #[inline]
    pub fn image_zoom(&self, image_id: u64) -> f32 {
        self.images
            .iter()
            .find(|img| img.id == image_id)
            .map_or(1.0, |img| sanitized_inline_zoom(img.zoom))
    }

    pub fn image_zoom_pill_visible(&self, image_id: u64) -> bool {
        self.zoom_pill.is_visible(image_id)
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn context_menu_anchor(&self) -> Option<Point<Pixels>> {
        self.context_menu
    }

    #[inline]
    fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    #[inline]
    fn avail_image_width(&self) -> Option<f32> {
        (self.content_width > 1.0).then(|| self.content_width.max(120.0))
    }

    pub fn zoom_image_by(
        &mut self,
        image_id: u64,
        factor: f32,
        snap_threshold: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.images.iter().position(|img| img.id == image_id) else {
            return;
        };
        let (nat_w, nat_h) = (
            u32::from(self.images[ix].width),
            u32::from(self.images[ix].height),
        );
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let avail_w = self.avail_image_width();
        let cur = sanitized_inline_zoom(self.images[ix].zoom);
        let next = step_inline_zoom(
            cur,
            factor,
            base_w,
            base_h,
            nat_w,
            nat_h,
            avail_w,
            snap_threshold,
        );
        if (next - cur).abs() < 0.001 {
            return;
        }
        self.images[ix].zoom = sanitized_inline_zoom(next);
        self.zoom_revision = self.zoom_revision.wrapping_add(1);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.zoom_pill.flash(image_id, cx, |i| &mut i.zoom_pill);
        cx.notify();
    }

    pub fn reset_image_zoom(&mut self, image_id: u64, cx: &mut Context<Self>) {
        let mut removed_zoom = false;
        if let Some(img) = self.images.iter_mut().find(|img| img.id == image_id) {
            let cur = sanitized_inline_zoom(img.zoom);
            if (cur - 1.0).abs() >= 0.005 || !img.zoom.is_finite() {
                img.zoom = 1.0;
                removed_zoom = true;
            }
        }
        let removed_timer = self.zoom_pill.clear_for(image_id);
        if removed_zoom || removed_timer {
            if removed_zoom {
                self.zoom_revision = self.zoom_revision.wrapping_add(1);
                self.layout_revision = self.layout_revision.wrapping_add(1);
            }
            cx.notify();
        }
    }

    fn drain_images_in_range(&mut self, range: &Range<usize>, cx: &mut App) {
        if self.images.is_empty() || range.is_empty() {
            return;
        }
        let img_start = self.core.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_imgs = self.core.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_imgs > 0 {
            let end = (img_start + removed_imgs).min(self.images.len());
            for removed in self.images.drain(img_start..end) {
                self.zoom_pill.clear_for(removed.id);
            }
            self.prune_unused_cached_images(cx);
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
                a.id == b.id
                    && (sanitized_inline_zoom(a.zoom) - sanitized_inline_zoom(b.zoom)).abs() < 0.001
                    && (Arc::ptr_eq(&a.bytes, &b.bytes) || a.bytes == b.bytes)
            });
        if same_text && same_images {
            return false;
        }
        if !same_text {
            let next: SharedString = if value.is_empty() {
                SharedString::default()
            } else {
                value.to_string().into()
            };
            let len = next.len();
            self.core.content = next;
            self.core.bump_content_revision();
            self.core.selected_range = len..len;
            self.core.selection_reversed = false;
            self.core.selection_mode = TextSelectionMode::Char;
            self.core.marked_range = None;
            self.core.reset_cursor_blink();
        }
        let zooms_changed = self.images.len() != images.len()
            || self.images.iter().zip(images.iter()).any(|(a, b)| {
                a.id != b.id
                    || (sanitized_inline_zoom(a.zoom) - sanitized_inline_zoom(b.zoom)).abs()
                        >= 0.001
            });
        self.images = images
            .iter()
            .cloned()
            .map(|mut img| {
                img.zoom = sanitized_inline_zoom(img.zoom);
                img
            })
            .collect();
        self.prune_unused_cached_images(cx);
        if zooms_changed {
            self.zoom_revision = self.zoom_revision.wrapping_add(1);
        }
        self.zoom_pill.clear();
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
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

    #[inline]
    fn sanitize_plain_text(text: &str) -> Cow<'_, str> {
        if text.contains(INLINE_IMAGE_MARKER) {
            Cow::Owned(text.replace(INLINE_IMAGE_MARKER, ""))
        } else {
            Cow::Borrowed(text)
        }
    }

    pub fn insert_text_at_cursor(&mut self, text: &str, cx: &mut Context<Self>) {
        let clean = Self::sanitize_plain_text(text);
        if clean.is_empty() {
            return;
        }
        let range = self.core.selected_range.clone();
        let images = &self.images;
        self.core.push_undo_with(
            TextEditCore::<Vec<InlineImage>>::is_typing_burst(&range, &clean),
            || images.clone(),
        );
        self.drain_images_in_range(&range, cx);
        self.core.apply_replace(range, &clean);
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    fn prune_unused_cached_images(&self, cx: &mut App) {
        if self.image_cache.borrow().entry_count() == 0 {
            return;
        }
        if self.images.is_empty() {
            self.image_cache.borrow_mut().clear(Some(cx));
            return;
        }
        self.image_cache.borrow_mut().retain_where(
            |id| self.images.iter().any(|img| img.gpui_image.id() == id),
            cx,
        );
    }

    pub(crate) fn transfer_cached_images_into(
        &self,
        dest: &Rc<RefCell<BoundedInlineImageCache>>,
        cx: &mut App,
    ) {
        if Rc::ptr_eq(&self.image_cache, dest) || self.image_cache.borrow().entry_count() == 0 {
            return;
        }
        let mut src = self.image_cache.borrow_mut();
        let mut dst = dest.borrow_mut();
        src.transfer_loaded_into(&mut dst, cx);
    }

    pub fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.images.clear();
        self.prune_unused_cached_images(cx);
        self.zoom_pill.clear();
        self.context_menu = None;
        self.core.reset_value(value);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    #[inline]
    fn push_unique_part_image(
        images: &mut Vec<InlineImage>,
        next_image_id: &mut u64,
        mut img: InlineImage,
    ) {
        img.zoom = sanitized_inline_zoom(img.zoom);
        if img.id == 0 || images.iter().any(|other| other.id == img.id) {
            while images.iter().any(|other| other.id == *next_image_id) {
                *next_image_id += 1;
            }
            img.id = *next_image_id;
            *next_image_id += 1;
        } else if img.id >= *next_image_id {
            *next_image_id = img.id + 1;
        }
        images.push(img);
    }

    pub fn set_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        let mut images = Vec::new();
        let mut next_image_id = self.next_image_id;
        let next_content: SharedString = match parts.len() {
            0 => SharedString::default(),
            1 => match parts.into_iter().next() {
                Some(PromptPart::Text(text)) => {
                    if text.contains(INLINE_IMAGE_MARKER) {
                        text.replace(INLINE_IMAGE_MARKER, "").into()
                    } else {
                        text.into()
                    }
                }
                Some(PromptPart::Image(img)) => {
                    Self::push_unique_part_image(&mut images, &mut next_image_id, img);
                    SharedString::new_static("\u{FFFC}")
                }
                None => SharedString::default(),
            },
            _ => {
                let cap: usize = parts
                    .iter()
                    .map(|p| match p {
                        PromptPart::Text(t) => t.len() + 1,
                        PromptPart::Image(_) => INLINE_IMAGE_MARKER.len_utf8(),
                    })
                    .sum();
                let mut buf = String::with_capacity(cap);
                for part in parts {
                    match part {
                        PromptPart::Text(text) => {
                            let clean = Self::sanitize_plain_text(&text);
                            if !clean.is_empty() {
                                if !buf.is_empty() && !buf.ends_with('\n') {
                                    buf.push('\n');
                                }
                                buf.push_str(&clean);
                            }
                        }
                        PromptPart::Image(img) => {
                            buf.push(INLINE_IMAGE_MARKER);
                            Self::push_unique_part_image(&mut images, &mut next_image_id, img);
                        }
                    }
                }
                if buf.is_empty() {
                    SharedString::default()
                } else {
                    buf.into()
                }
            }
        };
        self.next_image_id = next_image_id;

        if !self.core.content.is_empty() || !self.images.is_empty() {
            self.core.push_undo(false, self.images.clone());
        } else {
            self.core.clear_history();
        }
        let len = next_content.len();
        self.core.content = next_content;
        self.core.bump_content_revision();
        let has_custom_zoom = images
            .iter()
            .any(|img| (sanitized_inline_zoom(img.zoom) - 1.0).abs() >= 0.005);
        self.images = images;
        self.prune_unused_cached_images(cx);
        if has_custom_zoom {
            self.zoom_revision = self.zoom_revision.wrapping_add(1);
        }
        self.zoom_pill.clear();
        self.context_menu = None;
        self.core.selected_range = len..len;
        self.core.selection_reversed = false;
        self.core.selection_mode = TextSelectionMode::Char;
        self.core.marked_range = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.core.reset_cursor_blink();
        cx.notify();
    }

    #[inline]
    #[must_use]
    pub(crate) fn has_blink_task(&self) -> bool {
        self.blink.is_active()
    }

    pub(crate) fn pause_blink_if_active(&mut self) {
        self.blink.sync_activity_epoch(self.core.activity_epoch());
        if self.blink.pause() {
            self.core.cursor_visible = true;
        }
    }

    pub(super) fn resume_blink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        resume_caret_blink(
            &mut self.blink,
            &self.focus_handle,
            &mut self.core,
            window,
            cx,
            |this| (&mut this.core, &mut this.blink),
        );
    }

    /// Allocation-free check matching `!self.parts().is_empty()`.
    #[inline]
    #[must_use]
    pub fn has_sendable_content(&self) -> bool {
        let content = self.core.content.as_ref();
        if content.is_empty() {
            return false;
        }
        if !content.contains(INLINE_IMAGE_MARKER) {
            return !content.trim().is_empty();
        }
        if !self.images.is_empty() {
            return true;
        }
        content
            .chars()
            .any(|ch| ch != INLINE_IMAGE_MARKER && !ch.is_whitespace())
    }

    #[inline]
    pub(crate) fn has_quote_syntax(&self) -> bool {
        self.core
            .content
            .lines()
            .any(|line| line.trim_start().starts_with('>'))
    }

    pub fn parts(&self) -> Vec<PromptPart> {
        let content = self.core.content.as_ref();
        if self.images.is_empty() && !content.contains(INLINE_IMAGE_MARKER) {
            let trimmed = content.trim();
            return if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![PromptPart::Text(trimmed.to_string())]
            };
        }

        let mut out = Vec::with_capacity(self.images.len() * 2 + 1);
        let mut text_start = 0usize;
        for (img_ix, (byte_ix, marker)) in content.match_indices(INLINE_IMAGE_MARKER).enumerate() {
            let slice = content[text_start..byte_ix].trim();
            if !slice.is_empty() {
                out.push(PromptPart::Text(slice.to_string()));
            }
            if let Some(img) = self.images.get(img_ix) {
                out.push(PromptPart::Image(img.clone()));
            }
            text_start = byte_ix + marker.len();
        }
        if text_start < content.len() {
            let slice = content[text_start..].trim();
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
        self.drain_images_in_range(&range, cx);

        let inline_img = InlineImage {
            id,
            bytes: normalized.bytes.into(),
            mime_type: normalized.mime_type,
            gpui_image,
            width: u16::try_from(normalized.width).unwrap_or(u16::MAX),
            height: u16::try_from(normalized.height).unwrap_or(u16::MAX),
            zoom: 1.0,
        };
        self.images
            .insert(img_insert_ix.min(self.images.len()), inline_img);

        let mut marker_buf = [0u8; 4];
        let marker = INLINE_IMAGE_MARKER.encode_utf8(&mut marker_buf);
        self.core.apply_replace(range, marker);
        self.context_menu = None;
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
            if prefix.is_empty() && suffix.is_empty() {
                self.core.content = SharedString::default();
            } else {
                let mut next = String::with_capacity(prefix.len() + suffix.len());
                next.push_str(prefix);
                next.push_str(suffix);
                self.core.content = next.into();
            }
            self.core.bump_content_revision();
            if image_ix < self.images.len() {
                let removed = self.images.remove(image_ix);
                self.zoom_pill.clear_for(removed.id);
                self.prune_unused_cached_images(cx);
            }
            let rm_start = byte_offset;
            let rm_end = byte_offset + marker_len;
            let shift = |off: usize| -> usize {
                if off <= rm_start {
                    off
                } else if off >= rm_end {
                    off - marker_len
                } else {
                    rm_start
                }
            };
            let clamp_end = self.core.content.len();
            let start = aera_text::clamp_char_boundary(
                &self.core.content,
                shift(self.core.selected_range.start).min(clamp_end),
            );
            let end = aera_text::clamp_char_boundary(
                &self.core.content,
                shift(self.core.selected_range.end).min(clamp_end),
            );
            self.core.selected_range = start.min(end)..start.max(end);
            if self.core.selected_range.is_empty() {
                self.core.selection_reversed = false;
            }
            self.core.marked_range = None;
            self.context_menu = None;
            self.layout_revision = self.layout_revision.wrapping_add(1);
            self.core.reset_cursor_blink();
            cx.notify();
        }
    }

    #[inline]
    fn ensure_segment_cache(&mut self, slot: usize) -> TextSegmentLayoutCache {
        while self.segment_caches.len() <= slot {
            self.segment_caches.push(TextSegmentLayoutCache::default());
        }
        self.segment_caches[slot].clone()
    }

    fn segments(&self) -> SmallVec<[Segment; 5]> {
        let mut segs = SmallVec::new();
        let mut text_start = 0usize;
        let content = self.core.content.as_ref();
        for (img_ix, (byte_ix, marker)) in content.match_indices(INLINE_IMAGE_MARKER).enumerate() {
            segs.push(Segment::Text {
                byte_range: text_start..byte_ix,
            });
            segs.push(Segment::Image {
                byte_offset: byte_ix,
                image_ix: img_ix,
            });
            text_start = byte_ix + marker.len();
        }
        segs.push(Segment::Text {
            byte_range: text_start..content.len(),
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

    fn move_to_line_start(&mut self, _: &MoveToLineStart, _: &mut Window, cx: &mut Context<Self>) {
        let start = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .start;
        self.move_to(start, cx);
    }

    fn move_to_line_end(&mut self, _: &MoveToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let end = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .end;
        self.move_to(end, cx);
    }

    fn move_to_doc_start(&mut self, _: &MoveToDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn move_to_doc_end(&mut self, _: &MoveToDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.core.content.len(), cx);
    }

    fn up_target(&self) -> usize {
        let line_height = self.effective_line_height();
        let cur = self.core.cursor_offset();
        if let Some((cur_x, cur_y)) =
            cursor_screen_pos_in_segments(&self.segment_layouts, cur, line_height)
        {
            let mut target_y = cur_y - line_height * 0.5;
            if let Some(seg_ix) = self
                .segment_layouts
                .iter()
                .position(|s| cur >= s.range.start && cur <= s.range.end)
                && target_y < self.segment_layouts[seg_ix].bounds.top()
            {
                if seg_ix > 0 {
                    let prev = &self.segment_layouts[seg_ix - 1];
                    let prev_lh = if prev.line_height > px(0.) {
                        prev.line_height
                    } else {
                        line_height
                    };
                    target_y = (prev.bounds.bottom() - prev_lh * 0.5).max(prev.bounds.top());
                } else if self.segment_layouts[0].range.start > 0 {
                    return self.core.prev_boundary(self.segment_layouts[0].range.start);
                }
            }
            index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                point(cur_x, target_y),
                line_height,
            )
        } else {
            0
        }
    }

    fn down_target(&self) -> usize {
        let line_height = self.effective_line_height();
        let cur = self.core.cursor_offset();
        if let Some((cur_x, cur_y)) =
            cursor_screen_pos_in_segments(&self.segment_layouts, cur, line_height)
        {
            let mut target_y = cur_y + line_height * 1.5;
            if let Some(seg_ix) = self
                .segment_layouts
                .iter()
                .position(|s| cur >= s.range.start && cur <= s.range.end)
                && target_y > self.segment_layouts[seg_ix].bounds.bottom()
            {
                if seg_ix + 1 < self.segment_layouts.len() {
                    let next_seg = &self.segment_layouts[seg_ix + 1];
                    let next_lh = if next_seg.line_height > px(0.) {
                        next_seg.line_height
                    } else {
                        line_height
                    };
                    target_y =
                        (next_seg.bounds.top() + next_lh * 0.5).min(next_seg.bounds.bottom());
                } else if self.segment_layouts[seg_ix].range.end < self.core.content.len() {
                    return self
                        .core
                        .next_boundary(self.segment_layouts[seg_ix].range.end);
                }
            }
            index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                point(cur_x, target_y),
                line_height,
            )
        } else {
            self.core.content.len()
        }
    }

    fn up(&mut self, _: &Up, _window: &mut Window, cx: &mut Context<Self>) {
        let next = self.up_target();
        self.move_to(next, cx);
    }

    fn down(&mut self, _: &Down, _window: &mut Window, cx: &mut Context<Self>) {
        let next = self.down_target();
        self.move_to(next, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let prev = self.core.prev_boundary(self.core.cursor_offset());
        self.select_to(prev, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.core.next_boundary(self.core.cursor_offset());
        self.select_to(next, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.up_target();
        self.select_to(next, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.down_target();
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

    fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .start;
        self.select_to(start, cx);
    }

    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let end = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .end;
        self.select_to(end, cx);
    }

    fn select_to_doc_start(
        &mut self,
        _: &SelectToDocStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    fn select_to_doc_end(&mut self, _: &SelectToDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.core.content.len(), cx);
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

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.core.selected_range.is_empty() {
            let cursor = self.core.cursor_offset();
            if cursor == 0 {
                return;
            }
            let line_start = self
                .core
                .line_bounds_at_with_stop(cursor, Some(INLINE_IMAGE_MARKER))
                .start;
            let target = if line_start < cursor {
                line_start
            } else {
                self.core.prev_boundary(cursor)
            };
            self.select_to(target, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.core.selected_range.is_empty() {
            let cursor = self.core.cursor_offset();
            if cursor >= self.core.content.len() {
                return;
            }
            let line_end = self
                .core
                .line_bounds_at_with_stop(cursor, Some(INLINE_IMAGE_MARKER))
                .end;
            let target = if line_end > cursor {
                line_end
            } else {
                self.core.next_boundary(cursor)
            };
            self.select_to(target, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn restore_images_from_history(&mut self, mut images: Vec<InlineImage>, cx: &mut App) {
        for restored in &mut images {
            if let Some(live) = self.images.iter().find(|cur| cur.id == restored.id) {
                restored.zoom = live.zoom;
            }
            restored.zoom = sanitized_inline_zoom(restored.zoom);
        }
        self.images = images;
        self.prune_unused_cached_images(cx);
        self.zoom_pill.clear();
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(images) = self.core.undo(self.images.clone()) {
            self.restore_images_from_history(images, cx);
            cx.notify();
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(images) = self.core.redo(self.images.clone()) {
            self.restore_images_from_history(images, cx);
            cx.notify();
        }
    }

    fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_clipboard(gpui::ClipboardKind::Standard) else {
            return;
        };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(img) => {
                    let bytes = img.bytes().to_vec();
                    let format = img.format();
                    let mime = canonical_mime_for_format(&format, "image/png");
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
                    let normalized = normalize_line_endings(text.text());
                    self.replace_text_in_range(None, &normalized, window, cx);
                    return;
                }
            }
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_from_clipboard(window, cx);
    }

    fn paste_plain_text_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|item| item.text())
        else {
            return;
        };
        let normalized = normalize_line_endings(&text);
        let clean = Self::sanitize_plain_text(&normalized);
        if clean.is_empty() {
            return;
        }
        self.replace_text_in_range(None, &clean, window, cx);
    }

    fn paste_plain_text(
        &mut self,
        _: &PastePlainText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.paste_plain_text_from_clipboard(window, cx);
    }

    #[inline]
    fn has_copyable_selection(&self) -> bool {
        if self.core.selected_range.is_empty() {
            return false;
        }
        self.core
            .content
            .get(self.core.selected_range.clone())
            .is_some_and(|slice| {
                slice
                    .split(INLINE_IMAGE_MARKER)
                    .any(|chunk| !chunk.is_empty())
            })
    }

    fn copy_selection_to_clipboard(&self, cx: &mut Context<Self>) {
        if self.core.selected_range.is_empty() {
            return;
        }
        let slice = &self.core.content[self.core.selected_range.clone()];
        if slice.is_empty() {
            return;
        }
        if !slice.contains(INLINE_IMAGE_MARKER) {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_string(slice.to_string()),
            );
            return;
        }
        if slice.split(INLINE_IMAGE_MARKER).all(str::is_empty) {
            return;
        }
        let mut out = String::with_capacity(slice.len());
        for chunk in slice.split(INLINE_IMAGE_MARKER) {
            out.push_str(chunk);
        }
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(out),
        );
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection_to_clipboard(cx);
    }

    fn cut_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            self.copy_selection_to_clipboard(cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.cut_selection(window, cx);
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.emit(SubmitPrompt);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn mouse_position_index(&self, pos: Point<Pixels>, anchor: Option<usize>) -> usize {
        if self.core.content.is_empty() {
            return 0;
        }
        let line_height = self.effective_line_height();
        if self.images.is_empty() && self.image_layouts.is_empty() {
            return index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                pos,
                line_height,
            );
        }

        // 1. Direct vertical hit on any non-empty text segment.
        for seg in self.segment_layouts.iter().filter(|s| !s.range.is_empty()) {
            if pos.y >= seg.bounds.top() && pos.y <= seg.bounds.bottom() {
                return index_for_single_segment_mouse_position(seg, pos, line_height);
            }
        }

        // 2. Direct vertical hit on an inline image's row:
        //    - Left of the image (`pos.x <= left`) is before the image (`start`).
        //    - Right of the image (`pos.x >= right`) is after the image (`end`).
        //    - Directly over the image during a drag stays on the anchor's side until the
        //      pointer clears the far edge of the image (or moves past its top/bottom).
        for img in &self.image_layouts {
            if pos.y >= img.bounds.top() && pos.y <= img.bounds.bottom() {
                if pos.x <= img.bounds.left() {
                    return img.start;
                }
                if pos.x >= img.bounds.right() {
                    return img.end;
                }
                return match anchor {
                    Some(a) if a <= img.start => img.start,
                    Some(a) if a >= img.end => img.end,
                    _ if pos.x < img.bounds.center().x => img.start,
                    _ => img.end,
                };
            }
        }

        // 3. Pointer is in a gap (above first block, between blocks, or below last block).
        //    Walk non-empty text segments and inline images in vertical/byte order so gaps
        //    between text and an adjacent image stay on the boundary between them.
        let mut t_ix = 0usize;
        let mut i_ix = 0usize;
        let mut prev_end: Option<usize> = None;
        while t_ix < self.segment_layouts.len() || i_ix < self.image_layouts.len() {
            while t_ix < self.segment_layouts.len() && self.segment_layouts[t_ix].range.is_empty() {
                t_ix += 1;
            }
            let take_text = match (self.segment_layouts.get(t_ix), self.image_layouts.get(i_ix)) {
                (Some(t), Some(img)) => t.range.start <= img.start,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let (top, start, end) = if take_text {
                let t = &self.segment_layouts[t_ix];
                t_ix += 1;
                (t.bounds.top(), t.range.start, t.range.end)
            } else {
                let img = &self.image_layouts[i_ix];
                i_ix += 1;
                (img.bounds.top(), img.start, img.end)
            };
            if pos.y < top {
                return prev_end.unwrap_or(start);
            }
            prev_end = Some(end);
        }

        prev_end.unwrap_or(self.core.content.len())
    }

    pub(crate) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        self.context_menu = None;
        let anchor = event.modifiers.shift.then(|| self.core.selection_anchor());
        let idx = self.mouse_position_index(event.position, anchor);
        self.core.begin_mouse_selection_with_stop(
            idx,
            event.click_count,
            event.modifiers.shift,
            Some(INLINE_IMAGE_MARKER),
        );
        cx.notify();
    }

    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        let idx = self.mouse_position_index(event.position, None);
        let keep_selection = !self.core.selected_range.is_empty()
            && idx >= self.core.selected_range.start
            && idx <= self.core.selected_range.end;
        if !keep_selection {
            self.core.move_to(idx);
        }
        self.context_menu = Some(event.position);
        cx.notify();
    }

    fn render_context_menu(&self, anchor: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let theme = ChatTheme::global(cx);
        let hover_bg = theme.hover;
        let can_cut = !self.core.selected_range.is_empty();
        let can_copy = self.has_copyable_selection();
        let clipboard = cx.read_clipboard(gpui::ClipboardKind::Standard);
        let can_paste = clipboard
            .as_ref()
            .is_some_and(|item| !item.entries().is_empty());
        let can_paste_plain = clipboard
            .as_ref()
            .and_then(ClipboardItem::text)
            .is_some_and(|text| !text.is_empty());
        let can_select_all = !self.core.content.is_empty();

        let menu_row =
            |id: &'static str, label: &'static str, shortcut: &'static str, enabled: bool| {
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .w_full()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .text_size(px(12.))
                    .text_color(if enabled { theme.fg } else { theme.dim })
                    .when(enabled, |d| {
                        d.hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                    })
                    .child(label)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(if enabled { theme.muted } else { theme.dim })
                            .child(shortcut),
                    )
            };

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(anchor)
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("prompt-context-menu")
                        .debug_selector(|| "prompt-context-menu".to_string())
                        .w(px(216.))
                        .p(px(5.))
                        .rounded(px(10.))
                        .bg(theme.surface_elevated)
                        .border_1()
                        .border_color(theme.border_strong)
                        .shadow_md()
                        .occlude()
                        .cursor(CursorStyle::Arrow)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.close_context_menu(cx);
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .child(
                            menu_row(
                                "prompt-ctx-cut",
                                "Cut",
                                aera_ui::shortcut_label!("X"),
                                can_cut,
                            )
                            .when(can_cut, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.cut_selection(window, cx);
                                    this.close_context_menu(cx);
                                }))
                            }),
                        )
                        .child(
                            menu_row(
                                "prompt-ctx-copy",
                                "Copy",
                                aera_ui::shortcut_label!("C"),
                                can_copy,
                            )
                            .when(can_copy, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_selection_to_clipboard(cx);
                                    this.close_context_menu(cx);
                                }))
                            }),
                        )
                        .child(
                            menu_row(
                                "prompt-ctx-paste",
                                "Paste",
                                aera_ui::shortcut_label!("V"),
                                can_paste,
                            )
                            .when(can_paste, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.paste_from_clipboard(window, cx);
                                    this.close_context_menu(cx);
                                }))
                            }),
                        )
                        .child(
                            menu_row(
                                "prompt-ctx-paste-plain",
                                "Paste as Plain Text",
                                aera_ui::shortcut_label!(shift + "V"),
                                can_paste_plain,
                            )
                            .when(can_paste_plain, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.paste_plain_text_from_clipboard(window, cx);
                                    this.close_context_menu(cx);
                                }))
                            }),
                        )
                        .child(
                            div()
                                .h(px(1.))
                                .my(px(2.))
                                .mx(px(4.))
                                .bg(theme.border_subtle),
                        )
                        .child(
                            menu_row(
                                "prompt-ctx-select-all",
                                "Select All",
                                aera_ui::shortcut_label!("A"),
                                can_select_all,
                            )
                            .when(can_select_all, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    this.select_all_text(cx);
                                    this.close_context_menu(cx);
                                }))
                            }),
                        ),
                ),
        )
        .into_any_element()
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let was_selecting = self.core.is_selecting;
        self.core.end_mouse_selection();
        if was_selecting && self.core.selected_range == (0..0) && !self.images.is_empty() {
            cx.notify();
        }
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.core.is_selecting {
            let prev_start = self.core.selected_range.start;
            let prev_end = self.core.selected_range.end;
            let prev_rev = self.core.selection_reversed;
            let idx = self.mouse_position_index(event.position, Some(self.core.selection_anchor()));
            self.core
                .drag_mouse_selection_with_stop(idx, Some(INLINE_IMAGE_MARKER));
            if self.core.selected_range.start != prev_start
                || self.core.selected_range.end != prev_end
                || self.core.selection_reversed != prev_rev
            {
                cx.notify();
            }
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
        let clean = Self::sanitize_plain_text(new_text);

        let images = &self.images;
        self.core.push_undo_with(
            TextEditCore::<Vec<InlineImage>>::is_typing_burst(&range, &clean),
            || images.clone(),
        );
        self.drain_images_in_range(&range, cx);
        self.core.apply_replace(range, &clean);
        self.context_menu = None;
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
        let clean = Self::sanitize_plain_text(new_text);

        if self.core.marked_range.is_none() {
            self.core.push_undo(false, self.images.clone());
        }
        self.drain_images_in_range(&range, cx);
        self.core
            .apply_replace_and_mark(range, &clean, new_selected_range_utf16);
        self.context_menu = None;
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
        let offset = self.mouse_position_index(point, None);
        Some(self.core.offset_to_utf16(offset))
    }
}

impl Render for PromptInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_caret_blink(
            &mut self.blink,
            &self.focus_handle,
            &mut self.core,
            window,
            cx,
            |this| (&mut this.core, &mut this.blink),
        );
        if self.context_menu.is_some() && !self.focus_handle.is_focused(window) {
            self.context_menu = None;
        }
        let has_inline_lh = self.has_inline_line_height();
        let top_pad = if self.top_padding.is_finite() {
            self.top_padding
        } else if has_inline_lh {
            0.
        } else if self.compact {
            1.
        } else {
            6.
        };
        let (input_text_size, input_line_height, input_font_weight) =
            cx.try_global::<ChatTheme>().map_or_else(
                || {
                    (
                        px(if has_inline_lh { 12.5 } else { 13.5 }),
                        px(20.),
                        gpui::FontWeight::NORMAL,
                    )
                },
                |t| {
                    (
                        t.scaled_px(if has_inline_lh { 12.5 } else { 13.5 }),
                        t.scaled_px(20.),
                        t.font_weight,
                    )
                },
            );
        let root = div()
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
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::delete_to_line_end))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::move_to_prev_word))
            .on_action(cx.listener(Self::move_to_next_word))
            .on_action(cx.listener(Self::move_to_line_start))
            .on_action(cx.listener(Self::move_to_line_end))
            .on_action(cx.listener(Self::move_to_doc_start))
            .on_action(cx.listener(Self::move_to_doc_end))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_to_prev_word))
            .on_action(cx.listener(Self::select_to_next_word))
            .on_action(cx.listener(Self::select_to_line_start))
            .on_action(cx.listener(Self::select_to_line_end))
            .on_action(cx.listener(Self::select_to_doc_start))
            .on_action(cx.listener(Self::select_to_doc_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::paste_plain_text))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::newline))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .when(self.context_menu.is_some(), |d| {
                d.capture_action(cx.listener(
                    |this, _: &crate::chat_view::ClearSelection, _, cx| {
                        this.close_context_menu(cx);
                        cx.stop_propagation();
                    },
                ))
                .capture_key_down(cx.listener(
                    |this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            this.close_context_menu(cx);
                            cx.stop_propagation();
                        }
                    },
                ))
            })
            .w_full()
            .min_w_0()
            .pt(px(top_pad))
            .pb(px(if has_inline_lh {
                0.
            } else if self.compact {
                1.
            } else {
                6.
            }))
            .px(px(if has_inline_lh {
                4.
            } else if self.compact {
                2.
            } else {
                6.
            }))
            .text_size(input_text_size)
            .font_weight(input_font_weight)
            .when(has_inline_lh, |d| {
                d.line_height(px(self.inline_line_height))
            })
            .when(!has_inline_lh, |d| d.line_height(input_line_height))
            .flex()
            .flex_col()
            .gap(px(if has_inline_lh { 0. } else { 6. }))
            .when_some(self.context_menu, |d, anchor| {
                d.child(self.render_context_menu(anchor, cx))
            });

        let is_empty = self.core.content.is_empty();
        // Fast path: 99% of inputs contain zero inline images, so skip segment/children vecs completely.
        if self.images.is_empty() && !self.core.content.contains(INLINE_IMAGE_MARKER) {
            let cache = self.ensure_segment_cache(0);
            self.segment_layouts.truncate(1);
            self.image_layouts.clear();
            self.segment_caches.truncate(1);
            return root.child(TextSegmentElement {
                input: cx.entity().clone(),
                shape_cache: cache,
                byte_range: 0..self.core.content.len(),
                show_placeholder: is_empty,
                register_input_handler: true,
                segment_slot: 0,
            });
        }

        let theme = ChatTheme::global(cx);
        let segs = self.segments();
        let avail_w = self.avail_image_width();
        let mut children: SmallVec<[gpui::AnyElement; 5]> = SmallVec::new();
        let mut text_slot = 0usize;
        let mut image_slot = 0usize;
        let cursor_offset = self.core.cursor_offset();
        let selection_empty = self.core.selected_range.is_empty();
        let content_len = self.core.content.len();
        let marked_bounds = self.core.marked_range.as_ref().map(|m| (m.start, m.end));
        let has_non_empty_text = segs
            .iter()
            .any(|s| matches!(s, Segment::Text { byte_range } if !byte_range.is_empty()));

        for seg in segs {
            match seg {
                Segment::Text { byte_range } => {
                    if byte_range.is_empty() && !is_empty {
                        let has_marked_here = marked_bounds.is_some_and(|(start, end)| {
                            start <= byte_range.start && byte_range.start <= end
                        });
                        let show_caret_slot = selection_empty
                            && cursor_offset == byte_range.start
                            && !(self.core.is_selecting && byte_range.start == 0);
                        let fallback_handler_slot = !has_non_empty_text
                            && byte_range.start == content_len
                            && (!selection_empty || (self.core.is_selecting && cursor_offset == 0));
                        if !has_marked_here && !show_caret_slot && !fallback_handler_slot {
                            continue;
                        }
                    }
                    let slot = text_slot;
                    text_slot += 1;
                    let cache = self.ensure_segment_cache(slot);
                    children.push(
                        TextSegmentElement {
                            input: cx.entity().clone(),
                            shape_cache: cache,
                            byte_range,
                            show_placeholder: is_empty && slot == 0,
                            register_input_handler: slot == 0,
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
                        let nat_w = u32::from(inline_img.width);
                        let nat_h = u32::from(inline_img.height);
                        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
                        let (min_z, max_z) =
                            compute_inline_zoom_bounds(base_w, base_h, nat_w, nat_h, avail_w);
                        let zoom = self.image_zoom(img_id).clamp(min_z, max_z);
                        let aspect = (base_w / base_h.max(1.0)).max(0.01);
                        let mut disp_w = (base_w * zoom).round().max(1.0);
                        let mut disp_h = (base_h * zoom).round().max(1.0);
                        if let Some(aw) = avail_w.filter(|w| w.is_finite() && *w > 1.0)
                            && disp_w > aw
                        {
                            disp_w = aw.floor().max(1.0);
                            disp_h = (disp_w / aspect).round().max(1.0);
                        }
                        let can_zoom_out = zoom > min_z + 0.01;
                        let can_zoom_in = zoom < max_z - 0.01;
                        let show_pill = self.image_zoom_pill_visible(img_id);
                        let img_slot = image_slot;
                        image_slot += 1;
                        let img_start = byte_offset;
                        let img_end = byte_offset + INLINE_IMAGE_MARKER.len_utf8();
                        let is_selected = !selection_empty
                            && self.core.selected_range.start <= img_start
                            && img_end <= self.core.selected_range.end;
                        let input_entity = cx.entity();
                        let image_source = BoundedInlineImageCache::image_source(
                            Rc::clone(&self.image_cache),
                            inline_img.gpui_image.clone(),
                            crate::inline_image::InlineImageQuality::for_inline_zoom(zoom),
                        );
                        children.push(
                            build_inline_image_container_with_source(image_source, disp_w, disp_h)
                                .id(("prompt-img", img_id))
                                .child(
                                    gpui::canvas(
                                        move |bounds, _window, cx| {
                                            input_entity.update(cx, |inp, _| {
                                                if inp.image_layouts.len() <= img_slot {
                                                    inp.image_layouts.resize(
                                                        img_slot + 1,
                                                        ImageSegmentLayout {
                                                            start: 0,
                                                            end: 0,
                                                            bounds: Bounds::default(),
                                                        },
                                                    );
                                                }
                                                inp.image_layouts[img_slot] = ImageSegmentLayout {
                                                    start: img_start,
                                                    end: img_end,
                                                    bounds,
                                                };
                                            });
                                        },
                                        |_, (), _, _| {},
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                                .when(is_selected, |d| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .bg(theme.selection_bg)
                                            .border_2()
                                            .border_color(theme.accent),
                                    )
                                })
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
                                        .cursor(CursorStyle::Arrow)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let label =
                                                SharedString::new_static("Prompt attachment");
                                            let items: Arc<[ImageViewerItem]> = this
                                                .images
                                                .iter()
                                                .map(|img| ImageViewerItem {
                                                    image: img.gpui_image.clone(),
                                                    width: u32::from(img.width),
                                                    height: u32::from(img.height),
                                                    title: Some(label.clone()),
                                                })
                                                .collect();
                                            let Some(current_index) =
                                                this.images.iter().position(|img| img.id == img_id)
                                            else {
                                                return;
                                            };
                                            let cur = &items[current_index];
                                            cx.emit(OpenImageRequested {
                                                image: cur.image.clone(),
                                                width: cur.width,
                                                height: cur.height,
                                                label: Some(label),
                                                items,
                                                current_index,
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
                                        .block_mouse_except_scroll()
                                        .debug_selector(|| "prompt-img-rm".to_string())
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
        self.image_layouts.truncate(image_slot);
        self.segment_caches.truncate(text_slot);

        root.children(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use std::io::Cursor;

    fn sample_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([40, 120, 200, 255]));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    }

    fn sample_normalized_image(w: u32, h: u32) -> NormalizedInlineImage {
        NormalizedInlineImage {
            bytes: sample_png_bytes(w, h),
            mime_type: SharedString::new_static("image/png"),
            format: ImageFormat::PNG,
            width: w,
            height: h,
        }
    }

    #[gpui::test]
    fn prompt_input_image_cache_evicts_on_remove_clear_and_release(cx: &mut gpui::TestAppContext) {
        cx.update(bind_keys);
        let (input, mut window_cx) = cx.add_window_view(|_, cx| PromptInput::new("Message...", cx));
        let window_cx = &mut window_cx;
        let cache_handle = window_cx.read_entity(&input, |p, _| Rc::clone(&p.image_cache));

        window_cx.update(|window, cx| {
            input.update(cx, |p, cx| {
                p.insert_normalized_image(sample_normalized_image(32, 24), cx);
                p.insert_normalized_image(sample_normalized_image(48, 36), cx);
            });
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 2);

        window_cx.update(|window, cx| {
            input.update(cx, |p, cx| {
                p.remove_image_at(0, 0, cx);
            });
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 1);

        window_cx.update(|window, cx| {
            input.update(cx, |p, cx| {
                p.set_value("", cx);
            });
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 0);

        window_cx.update(|window, cx| {
            input.update(cx, |p, cx| {
                p.insert_normalized_image(sample_normalized_image(24, 24), cx);
            });
            window.draw(cx).clear(cx);
        });
        window_cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 1);

        window_cx.update(|window, _| {
            window.remove_window();
        });
        drop(input);
        cx.update(|_| {});
        cx.run_until_parked();
        assert_eq!(cache_handle.borrow().entry_count(), 0);
    }
}
