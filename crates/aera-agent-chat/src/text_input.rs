use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, GlobalElementId, Image, ImageFormat, InspectorElementId, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions,
    div, fill, img, point, prelude::*, px, relative, rgb, size,
};
use smallvec::SmallVec;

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

#[derive(Clone, Debug)]
pub struct NormalizedInlineImage {
    pub bytes: Vec<u8>,
    pub mime_type: String,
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
    border: gpui::Hsla,
    surface: gpui::Hsla,
) -> gpui::Div {
    let aspect = (disp_w / disp_h.max(1.0)).max(0.01);
    let container = div()
        .relative()
        .w(px(disp_w))
        .max_w_full()
        .aspect_ratio(aspect)
        .rounded(px(8.))
        .overflow_hidden()
        .bg(surface)
        .child(
            img(image)
                .size_full()
                .object_fit(gpui::ObjectFit::Contain),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(8.))
                .border_1()
                .border_color(border),
        );
    #[cfg(test)]
    let container = container.child(
        gpui::canvas(
            |_, _, _| {},
            |bounds, _, _, _| {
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
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub gpui_image: Arc<Image>,
}

#[derive(Clone, Debug)]
pub enum PromptPart {
    Text(String),
    Image(InlineImage),
}

actions!(
    prompt_input,
    [
        Backspace,
        Delete,
        DeleteToPrevWord,
        DeleteToNextWord,
        Left,
        Right,
        MoveToPrevWord,
        MoveToNextWord,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectToPrevWord,
        SelectToNextWord,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        Submit,
        Newline,
    ]
);

#[derive(Debug)]
pub struct SubmitPrompt;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("PromptInput")),
        KeyBinding::new("delete", Delete, Some("PromptInput")),
        KeyBinding::new("alt-backspace", DeleteToPrevWord, Some("PromptInput")),
        KeyBinding::new("alt-delete", DeleteToNextWord, Some("PromptInput")),
        KeyBinding::new("left", Left, Some("PromptInput")),
        KeyBinding::new("right", Right, Some("PromptInput")),
        KeyBinding::new("alt-left", MoveToPrevWord, Some("PromptInput")),
        KeyBinding::new("alt-right", MoveToNextWord, Some("PromptInput")),
        KeyBinding::new("up", Up, Some("PromptInput")),
        KeyBinding::new("down", Down, Some("PromptInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("PromptInput")),
        KeyBinding::new("shift-right", SelectRight, Some("PromptInput")),
        KeyBinding::new("alt-shift-left", SelectToPrevWord, Some("PromptInput")),
        KeyBinding::new("alt-shift-right", SelectToNextWord, Some("PromptInput")),
        KeyBinding::new("cmd-a", SelectAll, Some("PromptInput")),
        KeyBinding::new("cmd-v", Paste, Some("PromptInput")),
        KeyBinding::new("cmd-c", Copy, Some("PromptInput")),
        KeyBinding::new("cmd-x", Cut, Some("PromptInput")),
        KeyBinding::new("cmd-z", Undo, Some("PromptInput")),
        KeyBinding::new("cmd-shift-z", Redo, Some("PromptInput")),
        KeyBinding::new("home", Home, Some("PromptInput")),
        KeyBinding::new("end", End, Some("PromptInput")),
        KeyBinding::new("enter", Submit, Some("PromptInput")),
        KeyBinding::new("shift-enter", Newline, Some("PromptInput")),
        KeyBinding::new("alt-enter", Newline, Some("PromptInput")),
    ]);
}

#[derive(Clone, Debug)]
enum Segment {
    Text { byte_range: Range<usize> },
    Image { byte_offset: usize, image_ix: usize },
}

