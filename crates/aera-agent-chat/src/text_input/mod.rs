//! Rich composer input supporting plain text plus inline image attachments, zoom, and drag-and-drop.

mod element;

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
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
    Anchor, AnyElement, App, AppContext as _, Bounds, ClipboardEntry, ClipboardItem, Context,
    CursorStyle, Entity, EntityInputHandler, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    Image, ImageFormat, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels, Point, Render, ScrollEvent,
    SharedString, StatefulInteractiveElement, Styled, UTF16Selection, Window, actions, anchored,
    deferred, div, point, prelude::FluentBuilder as _, px, rgb, size,
};
use smallvec::SmallVec;

use self::element::{AttachmentSegmentLayout, Segment, TextSegmentElement};
use crate::chat_view::{
    PromptFileActionRequested, context_menu_card, context_menu_divider, context_menu_row,
    is_markdown_file_path, open_label_for_path, reveal_in_file_manager_label,
};
use crate::image_viewer::ImageViewerItem;
use crate::inline_file::{
    InlineFile, disambiguated_file_labels, display_name_for_path, render_file_pill,
};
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
use crate::inline_video::{InlineVideoEvent, InlineVideoView, is_inline_video_candidate};
use crate::model::{
    PersistedComposerDraft, PersistedDraftFile, PersistedDraftImage, PersistedImage, decode_base64,
};
use crate::theme::ChatTheme;

actions!(prompt_input, [PastePlainText]);

#[derive(Clone, Debug)]
pub enum InlineAttachment {
    Image(InlineImage),
    File(InlineFile),
}

const _: () = assert!(std::mem::size_of::<InlineAttachment>() <= 64);

impl InlineAttachment {
    #[inline]
    pub const fn id(&self) -> u64 {
        match self {
            Self::Image(img) => img.id,
            Self::File(file) => file.id,
        }
    }

    #[inline]
    pub const fn as_image(&self) -> Option<&InlineImage> {
        match self {
            Self::Image(img) => Some(img),
            Self::File(_) => None,
        }
    }

