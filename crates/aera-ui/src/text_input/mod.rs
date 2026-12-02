//! Reusable plain-text GPUI input control and shared text-editing core.

pub mod element;

#[cfg(test)]
mod tests;

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Global, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render, SharedString,
    Styled as _, Task, UTF16Selection, Window, actions, div, point, px, rgb, rgba, size,
};

use self::element::{
    PrepaintTextSegment, TextSegmentLayout, TextSegmentLayoutCache, cursor_screen_pos_in_segments,
    index_for_segment_mouse_position, paint_text_segment, prepaint_text_segment,
    request_text_segment_layout,
};

const MAX_UNDO_HISTORY: usize = 200;
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(600);
const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Palette used by [`TextInput`] and shared text-segment painters.
///
/// Defaults match Aera's Vesper dark palette and are kept in sync by `ChatTheme::set_global`.
#[derive(Clone, Copy, Debug)]
pub struct TextInputTheme {
    pub text: Hsla,
    pub placeholder: Hsla,
    pub cursor: Hsla,
    pub selection_bg: Hsla,
}

impl Default for TextInputTheme {
    fn default() -> Self {
        Self {
            text: rgb(0xEAEAEA).into(),
            placeholder: rgb(0x7E7E7E).into(),
            cursor: rgb(0xFFC799).into(),
            selection_bg: rgba(0xFFC79940).into(),
        }
    }
}

impl Global for TextInputTheme {}

impl TextInputTheme {
    /// Returns the active global [`TextInputTheme`], or the default palette when unset.
    pub fn global(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    /// Installs `theme` as the global [`TextInputTheme`].
    pub fn set_global(theme: Self, cx: &mut App) {
        cx.set_global(theme);
    }
}

actions!(
    text_input,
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

/// Emitted when the user submits a [`TextInput`] (or [`PromptInput`](../../aera_agent_chat/text_input/struct.PromptInput.html)) via `Enter`.
#[derive(Debug)]
pub struct SubmitPrompt;

/// Binds standard text-editing shortcuts for `key_context`.
pub fn bind_keys_for_context(cx: &mut App, key_context: &'static str) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some(key_context)),
        KeyBinding::new("delete", Delete, Some(key_context)),
        KeyBinding::new("alt-backspace", DeleteToPrevWord, Some(key_context)),
        KeyBinding::new("alt-delete", DeleteToNextWord, Some(key_context)),
        KeyBinding::new("left", Left, Some(key_context)),
        KeyBinding::new("right", Right, Some(key_context)),
        KeyBinding::new("alt-left", MoveToPrevWord, Some(key_context)),
        KeyBinding::new("alt-right", MoveToNextWord, Some(key_context)),
        KeyBinding::new("up", Up, Some(key_context)),
        KeyBinding::new("down", Down, Some(key_context)),
        KeyBinding::new("shift-left", SelectLeft, Some(key_context)),
        KeyBinding::new("shift-right", SelectRight, Some(key_context)),
        KeyBinding::new("alt-shift-left", SelectToPrevWord, Some(key_context)),
        KeyBinding::new("alt-shift-right", SelectToNextWord, Some(key_context)),
        KeyBinding::new("cmd-a", SelectAll, Some(key_context)),
        KeyBinding::new("cmd-v", Paste, Some(key_context)),
        KeyBinding::new("cmd-c", Copy, Some(key_context)),
        KeyBinding::new("cmd-x", Cut, Some(key_context)),
        KeyBinding::new("cmd-z", Undo, Some(key_context)),
        KeyBinding::new("cmd-shift-z", Redo, Some(key_context)),
        KeyBinding::new("home", Home, Some(key_context)),
        KeyBinding::new("end", End, Some(key_context)),
        KeyBinding::new("enter", Submit, Some(key_context)),
        KeyBinding::new("shift-enter", Newline, Some(key_context)),
        KeyBinding::new("alt-enter", Newline, Some(key_context)),
    ]);
}