#[derive(Clone)]
struct UndoSnapshot {
    content: SharedString,
    images: Vec<InlineImage>,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

const MAX_UNDO_HISTORY: usize = 200;

type SegmentLayoutEntry = (
    Range<usize>,
    Arc<SmallVec<[WrappedLine; 1]>>,
    Bounds<Pixels>,
);

pub struct PromptInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    images: Vec<InlineImage>,
    next_image_id: u64,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    segment_layouts: Vec<SegmentLayoutEntry>,
    is_selecting: bool,
    cursor_visible: bool,
    last_activity_at: Instant,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
    last_undo_at: Instant,
    last_edit_was_typing_burst: bool,
    compact: bool,
    inline_line_height: Option<f32>,
    top_padding: Option<f32>,
    _blink_task: gpui::Task<()>,
}

impl std::fmt::Debug for PromptInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptInput")
            .field("content_len", &self.content.len())
            .field("images", &self.images.len())
            .field("selected_range", &self.selected_range)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<SubmitPrompt> for PromptInput {}

impl Focusable for PromptInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PromptInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let _blink_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let alive = this
                    .update(cx, |input, cx| {
                        if input.last_activity_at.elapsed() >= Duration::from_millis(500) {
                            input.cursor_visible = !input.cursor_visible;
                            cx.notify();
                        } else if !input.cursor_visible {
                            input.cursor_visible = true;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.into(),
            images: Vec::new(),
            next_image_id: 1,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            segment_layouts: Vec::new(),
            is_selecting: false,
            cursor_visible: true,
            last_activity_at: Instant::now(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_undo_at: Instant::now(),
            last_edit_was_typing_burst: false,
            compact: false,
            inline_line_height: None,
            top_padding: None,
            _blink_task,
        }
    }

    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn with_inline_line_height(mut self, line_height: f32) -> Self {
        self.compact = true;
        self.inline_line_height = Some(line_height);
        self
    }

    pub fn set_top_padding(&mut self, top_padding: Option<f32>, cx: &mut Context<Self>) {
        if self.top_padding != top_padding {
            self.top_padding = top_padding;
            cx.notify();
        }
    }

    fn snapshot(&self) -> UndoSnapshot {
        UndoSnapshot {
            content: self.content.clone(),
            images: self.images.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn restore_snapshot(&mut self, snap: UndoSnapshot, cx: &mut Context<Self>) {
        self.content = snap.content;
        self.images = snap.images;
        self.selected_range = snap.selected_range;
        self.selection_reversed = snap.selection_reversed;
        self.marked_range = None;
        self.last_edit_was_typing_burst = false;
        self.reset_cursor_blink();
        cx.notify();
    }

    fn push_undo(&mut self, typing_burst: bool) {
        self.redo_stack.clear();
        let coalesce = typing_burst
            && self.last_edit_was_typing_burst
            && !self.undo_stack.is_empty()
            && self.last_undo_at.elapsed() < Duration::from_millis(600);
        if !coalesce {
            if self.undo_stack.len() >= MAX_UNDO_HISTORY {
                self.undo_stack.remove(0);
            }
            self.undo_stack.push(self.snapshot());
        }
        self.last_undo_at = Instant::now();
        self.last_edit_was_typing_burst = typing_burst;
    }

    fn reset_cursor_blink(&mut self) {
        self.cursor_visible = true;
        self.last_activity_at = Instant::now();
    }

    pub fn value(&self) -> &str {
        &self.content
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
        let same_text = self.content.as_ref() == value;
        let same_images = self.images.len() == images.len()
            && self
                .images
                .iter()
                .zip(images.iter())
                .all(|(a, b)| a.id == b.id && a.bytes == b.bytes);
        if same_text && same_images {
            return false;
        }
        let next: SharedString = value.to_string().into();
        let len = next.len();
        self.content = next;
        self.images = images.to_vec();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.reset_cursor_blink();
        cx.notify();
        true
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let next: SharedString = placeholder.into();
        if self.placeholder != next {
            self.placeholder = next;
            cx.notify();
        }
    }

    pub fn insert_text_at_cursor(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let range = self.selected_range.clone();
        self.push_undo(text.chars().count() == 1 && !text.chars().all(char::is_whitespace));
        let img_start = self.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_imgs = self.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_imgs > 0 {
            let end = (img_start + removed_imgs).min(self.images.len());
            self.images.drain(img_start..end);
        }
        self.content =
            (self.content[..range.start].to_owned() + text + &self.content[range.end..]).into();
        let next_pos = range.start + text.len();
        self.selected_range = next_pos..next_pos;
        self.selection_reversed = false;
        self.marked_range.take();
        self.reset_cursor_blink();
        cx.notify();
    }

    pub fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        let next: SharedString = value.into();
        let len = next.len();
        self.content = next;
        self.images.clear();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit_was_typing_burst = false;
        self.reset_cursor_blink();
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
        if !self.content.is_empty() || !self.images.is_empty() {
            self.push_undo(false);
        } else {
            self.undo_stack.clear();
            self.redo_stack.clear();
        }
        let len = content.len();
        self.content = content.into();
        self.images = images;
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.last_edit_was_typing_burst = false;
        self.reset_cursor_blink();
        cx.notify();
    }

    pub fn parts(&self) -> Vec<PromptPart> {
        let mut out = Vec::new();
        let mut text_start = 0usize;
        let mut img_ix = 0usize;
        for (byte_ix, ch) in self.content.char_indices() {
            if ch == INLINE_IMAGE_MARKER {
                let slice = self.content[text_start..byte_ix].trim();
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
        if text_start < self.content.len() {
            let slice = self.content[text_start..].trim();
            if !slice.is_empty() {
                out.push(PromptPart::Text(slice.to_string()));
            }
        }
        out
    }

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

        self.push_undo(false);
        let range = self.selected_range.clone();
        let img_insert_ix = self.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_count = self.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_count > 0 {
            let end = (img_insert_ix + removed_count).min(self.images.len());
            self.images.drain(img_insert_ix..end);
        }

        let inline_img = InlineImage {
            id,
            bytes: normalized.bytes,
            mime_type: normalized.mime_type,
            width: normalized.width,
            height: normalized.height,
            gpui_image,
        };
        self.images
            .insert(img_insert_ix.min(self.images.len()), inline_img);

        let marker = INLINE_IMAGE_MARKER.to_string();
        self.content =
            (self.content[..range.start].to_owned() + &marker + &self.content[range.end..]).into();
        let next_pos = range.start + marker.len();
        self.selected_range = next_pos..next_pos;
        self.selection_reversed = false;
        self.marked_range = None;
        self.reset_cursor_blink();
        cx.notify();
    }

    fn remove_image_at(&mut self, byte_offset: usize, image_ix: usize, cx: &mut Context<Self>) {
        let marker_len = INLINE_IMAGE_MARKER.len_utf8();
        if self.content.get(byte_offset..byte_offset + marker_len)
            == Some(&INLINE_IMAGE_MARKER.to_string())
        {
            self.push_undo(false);
            self.content = (self.content[..byte_offset].to_owned()
                + &self.content[byte_offset + marker_len..])
                .into();
            if image_ix < self.images.len() {
                self.images.remove(image_ix);
            }
            let clamp_end = self.content.len();
            let start = self.selected_range.start.min(clamp_end);
            let end = self.selected_range.end.min(clamp_end);
            self.selected_range = start..end;
            self.reset_cursor_blink();
            cx.notify();
        }
    }

    fn segments(&self) -> Vec<Segment> {
        let mut segs = Vec::new();
        let mut text_start = 0usize;
        let mut img_ix = 0usize;
        for (byte_ix, ch) in self.content.char_indices() {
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
            byte_range: text_start..self.content.len(),
        });
        segs
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.reset_cursor_blink();
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.reset_cursor_blink();
        cx.notify();
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        let mut idx = offset.saturating_sub(1);
        while idx > 0 && !self.content.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let mut idx = (offset + 1).min(self.content.len());
        while idx < self.content.len() && !self.content.is_char_boundary(idx) {
            idx += 1;
        }
        idx
    }

    fn index_for_mouse_position(&self, pos: Point<Pixels>, line_height: Pixels) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        for (range, lines, bounds) in &self.segment_layouts {
            if pos.y >= bounds.top() && pos.y <= bounds.bottom() {
                let rel_y = (pos.y - bounds.top()).max(px(0.));
                let rel_x = (pos.x - bounds.left()).max(px(0.));
                let mut cur_y = px(0.);
                let mut byte_acc = range.start;
                for (ix, line) in lines.iter().enumerate() {
                    let h = line.size(line_height).height;
                    if rel_y <= cur_y + h || ix + 1 == lines.len() {
                        let local_y = (rel_y - cur_y).clamp(px(0.), h);
                        let local_ix = match line
                            .closest_index_for_position(point(rel_x, local_y), line_height)
                        {
                            Ok(i) | Err(i) => i,
                        };
                        return (byte_acc + local_ix).min(range.end);
                    }
                    cur_y += h;
                    byte_acc += line.len() + 1;
                }
            }
        }
        if let Some((_, _, first_b)) = self.segment_layouts.first()
            && pos.y < first_b.top()
        {
            return 0;
        }
        self.content.len()
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.prev_boundary(self.cursor_offset());
            self.move_to(prev, cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            self.move_to(next, cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn prev_word_boundary(&self, offset: usize) -> usize {
        let mut pos = offset.min(self.content.len());
        if pos == 0 {
            return 0;
        }
        let mut chars = self.content[..pos].char_indices().rev().peekable();
        while let Some(&(idx, ch)) = chars.peek() {
            if ch.is_whitespace() {
                pos = idx;
                chars.next();
            } else {
                break;
            }
        }
        let Some((idx, first)) = chars.next() else {
            return pos;
        };
        pos = idx;
        if first == INLINE_IMAGE_MARKER {
            return pos;
        }
        let is_word = first.is_alphanumeric() || first == '_';
        for (idx, ch) in chars {
            if is_word {
                if ch.is_alphanumeric() || ch == '_' {
                    pos = idx;
                } else {
                    break;
                }
            } else if !ch.is_whitespace()
                && !ch.is_alphanumeric()
                && ch != '_'
                && ch != INLINE_IMAGE_MARKER
            {
                pos = idx;
            } else {
                break;
            }
        }
        pos
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        let len = self.content.len();
        let mut pos = offset.min(len);
        if pos >= len {
            return len;
        }
        let mut chars = self.content[pos..].char_indices().peekable();
        while let Some(&(rel_idx, ch)) = chars.peek() {
            if ch.is_whitespace() {
                pos = offset + rel_idx + ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let Some((rel_idx, first)) = chars.next() else {
            return pos;
        };
        pos = offset + rel_idx + first.len_utf8();
        if first == INLINE_IMAGE_MARKER {
            return pos;
        }
        let is_word = first.is_alphanumeric() || first == '_';
        for (rel_idx, ch) in chars {
            if is_word {
                if ch.is_alphanumeric() || ch == '_' {
                    pos = offset + rel_idx + ch.len_utf8();
                } else {
                    break;
                }
            } else if !ch.is_whitespace()
                && !ch.is_alphanumeric()
                && ch != '_'
                && ch != INLINE_IMAGE_MARKER
            {
                pos = offset + rel_idx + ch.len_utf8();
            } else {
                break;
            }
        }
        pos
    }

    fn move_to_prev_word(&mut self, _: &MoveToPrevWord, _: &mut Window, cx: &mut Context<Self>) {
        let base = if self.selected_range.is_empty() {
            self.cursor_offset()
        } else {
            self.selected_range.start
        };
        let target = self.prev_word_boundary(base);
        self.move_to(target, cx);
    }

    fn move_to_next_word(&mut self, _: &MoveToNextWord, _: &mut Window, cx: &mut Context<Self>) {
        let base = if self.selected_range.is_empty() {
            self.cursor_offset()
        } else {
            self.selected_range.end
        };
        let target = self.next_word_boundary(base);
        self.move_to(target, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        let line_height = window.line_height();
        let cur = self.cursor_offset();
        if let Some((cur_x, cur_y)) = self.cursor_screen_pos(cur, line_height) {
            let target_y = cur_y - line_height * 0.5;
            let next = self.index_for_mouse_position(point(cur_x, target_y), line_height);
            self.move_to(next, cx);
        } else {
            self.move_to(0, cx);
        }
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let line_height = window.line_height();
        let cur = self.cursor_offset();
        if let Some((cur_x, cur_y)) = self.cursor_screen_pos(cur, line_height) {
            let target_y = cur_y + line_height * 1.5;
            let next = self.index_for_mouse_position(point(cur_x, target_y), line_height);
            self.move_to(next, cx);
        } else {
            self.move_to(self.content.len(), cx);
        }
    }

    fn cursor_screen_pos(&self, offset: usize, line_height: Pixels) -> Option<(Pixels, Pixels)> {
        for (range, lines, bounds) in &self.segment_layouts {
            if offset >= range.start && offset <= range.end {
                let mut cur_y = bounds.top();
                let mut byte_acc = range.start;
                for line in lines.iter() {
                    let line_end = (byte_acc + line.len()).min(range.end);
                    if offset <= line_end {
                        let local = offset.saturating_sub(byte_acc);
                        let pt = line
                            .position_for_index(local, line_height)
                            .unwrap_or_default();
                        return Some((bounds.left() + pt.x, cur_y + pt.y));
                    }
                    cur_y += line.size(line_height).height;
                    byte_acc += line.len() + 1;
                }
                return Some((bounds.left(), bounds.top()));
            }
        }
        None
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let prev = self.prev_boundary(self.cursor_offset());
        self.select_to(prev, cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_boundary(self.cursor_offset());
        self.select_to(next, cx);
    }

    fn select_to_prev_word(
        &mut self,
        _: &SelectToPrevWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.prev_word_boundary(self.cursor_offset());
        self.select_to(prev, cx);
    }

    fn select_to_next_word(
        &mut self,
        _: &SelectToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.next_word_boundary(self.cursor_offset());
        self.select_to(next, cx);
    }

    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.reset_cursor_blink();
        cx.notify();
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all_text(cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            if self.cursor_offset() == 0 {
                return;
            }
            let prev = self.prev_boundary(self.cursor_offset());
            self.select_to(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            if self.cursor_offset() >= self.content.len() {
                return;
            }
            let next = self.next_boundary(self.cursor_offset());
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
        if self.selected_range.is_empty() {
            if self.cursor_offset() == 0 {
                return;
            }
            let prev = self.prev_word_boundary(self.cursor_offset());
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
        if self.selected_range.is_empty() {
            if self.cursor_offset() >= self.content.len() {
                return;
            }
            let next = self.next_word_boundary(self.cursor_offset());
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        let Some(prev) = self.undo_stack.pop() else {
            return;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.restore_snapshot(prev, cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.restore_snapshot(next, cx);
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
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].replace(INLINE_IMAGE_MARKER, "");
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].replace(INLINE_IMAGE_MARKER, "");
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            self.replace_text_in_range(None, "", window, cx);
        }
    }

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
        self.is_selecting = true;
        let idx = self.index_for_mouse_position(event.position, window.line_height());
        if event.modifiers.shift {
            self.select_to(idx, cx);
        } else {
            self.move_to(idx, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let idx = self.index_for_mouse_position(event.position, window.line_height());
            self.select_to(idx, cx);
        }
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..offset].encode_utf16().count()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }
}

fn image_spec_from_path(path: &Path) -> Option<(&'static str, ImageFormat)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(("image/png", ImageFormat::Png)),
        "jpg" | "jpeg" => Some(("image/jpeg", ImageFormat::Jpeg)),
        "webp" => Some(("image/webp", ImageFormat::Webp)),
        "gif" => Some(("image/gif", ImageFormat::Gif)),
        _ => None,
    }
}

fn canonical_mime_for_format(format: ImageFormat, fallback: &str) -> String {
    match format {
        ImageFormat::Png => "image/png".to_string(),
        ImageFormat::Jpeg => "image/jpeg".to_string(),
        ImageFormat::Webp => "image/webp".to_string(),
        ImageFormat::Gif => "image/gif".to_string(),
        ImageFormat::Svg => "image/svg+xml".to_string(),
        _ => fallback.to_string(),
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

    let decoded = match image::load_from_memory(&bytes) {
        Ok(img) => img,
        Err(_) => {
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
        }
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
        mime_type: "image/png".to_string(),
        format: ImageFormat::Png,
        width: processed.width().max(1),
        height: processed.height().max(1),
    })
}

impl EntityInputHandler for PromptInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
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
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let typing_burst = range.is_empty()
            && new_text.chars().count() == 1
            && !new_text.chars().all(char::is_whitespace);
        self.push_undo(typing_burst);

        let img_start = self.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_imgs = self.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_imgs > 0 {
            let end = (img_start + removed_imgs).min(self.images.len());
            self.images.drain(img_start..end);
        }

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        let next_pos = range.start + new_text.len();
        self.selected_range = next_pos..next_pos;
        self.selection_reversed = false;
        self.marked_range.take();
        self.reset_cursor_blink();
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
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        if self.marked_range.is_none() {
            self.push_undo(false);
        }

        let img_start = self.content[..range.start]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        let removed_imgs = self.content[range.start..range.end]
            .matches(INLINE_IMAGE_MARKER)
            .count();
        if removed_imgs > 0 {
            let end = (img_start + removed_imgs).min(self.images.len());
            self.images.drain(img_start..end);
        }

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .map(|r| r.start + range.start..r.end + range.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.reset_cursor_blink();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let line_height = window.line_height();
        let (x, y) = self.cursor_screen_pos(range.start, line_height)?;
        Some(Bounds::from_corners(
            point(x, y),
            point(x + px(2.), y + line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let utf8_idx = self.index_for_mouse_position(point, window.line_height());
        Some(self.offset_to_utf16(utf8_idx))
    }
}

struct TextSegmentElement {
    input: Entity<PromptInput>,
    byte_range: Range<usize>,
    show_placeholder: bool,
    register_input_handler: bool,
    segment_slot: usize,
}

struct PrepaintTextSegment {
    lines: Arc<SmallVec<[WrappedLine; 1]>>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
}

impl Element for TextSegmentElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintTextSegment;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let theme = ChatTheme::global(cx);
        let input = self.input.read(cx);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let (display_text, color): (SharedString, gpui::Hsla) = if self.show_placeholder {
            (input.placeholder.clone(), theme.dim)
        } else {
            (
                input.content[self.byte_range.clone()].to_string().into(),
                theme.text,
            )
        };

        let mut style = Style::default();
        style.size.width = relative(1.).into();

        let text_len = display_text.len();
        let byte_range = self.byte_range.clone();
        let run = TextRun {
            len: text_len,
            font: window.text_style().font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _| {
                let wrap_width = known
                    .width
                    .or(match available.width {
                        gpui::AvailableSpace::Definite(w) => Some(w),
                        _ => None,
                    })
                    .unwrap_or(px(400.))
                    .max(px(40.));

                let shaped = if text_len == 0 {
                    SmallVec::new()
                } else {
                    window
                        .text_system()
                        .shape_text(
                            display_text.clone(),
                            font_size,
                            std::slice::from_ref(&run),
                            Some(wrap_width),
                            None,
                        )
                        .unwrap_or_default()
                };

                let total_h: Pixels = if shaped.is_empty() {
                    line_height
                } else {
                    shaped
                        .iter()
                        .map(|l| l.size(line_height).height.max(line_height))
                        .fold(px(0.), |a, b| a + b)
                };
                let _ = &byte_range;
                size(wrap_width, total_h)
            });

        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = ChatTheme::global(cx);
        let input = self.input.read(cx);
        let line_height = window.line_height();
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let seg_range = self.byte_range.clone();

        // Re-shape at exact final bounds width so cursor/selection math matches paint 1:1.
        let shaped = if self.show_placeholder {
            let run = TextRun {
                len: input.placeholder.len(),
                font: window.text_style().font(),
                color: theme.dim,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_text(
                    input.placeholder.clone(),
                    font_size,
                    &[run],
                    Some(bounds.size.width.max(px(40.))),
                    None,
                )
                .unwrap_or_default()
        } else {
            let slice: SharedString = input.content[seg_range.clone()].to_string().into();
            if slice.is_empty() {
                SmallVec::new()
            } else {
                let mut runs = Vec::new();
                if let Some(marked) = &input.marked_range {
                    let overlap_start = marked.start.max(seg_range.start);
                    let overlap_end = marked.end.min(seg_range.end);
                    if overlap_start < overlap_end {
                        if overlap_start > seg_range.start {
                            runs.push(TextRun {
                                len: overlap_start - seg_range.start,
                                font: window.text_style().font(),
                                color: theme.text,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            });
                        }
                        runs.push(TextRun {
                            len: overlap_end - overlap_start,
                            font: window.text_style().font(),
                            color: theme.text,
                            background_color: None,
                            underline: Some(UnderlineStyle {
                                thickness: px(1.),
                                color: Some(theme.text),
                                wavy: false,
                            }),
                            strikethrough: None,
                        });
                        if overlap_end < seg_range.end {
                            runs.push(TextRun {
                                len: seg_range.end - overlap_end,
                                font: window.text_style().font(),
                                color: theme.text,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            });
                        }
                    }
                }
                if runs.is_empty() {
                    runs.push(TextRun {
                        len: slice.len(),
                        font: window.text_style().font(),
                        color: theme.text,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                }
                window
                    .text_system()
                    .shape_text(
                        slice,
                        font_size,
                        &runs,
                        Some(bounds.size.width.max(px(40.))),
                        None,
                    )
                    .unwrap_or_default()
            }
        };

        let mut selections = Vec::new();
        let mut cursor = None;
        let sel = &input.selected_range;
        let cursor_off = input.cursor_offset();

        if shaped.is_empty() {
            if cursor_off >= seg_range.start && cursor_off <= seg_range.end {
                cursor = Some(fill(
                    Bounds::new(bounds.origin, size(px(2.), line_height)),
                    theme.accent,
                ));
            }
        } else {
            let mut cur_y = bounds.top();
            let mut byte_acc = seg_range.start;
            for line in &shaped {
                let line_len = line.len();
                let line_start = byte_acc;
                let line_end = (byte_acc + line_len).min(seg_range.end);
                let line_sz = line.size(line_height);
                let lh = line_sz.height.max(line_height);

                if !sel.is_empty() && sel.start < line_end && sel.end > line_start {
                    let s0 = sel.start.max(line_start) - line_start;
                    let s1 = sel.end.min(line_end) - line_start;
                    let p0 = line.position_for_index(s0, line_height).unwrap_or_default();
                    let p1 = line.position_for_index(s1, line_height).unwrap_or_default();
                    if (p1.y - p0.y).abs() < px(1.) {
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left() + p0.x, cur_y + p0.y),
                                point(bounds.left() + p1.x, cur_y + p0.y + line_height),
                            ),
                            theme.selection_bg,
                        ));
                    } else {
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left() + p0.x, cur_y + p0.y),
                                point(bounds.right(), cur_y + p0.y + line_height),
                            ),
                            theme.selection_bg,
                        ));
                        if p1.y > p0.y + line_height {
                            selections.push(fill(
                                Bounds::from_corners(
                                    point(bounds.left(), cur_y + p0.y + line_height),
                                    point(bounds.right(), cur_y + p1.y),
                                ),
                                theme.selection_bg,
                            ));
                        }
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left(), cur_y + p1.y),
                                point(bounds.left() + p1.x, cur_y + p1.y + line_height),
                            ),
                            theme.selection_bg,
                        ));
                    }
                }

                if cursor.is_none() && cursor_off >= line_start && cursor_off <= line_end {
                    let local = cursor_off - line_start;
                    let pt = line
                        .position_for_index(local, line_height)
                        .unwrap_or_default();
                    cursor = Some(fill(
                        Bounds::new(
                            point(bounds.left() + pt.x, cur_y + pt.y),
                            size(px(2.), line_height),
                        ),
                        theme.accent,
                    ));
                }

                cur_y += lh;
                byte_acc += line_len + 1;
            }
            if cursor.is_none() && cursor_off >= seg_range.start && cursor_off <= seg_range.end {
                cursor = Some(fill(
                    Bounds::new(
                        point(bounds.left(), bounds.bottom() - line_height),
                        size(px(2.), line_height),
                    ),
                    theme.accent,
                ));
            }
        }

        let shaped_arc = Arc::new(shaped);
        let slot = self.segment_slot;
        self.input.update(cx, |inp, _| {
            while inp.segment_layouts.len() <= slot {
                inp.segment_layouts
                    .push((0..0, Arc::new(SmallVec::new()), Bounds::default()));
            }
            inp.segment_layouts[slot] = (seg_range, Arc::clone(&shaped_arc), bounds);
        });

        PrepaintTextSegment {
            lines: shaped_arc,
            cursor,
            selections,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _lines: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        if self.register_input_handler {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(bounds, self.input.clone()),
                cx,
            );
        }

        for sel in prepaint.selections.drain(..) {
            window.paint_quad(sel);
        }

        let line_height = window.line_height();
        let mut cur_y = bounds.top();
        for line in prepaint.lines.iter() {
            let _ = line.paint(
                point(bounds.left(), cur_y),
                line_height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
            cur_y += line.size(line_height).height.max(line_height);
        }

        if focus_handle.is_focused(window)
            && self.input.read(cx).cursor_visible
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
    }
}

