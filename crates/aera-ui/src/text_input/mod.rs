//! Reusable plain-text GPUI input control and shared text-editing core.

pub mod element;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Global, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render, SharedString,
    Styled as _, Subscription, Task, UTF16Selection, Window, WindowId, actions, div, point, px,
    rgb, rgba, size,
};

pub use self::element::bounds_visible_in_mask;
use self::element::{
    PrepaintTextSegment, TextSegmentLayout, TextSegmentLayoutCache, cursor_screen_pos_in_segments,
    index_for_segment_mouse_position, paint_text_segment, prepaint_text_segment,
    request_text_segment_layout_with_cache,
};

const MAX_UNDO_HISTORY: usize = 200;
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(600);
const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);
const MAX_PACKED_OFFSET: usize = (u32::MAX >> 1) as usize;
const REVERSED_FLAG_BIT: u32 = 1 << 31;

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
        DeleteToLineStart,
        DeleteToLineEnd,
        Left,
        Right,
        MoveToPrevWord,
        MoveToNextWord,
        MoveToLineStart,
        MoveToLineEnd,
        MoveToDocStart,
        MoveToDocEnd,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectToPrevWord,
        SelectToNextWord,
        SelectToLineStart,
        SelectToLineEnd,
        SelectToDocStart,
        SelectToDocEnd,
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
        KeyBinding::new("left", Left, Some(key_context)),
        KeyBinding::new("right", Right, Some(key_context)),
        KeyBinding::new("up", Up, Some(key_context)),
        KeyBinding::new("down", Down, Some(key_context)),
        KeyBinding::new("shift-left", SelectLeft, Some(key_context)),
        KeyBinding::new("shift-right", SelectRight, Some(key_context)),
        KeyBinding::new("shift-up", SelectUp, Some(key_context)),
        KeyBinding::new("shift-down", SelectDown, Some(key_context)),
        KeyBinding::new("home", Home, Some(key_context)),
        KeyBinding::new("end", End, Some(key_context)),
        KeyBinding::new("shift-home", SelectToDocStart, Some(key_context)),
        KeyBinding::new("shift-end", SelectToDocEnd, Some(key_context)),
        KeyBinding::new("enter", Submit, Some(key_context)),
        KeyBinding::new("shift-enter", Newline, Some(key_context)),
        KeyBinding::new("alt-enter", Newline, Some(key_context)),
        crate::key_binding(cx, "secondary-a", SelectAll, Some(key_context)),
        crate::key_binding(cx, "secondary-v", Paste, Some(key_context)),
        crate::key_binding(cx, "secondary-c", Copy, Some(key_context)),
        crate::key_binding(cx, "secondary-x", Cut, Some(key_context)),
        crate::key_binding(cx, "secondary-z", Undo, Some(key_context)),
        crate::key_binding(cx, "secondary-shift-z", Redo, Some(key_context)),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("alt-backspace", DeleteToPrevWord, Some(key_context)),
        KeyBinding::new("alt-delete", DeleteToNextWord, Some(key_context)),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, Some(key_context)),
        KeyBinding::new("cmd-delete", DeleteToLineEnd, Some(key_context)),
        KeyBinding::new("alt-left", MoveToPrevWord, Some(key_context)),
        KeyBinding::new("alt-right", MoveToNextWord, Some(key_context)),
        KeyBinding::new("alt-shift-left", SelectToPrevWord, Some(key_context)),
        KeyBinding::new("alt-shift-right", SelectToNextWord, Some(key_context)),
        KeyBinding::new("cmd-left", MoveToLineStart, Some(key_context)),
        KeyBinding::new("cmd-right", MoveToLineEnd, Some(key_context)),
        KeyBinding::new("cmd-shift-left", SelectToLineStart, Some(key_context)),
        KeyBinding::new("cmd-shift-right", SelectToLineEnd, Some(key_context)),
        KeyBinding::new("cmd-up", MoveToDocStart, Some(key_context)),
        KeyBinding::new("cmd-down", MoveToDocEnd, Some(key_context)),
        KeyBinding::new("cmd-shift-up", SelectToDocStart, Some(key_context)),
        KeyBinding::new("cmd-shift-down", SelectToDocEnd, Some(key_context)),
        KeyBinding::new("ctrl-a", MoveToLineStart, Some(key_context)),
        KeyBinding::new("ctrl-e", MoveToLineEnd, Some(key_context)),
        KeyBinding::new("ctrl-k", DeleteToLineEnd, Some(key_context)),
        KeyBinding::new("ctrl-u", DeleteToLineStart, Some(key_context)),
        KeyBinding::new("ctrl-w", DeleteToPrevWord, Some(key_context)),
        KeyBinding::new("ctrl-d", Delete, Some(key_context)),
        KeyBinding::new("ctrl-h", Backspace, Some(key_context)),
        KeyBinding::new("ctrl-b", Left, Some(key_context)),
        KeyBinding::new("ctrl-f", Right, Some(key_context)),
        KeyBinding::new("ctrl-p", Up, Some(key_context)),
        KeyBinding::new("ctrl-n", Down, Some(key_context)),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-backspace", DeleteToPrevWord, Some(key_context)),
        KeyBinding::new("ctrl-delete", DeleteToNextWord, Some(key_context)),
        KeyBinding::new("ctrl-left", MoveToPrevWord, Some(key_context)),
        KeyBinding::new("ctrl-right", MoveToNextWord, Some(key_context)),
        KeyBinding::new("ctrl-shift-left", SelectToPrevWord, Some(key_context)),
        KeyBinding::new("ctrl-shift-right", SelectToNextWord, Some(key_context)),
        KeyBinding::new("ctrl-home", MoveToDocStart, Some(key_context)),
        KeyBinding::new("ctrl-end", MoveToDocEnd, Some(key_context)),
        KeyBinding::new("ctrl-shift-home", SelectToDocStart, Some(key_context)),
        KeyBinding::new("ctrl-shift-end", SelectToDocEnd, Some(key_context)),
        KeyBinding::new("ctrl-y", Redo, Some(key_context)),
    ]);
}