/// Registers default key bindings for [`TextInput`].
pub fn bind_keys(cx: &mut App) {
    bind_keys_for_context(cx, "TextInput");
}

/// Snapshot stored in [`TextEditCore`] undo/redo stacks.
#[derive(Clone, Debug)]
pub struct TextUndoSnapshot<E = ()> {
    pub content: SharedString,
    pub extra: E,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
}

/// Granularity of an active pointer drag selection in [`TextEditCore`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextSelectionMode {
    /// Character-level selection (single click or Shift-click).
    #[default]
    Char,
    /// Word-level selection (double click + drag).
    Word {
        /// Byte offset of the initial word start.
        base_start: usize,
        /// Byte offset of the initial word end.
        base_end: usize,
    },
    /// Line/paragraph-level selection (triple click + drag).
    Line {
        /// Byte offset of the initial line/paragraph start.
        base_start: usize,
        /// Byte offset of the initial line/paragraph end.
        base_end: usize,
    },
}

#[inline]
fn line_bounds_at(s: &str, offset: usize) -> Range<usize> {
    let idx = aera_text::clamp_char_boundary(s, offset);
    let line_start = s[..idx].rfind('\n').map_or(0, |i| i + 1);
    let line_end = s[idx..].find('\n').map_or(s.len(), |i| idx + i);
    line_start..line_end
}

#[inline]
fn word_bounds_on_line(s: &str, offset: usize) -> Range<usize> {
    let line = line_bounds_at(s, offset);
    let rel = aera_text::word_range_at(&s[line.clone()], offset.saturating_sub(line.start));
    (line.start + rel.start)..(line.start + rel.end)
}

/// Core UTF-8 text buffer, selection, undo/redo, boundary math, and caret blink state.
///
/// Generic over `E` so rich inputs (such as `PromptInput`) can snapshot inline attachments
/// alongside text edits while plain [`TextInput`] uses `()`.
#[derive(Debug)]
pub struct TextEditCore<E = ()> {
    pub content: SharedString,
    pub placeholder: SharedString,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub marked_range: Option<Range<usize>>,
    pub is_selecting: bool,
    pub selection_mode: TextSelectionMode,
    pub cursor_visible: bool,
    pub last_activity_at: Instant,
    activity_epoch: u64,
    content_revision: u64,
    undo_stack: Vec<TextUndoSnapshot<E>>,
    redo_stack: Vec<TextUndoSnapshot<E>>,
    last_undo_at: Instant,
    last_edit_was_typing_burst: bool,
}

