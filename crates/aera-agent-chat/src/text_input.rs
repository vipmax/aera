use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, GlobalElementId, Image, ImageFormat, InspectorElementId, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions,
    div, fill, img, point, prelude::*, px, relative, rgba, size,
};
use smallvec::SmallVec;

use crate::theme_vesper as v;

pub const INLINE_IMAGE_MARKER: char = '\u{FFFC}';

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
    _blink_task: gpui::Task<()>,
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
            _blink_task,
        }
    }

    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths.paths() {
            if let Some((bytes, mime, fmt)) = read_image_file(path) {
                self.insert_image_bytes(bytes, mime, fmt, window, cx);
            }
        }
    }

    pub fn insert_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
        format: ImageFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (width, height) = image::load_from_memory(&bytes)
            .map(|d| (d.width().max(1), d.height().max(1)))
            .unwrap_or((320, 180));
        let gpui_image = Arc::new(Image::from_bytes(format, bytes.clone()));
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
            bytes,
            mime_type: mime_type.to_string(),
            width,
            height,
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
        let _ = window;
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
                    let mime = match img.format() {
                        ImageFormat::Jpeg => "image/jpeg",
                        ImageFormat::Webp => "image/webp",
                        ImageFormat::Gif => "image/gif",
                        _ => "image/png",
                    };
                    self.insert_image_bytes(img.bytes().to_vec(), mime, img.format(), window, cx);
                    return;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    let mut inserted = false;
                    for path in paths.paths() {
                        if let Some((bytes, mime, fmt)) = read_image_file(path) {
                            self.insert_image_bytes(bytes, mime, fmt, window, cx);
                            inserted = true;
                        }
                    }
                    if inserted {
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

fn read_image_file(path: &Path) -> Option<(Vec<u8>, &'static str, ImageFormat)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let (mime, fmt) = match ext.as_str() {
        "png" => ("image/png", ImageFormat::Png),
        "jpg" | "jpeg" => ("image/jpeg", ImageFormat::Jpeg),
        "webp" => ("image/webp", ImageFormat::Webp),
        "gif" => ("image/gif", ImageFormat::Gif),
        _ => return None,
    };
    let bytes = std::fs::read(path).ok()?;
    Some((bytes, mime, fmt))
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
        let input = self.input.read(cx);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let (display_text, color): (SharedString, gpui::Hsla) = if self.show_placeholder {
            (input.placeholder.clone(), v::c(v::DIM))
        } else {
            (
                input.content[self.byte_range.clone()].to_string().into(),
                v::c(v::TEXT),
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
        let input = self.input.read(cx);
        let line_height = window.line_height();
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let seg_range = self.byte_range.clone();

        // Re-shape at exact final bounds width so cursor/selection math matches paint 1:1.
        let shaped = if self.show_placeholder {
            let run = TextRun {
                len: input.placeholder.len(),
                font: window.text_style().font(),
                color: v::c(v::DIM),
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
                                color: v::c(v::TEXT),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            });
                        }
                        runs.push(TextRun {
                            len: overlap_end - overlap_start,
                            font: window.text_style().font(),
                            color: v::c(v::TEXT),
                            background_color: None,
                            underline: Some(UnderlineStyle {
                                thickness: px(1.),
                                color: Some(v::c(v::TEXT)),
                                wavy: false,
                            }),
                            strikethrough: None,
                        });
                        if overlap_end < seg_range.end {
                            runs.push(TextRun {
                                len: seg_range.end - overlap_end,
                                font: window.text_style().font(),
                                color: v::c(v::TEXT),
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
                        color: v::c(v::TEXT),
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
                    v::c(v::PEACH),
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
                            rgba(0xFFC79938),
                        ));
                    } else {
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left() + p0.x, cur_y + p0.y),
                                point(bounds.right(), cur_y + p0.y + line_height),
                            ),
                            rgba(0xFFC79938),
                        ));
                        if p1.y > p0.y + line_height {
                            selections.push(fill(
                                Bounds::from_corners(
                                    point(bounds.left(), cur_y + p0.y + line_height),
                                    point(bounds.right(), cur_y + p1.y),
                                ),
                                rgba(0xFFC79938),
                            ));
                        }
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left(), cur_y + p1.y),
                                point(bounds.left() + p1.x, cur_y + p1.y + line_height),
                            ),
                            rgba(0xFFC79938),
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
                        v::c(v::PEACH),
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
                    v::c(v::PEACH),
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
                        let max_w = 320.0_f32;
                        let max_h = 200.0_f32;
                        let w = inline_img.width.max(1) as f32;
                        let h = inline_img.height.max(1) as f32;
                        let scale = (max_w / w).min(max_h / h).min(1.0);
                        let disp_w = (w * scale).round();
                        let disp_h = (h * scale).round();
                        let img_id = inline_img.id;
                        children.push(
                            div()
                                .id(("prompt-img", img_id))
                                .group("prompt-img-grp")
                                .relative()
                                .w(px(disp_w))
                                .h(px(disp_h))
                                .rounded(px(8.))
                                .overflow_hidden()
                                .border_1()
                                .border_color(v::c(v::BORDER))
                                .bg(v::c(v::SURFACE))
                                .child(
                                    img(inline_img.gpui_image.clone())
                                        .w(px(disp_w))
                                        .h(px(disp_h)),
                                )
                                .child(
                                    div()
                                        .id(("prompt-img-rm", img_id))
                                        .absolute()
                                        .top(px(4.))
                                        .right(px(4.))
                                        .w(px(18.))
                                        .h(px(18.))
                                        .rounded_full()
                                        .bg(gpui::rgba(0x141414CC))
                                        .hover(|s| s.bg(v::c(v::RED)))
                                        .cursor(CursorStyle::PointingHand)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .text_color(v::c(v::FG))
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
            .py(px(if self.compact { 1. } else { 6. }))
            .px(px(if self.compact { 2. } else { 6. }))
            .text_size(px(if self.compact { 12. } else { 13.5 }))
            .line_height(px(if self.compact { 18. } else { 20.5 }))
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(children)
    }
}