/// Registers default key bindings for [`TextInput`].
pub fn bind_keys(cx: &mut App) {
    bind_keys_for_context(cx, "TextInput");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CompactSelection {
    start: u32,
    end_and_reversed: u32,
}

impl CompactSelection {
    #[inline]
    fn new(range: &Range<usize>, reversed: bool) -> Self {
        let start = range.start.min(MAX_PACKED_OFFSET) as u32;
        let end = range.end.min(MAX_PACKED_OFFSET) as u32;
        let end_and_reversed = if reversed {
            end | REVERSED_FLAG_BIT
        } else {
            end
        };
        Self {
            start,
            end_and_reversed,
        }
    }

    #[inline]
    const fn selected_range(self) -> Range<usize> {
        (self.start as usize)..((self.end_and_reversed & !REVERSED_FLAG_BIT) as usize)
    }

    #[inline]
    const fn selection_reversed(self) -> bool {
        (self.end_and_reversed & REVERSED_FLAG_BIT) != 0
    }
}

/// Snapshot stored in [`TextEditCore`] undo/redo stacks (packed into 8 bytes for selection state).
#[derive(Clone, Debug)]
pub struct TextUndoSnapshot<E = ()> {
    pub content: SharedString,
    pub extra: E,
    selection: CompactSelection,
}

impl<E> TextUndoSnapshot<E> {
    /// Returns the snapshotted byte selection range.
    #[inline]
    pub const fn selected_range(&self) -> Range<usize> {
        self.selection.selected_range()
    }

    /// Returns whether the snapshotted selection was anchored backward.
    #[inline]
    pub const fn selection_reversed(&self) -> bool {
        self.selection.selection_reversed()
    }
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
        base_start: u32,
        /// Byte offset of the initial word end.
        base_end: u32,
    },
    /// Line/paragraph-level selection (triple click + drag).
    Line {
        /// Byte offset of the initial line/paragraph start.
        base_start: u32,
        /// Byte offset of the initial line/paragraph end.
        base_end: u32,
    },
}

#[inline]
fn clamp_u32_offset(offset: usize) -> u32 {
    offset.min(u32::MAX as usize) as u32
}

#[inline]
fn line_bounds_at_with_stop(s: &str, offset: usize, stop_char: Option<char>) -> Range<usize> {
    let idx = aera_text::clamp_char_boundary(s, offset);
    let Some(stop) = stop_char else {
        let line_start = s[..idx].rfind('\n').map_or(0, |i| i + 1);
        let line_end = s[idx..].find('\n').map_or(s.len(), |i| idx + i);
        return line_start..line_end;
    };
    let line_start = s[..idx].rfind(['\n', stop]).map_or(0, |i| {
        i + if s.as_bytes()[i] == b'\n' {
            1
        } else {
            stop.len_utf8()
        }
    });
    let line_end = s[idx..].find(['\n', stop]).map_or(s.len(), |i| idx + i);
    line_start..line_end
}

#[inline]
fn word_bounds_on_line_with_stop(s: &str, offset: usize, stop_char: Option<char>) -> Range<usize> {
    let line = line_bounds_at_with_stop(s, offset, stop_char);
    let rel = aera_text::word_range_at(&s[line.clone()], offset.saturating_sub(line.start));
    (line.start + rel.start)..(line.start + rel.end)
}