impl<E: Clone> TextEditCore<E> {
    /// Creates an empty buffer with the given `placeholder`.
    pub fn new(placeholder: impl Into<SharedString>) -> Self {
        let now = Instant::now();
        Self {
            content: "".into(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            is_selecting: false,
            selection_mode: TextSelectionMode::Char,
            cursor_visible: true,
            last_activity_at: now,
            activity_epoch: 0,
            content_revision: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_undo_at: now,
            last_edit_was_typing_burst: false,
        }
    }

    /// Monotonically increasing revision bumped whenever buffer content changes.
    /// Caret blinks and selection/cursor movements do not increment this counter.
    #[inline]
    pub const fn content_revision(&self) -> u64 {
        self.content_revision
    }

    /// Explicitly marks the buffer content as changed (for callers that mutate `content` directly).
    #[inline]
    pub fn bump_content_revision(&mut self) {
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Returns a snapshot of the current text, `extra` state, and selection.
    pub fn snapshot(&self, extra: E) -> TextUndoSnapshot<E> {
        TextUndoSnapshot {
            content: self.content.clone(),
            extra,
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    /// Restores `snap`, resetting IME marks and cursor blink, and returns the saved `extra`.
    pub fn restore_snapshot(&mut self, snap: TextUndoSnapshot<E>) -> E {
        let len = snap.content.len();
        self.content = snap.content;
        self.selected_range = snap.selected_range.start.min(len)..snap.selected_range.end.min(len);
        self.selection_reversed = snap.selection_reversed;
        self.marked_range = None;
        self.last_edit_was_typing_burst = false;
        self.bump_content_revision();
        self.reset_cursor_blink();
        snap.extra
    }

    /// Records an undo snapshot, coalescing rapid single-character non-whitespace typing.
    ///
    /// Prefer [`Self::push_undo_with`] when constructing `extra` is non-trivial so coalesced
    /// typing bursts skip allocating or cloning `extra`.
    pub fn push_undo(&mut self, typing_burst: bool, extra: E) {
        self.push_undo_with(typing_burst, || extra);
    }

    /// Records an undo snapshot, calling `make_extra` only when the edit is not coalesced into
    /// an active typing burst.
    pub fn push_undo_with(&mut self, typing_burst: bool, make_extra: impl FnOnce() -> E) {
        self.redo_stack.clear();
        let coalesce = typing_burst
            && self.last_edit_was_typing_burst
            && !self.undo_stack.is_empty()
            && self.last_undo_at.elapsed() < UNDO_COALESCE_WINDOW;
        if !coalesce {
            if self.undo_stack.len() >= MAX_UNDO_HISTORY {
                self.undo_stack.remove(0);
            }
            let snap = self.snapshot(make_extra());
            self.undo_stack.push(snap);
        }
        self.last_undo_at = Instant::now();
        self.last_edit_was_typing_burst = typing_burst;
    }

    /// Pops the most recent undo snapshot, pushes `current_extra` onto redo, and returns restored `E`.
    pub fn undo(&mut self, current_extra: E) -> Option<E> {
        let prev = self.undo_stack.pop()?;
        let current = self.snapshot(current_extra);
        self.redo_stack.push(current);
        Some(self.restore_snapshot(prev))
    }

    /// Pops the most recent redo snapshot, pushes `current_extra` onto undo, and returns restored `E`.
    pub fn redo(&mut self, current_extra: E) -> Option<E> {
        let next = self.redo_stack.pop()?;
        let current = self.snapshot(current_extra);
        self.undo_stack.push(current);
        Some(self.restore_snapshot(next))
    }

    /// Resets the caret blink phase to visible right now.
    pub fn reset_cursor_blink(&mut self) {
        self.cursor_visible = true;
        self.last_activity_at = Instant::now();
        self.activity_epoch = self.activity_epoch.wrapping_add(1);
    }

    /// Clears undo/redo stacks (used after programmatic `set_value` / `set_parts`).
    pub fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit_was_typing_burst = false;
    }

    /// Sets placeholder text, returning `true` when it changed.
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) -> bool {
        let next: SharedString = placeholder.into();
        if self.placeholder == next {
            false
        } else {
            self.placeholder = next;
            true
        }
    }

    /// Replaces the entire buffer and clears undo history, placing the cursor at the end.
    pub fn reset_value(&mut self, value: impl Into<SharedString>) {
        let next: SharedString = value.into();
        let len = next.len();
        self.content = next;
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.clear_history();
        self.bump_content_revision();
        self.reset_cursor_blink();
    }

    fn splice_content(&mut self, range: &Range<usize>, new_text: &str) {
        let prefix = &self.content[0..range.start];
        let suffix = &self.content[range.end..];
        let mut next = String::with_capacity(prefix.len() + new_text.len() + suffix.len());
        next.push_str(prefix);
        next.push_str(new_text);
        next.push_str(suffix);
        self.content = next.into();
        self.bump_content_revision();
    }

    /// Replaces `range` with `new_text`, clears `marked_range`, and collapses selection to end of insert.
    pub fn apply_replace(&mut self, range: Range<usize>, new_text: &str) {
        self.splice_content(&range, new_text);
        let next_pos = range.start + new_text.len();
        self.selected_range = next_pos..next_pos;
        self.selection_reversed = false;
        self.marked_range = None;
        self.reset_cursor_blink();
    }

    /// Replaces `range` with `new_text` and updates `marked_range` + IME selection.
    pub fn apply_replace_and_mark(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) {
        let new_selected = new_selected_range_utf16.map(|r| self.range_from_utf16(&r));
        self.splice_content(&range, new_text);
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(range.start..range.start + new_text.len());
        }
        self.selected_range = new_selected.map_or_else(
            || range.start + new_text.len()..range.start + new_text.len(),
            |r| r.start + range.start..r.end + range.end,
        );
        self.reset_cursor_blink();
    }

    /// Active caret byte offset in `content`.
    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// Collapses selection to `offset` (clamped to valid UTF-8 boundary).
    pub fn move_to(&mut self, offset: usize) {
        let clamped = aera_text::clamp_char_boundary(&self.content, offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        self.selection_mode = TextSelectionMode::Char;
        self.reset_cursor_blink();
    }

    /// Extends or reverses selection to `offset`.
    pub fn select_to(&mut self, offset: usize) {
        let clamped = aera_text::clamp_char_boundary(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.reset_cursor_blink();
    }

    /// Starts a pointer selection at `offset` according to `click_count` and `shift`.
    pub fn begin_mouse_selection(&mut self, offset: usize, click_count: usize, shift: bool) {
        let idx = aera_text::clamp_char_boundary(&self.content, offset);
        self.is_selecting = true;
        if shift {
            self.selection_mode = TextSelectionMode::Char;
            self.select_to(idx);
            return;
        }
        match click_count {
            2 => {
                let word = word_bounds_on_line(&self.content, idx);
                self.selected_range = word.clone();
                self.selection_reversed = false;
                self.selection_mode = TextSelectionMode::Word {
                    base_start: word.start,
                    base_end: word.end,
                };
                self.reset_cursor_blink();
            }
            n if n >= 3 => {
                let line = line_bounds_at(&self.content, idx);
                self.selected_range = line.clone();
                self.selection_reversed = false;
                self.selection_mode = TextSelectionMode::Line {
                    base_start: line.start,
                    base_end: line.end,
                };
                self.reset_cursor_blink();
            }
            _ => {
                self.move_to(idx);
            }
        }
    }

    /// Extends an active pointer drag selection to `offset` using the active [`TextSelectionMode`].
    pub fn drag_mouse_selection(&mut self, offset: usize) {
        let idx = aera_text::clamp_char_boundary(&self.content, offset);
        match self.selection_mode {
            TextSelectionMode::Char => self.select_to(idx),
            TextSelectionMode::Word {
                base_start,
                base_end,
            } => {
                let len = self.content.len();
                let base_start = aera_text::clamp_char_boundary(&self.content, base_start.min(len));
                let base_end = aera_text::clamp_char_boundary(&self.content, base_end.min(len));
                let word = word_bounds_on_line(&self.content, idx);
                if idx < base_start {
                    self.selected_range = word.start.min(base_end)..base_end;
                    self.selection_reversed = true;
                } else if idx > base_end {
                    self.selected_range = base_start..word.end.max(base_end);
                    self.selection_reversed = false;
                } else {
                    self.selected_range = base_start..base_end;
                    self.selection_reversed = false;
                }
                self.reset_cursor_blink();
            }
            TextSelectionMode::Line {
                base_start,
                base_end,
            } => {
                let len = self.content.len();
                let base_start = aera_text::clamp_char_boundary(&self.content, base_start.min(len));
                let base_end = aera_text::clamp_char_boundary(&self.content, base_end.min(len));
                let line = line_bounds_at(&self.content, idx);
                if idx < base_start {
                    self.selected_range = line.start.min(base_end)..base_end;
                    self.selection_reversed = true;
                } else if idx > base_end {
                    self.selected_range = base_start..line.end.max(base_end);
                    self.selection_reversed = false;
                } else {
                    self.selected_range = base_start..base_end;
                    self.selection_reversed = false;
                }
                self.reset_cursor_blink();
            }
        }
    }

    /// Ends an active pointer drag selection.
    pub fn end_mouse_selection(&mut self) {
        self.is_selecting = false;
        self.selection_mode = TextSelectionMode::Char;
    }

    /// Selects the entire buffer.
    pub fn select_all(&mut self) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.reset_cursor_blink();
    }

    /// Previous UTF-8 char boundary before `offset`.
    pub fn prev_boundary(&self, offset: usize) -> usize {
        aera_text::prev_char_boundary(&self.content, offset)
    }

    /// Next UTF-8 char boundary after `offset`.
    pub fn next_boundary(&self, offset: usize) -> usize {
        aera_text::next_char_boundary(&self.content, offset)
    }

    /// Previous word/punctuation run boundary before `offset`, stopping at `stop_char` if provided.
    pub fn prev_word_boundary(&self, offset: usize, stop_char: Option<char>) -> usize {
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
        if Some(first) == stop_char {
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
                && Some(ch) != stop_char
            {
                pos = idx;
            } else {
                break;
            }
        }
        pos
    }

    /// Next word/punctuation run boundary after `offset`, stopping at `stop_char` if provided.
    pub fn next_word_boundary(&self, offset: usize, stop_char: Option<char>) -> usize {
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
        if Some(first) == stop_char {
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
                && Some(ch) != stop_char
            {
                pos = offset + rel_idx + ch.len_utf8();
            } else {
                break;
            }
        }
        pos
    }

    /// Returns whether `new_text` inserted over `range` counts as a coalesced typing burst.
    pub fn is_typing_burst(range: &Range<usize>, new_text: &str) -> bool {
        range.is_empty()
            && new_text.chars().count() == 1
            && !new_text.chars().all(char::is_whitespace)
    }

    /// Converts a UTF-8 byte offset in `content` to a UTF-16 code-unit offset.
    pub fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..offset.min(self.content.len())]
            .encode_utf16()
            .count()
    }