    #[inline]
    pub const fn as_file(&self) -> Option<&InlineFile> {
        match self {
            Self::File(file) => Some(file),
            Self::Image(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum PromptPart {
    Text(String),
    Image(InlineImage),
    File(InlineFile),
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

#[derive(Clone, Debug)]
enum PromptAttachmentMenuTarget {
    File {
        file_id: u64,
        path: String,
        is_dir: bool,
        zoom: f32,
        byte_offset: usize,
        attachment_ix: usize,
    },
    Image {
        img_id: u64,
        image: Arc<Image>,
        zoom: f32,
        byte_offset: usize,
        attachment_ix: usize,
    },
}

#[derive(Clone, Debug)]
struct PromptAttachmentMenuState {
    target: PromptAttachmentMenuTarget,
    anchor: Point<Pixels>,
}

#[derive(Default)]
struct PromptInlineVideoState {
    views: HashMap<u64, (PathBuf, Entity<InlineVideoView>, gpui::Subscription)>,
    failed: HashSet<u64>,
}

pub struct PromptInput {
    pub(super) focus_handle: FocusHandle,
    pub(super) core: TextEditCore<Vec<InlineAttachment>>,
    attachments: Vec<InlineAttachment>,
    image_cache: Rc<RefCell<BoundedInlineImageCache>>,
    inline_videos: Option<Box<PromptInlineVideoState>>,
    pub(super) segment_layouts: Vec<TextSegmentLayout>,
    attachment_layouts: Vec<AttachmentSegmentLayout>,
    segment_caches: Vec<TextSegmentLayoutCache>,
    zoom_pill: ZoomPillTimer,
    pub(super) blink: CaretBlinkState,
    next_attachment_id: u64,
    layout_revision: u64,
    zoom_revision: u64,
    user_input_revision: u64,
    /// Inner text-column width captured during prepaint (`0.0` until first prepaint).
    pub(super) content_width: f32,
    /// `NaN` represents `None` (default 20px line height).
    inline_line_height: f32,
    /// `NaN` represents `None`.
    top_padding: f32,
    context_menu: Option<Point<Pixels>>,
    attachment_menu: Option<PromptAttachmentMenuState>,
    compact: bool,
    pub(crate) is_remote_session: bool,
    pending_focus: bool,
}

impl std::fmt::Debug for PromptInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptInput")
            .field("content_len", &self.core.content.len())
            .field("attachments", &self.attachments.len())
            .field("selected_range", &self.core.selected_range)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<SubmitPrompt> for PromptInput {}
impl EventEmitter<OpenImageRequested> for PromptInput {}
impl EventEmitter<PromptFileActionRequested> for PromptInput {}

impl Focusable for PromptInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PromptInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this: &mut Self, cx| {
            this.image_cache.borrow_mut().clear(Some(cx));
            this.inline_videos = None;
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            core: TextEditCore::new(placeholder),
            attachments: Vec::new(),
            image_cache: Rc::new(RefCell::new(BoundedInlineImageCache::new())),
            inline_videos: None,
            segment_layouts: Vec::new(),
            attachment_layouts: Vec::new(),
            segment_caches: Vec::new(),
            zoom_pill: ZoomPillTimer::default(),
            blink: CaretBlinkState::default(),
            next_attachment_id: 1,
            layout_revision: 0,
            zoom_revision: 0,
            user_input_revision: 0,
            content_width: 0.0,
            inline_line_height: f32::NAN,
            top_padding: f32::NAN,
            context_menu: None,
            attachment_menu: None,
            compact: false,
            is_remote_session: false,
            pending_focus: false,
        }
    }

    pub(crate) fn set_remote_session(&mut self, is_remote: bool) {
        self.is_remote_session = is_remote;
    }

    pub(crate) fn pause_and_release_inline_videos(&mut self, cx: &mut Context<Self>) {
        let Some(cache) = self.inline_videos.as_ref() else {
            return;
        };
        let to_release: Vec<Entity<InlineVideoView>> = cache
            .views
            .values()
            .filter(|(_, entity, _)| entity.read(cx).has_player())
            .map(|(_, entity, _)| entity.clone())
            .collect();
        for entity in to_release {
            entity.update(cx, InlineVideoView::pause_and_release_player);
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
    pub(crate) fn user_input_revision(&self) -> u64 {
        self.user_input_revision
    }

    #[inline]
    fn mark_user_input(&mut self) {
        self.user_input_revision = self.user_input_revision.wrapping_add(1);
    }

    /// Lightweight zero-size focus/action proxy mounted only while a focused `PromptInput`
    /// is unmounted by a virtualized outer list so keyboard actions keep routing to it
    /// without altering `segment_layouts` or restarting caret blink.
    pub(crate) fn render_offscreen_focus_proxy(entity: &Entity<Self>, cx: &App) -> AnyElement {
        let focus_handle = entity.focus_handle(cx);
        macro_rules! fwd {
            ($el:expr, $( $action:ty => $method:ident ),+ $(,)?) => {{
                let mut el = $el;
                $(
                    let ent = entity.clone();
                    el = el.on_action(move |action: &$action, window, cx| {
                        ent.update(cx, |this, cx| this.$method(action, window, cx));
                    });
                )+
                el
            }};
        }
        let base = div()
            .id("prompt-input-offscreen-proxy")
            .w(px(0.))
            .h(px(0.))
            .key_context("PromptInput")
            .track_focus(&focus_handle);
        fwd!(
            base,
            Backspace => backspace,
            Delete => delete,
            DeleteToPrevWord => delete_to_prev_word,
            DeleteToNextWord => delete_to_next_word,
            DeleteToLineStart => delete_to_line_start,
            DeleteToLineEnd => delete_to_line_end,
            Left => left,
            Right => right,
            MoveToPrevWord => move_to_prev_word,
            MoveToNextWord => move_to_next_word,
            MoveToLineStart => move_to_line_start,
            MoveToLineEnd => move_to_line_end,
            MoveToDocStart => move_to_doc_start,
            MoveToDocEnd => move_to_doc_end,
            Up => up,
            Down => down,
            SelectLeft => select_left,
            SelectRight => select_right,
            SelectUp => select_up,
            SelectDown => select_down,
            SelectToPrevWord => select_to_prev_word,
            SelectToNextWord => select_to_next_word,
            SelectToLineStart => select_to_line_start,
            SelectToLineEnd => select_to_line_end,
            SelectToDocStart => select_to_doc_start,
            SelectToDocEnd => select_to_doc_end,
            SelectAll => select_all,
            Home => home,
            End => end,
            Paste => paste,
            PastePlainText => paste_plain_text,
            Cut => cut,
            Copy => copy,
            Undo => undo,
            Redo => redo,
            Submit => submit,
            Newline => newline,
        )
        .into_any_element()
    }

    #[inline]
    pub const fn draft_revision(&self) -> (u64, u64) {
        (self.core.content_revision(), self.zoom_revision)
    }

    #[inline]
    #[must_use]
    pub fn has_draft_content(&self) -> bool {
        !self.core.content.is_empty() || !self.attachments.is_empty()
    }

    #[must_use]
    pub fn to_persisted_draft(&self) -> Option<PersistedComposerDraft> {
        if !self.has_draft_content() {
            return None;
        }
        let mut images = Vec::new();
        let mut files = Vec::new();
        for (marker_ix, att) in self.attachments.iter().enumerate() {
            match att {
                InlineAttachment::Image(img) => {
                    images.push(PersistedDraftImage {
                        image: Some(Arc::clone(&img.gpui_image)),
                        data: PersistedImage {
                            data: String::new(),
                            mime_type: img.mime_type.to_string(),
                            hash: None,
                        },
                        size: Some((u32::from(img.width), u32::from(img.height))),
                        zoom: persisted_inline_zoom(img.zoom),
                    });
                }
                InlineAttachment::File(file) => {
                    files.push(PersistedDraftFile {
                        path: file.path.to_string_lossy().into_owned(),
                        name: file.name.to_string(),
                        is_dir: file.is_dir,
                        marker_index: Some(marker_ix),
                        zoom: persisted_inline_zoom(file.zoom),
                    });
                }
            }
        }
        Some(PersistedComposerDraft {
            text: self.core.content.to_string(),
            images,
            files,
        })
    }

    pub fn restore_persisted_draft(
        &mut self,
        draft: &PersistedComposerDraft,
        cx: &mut Context<Self>,
    ) {
        let mut decoded_images: Vec<Option<InlineImage>> = Vec::with_capacity(draft.images.len());
        let mut next_id = self.next_attachment_id;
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
            let id = next_id;
            next_id += 1;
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

        let mut files_by_marker: HashMap<usize, InlineFile> = HashMap::new();
        let mut unindexed_files: Vec<InlineFile> = Vec::new();
        for f in &draft.files {
            if f.path.is_empty() {
                continue;
            }
            let id = next_id;
            next_id += 1;
            let path: Arc<Path> = Arc::from(Path::new(&f.path));
            let name = if f.name.is_empty() {
                display_name_for_path(&path)
            } else {
                SharedString::from(f.name.clone())
            };
            let inline_file = InlineFile {
                id,
                path,
                name,
                is_dir: f.is_dir,
                zoom: f.zoom.map_or(1.0, sanitized_inline_zoom),
            };
            if let Some(m_ix) = f.marker_index {
                files_by_marker.insert(m_ix, inline_file);
            } else {
                unindexed_files.push(inline_file);
            }
        }

        let mut final_attachments = Vec::with_capacity(decoded_images.len() + draft.files.len());
        let mut final_text = String::with_capacity(draft.text.len());
        let mut marker_ix = 0usize;
        let mut img_ix = 0usize;
        let mut unindexed_iter = unindexed_files.into_iter();
        for ch in draft.text.chars() {
            if ch == INLINE_IMAGE_MARKER {
                if let Some(file) = files_by_marker.remove(&marker_ix) {
                    final_attachments.push(InlineAttachment::File(file));
                    final_text.push(ch);
                } else if img_ix < decoded_images.len() {
                    if let Some(img) = decoded_images[img_ix].take() {
                        final_attachments.push(InlineAttachment::Image(img));
                        final_text.push(ch);
                    }
                    img_ix += 1;
                } else if let Some(file) = unindexed_iter.next() {
                    final_attachments.push(InlineAttachment::File(file));
                    final_text.push(ch);
                }
                marker_ix += 1;
            } else {
                final_text.push(ch);
            }
        }
        // If any decoded images or files had no matching marker in `draft.text`, append them cleanly.
        for maybe_img in decoded_images.into_iter().skip(img_ix).flatten() {
            final_attachments.push(InlineAttachment::Image(maybe_img));
            final_text.push(INLINE_IMAGE_MARKER);
        }
        let mut remaining_indexed: Vec<(usize, InlineFile)> = files_by_marker.into_iter().collect();
        remaining_indexed.sort_by_key(|(ix, _)| *ix);
        for (_, file) in remaining_indexed {
            final_attachments.push(InlineAttachment::File(file));
            final_text.push(INLINE_IMAGE_MARKER);
        }
        for file in unindexed_iter {
            final_attachments.push(InlineAttachment::File(file));
            final_text.push(INLINE_IMAGE_MARKER);
        }

        self.next_attachment_id = next_id;
        let has_custom_zoom = final_attachments.iter().any(|att| {
            att.as_image()
                .is_some_and(|img| (sanitized_inline_zoom(img.zoom) - 1.0).abs() >= 0.005)
        });
        self.attachments = final_attachments;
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
        self.attachments
            .iter()
            .filter_map(InlineAttachment::as_image)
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

    #[cfg(test)]
    pub(crate) fn attachment_layouts_for_test(&self) -> Vec<Bounds<Pixels>> {
        self.attachment_layouts.iter().map(|l| l.bounds).collect()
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
        let Some(ix) = self
            .attachments
            .iter()
            .position(|att| att.as_image().is_some_and(|img| img.id == image_id))
        else {
            return;
        };
        let avail_w = self.avail_image_width();
        let InlineAttachment::Image(img) = &mut self.attachments[ix] else {
            return;
        };
        let (nat_w, nat_h) = (u32::from(img.width), u32::from(img.height));
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let cur = sanitized_inline_zoom(img.zoom);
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
        img.zoom = sanitized_inline_zoom(next);
        self.zoom_revision = self.zoom_revision.wrapping_add(1);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.zoom_pill.flash(image_id, cx, |i| &mut i.zoom_pill);
        cx.notify();
    }

    pub fn reset_image_zoom(&mut self, image_id: u64, cx: &mut Context<Self>) {
        let mut removed_zoom = false;
        if let Some(InlineAttachment::Image(img)) = self
            .attachments
            .iter_mut()
            .find(|att| att.as_image().is_some_and(|img| img.id == image_id))
        {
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

    pub fn zoom_file_by(
        &mut self,
        file_id: u64,
        factor: f32,
        snap_threshold: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self
            .attachments
            .iter()
            .position(|att| att.as_file().is_some_and(|f| f.id == file_id))
        else {
            return;
        };
        let avail_w = self.avail_image_width();
        let (nat_w, nat_h) = self
            .inline_videos
            .as_ref()
            .and_then(|s| s.views.get(&file_id))
            .map_or(INLINE_IMAGE_FALLBACK_SIZE, |(_, ent, _)| {
                ent.read(cx).natural_size()
            });
        let InlineAttachment::File(file) = &mut self.attachments[ix] else {
            return;
        };
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let cur = sanitized_inline_zoom(file.zoom);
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
        file.zoom = sanitized_inline_zoom(next);
        self.zoom_revision = self.zoom_revision.wrapping_add(1);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.zoom_pill.flash(file_id, cx, |i| &mut i.zoom_pill);
        cx.notify();
    }

    pub fn reset_file_zoom(&mut self, file_id: u64, cx: &mut Context<Self>) {
        let mut removed_zoom = false;
        if let Some(InlineAttachment::File(file)) = self
            .attachments
            .iter_mut()
            .find(|att| att.as_file().is_some_and(|f| f.id == file_id))
        {
            let cur = sanitized_inline_zoom(file.zoom);
            if (cur - 1.0).abs() >= 0.005 || !file.zoom.is_finite() {
                file.zoom = 1.0;
                removed_zoom = true;
            }
        }
        let removed_timer = self.zoom_pill.clear_for(file_id);
        if removed_zoom || removed_timer {
            if removed_zoom {
                self.zoom_revision = self.zoom_revision.wrapping_add(1);
                self.layout_revision = self.layout_revision.wrapping_add(1);
            }
            cx.notify();
        }
    }

    fn drain_attachments_in_range(&mut self, range: &Range<usize>, cx: &mut App) {
        if self.attachments.is_empty() || range.is_empty() {
            return;
        }
        let att_start = self.core.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_count = self.core.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_count > 0 {
            let end = (att_start + removed_count).min(self.attachments.len());
            let mut removed_image = false;
            for removed in self.attachments.drain(att_start..end) {
                if let InlineAttachment::Image(img) = removed {
                    self.zoom_pill.clear_for(img.id);
                    removed_image = true;
                }
            }
            if removed_image {
                self.prune_unused_cached_images(cx);
            }
        }
    }

    pub fn value(&self) -> &str {
        &self.core.content
    }

    pub fn attachments(&self) -> &[InlineAttachment] {
        &self.attachments
    }

    pub fn image_iter(&self) -> impl Iterator<Item = &InlineImage> {
        self.attachments
            .iter()
            .filter_map(InlineAttachment::as_image)
    }

    pub fn file_iter(&self) -> impl Iterator<Item = &InlineFile> {
        self.attachments
            .iter()
            .filter_map(InlineAttachment::as_file)
    }

    pub fn images(&self) -> Vec<InlineImage> {
        self.image_iter().cloned().collect()
    }

    pub fn files(&self) -> Vec<InlineFile> {
        self.file_iter().cloned().collect()
    }

    pub fn sync_from_peer(
        &mut self,
        value: &str,
        images: &[InlineImage],
        cx: &mut Context<Self>,
    ) -> bool {
        let attachments: Vec<InlineAttachment> = images
            .iter()
            .cloned()
            .map(InlineAttachment::Image)
            .collect();
        self.sync_from_peer_attachments(value, &attachments, cx)
    }

    pub fn sync_from_peer_attachments(
        &mut self,
        value: &str,
        attachments: &[InlineAttachment],
        cx: &mut Context<Self>,
    ) -> bool {
        let same_text = self.core.content.as_ref() == value;
        let same_attachments = self.attachments.len() == attachments.len()
            && self
                .attachments
                .iter()
                .zip(attachments.iter())
                .all(|(a, b)| match (a, b) {
                    (InlineAttachment::Image(a), InlineAttachment::Image(b)) => {
                        a.id == b.id
                            && (sanitized_inline_zoom(a.zoom) - sanitized_inline_zoom(b.zoom)).abs()
                                < 0.001
                            && (Arc::ptr_eq(&a.bytes, &b.bytes) || a.bytes == b.bytes)
                    }
                    (InlineAttachment::File(a), InlineAttachment::File(b)) => a == b,
                    _ => false,
                });
        if same_text && same_attachments {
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
        let zooms_changed = self.attachments.len() != attachments.len()
            || self
                .attachments
                .iter()
                .zip(attachments.iter())
                .any(|(a, b)| match (a, b) {
                    (InlineAttachment::Image(a), InlineAttachment::Image(b)) => {
                        a.id != b.id
                            || (sanitized_inline_zoom(a.zoom) - sanitized_inline_zoom(b.zoom)).abs()
                                >= 0.001
                    }
                    (InlineAttachment::File(_), InlineAttachment::File(_)) => false,
                    _ => true,
                });
        self.attachments = attachments
            .iter()
            .cloned()
            .map(|att| match att {
                InlineAttachment::Image(mut img) => {
                    img.zoom = sanitized_inline_zoom(img.zoom);
                    InlineAttachment::Image(img)
                }
                InlineAttachment::File(file) => InlineAttachment::File(file),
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
        let attachments = &self.attachments;
        self.core.push_undo_with(
            TextEditCore::<Vec<InlineAttachment>>::is_typing_burst(&range, &clean),
            || attachments.clone(),
        );
        self.drain_attachments_in_range(&range, cx);
        self.core.apply_replace(range, &clean);
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    fn prune_unused_cached_images(&self, cx: &mut App) {
        if self.image_cache.borrow().entry_count() == 0 {
            return;
        }
        let has_any_image = self
            .attachments
            .iter()
            .any(|att| matches!(att, InlineAttachment::Image(_)));
        if !has_any_image {
            self.image_cache.borrow_mut().clear(Some(cx));
            return;
        }
        self.image_cache.borrow_mut().retain_where(
            |id| {
                self.attachments
                    .iter()
                    .filter_map(InlineAttachment::as_image)
                    .any(|img| img.gpui_image.id() == id)
            },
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
        self.attachments.clear();
        self.prune_unused_cached_images(cx);
        self.zoom_pill.clear();
        self.context_menu = None;
        self.core.reset_value(value);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    #[inline]
    fn alloc_unique_id(attachments: &[InlineAttachment], next_id: &mut u64, candidate: u64) -> u64 {
        if candidate == 0 || attachments.iter().any(|other| other.id() == candidate) {
            while attachments.iter().any(|other| other.id() == *next_id) {
                *next_id += 1;
            }
            let assigned = *next_id;
            *next_id += 1;
            assigned
        } else {
            if candidate >= *next_id {
                *next_id = candidate + 1;
            }
            candidate
        }
    }

    #[inline]
    fn push_unique_part_image(
        attachments: &mut Vec<InlineAttachment>,
        next_id: &mut u64,
        mut img: InlineImage,
    ) {
        img.zoom = sanitized_inline_zoom(img.zoom);
        img.id = Self::alloc_unique_id(attachments, next_id, img.id);
        attachments.push(InlineAttachment::Image(img));
    }

    #[inline]
    fn push_unique_part_file(
        attachments: &mut Vec<InlineAttachment>,
        next_id: &mut u64,
        mut file: InlineFile,
    ) {
        file.id = Self::alloc_unique_id(attachments, next_id, file.id);
        attachments.push(InlineAttachment::File(file));
    }

    pub fn set_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        let mut attachments = Vec::new();
        let mut next_id = self.next_attachment_id;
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
                    Self::push_unique_part_image(&mut attachments, &mut next_id, img);
                    SharedString::new_static("\u{FFFC}")
                }
                Some(PromptPart::File(file)) => {
                    Self::push_unique_part_file(&mut attachments, &mut next_id, file);
                    SharedString::new_static("\u{FFFC}")
                }
                None => SharedString::default(),
            },
            _ => {
                let cap: usize = parts
                    .iter()
                    .map(|p| match p {
                        PromptPart::Text(t) => t.len() + 1,
                        PromptPart::Image(_) | PromptPart::File(_) => {
                            INLINE_IMAGE_MARKER.len_utf8()
                        }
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
                            Self::push_unique_part_image(&mut attachments, &mut next_id, img);
                        }
                        PromptPart::File(file) => {
                            buf.push(INLINE_IMAGE_MARKER);
                            Self::push_unique_part_file(&mut attachments, &mut next_id, file);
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
        self.next_attachment_id = next_id;

        if !self.core.content.is_empty() || !self.attachments.is_empty() {
            self.core.push_undo(false, self.attachments.clone());
        } else {
            self.core.clear_history();
        }
        let len = next_content.len();
        self.core.content = next_content;
        self.core.bump_content_revision();
        let has_custom_zoom = attachments.iter().any(|att| {
            att.as_image()
                .is_some_and(|img| (sanitized_inline_zoom(img.zoom) - 1.0).abs() >= 0.005)
        });
        self.attachments = attachments;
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
        if !self.attachments.is_empty() {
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
        if self.attachments.is_empty() && !content.contains(INLINE_IMAGE_MARKER) {
            let trimmed = content.trim();
            return if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![PromptPart::Text(trimmed.to_string())]
            };
        }

        let mut out = Vec::with_capacity(self.attachments.len() * 2 + 1);
        let mut text_start = 0usize;
        for (att_ix, (byte_ix, marker)) in content.match_indices(INLINE_IMAGE_MARKER).enumerate() {
            let slice = content[text_start..byte_ix].trim();
            if !slice.is_empty() {
                out.push(PromptPart::Text(slice.to_string()));
            }
            if let Some(att) = self.attachments.get(att_ix) {
                match att {
                    InlineAttachment::Image(img) => out.push(PromptPart::Image(img.clone())),
                    InlineAttachment::File(file) => out.push(PromptPart::File(file.clone())),
                }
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

    /// Attaches raster images from `paths` (ignoring non-images).
    pub fn insert_image_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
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
        self.mark_user_input();
        window.focus(&self.focus_handle, cx);
        cx.notify();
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

    /// Attaches all valid existing paths (raster images as inline images, other files/directories
    /// as inline file pills), preserving input order.
    pub fn insert_external_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list: Vec<PathBuf> = paths.paths().to_vec();
        self.insert_paths(list, window, cx);
    }

    /// Attaches all valid existing paths (raster images as inline images, other files/directories
    /// as inline file pills), preserving input order.
    pub fn insert_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_paths_with_fallback(paths, None, window, cx);
    }

    fn insert_paths_with_fallback(
        &mut self,
        paths: Vec<PathBuf>,
        fallback_text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        enum ResolvedPath {
            Image(NormalizedInlineImage),
            File { path: PathBuf, is_dir: bool },
        }
        if paths.is_empty() {
            if let Some(text) = fallback_text {
                let normalized = normalize_line_endings(&text);
                self.insert_text_at_cursor(&normalized, cx);
            }
            return;
        }
        self.mark_user_input();
        window.focus(&self.focus_handle, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let resolved = cx
                .background_executor()
                .spawn(async move {
                    let mut out = Vec::with_capacity(paths.len());
                    for path in paths {
                        let Ok(meta) = std::fs::metadata(&path) else {
                            continue;
                        };
                        if meta.is_dir() {
                            out.push(ResolvedPath::File { path, is_dir: true });
                            continue;
                        }
                        if let Some((mime, fmt)) = image_spec_from_path(&path) {
                            if let Ok(bytes) = std::fs::read(&path)
                                && let Some(img) = normalize_inline_image(bytes, mime, fmt)
                            {
                                out.push(ResolvedPath::Image(img));
                            }
                            continue;
                        }
                        if meta.is_file() {
                            out.push(ResolvedPath::File {
                                path,
                                is_dir: false,
                            });
                        }
                    }
                    out
                })
                .await;
            if resolved.is_empty() {
                if let Some(text) = fallback_text {
                    let normalized = normalize_line_endings(&text);
                    let _ = this.update(cx, |input, cx| {
                        input.insert_text_at_cursor(&normalized, cx);
                    });
                }
                return;
            }
            let _ = this.update(cx, |input, cx| {
                for item in resolved {
                    match item {
                        ResolvedPath::Image(img) => input.insert_normalized_image(img, cx),
                        ResolvedPath::File { path, is_dir } => {
                            input.insert_file(path, None, is_dir, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Attaches a file or directory dragged from Aera's Files tree.
    pub fn insert_dragged_file(
        &mut self,
        entry: &aera_ui::DraggedFileEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !entry.is_dir && image_spec_from_path(&entry.full_path).is_some() {
            self.insert_paths(vec![entry.full_path.to_path_buf()], window, cx);
            return;
        }
        self.insert_file(&entry.full_path, Some(entry.name.clone()), entry.is_dir, cx);
        self.mark_user_input();
        window.focus(&self.focus_handle, cx);
    }

    /// Inserts a file or directory pill at the current cursor position.
    pub fn insert_file(
        &mut self,
        path: impl AsRef<Path>,
        name: Option<SharedString>,
        is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        let path: Arc<Path> = Arc::from(path.as_ref());
        let id = self.next_attachment_id;
        self.next_attachment_id += 1;
        let name = name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| display_name_for_path(&path));

        self.core.push_undo(false, self.attachments.clone());
        let range = self.core.selected_range.clone();
        let insert_ix = self.core.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        self.drain_attachments_in_range(&range, cx);

        let inline_file = InlineFile {
            id,
            path,
            name,
            is_dir,
            zoom: 1.0,
        };
        self.attachments.insert(
            insert_ix.min(self.attachments.len()),
            InlineAttachment::File(inline_file),
        );

        let mut marker_buf = [0u8; 4];
        let marker = INLINE_IMAGE_MARKER.encode_utf8(&mut marker_buf);
        self.core.apply_replace(range, marker);
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    /// Opens the native OS file/directory picker and attaches all selected paths.
    #[expect(
        clippy::unused_self,
        reason = "method sits on PromptInput so callers trigger the picker via cx.listener / entity.update"
    )]
    pub fn prompt_for_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Attach Files".into()),
        });
        let weak = cx.weak_entity();
        window
            .spawn(cx, async move |cx| {
                let Ok(Ok(Some(paths))) = rx.await else {
                    return;
                };
                if paths.is_empty() {
                    return;
                }
                let _ = cx.update(|window, cx| {
                    let _ = weak.update(cx, |input, cx| {
                        input.insert_paths(paths, window, cx);
                    });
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
        self.insert_image_bytes_headless(bytes, mime_type, format, cx);
    }

    pub fn insert_image_bytes_headless(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
        format: ImageFormat,
        cx: &mut Context<Self>,
    ) {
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
        let id = self.next_attachment_id;
        self.next_attachment_id += 1;

        self.core.push_undo(false, self.attachments.clone());
        let range = self.core.selected_range.clone();
        let insert_ix = self.core.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        self.drain_attachments_in_range(&range, cx);

        let inline_img = InlineImage {
            id,
            bytes: normalized.bytes.into(),
            mime_type: normalized.mime_type,
            gpui_image,
            width: u16::try_from(normalized.width).unwrap_or(u16::MAX),
            height: u16::try_from(normalized.height).unwrap_or(u16::MAX),
            zoom: 1.0,
        };
        self.attachments.insert(
            insert_ix.min(self.attachments.len()),
            InlineAttachment::Image(inline_img),
        );

        let mut marker_buf = [0u8; 4];
        let marker = INLINE_IMAGE_MARKER.encode_utf8(&mut marker_buf);
        self.core.apply_replace(range, marker);
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        cx.notify();
    }

    fn find_file_attachment_by_id(
        &self,
        file_id: u64,
    ) -> Option<(usize, usize, String, bool, f32)> {
        for seg in self.segments() {
            if let Segment::File {
                byte_offset,
                attachment_ix,
            } = seg
                && let Some(InlineAttachment::File(file)) = self.attachments.get(attachment_ix)
                && file.id == file_id
            {
                return Some((
                    byte_offset,
                    attachment_ix,
                    file.path.to_string_lossy().into_owned(),
                    file.is_dir,
                    sanitized_inline_zoom(file.zoom),
                ));
            }
        }
        None
    }

    fn remove_attachment_by_file_id(&mut self, file_id: u64, cx: &mut Context<Self>) {
        if let Some((byte_offset, attachment_ix, _, _, _)) =
            self.find_file_attachment_by_id(file_id)
        {
            self.remove_attachment_at(byte_offset, attachment_ix, cx);
        }
    }

    fn prune_stale_inline_videos(&mut self) {
        let Some(state) = self.inline_videos.as_mut() else {
            return;
        };
        if state.views.is_empty() && state.failed.is_empty() {
            self.inline_videos = None;
            return;
        }
        let active_ids: HashSet<u64> = self
            .attachments
            .iter()
            .filter_map(|att| att.as_file().map(|f| f.id))
            .collect();
        state.views.retain(|id, _| active_ids.contains(id));
        state.failed.retain(|id| active_ids.contains(id));
        if state.views.is_empty() && state.failed.is_empty() {
            self.inline_videos = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_inline_video(
        &mut self,
        file_id: u64,
        path: &Path,
        label: SharedString,
        tooltip_path: Option<SharedString>,
        max_width: Option<f32>,
        zoom: f32,
        show_zoom_pill: bool,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InlineVideoView>> {
        if self
            .inline_videos
            .as_ref()
            .is_some_and(|s| s.failed.contains(&file_id))
            || !is_inline_video_candidate(path, false, cx)
        {
            return None;
        }
        if let Some(state) = self.inline_videos.as_mut()
            && let Some((existing_path, entity, _)) = state.views.get(&file_id)
            && existing_path.as_path() == path
        {
            if entity.read(cx).is_failed() {
                state.views.remove(&file_id);
                state.failed.insert(file_id);
                return None;
            }
            let entity = entity.clone();
            entity.update(cx, |video, cx| {
                video.sync_host_props(
                    label,
                    tooltip_path,
                    max_width,
                    zoom,
                    show_zoom_pill,
                    selected,
                    cx,
                );
            });
            return Some(entity);
        }

        let label_for_init = label.clone();
        let tooltip_for_init = tooltip_path.clone();
        let entity = cx.new(|cx| {
            let mut v = InlineVideoView::new(
                file_id,
                path.to_path_buf(),
                label_for_init,
                tooltip_for_init,
                max_width,
                zoom,
                true,
                show_zoom_pill,
                true,
                "prompt-video",
                cx,
            );
            if selected {
                v.sync_host_props(
                    label,
                    tooltip_path,
                    max_width,
                    zoom,
                    show_zoom_pill,
                    true,
                    cx,
                );
            }
            v
        });
        if entity.read(cx).is_failed() {
            self.inline_videos
                .get_or_insert_with(Default::default)
                .failed
                .insert(file_id);
            return None;
        }
        let sub = cx.subscribe(
            &entity,
            move |this, _, ev: &InlineVideoEvent, cx| match ev {
                InlineVideoEvent::ProbeFinished { playable } => {
                    if !playable {
                        let state = this.inline_videos.get_or_insert_with(Default::default);
                        state.views.remove(&file_id);
                        state.failed.insert(file_id);
                    }
                    this.layout_revision = this.layout_revision.wrapping_add(1);
                    cx.notify();
                }
                InlineVideoEvent::OpenFullscreen { path } => {
                    this.close_attachment_menu(cx);
                    cx.emit(PromptFileActionRequested::Open {
                        path: path.to_string_lossy().into_owned(),
                    });
                }
                InlineVideoEvent::RemoveRequested => {
                    this.remove_attachment_by_file_id(file_id, cx);
                }
                InlineVideoEvent::ContextMenuRequested { anchor } => {
                    if let Some((byte_offset, attachment_ix, ctx_path, is_dir, zoom)) =
                        this.find_file_attachment_by_id(file_id)
                    {
                        this.context_menu = None;
                        this.pending_focus = true;
                        this.attachment_menu = Some(PromptAttachmentMenuState {
                            target: PromptAttachmentMenuTarget::File {
                                file_id,
                                path: ctx_path,
                                is_dir,
                                zoom,
                                byte_offset,
                                attachment_ix,
                            },
                            anchor: *anchor,
                        });
                        cx.notify();
                    }
                }
                InlineVideoEvent::ZoomBy {
                    factor,
                    snap_threshold,
                } => {
                    this.zoom_file_by(file_id, *factor, *snap_threshold, cx);
                }
                InlineVideoEvent::ResetZoom => {
                    this.reset_file_zoom(file_id, cx);
                }
            },
        );
        self.inline_videos
            .get_or_insert_with(Default::default)
            .views
            .insert(file_id, (path.to_path_buf(), entity.clone(), sub));
        Some(entity)
    }

    #[cfg(test)]
    pub(crate) fn test_first_inline_video(&self) -> Option<Entity<InlineVideoView>> {
        self.inline_videos
            .as_ref()?
            .views
            .values()
            .next()
            .map(|(_, entity, _)| entity.clone())
    }

    fn is_rendered_as_file_pill(&self, attachment_ix: usize, cx: &App) -> bool {
        let Some(InlineAttachment::File(file)) = self.attachments.get(attachment_ix) else {
            return false;
        };
        if self
            .inline_videos
            .as_ref()
            .is_some_and(|s| s.failed.contains(&file.id))
        {
            return true;
        }
        !is_inline_video_candidate(file.path.as_ref(), file.is_dir, cx)
    }

    fn remove_attachment_at(
        &mut self,
        byte_offset: usize,
        attachment_ix: usize,
        cx: &mut Context<Self>,
    ) {
        let mut marker_buf = [0u8; 4];
        let marker = INLINE_IMAGE_MARKER.encode_utf8(&mut marker_buf);
        let marker_len = marker.len();
        if self.core.content.get(byte_offset..byte_offset + marker_len) == Some(marker) {
            self.core.push_undo(false, self.attachments.clone());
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
            if attachment_ix < self.attachments.len() {
                let removed = self.attachments.remove(attachment_ix);
                if let InlineAttachment::Image(img) = removed {
                    self.zoom_pill.clear_for(img.id);
                    self.prune_unused_cached_images(cx);
                }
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
        for (att_ix, (byte_ix, marker)) in content.match_indices(INLINE_IMAGE_MARKER).enumerate() {
            segs.push(Segment::Text {
                byte_range: text_start..byte_ix,
            });
            match self.attachments.get(att_ix) {
                Some(InlineAttachment::File(_)) => segs.push(Segment::File {
                    byte_offset: byte_ix,
                    attachment_ix: att_ix,
                }),
                Some(InlineAttachment::Image(_)) => segs.push(Segment::Image {
                    byte_offset: byte_ix,
                    attachment_ix: att_ix,
                }),
                None => {}
            }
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
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            let prev = self.core.prev_boundary(self.core.cursor_offset());
            self.move_to(prev, cx);
        } else {
            self.move_to(self.core.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            let next = self.core.next_boundary(self.core.cursor_offset());
            self.move_to(next, cx);
        } else {
            self.move_to(self.core.selected_range.end, cx);
        }
    }

    fn move_to_prev_word(&mut self, _: &MoveToPrevWord, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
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
        self.mark_user_input();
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
        self.mark_user_input();
        let start = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .start;
        self.move_to(start, cx);
    }

    fn move_to_line_end(&mut self, _: &MoveToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        let end = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .end;
        self.move_to(end, cx);
    }

    fn move_to_doc_start(&mut self, _: &MoveToDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.move_to(0, cx);
    }

    fn move_to_doc_end(&mut self, _: &MoveToDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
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
        self.mark_user_input();
        let next = self.up_target();
        self.move_to(next, cx);
    }

    fn down(&mut self, _: &Down, _window: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        let next = self.down_target();
        self.move_to(next, cx);
    }

    pub(crate) fn is_caret_on_first_visual_line(&self) -> bool {
        if !self.core.selected_range.is_empty() || self.core.marked_range.is_some() {
            return false;
        }
        if self.core.content.is_empty() {
            return true;
        }
        let cur = self.core.cursor_offset();
        let line_height = self.effective_line_height();
        if let Some((_, cur_y)) =
            cursor_screen_pos_in_segments(&self.segment_layouts, cur, line_height)
            && let Some(first) = self.segment_layouts.first()
        {
            return first.range.start == 0 && cur_y - line_height * 0.5 < first.bounds.top();
        }
        !self.core.content[..cur].contains('\n')
            && !self.core.content[..cur].contains(INLINE_IMAGE_MARKER)
    }

    pub(crate) fn is_caret_on_last_visual_line(&self) -> bool {
        if !self.core.selected_range.is_empty() || self.core.marked_range.is_some() {
            return false;
        }
        if self.core.content.is_empty() {
            return true;
        }
        let cur = self.core.cursor_offset();
        let line_height = self.effective_line_height();
        if let Some((_, cur_y)) =
            cursor_screen_pos_in_segments(&self.segment_layouts, cur, line_height)
            && let Some(last) = self.segment_layouts.last()
        {
            return last.range.end >= self.core.content.len()
                && cur_y + line_height * 1.5 > last.bounds.bottom();
        }
        !self.core.content[cur..].contains('\n')
            && !self.core.content[cur..].contains(INLINE_IMAGE_MARKER)
    }

    pub(crate) fn is_caret_at_start(&self) -> bool {
        self.core.selected_range.is_empty()
            && self.core.marked_range.is_none()
            && self.core.cursor_offset() == 0
    }

    pub(crate) fn is_caret_at_end(&self) -> bool {
        self.core.selected_range.is_empty()
            && self.core.marked_range.is_none()
            && self.core.cursor_offset() >= self.core.content.len()
    }

    pub(crate) fn caret_screen_x(&self) -> Option<Pixels> {
        if self.core.content.is_empty() {
            return self
                .segment_layouts
                .first()
                .filter(|seg| seg.bounds.size.width > px(0.))
                .map(|seg| seg.bounds.left());
        }
        let line_height = self.effective_line_height();
        cursor_screen_pos_in_segments(
            &self.segment_layouts,
            self.core.cursor_offset(),
            line_height,
        )
        .map(|(x, _)| x)
    }

    pub(crate) fn move_to_first_line_at_x(
        &mut self,
        target_x: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let target = if let Some(x) = target_x
            && !self.core.content.is_empty()
            && let Some(first_seg) = self.segment_layouts.first()
            && first_seg.range.start == 0
            && first_seg.bounds.size.width > px(0.)
            && first_seg.bounds.size.height > px(0.)
        {
            let lh = self.effective_line_height();
            let y = (first_seg.bounds.top() + lh * 0.5).min(first_seg.bounds.bottom());
            index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                point(x, y),
                lh,
            )
        } else {
            0
        };
        self.move_to(target, cx);
    }

    pub(crate) fn move_to_last_line_at_x(
        &mut self,
        target_x: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let target = if let Some(x) = target_x
            && !self.core.content.is_empty()
            && let Some(last_seg) = self.segment_layouts.last()
            && last_seg.range.end >= self.core.content.len()
            && last_seg.bounds.size.width > px(0.)
            && last_seg.bounds.size.height > px(0.)
        {
            let lh = self.effective_line_height();
            let y = (last_seg.bounds.bottom() - lh * 0.5)
                .clamp(last_seg.bounds.top(), last_seg.bounds.bottom());
            index_for_segment_mouse_position(
                &self.core.content,
                &self.segment_layouts,
                point(x, y),
                lh,
            )
        } else if target_x.is_some() {
            self.core.content.rfind('\n').map_or(0, |idx| idx + 1)
        } else {
            self.core.content.len()
        };
        self.move_to(target, cx);
    }

    pub(crate) fn move_to_end(&mut self, cx: &mut Context<Self>) {
        self.move_to(self.core.content.len(), cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        let prev = self.core.prev_boundary(self.core.cursor_offset());
        self.select_to(prev, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        let next = self.core.next_boundary(self.core.cursor_offset());
        self.select_to(next, cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        let next = self.up_target();
        self.select_to(next, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        let next = self.down_target();
        self.select_to(next, cx);
    }

    fn select_to_prev_word(
        &mut self,
        _: &SelectToPrevWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mark_user_input();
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
        self.mark_user_input();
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
        self.mark_user_input();
        let start = self
            .core
            .line_bounds_at_with_stop(self.core.cursor_offset(), Some(INLINE_IMAGE_MARKER))
            .start;
        self.select_to(start, cx);
    }

    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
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
        self.mark_user_input();
        self.select_to(0, cx);
    }

    fn select_to_doc_end(&mut self, _: &SelectToDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.select_to(self.core.content.len(), cx);
    }

    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.core.select_all();
        cx.notify();
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.select_all_text(cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.move_to(self.core.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() == 0 {
                cx.notify();
                return;
            }
            let prev = self.core.prev_boundary(self.core.cursor_offset());
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() >= self.core.content.len() {
                cx.notify();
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
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() == 0 {
                cx.notify();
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
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            if self.core.cursor_offset() >= self.core.content.len() {
                cx.notify();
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
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            let cursor = self.core.cursor_offset();
            if cursor == 0 {
                cx.notify();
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
        self.mark_user_input();
        if self.core.selected_range.is_empty() {
            let cursor = self.core.cursor_offset();
            if cursor >= self.core.content.len() {
                cx.notify();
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

    fn restore_attachments_from_history(
        &mut self,
        mut attachments: Vec<InlineAttachment>,
        cx: &mut App,
    ) {
        for restored in &mut attachments {
            if let InlineAttachment::Image(restored_img) = restored {
                if let Some(live) = self
                    .attachments
                    .iter()
                    .filter_map(InlineAttachment::as_image)
                    .find(|cur| cur.id == restored_img.id)
                {
                    restored_img.zoom = live.zoom;
                }
                restored_img.zoom = sanitized_inline_zoom(restored_img.zoom);
            }
        }
        self.attachments = attachments;
        self.prune_unused_cached_images(cx);
        self.zoom_pill.clear();
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        if let Some(attachments) = self.core.undo(self.attachments.clone()) {
            self.restore_attachments_from_history(attachments, cx);
            cx.notify();
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        if let Some(attachments) = self.core.redo(self.attachments.clone()) {
            self.restore_attachments_from_history(attachments, cx);
            cx.notify();
        }
    }

    fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_clipboard(gpui::ClipboardKind::Standard) else {
            return;
        };
        let Some(entry) = item.entries().first() else {
            return;
        };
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
            }
            ClipboardEntry::ExternalPaths(paths) => {
                let fallback_text = item.entries().iter().find_map(|e| match e {
                    ClipboardEntry::String(s) => Some(s.text().clone()),
                    _ => None,
                });
                self.insert_paths_with_fallback(paths.paths().to_vec(), fallback_text, window, cx);
            }
            ClipboardEntry::String(text) => {
                let normalized = normalize_line_endings(text.text());
                self.replace_text_in_range(None, &normalized, window, cx);
            }
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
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
        self.mark_user_input();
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
        self.mark_user_input();
        self.cut_selection(window, cx);
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.context_menu = None;
        cx.emit(SubmitPrompt);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_user_input();
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn mouse_position_index(&self, pos: Point<Pixels>, anchor: Option<usize>) -> usize {
        if self.core.content.is_empty() {
            return 0;
        }
        let line_height = self.effective_line_height();
        if self.attachments.is_empty() && self.attachment_layouts.is_empty() {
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

        // 2. Direct vertical hit on an inline attachment's row (single image or wrapped pill row):
        //    - Left of the row (`pos.x <= first.left`) is before the first item.
        //    - Right of the row (`pos.x >= last.right`) is after the last item.
        //    - Between two side-by-side pills maps to the boundary between them.
        //    - Directly over a pill/image during a drag stays on the anchor's side until the
        //      pointer clears the far edge (or moves past its top/bottom).
        let row_hits: SmallVec<[&AttachmentSegmentLayout; 8]> = self
            .attachment_layouts
            .iter()
            .filter(|att| pos.y >= att.bounds.top() && pos.y <= att.bounds.bottom())
            .collect();
        if !row_hits.is_empty() {
            if pos.x <= row_hits[0].bounds.left() {
                return row_hits[0].start;
            }
            for pair in row_hits.windows(2) {
                let left_att = pair[0];
                let right_att = pair[1];
                if pos.x >= left_att.bounds.right() && pos.x <= right_att.bounds.left() {
                    return left_att.end;
                }
            }
            for att in &row_hits {
                if pos.x >= att.bounds.left() && pos.x <= att.bounds.right() {
                    return match anchor {
                        Some(a) if a <= att.start => att.start,
                        Some(a) if a >= att.end => att.end,
                        _ if pos.x < att.bounds.center().x => att.start,
                        _ => att.end,
                    };
                }
            }
            if let Some(last) = row_hits.last() {
                return last.end;
            }
        }

        // 3. Pointer is in a gap (above first block, between blocks, or below last block).
        //    Walk non-empty text segments and inline attachments in vertical/byte order so gaps
        //    between text and an adjacent attachment stay on the boundary between them.
        let mut t_ix = 0usize;
        let mut a_ix = 0usize;
        let mut prev_end: Option<usize> = None;
        while t_ix < self.segment_layouts.len() || a_ix < self.attachment_layouts.len() {
            while t_ix < self.segment_layouts.len() && self.segment_layouts[t_ix].range.is_empty() {
                t_ix += 1;
            }
            let take_text = match (
                self.segment_layouts.get(t_ix),
                self.attachment_layouts.get(a_ix),
            ) {
                (Some(t), Some(att)) => t.range.start <= att.start,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let (top, start, end) = if take_text {
                let t = &self.segment_layouts[t_ix];
                t_ix += 1;
                (t.bounds.top(), t.range.start, t.range.end)
            } else {
                let att = &self.attachment_layouts[a_ix];
                a_ix += 1;
                (att.bounds.top(), att.start, att.end)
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

    fn close_attachment_menu(&mut self, cx: &mut Context<Self>) {
        if self.attachment_menu.take().is_some() {
            cx.notify();
        }
    }

    fn emit_open_image(&self, img_id: u64, cx: &mut Context<Self>) {
        let label = SharedString::new_static("Prompt attachment");
        let mut current_index = None;
        let items: Arc<[ImageViewerItem]> = self
            .image_iter()
            .enumerate()
            .map(|(ix, img)| {
                if img.id == img_id {
                    current_index = Some(ix);
                }
                ImageViewerItem {
                    image: img.gpui_image.clone(),
                    width: u32::from(img.width),
                    height: u32::from(img.height),
                    title: Some(label.clone()),
                    source_path: None,
                }
            })
            .collect();
        let Some(current_index) = current_index else {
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
    }

    fn render_attachment_menu(
        menu: &PromptAttachmentMenuState,
        is_local: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = ChatTheme::global(cx);
        let mut card = context_menu_card("prompt-attachment-menu", &theme).on_mouse_down_out(
            cx.listener(|this, _, _, cx| {
                this.close_attachment_menu(cx);
            }),
        );

        match &menu.target {
            PromptAttachmentMenuTarget::File {
                file_id,
                path,
                is_dir,
                zoom,
                byte_offset,
                attachment_ix,
            } => {
                let file_id = *file_id;
                let path = path.clone();
                let is_dir = *is_dir;
                let show_reset_zoom = (sanitized_inline_zoom(*zoom) - 1.0).abs() >= 0.005;
                let byte_offset = *byte_offset;
                let attachment_ix = *attachment_ix;
                let show_open = !is_dir;
                let show_preview = !is_dir && is_markdown_file_path(&path);

                if show_open {
                    let open_path = path.clone();
                    card = card.child(
                        context_menu_row("prompt-att-open", open_label_for_path(&path), "", &theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_attachment_menu(cx);
                                cx.emit(PromptFileActionRequested::Open {
                                    path: open_path.clone(),
                                });
                            })),
                    );
                }
                if show_reset_zoom {
                    card = card.child(
                        context_menu_row("prompt-att-reset-zoom", "Reset Zoom", "", &theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_attachment_menu(cx);
                                this.reset_file_zoom(file_id, cx);
                            })),
                    );
                }
                if show_preview {
                    let preview_path = path.clone();
                    card = card.child(
                        context_menu_row("prompt-att-preview-md", "Preview Markdown", "", &theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_attachment_menu(cx);
                                cx.emit(PromptFileActionRequested::PreviewMarkdown {
                                    path: preview_path.clone(),
                                });
                            })),
                    );
                }
                if show_open || show_preview {
                    card = card.child(context_menu_divider(&theme));
                }
                if is_local {
                    if !is_dir {
                        let sys_path = path.clone();
                        card = card.child(
                            context_menu_row(
                                "prompt-att-open-system",
                                "Open with Default App",
                                "",
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.close_attachment_menu(cx);
                                    cx.emit(PromptFileActionRequested::OpenWithSystem {
                                        path: sys_path.clone(),
                                    });
                                },
                            )),
                        );
                    }
                    let reveal_path = path.clone();
                    card = card
                        .child(
                            context_menu_row(
                                "prompt-att-reveal",
                                reveal_in_file_manager_label(),
                                "",
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.close_attachment_menu(cx);
                                    cx.emit(PromptFileActionRequested::RevealInFileManager {
                                        path: reveal_path.clone(),
                                    });
                                },
                            )),
                        )
                        .child(context_menu_divider(&theme));
                }
                card = card
                    .child(
                        context_menu_row("prompt-att-copy-path", "Copy Path", "", &theme).on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_string(path.clone()),
                                );
                                this.close_attachment_menu(cx);
                            }),
                        ),
                    )
                    .child(context_menu_divider(&theme))
                    .child(
                        context_menu_row("prompt-att-remove", "Remove", "", &theme)
                            .text_color(theme.danger)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_attachment_menu(cx);
                                this.remove_attachment_at(byte_offset, attachment_ix, cx);
                            })),
                    );
            }
            PromptAttachmentMenuTarget::Image {
                img_id,
                image,
                zoom,
                byte_offset,
                attachment_ix,
            } => {
                let img_id = *img_id;
                let copy_image = Arc::clone(image);
                let byte_offset = *byte_offset;
                let attachment_ix = *attachment_ix;
                let show_reset_zoom = (sanitized_inline_zoom(*zoom) - 1.0).abs() >= 0.005;

                card = card
                    .child(
                        context_menu_row("prompt-att-open-image", "Open in Viewer", "", &theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_attachment_menu(cx);
                                this.emit_open_image(img_id, cx);
                            })),
                    )
                    .child(
                        context_menu_row("prompt-att-copy-image", "Copy Image", "", &theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_image(&copy_image),
                                );
                                this.close_attachment_menu(cx);
                            })),
                    );
                if show_reset_zoom {
                    card = card.child(
                        context_menu_row("prompt-att-reset-zoom", "Reset Zoom", "", &theme)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_attachment_menu(cx);
                                this.reset_image_zoom(img_id, cx);
                            })),
                    );
                }
                card = card.child(context_menu_divider(&theme)).child(
                    context_menu_row("prompt-att-remove", "Remove", "", &theme)
                        .text_color(theme.danger)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_attachment_menu(cx);
                            this.remove_attachment_at(byte_offset, attachment_ix, cx);
                        })),
                );
            }
        }

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(menu.anchor)
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .into_any_element()
    }

    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        self.attachment_menu = None;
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
                        )
                        .child(
                            div()
                                .h(px(1.))
                                .my(px(2.))
                                .mx(px(4.))
                                .bg(theme.border_subtle),
                        )
                        .child(
                            menu_row("prompt-ctx-attach-files", "Attach Files…", "", true)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_context_menu(cx);
                                    this.prompt_for_files(window, cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let was_selecting = self.core.is_selecting;
        self.core.end_mouse_selection();
        if was_selecting && self.core.selected_range == (0..0) && !self.attachments.is_empty() {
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

        let attachments = &self.attachments;
        self.core.push_undo_with(
            TextEditCore::<Vec<InlineAttachment>>::is_typing_burst(&range, &clean),
            || attachments.clone(),
        );
        self.drain_attachments_in_range(&range, cx);
        self.core.apply_replace(range, &clean);
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.mark_user_input();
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
            self.core.push_undo(false, self.attachments.clone());
        }
        self.drain_attachments_in_range(&range, cx);
        self.core
            .apply_replace_and_mark(range, &clean, new_selected_range_utf16);
        self.context_menu = None;
        self.layout_revision = self.layout_revision.wrapping_add(1);
        self.mark_user_input();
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
        if std::mem::take(&mut self.pending_focus) {
            window.focus(&self.focus_handle, cx);
        }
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
                this.insert_external_paths(paths, window, cx);
            }))
            .on_drop(
                cx.listener(|this, dragged: &aera_ui::DraggedFileEntry, window, cx| {
                    cx.stop_propagation();
                    this.insert_dragged_file(dragged, window, cx);
                }),
            )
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
            })
            .when_some(self.attachment_menu.as_ref(), |d, menu| {
                d.child(Self::render_attachment_menu(
                    menu,
                    !self.is_remote_session,
                    cx,
                ))
            })
            .when(self.attachment_menu.is_some(), |d| {
                d.capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        this.close_attachment_menu(cx);
                        cx.stop_propagation();
                    }
                }))
            });

        let is_empty = self.core.content.is_empty();
        // Fast path: 99% of inputs contain zero inline attachments, so skip segment/children vecs completely.
        if self.attachments.is_empty() && !self.core.content.contains(INLINE_IMAGE_MARKER) {
            let cache = self.ensure_segment_cache(0);
            self.segment_layouts.truncate(1);
            self.attachment_layouts.clear();
            self.segment_caches.truncate(1);
            return root.child(TextSegmentElement {
                input: cx.entity().clone(),
                shape_cache: cache,
                byte_range: 0..self.core.content.len(),
                show_placeholder: is_empty,
                register_input_handler: true,
                is_inline_caret: false,
                segment_slot: 0,
            });
        }

        let theme = ChatTheme::global(cx);
        self.prune_stale_inline_videos();
        let segs = self.segments();
        let avail_w = self.avail_image_width();
        let file_label_map: Option<HashMap<u64, SharedString>> =
            if self.file_iter().nth(1).is_some() {
                let file_refs: Vec<(u64, &Path, &str)> = self
                    .file_iter()
                    .map(|f| (f.id, f.path.as_ref(), f.name.as_ref()))
                    .collect();
                let pairs: Vec<(&Path, &str)> =
                    file_refs.iter().map(|(_, p, n)| (*p, *n)).collect();
                let labels = disambiguated_file_labels(&pairs);
                Some(
                    file_refs
                        .into_iter()
                        .zip(labels)
                        .map(|((id, _, _), label)| (id, label))
                        .collect(),
                )
            } else {
                None
            };

        let mut children: SmallVec<[gpui::AnyElement; 5]> = SmallVec::new();
        let mut pending_file_pills: SmallVec<[gpui::AnyElement; 4]> = SmallVec::new();
        let mut text_slot = 0usize;
        let mut att_slot = 0usize;
        let cursor_offset = self.core.cursor_offset();
        let selection_empty = self.core.selected_range.is_empty();
        let content_len = self.core.content.len();
        let marked_bounds = self.core.marked_range.as_ref().map(|m| (m.start, m.end));
        let has_non_empty_text = segs
            .iter()
            .any(|s| matches!(s, Segment::Text { byte_range } if !byte_range.is_empty()));

        let flush_file_pills =
            |pending: &mut SmallVec<[gpui::AnyElement; 4]>,
             out: &mut SmallVec<[gpui::AnyElement; 5]>| {
                if !pending.is_empty() {
                    let pills = std::mem::take(pending);
                    out.push(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(5.))
                            .children(pills)
                            .into_any_element(),
                    );
                }
            };

        for (seg_idx, seg) in segs.iter().enumerate() {
            match seg {
                Segment::Text { byte_range } => {
                    let byte_range = byte_range.clone();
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
                        // When the caret sits between two consecutive file pills (without IME
                        // composition), render a narrow inline caret right inside the pill row
                        // so arrowing across pills does not cause them to jump to a new line.
                        let next_is_file = match segs.get(seg_idx + 1) {
                            Some(Segment::File { attachment_ix, .. }) => {
                                self.is_rendered_as_file_pill(*attachment_ix, cx)
                            }
                            _ => false,
                        };
                        if !pending_file_pills.is_empty()
                            && next_is_file
                            && !has_marked_here
                            && show_caret_slot
                        {
                            let slot = text_slot;
                            text_slot += 1;
                            let cache = self.ensure_segment_cache(slot);
                            pending_file_pills.push(
                                div()
                                    .w(px(2.))
                                    .flex_shrink_0()
                                    .child(TextSegmentElement {
                                        input: cx.entity().clone(),
                                        shape_cache: cache,
                                        byte_range,
                                        show_placeholder: false,
                                        register_input_handler: slot == 0,
                                        is_inline_caret: true,
                                        segment_slot: slot,
                                    })
                                    .into_any_element(),
                            );
                            continue;
                        }
                    }
                    flush_file_pills(&mut pending_file_pills, &mut children);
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
                            is_inline_caret: false,
                            segment_slot: slot,
                        }
                        .into_any_element(),
                    );
                }
                Segment::File {
                    byte_offset,
                    attachment_ix,
                } => {
                    let byte_offset = *byte_offset;
                    let attachment_ix = *attachment_ix;
                    if let Some(InlineAttachment::File(file)) = self.attachments.get(attachment_ix)
                    {
                        let file_id = file.id;
                        let file_path = Arc::clone(&file.path);
                        let file_zoom = sanitized_inline_zoom(file.zoom);
                        let label = file_label_map
                            .as_ref()
                            .and_then(|map| map.get(&file_id))
                            .cloned()
                            .unwrap_or_else(|| file.name.clone());
                        let icon_name = file.name.clone();
                        let is_dir = file.is_dir;
                        let tooltip_path: SharedString =
                            file_path.to_string_lossy().into_owned().into();
                        let cur_slot = att_slot;
                        att_slot += 1;
                        let pill_start = byte_offset;
                        let pill_end = byte_offset + INLINE_IMAGE_MARKER.len_utf8();
                        let is_selected = !selection_empty
                            && self.core.selected_range.start <= pill_start
                            && pill_end <= self.core.selected_range.end;
                        let input_entity = cx.entity();
                        let pill_tooltip = (self.attachment_menu.is_none()
                            && self.context_menu.is_none())
                        .then_some(tooltip_path.clone());
                        let show_video_zoom_pill = self.zoom_pill.is_visible(file_id);

                        if !is_dir
                            && let Some(video_entity) = self.ensure_inline_video(
                                file_id,
                                file_path.as_ref(),
                                label.clone(),
                                pill_tooltip.clone(),
                                avail_w,
                                file_zoom,
                                show_video_zoom_pill,
                                is_selected,
                                cx,
                            )
                        {
                            flush_file_pills(&mut pending_file_pills, &mut children);
                            children.push(
                                div()
                                    .id(("prompt-video-wrap", file_id))
                                    .relative()
                                    .max_w_full()
                                    .child(video_entity)
                                    .child(
                                        gpui::canvas(
                                            move |bounds, _window, cx| {
                                                input_entity.update(cx, |inp, _| {
                                                    if inp.attachment_layouts.len() <= cur_slot {
                                                        inp.attachment_layouts.resize(
                                                            cur_slot + 1,
                                                            AttachmentSegmentLayout {
                                                                start: 0,
                                                                end: 0,
                                                                bounds: Bounds::default(),
                                                            },
                                                        );
                                                    }
                                                    inp.attachment_layouts[cur_slot] =
                                                        AttachmentSegmentLayout {
                                                            start: pill_start,
                                                            end: pill_end,
                                                            bounds,
                                                        };
                                                });
                                            },
                                            |_, (), _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .into_any_element(),
                            );
                            continue;
                        }

                        let rm_handler = cx.listener(move |this, _, _, cx| {
                            this.remove_attachment_at(byte_offset, attachment_ix, cx);
                        });
                        let ctx_path = tooltip_path.to_string();
                        let open_handler: Option<crate::inline_file::FilePillClickHandler> =
                            (!is_dir).then(|| {
                                let open_path = ctx_path.clone();
                                Box::new(cx.listener(move |this, _, _, cx| {
                                    this.close_attachment_menu(cx);
                                    cx.emit(PromptFileActionRequested::Open {
                                        path: open_path.clone(),
                                    });
                                }))
                                    as crate::inline_file::FilePillClickHandler
                            });
                        pending_file_pills.push(
                            render_file_pill(
                                ("prompt-file", file_id),
                                label,
                                icon_name.as_ref(),
                                is_dir,
                                pill_tooltip,
                                is_selected,
                                &theme,
                                open_handler,
                                Some((("prompt-file-rm", file_id).into(), Box::new(rm_handler))),
                            )
                            .debug_selector(|| "prompt-file-pill".to_string())
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    cx.stop_propagation();
                                    this.context_menu = None;
                                    this.attachment_menu = Some(PromptAttachmentMenuState {
                                        target: PromptAttachmentMenuTarget::File {
                                            file_id,
                                            path: ctx_path.clone(),
                                            is_dir,
                                            zoom: 1.0,
                                            byte_offset,
                                            attachment_ix,
                                        },
                                        anchor: ev.position,
                                    });
                                    cx.notify();
                                }),
                            )
                            .relative()
                            .child(
                                gpui::canvas(
                                    move |bounds, _window, cx| {
                                        input_entity.update(cx, |inp, _| {
                                            if inp.attachment_layouts.len() <= cur_slot {
                                                inp.attachment_layouts.resize(
                                                    cur_slot + 1,
                                                    AttachmentSegmentLayout {
                                                        start: 0,
                                                        end: 0,
                                                        bounds: Bounds::default(),
                                                    },
                                                );
                                            }
                                            inp.attachment_layouts[cur_slot] =
                                                AttachmentSegmentLayout {
                                                    start: pill_start,
                                                    end: pill_end,
                                                    bounds,
                                                };
                                        });
                                    },
                                    |_, (), _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .into_any_element(),
                        );
                    }
                }
                Segment::Image {
                    byte_offset,
                    attachment_ix,
                } => {
                    let byte_offset = *byte_offset;
                    let attachment_ix = *attachment_ix;
                    flush_file_pills(&mut pending_file_pills, &mut children);
                    if let Some(InlineAttachment::Image(inline_img)) =
                        self.attachments.get(attachment_ix)
                    {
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
                        let cur_slot = att_slot;
                        att_slot += 1;
                        let img_start = byte_offset;
                        let img_end = byte_offset + INLINE_IMAGE_MARKER.len_utf8();
                        let is_selected = !selection_empty
                            && self.core.selected_range.start <= img_start
                            && img_end <= self.core.selected_range.end;
                        let input_entity = cx.entity();
                        let gpui_image_id = inline_img.gpui_image.id();
                        let ctx_image = Arc::clone(&inline_img.gpui_image);
                        let image_source = BoundedInlineImageCache::image_source(
                            Rc::clone(&self.image_cache),
                            inline_img.gpui_image.clone(),
                            crate::inline_image::InlineImageQuality::for_inline_zoom(zoom),
                        );
                        children.push(
                            build_inline_image_container_with_source(
                                ("prompt-img-el", gpui_image_id),
                                image_source,
                                disp_w,
                                disp_h,
                            )
                            .id(("prompt-img", img_id))
                            .child(
                                gpui::canvas(
                                    move |bounds, _window, cx| {
                                        input_entity.update(cx, |inp, _| {
                                            if inp.attachment_layouts.len() <= cur_slot {
                                                inp.attachment_layouts.resize(
                                                    cur_slot + 1,
                                                    AttachmentSegmentLayout {
                                                        start: 0,
                                                        end: 0,
                                                        bounds: Bounds::default(),
                                                    },
                                                );
                                            }
                                            inp.attachment_layouts[cur_slot] =
                                                AttachmentSegmentLayout {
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
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(
                                            move |this, ev: &MouseDownEvent, window, cx| {
                                                window.focus(&this.focus_handle, cx);
                                                cx.stop_propagation();
                                                this.context_menu = None;
                                                this.attachment_menu =
                                                    Some(PromptAttachmentMenuState {
                                                        target: PromptAttachmentMenuTarget::Image {
                                                            img_id,
                                                            image: Arc::clone(&ctx_image),
                                                            zoom,
                                                            byte_offset,
                                                            attachment_ix,
                                                        },
                                                        anchor: ev.position,
                                                    });
                                                cx.notify();
                                            },
                                        ),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.emit_open_image(img_id, cx);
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
                                        this.remove_attachment_at(byte_offset, attachment_ix, cx);
                                    }))
                                    .child("×"),
                            )
                            .into_any_element(),
                        );
                    }
                }
            }
        }
        flush_file_pills(&mut pending_file_pills, &mut children);

        self.segment_layouts.truncate(text_slot);
        self.attachment_layouts.truncate(att_slot);
        self.segment_caches.truncate(text_slot);

        root.children(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                p.remove_attachment_at(0, 0, cx);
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