/// Converts a UTF-16 code-unit offset inside `s` to a UTF-8 byte offset (`O(1)` for ASCII).
#[inline]
pub fn offset_from_utf16_str(s: &str, utf16_offset: usize) -> usize {
    if s.is_ascii() {
        return utf16_offset.min(s.len());
    }
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in s.chars() {
        if utf16_count >= utf16_offset {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

/// Normalizes CRLF (`\r\n`) and lone CR (`\r`) line endings to `\n` without allocating
/// when the input contains no `\r`.
pub fn normalize_line_endings(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\r') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push('\n');
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\r' {
                i += 1;
            }
            out.push_str(&text[start..i]);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Core UTF-8 text buffer, selection, undo/redo, boundary math, and caret blink state.
///
/// Hot fields (`content`, `selected_range`, `marked_range`, `content_revision`, `selection_mode`,
/// and flags) are grouped ahead of cold undo/redo history and activity timestamps for cache
/// locality during rendering and caret blinks. Generic over `E` so rich inputs (such as
/// `PromptInput`) can snapshot inline attachments alongside text edits while plain [`TextInput`]
/// uses `()`.
#[derive(Debug)]
struct UndoHistory<E> {
    undo_stack: VecDeque<TextUndoSnapshot<E>>,
    redo_stack: Vec<TextUndoSnapshot<E>>,
    last_undo_at: Instant,
}

impl<E> UndoHistory<E> {
    fn new() -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            last_undo_at: Instant::now(),
        }
    }
}

/// Core UTF-8 text buffer, selection, undo/redo, boundary math, and caret blink state.
///
/// Packs hot rendering/input state cleanly into two 64-byte cache lines (`128` bytes total) by
/// boxing cold undo/redo history out-of-line in `history` (allocating `0` bytes until first edit).
/// Generic over `E` so rich inputs (such as `PromptInput`) can snapshot inline attachments
/// alongside text edits while plain [`TextInput`] uses `()`.
#[derive(Debug)]
pub struct TextEditCore<E = ()> {
    // Hot rendering & input state
    pub content: SharedString,
    pub selected_range: Range<usize>,
    pub marked_range: Option<Range<usize>>,
    content_revision: u64,
    placeholder_revision: u32,
    activity_epoch: u32,
    pub selection_mode: TextSelectionMode,
    pub selection_reversed: bool,
    pub is_selecting: bool,
    pub cursor_visible: bool,
    last_edit_was_typing_burst: bool,

    // Warm placeholder & cold boxed undo history
    pub placeholder: SharedString,
    history: Option<Box<UndoHistory<E>>>,
}

impl<E: Clone> TextEditCore<E> {
    /// Creates an empty buffer with the given `placeholder`.
    pub fn new(placeholder: impl Into<SharedString>) -> Self {
        Self {
            content: SharedString::default(),
            selected_range: 0..0,
            marked_range: None,
            content_revision: 0,
            placeholder_revision: 0,
            activity_epoch: 0,
            selection_mode: TextSelectionMode::Char,
            selection_reversed: false,
            is_selecting: false,
            cursor_visible: true,
            last_edit_was_typing_burst: false,
            placeholder: placeholder.into(),
            history: None,
        }
    }

    /// Monotonically increasing revision bumped whenever buffer content changes.
    /// Caret blinks and selection/cursor movements do not increment this counter.
    #[inline]
    pub const fn content_revision(&self) -> u64 {
        self.content_revision
    }

    /// Monotonically increasing revision bumped whenever placeholder text changes.
    #[inline]
    pub const fn placeholder_revision(&self) -> u64 {
        self.placeholder_revision as u64
    }

    /// Number of recorded undo snapshots currently buffered.
    #[inline]
    pub fn undo_len(&self) -> usize {
        self.history.as_ref().map_or(0, |h| h.undo_stack.len())
    }

    /// Explicitly marks the buffer content as changed (for callers that mutate `content` directly).
    #[inline]
    pub fn bump_content_revision(&mut self) {
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Returns a snapshot of the current text, `extra` state, and selection.
    #[inline]
    pub fn snapshot(&self, extra: E) -> TextUndoSnapshot<E> {
        TextUndoSnapshot {
            content: self.content.clone(),
            extra,
            selection: CompactSelection::new(&self.selected_range, self.selection_reversed),
        }
    }

    /// Restores `snap`, resetting IME marks and cursor blink, and returns the saved `extra`.
    pub fn restore_snapshot(&mut self, snap: TextUndoSnapshot<E>) -> E {
        let len = snap.content.len();
        let saved_range = snap.selected_range();
        let saved_reversed = snap.selection_reversed();
        self.content = snap.content;
        self.selected_range = saved_range.start.min(len)..saved_range.end.min(len);
        self.selection_reversed = saved_reversed;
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
    /// an active typing burst. Evicts oldest history in `O(1)` when exceeding [`MAX_UNDO_HISTORY`].
    pub fn push_undo_with(&mut self, typing_burst: bool, make_extra: impl FnOnce() -> E) {
        let history = self
            .history
            .get_or_insert_with(|| Box::new(UndoHistory::new()));
        history.redo_stack.clear();
        let coalesce = typing_burst
            && self.last_edit_was_typing_burst
            && !history.undo_stack.is_empty()
            && history.last_undo_at.elapsed() < UNDO_COALESCE_WINDOW;
        history.last_undo_at = Instant::now();
        if !coalesce {
            let snap = TextUndoSnapshot {
                content: self.content.clone(),
                extra: make_extra(),
                selection: CompactSelection::new(&self.selected_range, self.selection_reversed),
            };
            if history.undo_stack.len() >= MAX_UNDO_HISTORY {
                history.undo_stack.pop_front();
            }
            history.undo_stack.push_back(snap);
        }
        self.last_edit_was_typing_burst = typing_burst;
    }

    /// Pops the most recent undo snapshot, pushes `current_extra` onto redo, and returns restored `E`.
    pub fn undo(&mut self, current_extra: E) -> Option<E> {
        let prev = self.history.as_mut()?.undo_stack.pop_back()?;
        let current = self.snapshot(current_extra);
        if let Some(history) = self.history.as_mut() {
            history.redo_stack.push(current);
        }
        Some(self.restore_snapshot(prev))
    }

    /// Pops the most recent redo snapshot, pushes `current_extra` onto undo, and returns restored `E`.
    pub fn redo(&mut self, current_extra: E) -> Option<E> {
        let next = self.history.as_mut()?.redo_stack.pop()?;
        let current = self.snapshot(current_extra);
        if let Some(history) = self.history.as_mut() {
            history.undo_stack.push_back(current);
        }
        Some(self.restore_snapshot(next))
    }

    /// Monotonically increasing epoch bumped on cursor/text activity.
    #[inline]
    pub const fn activity_epoch(&self) -> u32 {
        self.activity_epoch
    }

    /// Resets the caret blink phase to visible right now.
    pub fn reset_cursor_blink(&mut self) {
        self.cursor_visible = true;
        self.activity_epoch = self.activity_epoch.wrapping_add(1);
    }

    /// Clears undo/redo stacks (used after programmatic `set_value` / `set_parts`).
    pub fn clear_history(&mut self) {
        if let Some(history) = self.history.as_mut() {
            history.undo_stack.clear();
            history.redo_stack.clear();
        }
        self.last_edit_was_typing_burst = false;
    }

    /// Sets placeholder text, returning `true` when it changed.
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) -> bool {
        let next: SharedString = placeholder.into();
        if self.placeholder == next {
            false
        } else {
            self.placeholder = next;
            self.placeholder_revision = self.placeholder_revision.wrapping_add(1);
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
        if range.start == range.end && new_text.is_empty() {
            return;
        }
        if range.start == 0 && range.end == self.content.len() && new_text.is_empty() {
            self.content = SharedString::default();
            self.bump_content_revision();
            return;
        }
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
        let new_selected = new_selected_range_utf16.map(|r| {
            let a = offset_from_utf16_str(new_text, r.start);
            let b = offset_from_utf16_str(new_text, r.end);
            a.min(b)..a.max(b)
        });
        self.splice_content(&range, new_text);
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(range.start..range.start + new_text.len());
        }
        self.selected_range = new_selected.map_or_else(
            || range.start + new_text.len()..range.start + new_text.len(),
            |r| (range.start + r.start)..(range.start + r.end),
        );
        self.selection_reversed = false;
        self.selection_mode = TextSelectionMode::Char;
        self.reset_cursor_blink();
    }

    /// Active caret byte offset in `content`.
    #[inline]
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
        self.marked_range = None;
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
        self.marked_range = None;
        self.reset_cursor_blink();
    }

    /// Active selection anchor byte offset (the stationary end of the current selection).
    #[inline]
    #[must_use]
    pub fn selection_anchor(&self) -> usize {
        match self.selection_mode {
            TextSelectionMode::Char => {
                if self.selection_reversed {
                    self.selected_range.end
                } else {
                    self.selected_range.start
                }
            }
            TextSelectionMode::Word { base_start, .. }
            | TextSelectionMode::Line { base_start, .. } => aera_text::clamp_char_boundary(
                &self.content,
                (base_start as usize).min(self.content.len()),
            ),
        }
    }

    /// Starts a pointer selection at `offset` according to `click_count` and `shift`.
    pub fn begin_mouse_selection(&mut self, offset: usize, click_count: usize, shift: bool) {
        self.begin_mouse_selection_with_stop(offset, click_count, shift, None);
    }

    /// Starts a pointer selection at `offset`, treating `stop_char` (e.g. an inline object marker)
    /// as a hard boundary for double-click word and triple-click line selection.
    pub fn begin_mouse_selection_with_stop(
        &mut self,
        offset: usize,
        click_count: usize,
        shift: bool,
        stop_char: Option<char>,
    ) {
        let idx = aera_text::clamp_char_boundary(&self.content, offset);
        self.is_selecting = true;
        if shift {
            self.selection_mode = TextSelectionMode::Char;
            self.select_to(idx);
            return;
        }
        match click_count {
            2 => {
                let word = word_bounds_on_line_with_stop(&self.content, idx, stop_char);
                self.selected_range = word.clone();
                self.selection_reversed = false;
                self.selection_mode = TextSelectionMode::Word {
                    base_start: clamp_u32_offset(word.start),
                    base_end: clamp_u32_offset(word.end),
                };
                self.marked_range = None;
                self.reset_cursor_blink();
            }
            n if n >= 3 => {
                let line = line_bounds_at_with_stop(&self.content, idx, stop_char);
                self.selected_range = line.clone();
                self.selection_reversed = false;
                self.selection_mode = TextSelectionMode::Line {
                    base_start: clamp_u32_offset(line.start),
                    base_end: clamp_u32_offset(line.end),
                };
                self.marked_range = None;
                self.reset_cursor_blink();
            }
            _ => {
                self.move_to(idx);
            }
        }
    }

    /// Extends an active pointer drag selection to `offset` using the active [`TextSelectionMode`].
    pub fn drag_mouse_selection(&mut self, offset: usize) {
        self.drag_mouse_selection_with_stop(offset, None);
    }

    /// Extends an active pointer drag selection to `offset`, treating `stop_char` as a hard
    /// boundary for word and line selection modes.
    pub fn drag_mouse_selection_with_stop(&mut self, offset: usize, stop_char: Option<char>) {
        let idx = aera_text::clamp_char_boundary(&self.content, offset);
        match self.selection_mode {
            TextSelectionMode::Char => self.select_to(idx),
            TextSelectionMode::Word {
                base_start,
                base_end,
            } => {
                let len = self.content.len();
                let base_start =
                    aera_text::clamp_char_boundary(&self.content, (base_start as usize).min(len));
                let base_end =
                    aera_text::clamp_char_boundary(&self.content, (base_end as usize).min(len));
                let word = word_bounds_on_line_with_stop(&self.content, idx, stop_char);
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
                let base_start =
                    aera_text::clamp_char_boundary(&self.content, (base_start as usize).min(len));
                let base_end =
                    aera_text::clamp_char_boundary(&self.content, (base_end as usize).min(len));
                let line = line_bounds_at_with_stop(&self.content, idx, stop_char);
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
        self.selection_mode = TextSelectionMode::Char;
        self.marked_range = None;
        self.reset_cursor_blink();
    }

    /// Previous UTF-8 char boundary before `offset`.
    #[inline]
    pub fn prev_boundary(&self, offset: usize) -> usize {
        aera_text::prev_char_boundary(&self.content, offset)
    }

    /// Next UTF-8 char boundary after `offset`.
    #[inline]
    pub fn next_boundary(&self, offset: usize) -> usize {
        aera_text::next_char_boundary(&self.content, offset)
    }

    /// Byte range of the `\n`-delimited line containing `offset` (excluding the newline).
    #[inline]
    pub fn line_bounds_at(&self, offset: usize) -> Range<usize> {
        line_bounds_at_with_stop(&self.content, offset, None)
    }

    /// Byte range of the line containing `offset`, breaking at both `\n` and `stop_char`.
    #[inline]
    pub fn line_bounds_at_with_stop(&self, offset: usize, stop_char: Option<char>) -> Range<usize> {
        line_bounds_at_with_stop(&self.content, offset, stop_char)
    }

    /// Previous word/punctuation run boundary before `offset`, stopping at `stop_char` if provided.
    pub fn prev_word_boundary(&self, offset: usize, stop_char: Option<char>) -> usize {
        let mut pos = aera_text::clamp_char_boundary(&self.content, offset);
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
        let start = aera_text::clamp_char_boundary(&self.content, offset);
        let mut pos = start;
        if pos >= len {
            return len;
        }
        let mut chars = self.content[start..].char_indices().peekable();
        while let Some(&(rel_idx, ch)) = chars.peek() {
            if ch.is_whitespace() {
                pos = start + rel_idx + ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let Some((rel_idx, first)) = chars.next() else {
            return pos;
        };
        pos = start + rel_idx + first.len_utf8();
        if Some(first) == stop_char {
            return pos;
        }
        let is_word = first.is_alphanumeric() || first == '_';
        for (rel_idx, ch) in chars {
            if is_word {
                if ch.is_alphanumeric() || ch == '_' {
                    pos = start + rel_idx + ch.len_utf8();
                } else {
                    break;
                }
            } else if !ch.is_whitespace()
                && !ch.is_alphanumeric()
                && ch != '_'
                && Some(ch) != stop_char
            {
                pos = start + rel_idx + ch.len_utf8();
            } else {
                break;
            }
        }
        pos
    }

    /// Returns whether `new_text` inserted over `range` counts as a coalesced typing burst.
    #[inline]
    pub fn is_typing_burst(range: &Range<usize>, new_text: &str) -> bool {
        if !range.is_empty() || new_text.is_empty() {
            return false;
        }
        if new_text.len() == 1 {
            return !new_text.as_bytes()[0].is_ascii_whitespace();
        }
        let mut chars = new_text.chars();
        let Some(ch) = chars.next() else {
            return false;
        };
        chars.next().is_none() && !ch.is_whitespace()
    }

    /// Converts a UTF-8 byte offset in `content` to a UTF-16 code-unit offset (`O(1)` for ASCII).
    #[inline]
    pub fn offset_to_utf16(&self, offset: usize) -> usize {
        let prefix = &self.content[..offset.min(self.content.len())];
        if prefix.is_ascii() {
            prefix.len()
        } else {
            prefix.encode_utf16().count()
        }
    }

    /// Converts a UTF-16 code-unit offset to a UTF-8 byte offset in `content`.
    #[inline]
    pub fn offset_from_utf16(&self, offset: usize) -> usize {
        offset_from_utf16_str(&self.content, offset)
    }

    /// Converts a UTF-8 byte range to a UTF-16 code-unit range.
    #[inline]
    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    /// Converts a UTF-16 code-unit range to a normalized UTF-8 byte range.
    #[inline]
    pub fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        let a = self.offset_from_utf16(range_utf16.start);
        let b = self.offset_from_utf16(range_utf16.end);
        a.min(b)..a.max(b)
    }
}

/// Per-input caret blink task and visibility state shared with [`sync_caret_blink`].
pub struct CaretBlinkState {
    task: Option<Task<()>>,
    subscribed_window: Option<WindowId>,
    subscriptions: Vec<Subscription>,
    /// Whether the caret was last painted within the active content mask (initialized `true`
    /// so initial focus starts blinking normally; cleared when clipped/offscreen to prevent
    /// render-spawn / paint-kill thrashing).
    painted_visible: Rc<Cell<bool>>,
    /// Per-tick paint proof consumed by the 530ms timer so unmounted inputs stop blinking.
    painted_since_tick: Rc<Cell<bool>>,
    last_activity_epoch: u32,
}

impl Default for CaretBlinkState {
    fn default() -> Self {
        Self {
            task: None,
            subscribed_window: None,
            subscriptions: Vec::new(),
            painted_visible: Rc::new(Cell::new(true)),
            painted_since_tick: Rc::new(Cell::new(false)),
            last_activity_epoch: 0,
        }
    }
}

impl std::fmt::Debug for CaretBlinkState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaretBlinkState")
            .field("active", &self.task.is_some())
            .field("painted_visible", &self.painted_visible.get())
            .finish_non_exhaustive()
    }
}

impl CaretBlinkState {
    /// Returns `true` when the background caret-blink timer is currently running.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.task.is_some()
    }

    /// Returns whether the caret was last observed visible within the active content mask.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.painted_visible.get()
    }

    /// Cancels any active caret-blink timer, returning `true` if one was running.
    pub fn pause(&mut self) -> bool {
        self.painted_visible.set(false);
        self.painted_since_tick.set(false);
        self.task.take().is_some()
    }

    /// Records whether the input's caret is visibly painted within the active content mask.
    pub fn set_visible(&self, visible: bool) {
        self.painted_visible.set(visible);
        self.painted_since_tick.set(visible);
    }

    /// Records the latest observed [`TextEditCore::activity_epoch`] alongside an offscreen pause.
    pub fn sync_activity_epoch(&mut self, epoch: u32) {
        self.last_activity_epoch = epoch;
    }

    #[inline]
    fn should_spawn_on_render(&mut self, activity_epoch: u32) -> bool {
        if self.task.is_some() {
            return false;
        }
        if activity_epoch != self.last_activity_epoch {
            self.painted_visible.set(true);
        }
        self.painted_visible.get()
    }
}