    /// Converts a UTF-16 code-unit offset to a UTF-8 byte offset in `content`.
    pub fn offset_from_utf16(&self, offset: usize) -> usize {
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

    /// Converts a UTF-8 byte range to a UTF-16 code-unit range.
    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    /// Converts a UTF-16 code-unit range to a UTF-8 byte range.
    pub fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }
}

/// Keeps the 530ms caret-blink timer running only while `focus_handle` is focused.
///
/// Unfocused or hidden inputs keep `blink_task` as `None`, incurring zero background timers
/// and zero idle `cx.notify()` calls.
pub fn sync_caret_blink<V: 'static, E: Clone + 'static>(
    blink_task: &mut Option<Task<()>>,
    focus_handle: &FocusHandle,
    core: &mut TextEditCore<E>,
    window: &Window,
    cx: &mut Context<V>,
    get_state: fn(&mut V) -> (&mut TextEditCore<E>, &mut Option<Task<()>>),
) {
    if !focus_handle.is_focused(window) {
        if blink_task.take().is_some() {
            core.cursor_visible = true;
        }
        return;
    }
    if blink_task.is_some() {
        return;
    }
    core.reset_cursor_blink();
    let mut last_seen_epoch = core.activity_epoch;
    let focus = focus_handle.clone();
    *blink_task = Some(cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(CARET_BLINK_INTERVAL).await;
            let is_focused = cx.update(|cx| {
                cx.windows().iter().any(|w| {
                    w.update(cx, |_, window, _| focus.is_focused(window))
                        .unwrap_or(false)
                })
            });
            let keep_going = this
                .update(cx, |view, cx| {
                    let (core, task_slot) = get_state(view);
                    if !is_focused {
                        core.cursor_visible = true;
                        *task_slot = None;
                        return false;
                    }
                    if core.activity_epoch == last_seen_epoch {
                        core.cursor_visible = !core.cursor_visible;
                        cx.notify();
                    } else {
                        last_seen_epoch = core.activity_epoch;
                        core.cursor_visible = true;
                    }
                    true
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        }
    }));
}