impl Render for PromptInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ChatTheme::global(cx);
        let segs = self.segments();
        self.segment_layouts.clear();
        let show_placeholder = self.content.is_empty() && self.images.is_empty();

        let cursor_off = self.cursor_offset();
        let mut text_slot = 0usize;
        let mut children: Vec<gpui::AnyElement> = Vec::with_capacity(segs.len());
        for seg in segs {
            match seg {
                Segment::Text { byte_range } => {
                    let is_empty_seg = byte_range.is_empty();
                    if is_empty_seg && !show_placeholder && cursor_off != byte_range.start {
                        continue;
                    }
                    let is_first = text_slot == 0;
                    let slot = text_slot;
                    text_slot += 1;
                    children.push(
                        TextSegmentElement {
                            input: cx.entity().clone(),
                            byte_range,
                            show_placeholder: show_placeholder && is_first,
                            register_input_handler: is_first,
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
                        let (disp_w, disp_h) =
                            fit_inline_image_size(inline_img.width, inline_img.height);
                        let img_id = inline_img.id;
                        children.push(
                            build_inline_image_container(
                                inline_img.gpui_image.clone(),
                                disp_w,
                                disp_h,
                                theme.border,
                                theme.surface,
                            )
                            .id(("prompt-img", img_id))
                            .group("prompt-img-grp")
                            .child(
                                    div()
                                        .id(("prompt-img-rm", img_id))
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
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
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

        div()
            .id("prompt-input")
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
            .pt(px(self.top_padding.unwrap_or(if self.inline_line_height.is_some() {
                0.
            } else if self.compact {
                1.
            } else {
                6.
            })))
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
            } else if self.compact {
                12.
            } else {
                13.5
            }))
            .line_height(px(self.inline_line_height.unwrap_or(if self.compact {
                18.
            } else {
                20.
            })))
            .flex()
            .flex_col()
            .gap(px(if self.inline_line_height.is_some() {
                0.
            } else {
                6.
            }))
            .children(children)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        INLINE_IMAGE_MAX_DIM, INLINE_IMAGE_MAX_H, INLINE_IMAGE_MAX_W, fit_inline_image_size,
        normalize_inline_image, normalize_inline_image_with_limit,
    };
    use gpui::ImageFormat;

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
}