fn spawn_caret_blink_task<V: 'static, E: Clone + 'static>(
    blink: &mut CaretBlinkState,
    focus_handle: &FocusHandle,
    core: &mut TextEditCore<E>,
    cx: &mut Context<V>,
    get_state: fn(&mut V) -> (&mut TextEditCore<E>, &mut CaretBlinkState),
    already_painted_visible: bool,
) {
    blink.painted_since_tick.set(already_painted_visible);
    core.reset_cursor_blink();
    blink.last_activity_epoch = core.activity_epoch;
    let mut last_seen_epoch = core.activity_epoch;
    let focus = focus_handle.clone();
    let painted_visible = Rc::clone(&blink.painted_visible);
    let painted_since_tick = Rc::clone(&blink.painted_since_tick);
    blink.task = Some(cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(CARET_BLINK_INTERVAL).await;
            let is_focused_active = cx.update(|cx| {
                cx.windows().iter().any(|w| {
                    w.update(cx, |_, window, _| {
                        window.is_window_active() && focus.is_focused(window)
                    })
                    .unwrap_or(false)
                })
            });
            let keep_going = this
                .update(cx, |view, cx| {
                    let (core, blink_state) = get_state(view);
                    if !is_focused_active {
                        core.cursor_visible = true;
                        blink_state.task = None;
                        painted_visible.set(true);
                        painted_since_tick.set(false);
                        return false;
                    }
                    if !painted_since_tick.replace(false) {
                        core.cursor_visible = true;
                        blink_state.task = None;
                        painted_visible.set(false);
                        return false;
                    }
                    if core.activity_epoch == last_seen_epoch {
                        core.cursor_visible = !core.cursor_visible;
                        cx.notify();
                    } else {
                        last_seen_epoch = core.activity_epoch;
                        blink_state.last_activity_epoch = core.activity_epoch;
                        core.cursor_visible = true;
                        painted_since_tick.set(true);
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

#[derive(Clone, Copy)]
enum BlinkFocusEvent {
    FocusIn,
    FocusOut,
    FocusLost,
    WindowActivation,
}

fn handle_blink_focus_change<V: 'static, E: Clone + 'static>(
    this: &mut V,
    focus: &FocusHandle,
    event: BlinkFocusEvent,
    window: &Window,
    cx: &mut Context<V>,
    get_state: fn(&mut V) -> (&mut TextEditCore<E>, &mut CaretBlinkState),
) {
    let (core, blink) = get_state(this);
    let had_task = blink.task.is_some();
    let is_focused = focus.is_focused(window);
    if !window.is_window_active() || !is_focused {
        if blink.task.take().is_some() {
            core.cursor_visible = true;
        }
        if !is_focused {
            blink.painted_visible.set(true);
        }
        blink.painted_since_tick.set(false);
        let notify_even_without_task =
            matches!(event, BlinkFocusEvent::FocusIn | BlinkFocusEvent::FocusOut);
        if had_task || notify_even_without_task {
            cx.notify();
        }
        return;
    }
    match event {
        BlinkFocusEvent::FocusOut | BlinkFocusEvent::FocusLost => return,
        BlinkFocusEvent::FocusIn => blink.painted_visible.set(true),
        BlinkFocusEvent::WindowActivation => {}
    }
    if !blink.painted_visible.get() {
        return;
    }
    if !had_task {
        spawn_caret_blink_task(blink, focus, core, cx, get_state, false);
    }
    cx.notify();
}

fn ensure_blink_subscriptions<V: 'static, E: Clone + 'static>(
    blink: &mut CaretBlinkState,
    focus_handle: &FocusHandle,
    window: &mut Window,
    cx: &mut Context<V>,
    get_state: fn(&mut V) -> (&mut TextEditCore<E>, &mut CaretBlinkState),
) {
    let window_id = window.window_handle().window_id();
    if blink.subscribed_window == Some(window_id) && !blink.subscriptions.is_empty() {
        return;
    }
    blink.subscriptions.clear();
    blink.subscribed_window = Some(window_id);

    let focus_on_focus = focus_handle.clone();
    let focus_on_out = focus_handle.clone();
    let focus_on_lost = focus_handle.clone();
    let focus_on_act = focus_handle.clone();

    blink.subscriptions.extend([
        cx.on_focus(focus_handle, window, move |this, window, cx| {
            handle_blink_focus_change(
                this,
                &focus_on_focus,
                BlinkFocusEvent::FocusIn,
                window,
                cx,
                get_state,
            );
        }),
        cx.on_focus_out(focus_handle, window, move |this, _, window, cx| {
            handle_blink_focus_change(
                this,
                &focus_on_out,
                BlinkFocusEvent::FocusOut,
                window,
                cx,
                get_state,
            );
        }),
        cx.on_focus_lost(window, move |this, window, cx| {
            handle_blink_focus_change(
                this,
                &focus_on_lost,
                BlinkFocusEvent::FocusLost,
                window,
                cx,
                get_state,
            );
        }),
        cx.observe_window_activation(window, move |this, window, cx| {
            handle_blink_focus_change(
                this,
                &focus_on_act,
                BlinkFocusEvent::WindowActivation,
                window,
                cx,
                get_state,
            );
        }),
    ]);
}

/// Keeps the 530ms caret-blink timer running only while `focus_handle` is focused,
/// its window is active, and the caret remains visible within the viewport mask.
///
/// Unfocused, inactive-window, or scrolled-off inputs drop the timer (`task == None`),
/// incurring zero background wakeups and zero idle `cx.notify()` calls.
pub fn sync_caret_blink<V: 'static, E: Clone + 'static>(
    blink: &mut CaretBlinkState,
    focus_handle: &FocusHandle,
    core: &mut TextEditCore<E>,
    window: &mut Window,
    cx: &mut Context<V>,
    get_state: fn(&mut V) -> (&mut TextEditCore<E>, &mut CaretBlinkState),
) {
    ensure_blink_subscriptions(blink, focus_handle, window, cx, get_state);
    let is_focused = focus_handle.is_focused(window);
    if !window.is_window_active() || !is_focused {
        if blink.task.take().is_some() {
            core.cursor_visible = true;
        }
        if !is_focused {
            blink.painted_visible.set(true);
        }
        blink.painted_since_tick.set(false);
        return;
    }
    if !blink.should_spawn_on_render(core.activity_epoch) {
        return;
    }
    spawn_caret_blink_task(blink, focus_handle, core, cx, get_state, false);
}

/// Resumes caret blinking from `Element::paint` after the caret has been painted
/// visibly within the active content mask, without calling `cx.notify()` synchronously.
pub fn resume_caret_blink<V: 'static, E: Clone + 'static>(
    blink: &mut CaretBlinkState,
    focus_handle: &FocusHandle,
    core: &mut TextEditCore<E>,
    window: &mut Window,
    cx: &mut Context<V>,
    get_state: fn(&mut V) -> (&mut TextEditCore<E>, &mut CaretBlinkState),
) {
    ensure_blink_subscriptions(blink, focus_handle, window, cx, get_state);
    blink.painted_visible.set(true);
    blink.painted_since_tick.set(true);
    if !window.is_window_active() || !focus_handle.is_focused(window) {
        if blink.task.take().is_some() {
            core.cursor_visible = true;
        }
        blink.painted_since_tick.set(false);
        return;
    }
    if blink.task.is_none() {
        spawn_caret_blink_task(blink, focus_handle, core, cx, get_state, true);
    }
}

/// Reusable plain-text single/multi-line GPUI input field with IME, selection, and undo/redo.
pub struct TextInput {
    focus_handle: FocusHandle,
    core: TextEditCore,
    segment_layout: Option<TextSegmentLayout>,
    shape_cache: TextSegmentLayoutCache,
    blink: CaretBlinkState,
    /// `NaN` represents `None` (saves 4 bytes over `Option<f32>`).
    top_padding: f32,
    compact: bool,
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
            shape_cache: TextSegmentLayoutCache::default(),
            blink: CaretBlinkState::default(),
            top_padding: f32::NAN,
            compact: false,
        }
    }

    /// Configures compact padding and font sizing for inline search/filter bars.
    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Overrides the top inner padding in pixels.
    pub fn set_top_padding(&mut self, top_padding: Option<f32>, cx: &mut Context<Self>) {
        let next = top_padding.unwrap_or(f32::NAN);
        if self.top_padding.to_bits() != next.to_bits() {
            self.top_padding = next;
            cx.notify();
        }
    }

    /// Returns `true` when the caret-blink timer is actively running.
    #[inline]
    #[must_use]
    pub fn is_blink_active(&self) -> bool {
        self.blink.is_active()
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

    /// Total text-shaping passes executed by this input's layout cache.
    #[inline]
    pub fn shape_count(&self) -> u64 {
        self.shape_cache.shape_count()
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

    /// Selects a clamped UTF-8 byte range in the input.
    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let len = self.core.content.len();
        let start = self.core.content.floor_char_boundary(range.start.min(len));
        let end = self.core.content.floor_char_boundary(range.end.min(len));
        let (lo, hi) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        self.core.move_to(lo);
        self.core.select_to(hi);
        cx.notify();
    }

    #[inline]
    fn effective_line_height(&self) -> Pixels {
        self.segment_layout
            .as_ref()
            .filter(|s| s.line_height > px(0.))
            .map_or_else(
                || px(if self.compact { 18. } else { 20. }),
                |s| s.line_height,
            )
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

    fn move_to_line_start(&mut self, _: &MoveToLineStart, _: &mut Window, cx: &mut Context<Self>) {
        let start = self.core.line_bounds_at(self.core.cursor_offset()).start;
        self.move_to(start, cx);
    }

    fn move_to_line_end(&mut self, _: &MoveToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let end = self.core.line_bounds_at(self.core.cursor_offset()).end;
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
            cursor_screen_pos_in_segments(self.layouts_slice(), cur, line_height)
        {
            let target_y = cur_y - line_height * 0.5;
            index_for_segment_mouse_position(
                &self.core.content,
                self.layouts_slice(),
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
            cursor_screen_pos_in_segments(self.layouts_slice(), cur, line_height)
        {
            let target_y = cur_y + line_height * 1.5;
            index_for_segment_mouse_position(
                &self.core.content,
                self.layouts_slice(),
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

    fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.core.line_bounds_at(self.core.cursor_offset()).start;
        self.select_to(start, cx);
    }

    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        let end = self.core.line_bounds_at(self.core.cursor_offset()).end;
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
            let line_start = self.core.content[..cursor]
                .rfind('\n')
                .map_or(0, |idx| idx + 1);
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
            let line_end = self.core.line_bounds_at(cursor).end;
            let target = if line_end > cursor {
                line_end
            } else {
                self.core.next_boundary(cursor)
            };
            self.select_to(target, cx);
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
        if let Some(item) = cx.read_clipboard(gpui::ClipboardKind::Standard)
            && let Some(text) = item.text()
        {
            let normalized = normalize_line_endings(&text);
            self.replace_text_in_range(None, &normalized, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            let text = self.core.content[self.core.selected_range.clone()].to_string();
            if !text.is_empty() {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(text),
                );
            }
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.core.selected_range.is_empty() {
            let text = self.core.content[self.core.selected_range.clone()].to_string();
            if !text.is_empty() {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(text),
                );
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
    shape_cache: TextSegmentLayoutCache,
}

impl Element for PlainTextElement {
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
        let theme = TextInputTheme::global(cx);
        let input = self.input.read(cx);
        let seg_range = 0..input.core.content.len();
        let show_placeholder = input.core.content.is_empty();
        let layout_id = request_text_segment_layout_with_cache(
            &input.core.content,
            &input.core.placeholder,
            input.core.content_revision(),
            input.core.placeholder_revision(),
            &seg_range,
            show_placeholder,
            input.core.marked_range.as_ref(),
            &theme,
            &self.shape_cache,
            window,
        );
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
        let theme = TextInputTheme::global(cx);
        let prepaint = {
            let input = self.input.read(cx);
            let seg_range = 0..input.core.content.len();
            let show_placeholder = input.core.content.is_empty();
            prepaint_text_segment(
                &input.core.content,
                &input.core.placeholder,
                input.core.content_revision(),
                input.core.placeholder_revision(),
                &seg_range,
                show_placeholder,
                input.core.marked_range.as_ref(),
                &input.core.selected_range,
                input.core.cursor_offset(),
                bounds,
                &theme,
                &self.shape_cache,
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
        let caret_visible = paint_text_segment(
            &self.input,
            &focus_handle,
            cursor_visible,
            true,
            bounds,
            prepaint,
            window,
            cx,
        );
        if let Some(caret_in_mask) = caret_visible
            && window.is_window_active()
            && focus_handle.is_focused(window)
        {
            let (was_visible, has_task) = {
                let inp = self.input.read(cx);
                let was_visible = inp.blink.is_visible();
                inp.blink.set_visible(caret_in_mask);
                (was_visible, inp.blink.is_active())
            };
            if caret_in_mask {
                if !was_visible || !has_task {
                    self.input.update(cx, |inp, cx| {
                        resume_caret_blink(
                            &mut inp.blink,
                            &inp.focus_handle,
                            &mut inp.core,
                            window,
                            cx,
                            |this| (&mut this.core, &mut this.blink),
                        );
                    });
                }
            } else if has_task {
                self.input.update(cx, |inp, _| {
                    inp.blink.sync_activity_epoch(inp.core.activity_epoch());
                    if inp.blink.pause() {
                        inp.core.cursor_visible = true;
                    }
                });
            }
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_caret_blink(
            &mut self.blink,
            &self.focus_handle,
            &mut self.core,
            window,
            cx,
            |this| (&mut this.core, &mut this.blink),
        );
        let top_pad = if self.top_padding.is_finite() {
            self.top_padding
        } else if self.compact {
            1.
        } else {
            6.
        };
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
            .pt(px(top_pad))
            .pb(px(if self.compact { 1. } else { 6. }))
            .px(px(if self.compact { 2. } else { 6. }))
            .text_size(crate::rem_px(if self.compact { 12. } else { 13.5 }))
            .line_height(crate::rem_px(if self.compact { 18. } else { 20. }))
            .child(PlainTextElement {
                input: cx.entity().clone(),
                shape_cache: self.shape_cache.clone(),
            })
    }
}

#[cfg(test)]
mod blink_tests {
    use gpui::{Bounds, point, px, size};

    use super::CaretBlinkState;
    use super::element::bounds_intersect_mask;

    #[test]
    fn bounds_intersect_mask_rejects_empty_inverted_and_non_finite_masks() {
        let caret = Bounds::new(point(px(10.0), px(10.0)), size(px(2.0), px(16.0)));
        let valid_mask = Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(100.0)));
        assert!(bounds_intersect_mask(caret, valid_mask));

        // 0x0 mask at or around the caret must return false.
        let empty_mask = Bounds::new(point(px(10.0), px(10.0)), size(px(0.0), px(0.0)));
        assert!(!bounds_intersect_mask(caret, empty_mask));
        assert!(!bounds_intersect_mask(
            caret,
            Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(0.0))),
        ));
        assert!(!bounds_intersect_mask(
            caret,
            Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(100.0))),
        ));

        // Negative/inverted mask or caret dimensions must return false.
        assert!(!bounds_intersect_mask(
            caret,
            Bounds::new(point(px(20.0), px(20.0)), size(px(-50.0), px(50.0))),
        ));
        assert!(!bounds_intersect_mask(
            Bounds::new(point(px(10.0), px(10.0)), size(px(0.0), px(16.0))),
            valid_mask,
        ));
        assert!(!bounds_intersect_mask(
            Bounds::new(point(px(10.0), px(10.0)), size(px(2.0), px(-4.0))),
            valid_mask,
        ));

        // Non-finite coordinates/sizes must return false.
        assert!(!bounds_intersect_mask(
            Bounds::new(point(px(f32::NAN), px(10.0)), size(px(2.0), px(16.0))),
            valid_mask,
        ));
        assert!(!bounds_intersect_mask(
            caret,
            Bounds::new(point(px(0.0), px(0.0)), size(px(f32::INFINITY), px(100.0))),
        ));

        // Touching edges without overlap must return false.
        let disjoint_mask = Bounds::new(point(px(12.0), px(10.0)), size(px(100.0), px(100.0)));
        assert!(!bounds_intersect_mask(caret, disjoint_mask));
    }

    #[test]
    fn caret_blink_state_suppresses_offscreen_respawn_until_activity_or_visible() {
        let mut blink = CaretBlinkState::default();
        assert!(blink.is_visible());
        assert!(!blink.is_active());
        assert!(blink.should_spawn_on_render(0));
        assert!(format!("{blink:?}").contains("CaretBlinkState"));

        // Paint observes caret clipped offscreen -> subsequent redraws with same epoch do not thrash.
        blink.sync_activity_epoch(3);
        blink.set_visible(false);
        assert!(!blink.is_visible());
        assert!(!blink.pause());
        assert!(!blink.should_spawn_on_render(3));
        assert!(!blink.should_spawn_on_render(3));

        // Cursor/text activity advances epoch -> next render is allowed to spawn again.
        assert!(blink.should_spawn_on_render(4));
        assert!(blink.is_visible());

        // Scrolling back onscreen also re-enables blinking without epoch changes.
        blink.sync_activity_epoch(4);
        blink.set_visible(false);
        assert!(!blink.should_spawn_on_render(4));
        blink.set_visible(true);
        assert!(blink.is_visible());
        assert!(blink.should_spawn_on_render(4));
    }

    #[gpui::test]
    fn delete_to_line_start_clears_line_joins_previous_and_supports_undo(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{DeleteToLineStart, TextInput, Undo, bind_keys};
        use gpui::Focusable as _;

        cx.update(bind_keys);
        let (input, mut cx) = cx.add_window_view(|_, cx| TextInput::new("Search", cx));
        let cx = &mut cx;
        cx.update(|window, cx| {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            input.update(cx, |inp, cx| inp.set_value("first line\nsecond line", cx));
            window.draw(cx).clear(cx);
        });

        // Deletes current line up to '\n', leaving "first line\n".
        input.update_in(cx, |inp, window, cx| {
            inp.delete_to_line_start(&DeleteToLineStart, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "first line\n"
        );

        // At col 0 of line 2, deletes the preceding '\n'.
        input.update_in(cx, |inp, window, cx| {
            inp.delete_to_line_start(&DeleteToLineStart, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "first line"
        );

        // Undo restores the newline and second line.
        input.update_in(cx, |inp, window, cx| {
            inp.undo(&Undo, window, cx);
            inp.undo(&Undo, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "first line\nsecond line"
        );

        #[cfg(target_os = "macos")]
        {
            cx.simulate_keystrokes("cmd-backspace");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.value().to_string()),
                "first line\n"
            );
            cx.simulate_keystrokes("cmd-backspace");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.value().to_string()),
                "first line"
            );
            cx.simulate_keystrokes("cmd-backspace");
            assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "");
        }
    }

    #[gpui::test]
    fn move_and_select_line_bounds_respect_newlines_and_cmd_arrows(cx: &mut gpui::TestAppContext) {
        use super::{
            MoveToLineEnd, MoveToLineStart, SelectToLineEnd, SelectToLineStart, TextInput,
            bind_keys,
        };
        use gpui::Focusable as _;

        cx.update(bind_keys);
        let (input, mut cx) = cx.add_window_view(|_, cx| TextInput::new("Search", cx));
        let cx = &mut cx;
        let text = "первая строка\nвторая строка";
        let line2_start = "первая строка\n".len();
        let mid = line2_start + "вторая ".len();

        cx.update(|window, cx| {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            input.update(cx, |inp, cx| {
                inp.set_value(text, cx);
                inp.move_to(mid, cx);
            });
            window.draw(cx).clear(cx);
        });

        input.update_in(cx, |inp, window, cx| {
            inp.move_to_line_start(&MoveToLineStart, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            line2_start..line2_start
        );

        // Calling MoveToLineStart again at col 0 of line 2 stays on line 2.
        input.update_in(cx, |inp, window, cx| {
            inp.move_to_line_start(&MoveToLineStart, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            line2_start..line2_start
        );

        input.update_in(cx, |inp, window, cx| {
            inp.move_to_line_end(&MoveToLineEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            text.len()..text.len()
        );

        input.update_in(cx, |inp, window, cx| {
            inp.select_to_line_start(&SelectToLineStart, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            line2_start..text.len()
        );

        input.update_in(cx, |inp, window, cx| {
            inp.move_to(line2_start, cx);
            inp.select_to_line_end(&SelectToLineEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            line2_start..text.len()
        );

        // Line 1 end stops before '\n'.
        input.update_in(cx, |inp, window, cx| {
            inp.move_to(0, cx);
            inp.move_to_line_end(&MoveToLineEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            "первая строка".len().."первая строка".len()
        );

        #[cfg(target_os = "macos")]
        {
            input.update_in(cx, |inp, _, cx| {
                inp.move_to(mid, cx);
            });
            cx.simulate_keystrokes("cmd-left");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line2_start..line2_start
            );
            cx.simulate_keystrokes("cmd-right");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                text.len()..text.len()
            );
            cx.simulate_keystrokes("cmd-shift-left");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line2_start..text.len()
            );
            cx.simulate_keystrokes("cmd-left cmd-shift-right");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line2_start..text.len()
            );
        }
    }

    #[gpui::test]
    fn doc_edges_vertical_select_delete_to_line_end_and_emacs_bindings(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{
            DeleteToLineEnd, MoveToDocEnd, MoveToDocStart, SelectDown, SelectToDocEnd,
            SelectToDocStart, SelectUp, TextInput, Undo, bind_keys,
        };
        use gpui::Focusable as _;

        cx.update(bind_keys);
        let (input, mut cx) = cx.add_window_view(|_, cx| TextInput::new("Search", cx));
        let cx = &mut cx;
        let text = "line one\nline two\nline three";
        let line2_start = "line one\n".len();
        let line2_end = line2_start + "line two".len();

        cx.update(|window, cx| {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            input.update(cx, |inp, cx| {
                inp.set_value(text, cx);
                inp.move_to(line2_start + 5, cx);
            });
            window.draw(cx).clear(cx);
        });

        // Doc edge move & select actions + Shift+Home / Shift+End.
        input.update_in(cx, |inp, window, cx| {
            inp.move_to_doc_start(&MoveToDocStart, window, cx);
        });
        assert_eq!(input.read_with(cx, |inp, _| inp.selected_range()), 0..0);
        input.update_in(cx, |inp, window, cx| {
            inp.move_to_doc_end(&MoveToDocEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            text.len()..text.len()
        );
        input.update_in(cx, |inp, window, cx| {
            inp.move_to(line2_start, cx);
            inp.select_to_doc_start(&SelectToDocStart, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            0..line2_start
        );
        input.update_in(cx, |inp, window, cx| {
            inp.move_to(line2_end, cx);
            inp.select_to_doc_end(&SelectToDocEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            line2_end..text.len()
        );

        cx.simulate_keystrokes("shift-home");
        assert!(input.read_with(cx, |inp, _| inp.selected_range().start == 0));
        input.update_in(cx, |inp, _, cx| inp.move_to(line2_start, cx));
        cx.simulate_keystrokes("shift-end");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.selected_range()),
            line2_start..text.len()
        );

        // SelectUp / SelectDown.
        input.update_in(cx, |inp, window, cx| {
            inp.move_to(line2_start, cx);
            inp.select_up(&SelectUp, window, cx);
        });
        assert!(input.read_with(cx, |inp, _| inp.selected_range().start < line2_start));
        input.update_in(cx, |inp, window, cx| {
            inp.move_to(line2_start, cx);
            inp.select_down(&SelectDown, window, cx);
        });
        assert!(input.read_with(cx, |inp, _| inp.selected_range().end > line2_end));

        // DeleteToLineEnd deletes to '\n', then joins next line, and supports undo.
        input.update_in(cx, |inp, window, cx| {
            inp.set_value("alpha beta\ngamma", cx);
            inp.move_to(5, cx);
            inp.delete_to_line_end(&DeleteToLineEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "alpha\ngamma"
        );
        input.update_in(cx, |inp, window, cx| {
            inp.delete_to_line_end(&DeleteToLineEnd, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "alphagamma"
        );
        input.update_in(cx, |inp, window, cx| {
            inp.undo(&Undo, window, cx);
            inp.undo(&Undo, window, cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "alpha beta\ngamma"
        );

        #[cfg(target_os = "macos")]
        {
            input.update_in(cx, |inp, _, cx| {
                inp.set_value(text, cx);
                inp.move_to(line2_start + 5, cx);
            });
            cx.simulate_keystrokes("cmd-up");
            assert_eq!(input.read_with(cx, |inp, _| inp.selected_range()), 0..0);
            cx.simulate_keystrokes("cmd-down");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                text.len()..text.len()
            );
            cx.simulate_keystrokes("cmd-shift-up");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                0..text.len()
            );
            cx.simulate_keystrokes("cmd-up cmd-shift-down");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                0..text.len()
            );

            // Shift+Up / Shift+Down.
            input.update_in(cx, |inp, _, cx| inp.move_to(line2_start, cx));
            cx.simulate_keystrokes("shift-up");
            assert!(input.read_with(cx, |inp, _| inp.selected_range().start < line2_start));
            input.update_in(cx, |inp, _, cx| inp.move_to(line2_start, cx));
            cx.simulate_keystrokes("shift-down");
            assert!(input.read_with(cx, |inp, _| inp.selected_range().end > line2_end));

            // Emacs shortcuts: Ctrl+A/E/B/F/P/N/H/D/W/K/U + Cmd+Delete.
            input.update_in(cx, |inp, _, cx| {
                inp.set_value(text, cx);
                inp.move_to(line2_start + 4, cx);
            });
            cx.simulate_keystrokes("ctrl-a");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line2_start..line2_start
            );
            cx.simulate_keystrokes("ctrl-e");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line2_end..line2_end
            );
            cx.simulate_keystrokes("ctrl-b");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                (line2_end - 1)..(line2_end - 1)
            );
            cx.simulate_keystrokes("ctrl-f");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line2_end..line2_end
            );
            cx.simulate_keystrokes("ctrl-p");
            let line1_end = "line one".len();
            assert_eq!(
                input.read_with(cx, |inp, _| inp.selected_range()),
                line1_end..line1_end
            );
            cx.simulate_keystrokes("ctrl-n");
            assert!(input.read_with(cx, |inp, _| {
                let off = inp.selected_range().start;
                off >= line2_start && off <= line2_end
            }));

            input.update_in(cx, |inp, _, cx| {
                inp.set_value("ab cd ef\ngh", cx);
                inp.move_to(2, cx);
            });
            cx.simulate_keystrokes("ctrl-d");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.value().to_string()),
                "abcd ef\ngh"
            );
            cx.simulate_keystrokes("ctrl-h");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.value().to_string()),
                "acd ef\ngh"
            );
            cx.simulate_keystrokes("ctrl-e ctrl-w");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.value().to_string()),
                "acd \ngh"
            );
            cx.simulate_keystrokes("ctrl-u");
            assert_eq!(
                input.read_with(cx, |inp, _| inp.value().to_string()),
                "\ngh"
            );
            cx.simulate_keystrokes("ctrl-k");
            assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "gh");
            cx.simulate_keystrokes("cmd-delete");
            assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "");
        }
    }
}