/// Reusable plain-text single/multi-line GPUI input field with IME, selection, and undo/redo.
pub struct TextInput {
    focus_handle: FocusHandle,
    core: TextEditCore,
    segment_layout: Option<TextSegmentLayout>,
    compact: bool,
    top_padding: Option<f32>,
    blink_task: Option<Task<()>>,
}

impl std::fmt::Debug for TextInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextInput")
            .field("content_len", &self.core.content.len())
            .field("selected_range", &self.core.selected_range)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<SubmitPrompt> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    /// Creates an empty [`TextInput`] displaying `placeholder`.
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            core: TextEditCore::new(placeholder),
            segment_layout: None,
            compact: false,
            top_padding: None,
            blink_task: None,
        }
    }

    /// Configures compact padding and font sizing for inline search/filter bars.
    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Overrides the top inner padding in pixels.
    pub fn set_top_padding(&mut self, top_padding: Option<f32>, cx: &mut Context<Self>) {
        if self.top_padding != top_padding {
            self.top_padding = top_padding;
            cx.notify();
        }
    }

    /// Returns the current text content.
    pub fn value(&self) -> &str {
        &self.core.content
    }

    /// Monotonically increasing revision bumped whenever buffer content changes.
    #[inline]
    pub const fn content_revision(&self) -> u64 {
        self.core.content_revision()
    }

    /// Updates placeholder text if changed.
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if self.core.set_placeholder(placeholder) {
            cx.notify();
        }
    }

    /// Inserts `text` at the current selection/caret and collapses selection after it.
    pub fn insert_text_at_cursor(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let range = self.core.selected_range.clone();
        self.core
            .push_undo(TextEditCore::<()>::is_typing_burst(&range, text), ());
        self.core.apply_replace(range, text);
        cx.notify();
    }

    /// Replaces the entire buffer and clears undo history.
    pub fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.core.reset_value(value);
        cx.notify();
    }

    /// Selects all text in the input.
    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.core.select_all();
        cx.notify();
    }

    #[inline]
    fn effective_line_height(&self) -> Pixels {
        px(if self.compact { 18. } else { 20. })
    }

    /// Returns the cached prepainted text segment layout, if available.
    pub fn segment_layout(&self) -> Option<&TextSegmentLayout> {
        self.segment_layout.as_ref()
    }

    /// Returns the current selected UTF-8 byte range.
    pub fn selected_range(&self) -> Range<usize> {
        self.core.selected_range.clone()
    }

    #[inline]
    fn layouts_slice(&self) -> &[TextSegmentLayout] {
        self.segment_layout.as_slice()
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
        let target = self.core.prev_word_boundary(base, None);
        self.move_to(target, cx);
    }

    fn move_to_next_word(&mut self, _: &MoveToNextWord, _: &mut Window, cx: &mut Context<Self>) {
        let base = if self.core.selected_range.is_empty() {
            self.core.cursor_offset()
        } else {
            self.core.selected_range.end
        };
        let target = self.core.next_word_boundary(base, None);
        self.move_to(target, cx);
    }

    fn up(&mut self, _: &Up, _window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.effective_line_height();
        let cur = self.core.cursor_offset();
        if let Some((cur_x, cur_y)) =
            cursor_screen_pos_in_segments(self.layouts_slice(), cur, line_height)
        {
            let target_y = cur_y - line_height * 0.5;
            let next = index_for_segment_mouse_position(
                &self.core.content,
                self.layouts_slice(),
                point(cur_x, target_y),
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
            cursor_screen_pos_in_segments(self.layouts_slice(), cur, line_height)
        {
            let target_y = cur_y + line_height * 1.5;
            let next = index_for_segment_mouse_position(
                &self.core.content,
                self.layouts_slice(),
                point(cur_x, target_y),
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
            .prev_word_boundary(self.core.cursor_offset(), None);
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
            .next_word_boundary(self.core.cursor_offset(), None);
        self.select_to(next, cx);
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
                .prev_word_boundary(self.core.cursor_offset(), None);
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
                .next_word_boundary(self.core.cursor_offset(), None);
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.core.undo(()).is_some() {
            cx.notify();
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.core.redo(()).is_some() {
            cx.notify();
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            let text = self.core.content[self.core.selected_range.clone()].to_string();
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            let text = self.core.content[self.core.selected_range.clone()].to_string();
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
            self.layouts_slice(),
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
                self.layouts_slice(),
                event.position,
                self.effective_line_height(),
            );
            self.core.drag_mouse_selection(idx);
            cx.notify();
        }
    }
}

impl EntityInputHandler for TextInput {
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

        self.core
            .push_undo(TextEditCore::<()>::is_typing_burst(&range, new_text), ());
        self.core.apply_replace(range, new_text);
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
            self.core.push_undo(false, ());
        }
        self.core
            .apply_replace_and_mark(range, new_text, new_selected_range_utf16);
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
            .segment_layout
            .as_ref()
            .filter(|s| s.line_height > px(0.))
            .map_or_else(|| self.effective_line_height(), |s| s.line_height);
        let (x, y) = cursor_screen_pos_in_segments(self.layouts_slice(), range.start, line_height)?;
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
            self.layouts_slice(),
            point,
            self.effective_line_height(),
        );
        Some(self.core.offset_to_utf16(offset))
    }
}

struct PlainTextElement {
    input: Entity<TextInput>,
}

impl Element for PlainTextElement {
    type RequestLayoutState = TextSegmentLayoutCache;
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
        let theme = TextInputTheme::global(cx);
        let input = self.input.read(cx);
        let seg_range = 0..input.core.content.len();
        let show_placeholder = input.core.content.is_empty();
        request_text_segment_layout(
            &input.core.content,
            &input.core.placeholder,
            &seg_range,
            show_placeholder,
            input.core.marked_range.as_ref(),
            &theme,
            window,
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = TextInputTheme::global(cx);
        let prepaint = {
            let input = self.input.read(cx);
            let seg_range = 0..input.core.content.len();
            let show_placeholder = input.core.content.is_empty();
            prepaint_text_segment(
                &input.core.content,
                &input.core.placeholder,
                &seg_range,
                show_placeholder,
                input.core.marked_range.as_ref(),
                &input.core.selected_range,
                input.core.cursor_offset(),
                bounds,
                &theme,
                state,
                window,
            )
        };
        let lines = std::sync::Arc::clone(&prepaint.lines);
        let line_height = prepaint.line_height;
        self.input.update(cx, |inp, _| {
            let range = 0..inp.core.content.len();
            inp.segment_layout = Some(TextSegmentLayout {
                range,
                lines,
                bounds,
                line_height,
            });
        });
        prepaint
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, cursor_visible) = {
            let inp = self.input.read(cx);
            (inp.focus_handle.clone(), inp.core.cursor_visible)
        };
        paint_text_segment(
            &self.input,
            &focus_handle,
            cursor_visible,
            true,
            bounds,
            prepaint,
            window,
            cx,
        );
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_caret_blink(
            &mut self.blink_task,
            &self.focus_handle,
            &mut self.core,
            window,
            cx,
            |this| (&mut this.core, &mut this.blink_task),
        );
        div()
            .id("text-input")
            .relative()
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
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
            .pt(px(self.top_padding.unwrap_or(if self.compact {
                1.
            } else {
                6.
            })))
            .pb(px(if self.compact { 1. } else { 6. }))
            .px(px(if self.compact { 2. } else { 6. }))
            .text_size(px(if self.compact { 12. } else { 13.5 }))
            .line_height(self.effective_line_height())
            .child(PlainTextElement {
                input: cx.entity().clone(),
            })
    }
}
