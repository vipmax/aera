use crate::display::{
    CodeLineAnchor, DisplayMap, ExpandDirection, ExpandInfo, InlineQuoteBlock, ResolvedDisplayLine,
};
use crate::element::{HEADER_HEIGHT, MultiBufferElement, ShapeCache, clamp_finite_f64};
use crate::multibuffer::{BufferPoint, EditTransaction, MultiBuffer};
use crate::search::{
    SearchCommand, SearchMatch, SearchMoveUnit, SearchResults, SearchState,
    find_case_insensitive_ascii_or_utf8, parse_search_command,
};
use crate::theme::MultiBufferTheme;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, EventEmitter, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, TextAlign, TextRun, Window, actions, canvas, div, fill,
    font, point, prelude::*, px, size,
};
use std::cell::RefCell;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

actions!(
    multi_buffer,
    [
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Save,
        Backspace,
        Delete,
        DeleteWordBackward,
        DeleteWordForward,
        DeleteToLineStart,
        InsertNewline,
        InsertTab,
        SelectAll,
        ClearSelection,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        MoveToPrevWord,
        MoveToNextWord,
        SelectToPrevWord,
        SelectToNextWord,
        MoveToLineStart,
        MoveToLineEnd,
        SelectToLineStart,
        SelectToLineEnd,
        Find,
        FindNext,
        FindPrev,
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-f", Find, Some("MultiBuffer")),
        KeyBinding::new("cmd-g", FindNext, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-g", FindPrev, Some("MultiBuffer")),
        KeyBinding::new("cmd-g", FindNext, Some("MultiBufferSearch")),
        KeyBinding::new("cmd-shift-g", FindPrev, Some("MultiBufferSearch")),
        KeyBinding::new("cmd-c", Copy, Some("MultiBuffer")),
        KeyBinding::new("cmd-x", Cut, Some("MultiBuffer")),
        KeyBinding::new("cmd-v", Paste, Some("MultiBuffer")),
        KeyBinding::new("cmd-z", Undo, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-z", Redo, Some("MultiBuffer")),
        KeyBinding::new("cmd-s", Save, Some("MultiBuffer")),
        KeyBinding::new("backspace", Backspace, Some("MultiBuffer")),
        KeyBinding::new("delete", Delete, Some("MultiBuffer")),
        KeyBinding::new("alt-backspace", DeleteWordBackward, Some("MultiBuffer")),
        KeyBinding::new("alt-delete", DeleteWordForward, Some("MultiBuffer")),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, Some("MultiBuffer")),
        KeyBinding::new("enter", InsertNewline, Some("MultiBuffer")),
        KeyBinding::new("tab", InsertTab, Some("MultiBuffer")),
        KeyBinding::new("cmd-a", SelectAll, Some("MultiBuffer")),
        KeyBinding::new("escape", ClearSelection, Some("MultiBuffer")),
        KeyBinding::new("left", MoveLeft, Some("MultiBuffer")),
        KeyBinding::new("right", MoveRight, Some("MultiBuffer")),
        KeyBinding::new("up", MoveUp, Some("MultiBuffer")),
        KeyBinding::new("down", MoveDown, Some("MultiBuffer")),
        KeyBinding::new("shift-left", SelectLeft, Some("MultiBuffer")),
        KeyBinding::new("shift-right", SelectRight, Some("MultiBuffer")),
        KeyBinding::new("shift-up", SelectUp, Some("MultiBuffer")),
        KeyBinding::new("shift-down", SelectDown, Some("MultiBuffer")),
        KeyBinding::new("alt-left", MoveToPrevWord, Some("MultiBuffer")),
        KeyBinding::new("alt-right", MoveToNextWord, Some("MultiBuffer")),
        KeyBinding::new("alt-shift-left", SelectToPrevWord, Some("MultiBuffer")),
        KeyBinding::new("alt-shift-right", SelectToNextWord, Some("MultiBuffer")),
        KeyBinding::new("home", MoveToLineStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-left", MoveToLineStart, Some("MultiBuffer")),
        KeyBinding::new("end", MoveToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("cmd-right", MoveToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("shift-home", SelectToLineStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-left", SelectToLineStart, Some("MultiBuffer")),
        KeyBinding::new("shift-end", SelectToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-right", SelectToLineEnd, Some("MultiBuffer")),
    ]);
}

/// Returns `true` if `path` has a recognized Markdown file extension.
pub fn is_markdown_file(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("md")
            || ext.eq_ignore_ascii_case("markdown")
            || ext.eq_ignore_ascii_case("mdx")
    })
}

/// A 2D cursor/anchor position in display-line coordinates.
///
/// `row` is the index in [`DisplayMap`] (pointing to a `Code` line),
/// and `col` is a UTF-8 byte offset within that line's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DisplayPoint {
    pub row: usize,
    pub col: usize,
}

impl DisplayPoint {
    pub const fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

/// A selection (or caret when `anchor == head`) in [`MultiBufferView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: DisplayPoint,
    pub head: DisplayPoint,
}

impl Selection {
    pub const fn caret(point: DisplayPoint) -> Self {
        Self {
            anchor: point,
            head: point,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn range(&self) -> (DisplayPoint, DisplayPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Char,
    Word {
        base_start: DisplayPoint,
        base_end: DisplayPoint,
    },
    Line {
        base_row: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteHighlightRange {
    pub block_id: u64,
    pub start_excerpt_index: usize,
    pub start_code_offset: usize,
    pub start_col: usize,
    pub end_excerpt_index: usize,
    pub end_code_offset: usize,
    pub end_col: usize,
}

pub type RenderInlineQuoteFn = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Custom painter for rendering a file icon inside a multi-buffer header.
///
/// Arguments: `(file_path, bounds, alpha, default_color, fade_bg, window, cx)`.
pub type PaintFileIconFn = Arc<
    dyn Fn(&str, Bounds<gpui::Pixels>, f32, gpui::Rgba, Option<gpui::Rgba>, &mut Window, &mut App)
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct InlineQuoteSlot {
    pub block: InlineQuoteBlock,
    pub highlight: QuoteHighlightRange,
    pub render: RenderInlineQuoteFn,
}

impl std::fmt::Debug for InlineQuoteSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineQuoteSlot")
            .field("block", &self.block)
            .field("highlight", &self.highlight)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemappedInlineQuoteSlot {
    pub block_id: u64,
    pub start_excerpt_index: usize,
    pub start_code_offset: usize,
    pub start_col: usize,
    pub end_excerpt_index: usize,
    pub end_code_offset: usize,
    pub end_col: usize,
    pub start_lineno: Option<usize>,
    pub end_lineno: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MultiBufferEvent {
    CloseFileRequested(String),
    PreviewMarkdownRequested(String),
    InlineQuoteRequested {
        start_excerpt_index: usize,
        start_code_offset: usize,
        start_col: usize,
        end_excerpt_index: usize,
        end_code_offset: usize,
        end_col: usize,
        file_path: String,
        end_file_path: Option<String>,
        language: &'static str,
        start_lineno: Option<usize>,
        end_lineno: Option<usize>,
        selected_text: String,
        context_text: String,
        initial_char: String,
    },
    InlineQuoteSlotsRemoved(Vec<u64>),
    InlineQuoteSlotsRemapped(Vec<RemappedInlineQuoteSlot>),
    Edited {
        dirty_files: Vec<String>,
        edited_paths: Vec<String>,
    },
    ExcerptExpanded,
    SaveRequested,
}

impl EventEmitter<MultiBufferEvent> for MultiBufferView {}

pub struct MultiBufferView {
    pub focus_handle: FocusHandle,
    pub search_focus_handle: FocusHandle,
    pub display_map: Arc<DisplayMap>,
    pub theme: Arc<MultiBufferTheme>,
    pub current_scroll_x: f64,
    pub target_scroll_x: f64,
    pub current_scroll_y: f64,
    pub target_scroll_y: f64,
    pub max_code_width: f64,
    pub last_viewport_height: f64,
    pub cache: Rc<RefCell<ShapeCache>>,
    pub last_event_time: Option<Instant>,
    pub last_frame_time: Option<Instant>,
    pub locked_scroll_axis: Option<ScrollAxis>,
    pub is_dragging_scrollbar: bool,
    pub is_hovering_scrollbar: bool,
    pub scrollbar_drag_offset_y: f64,
    pub last_scroll_activity: Option<Instant>,
    pub last_scroll_x_activity: Option<Instant>,
    pub hovered_close_file: Option<String>,
    pub hovered_preview_file: Option<String>,
    pub hovered_expand_line: Option<usize>,

    pub selection: Option<Selection>,
    pub is_selecting: bool,
    pub selection_mode: SelectionMode,
    pub goal_char_col: Option<usize>,
    pub cursor_visible: bool,
    last_cursor_activity: Instant,
    _blink_task: gpui::Task<()>,

    pub search: SearchState,

    pub is_editable: bool,
    pub inline_quote_enabled: bool,
    pub inline_quote_slots: Vec<InlineQuoteSlot>,
    pub pending_inline_focus: Option<FocusHandle>,
    pub file_icon_painter: Option<PaintFileIconFn>,
}

impl std::fmt::Debug for MultiBufferView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiBufferView")
            .field("current_scroll_y", &self.current_scroll_y)
            .field("target_scroll_y", &self.target_scroll_y)
            .field(
                "total_display_lines",
                &self.display_map.total_display_lines(),
            )
            .field("selection", &self.selection)
            .finish_non_exhaustive()
    }
}

impl Focusable for MultiBufferView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MultiBufferView {
    pub fn new(
        display_map: Arc<DisplayMap>,
        theme: Arc<MultiBufferTheme>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _blink_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let alive = this
                    .update(cx, |view, cx| {
                        if view.selection.is_none() && !view.search.open {
                            return;
                        }
                        if view.last_cursor_activity.elapsed() >= Duration::from_millis(500) {
                            view.cursor_visible = !view.cursor_visible;
                            cx.notify();
                        } else if !view.cursor_visible {
                            view.cursor_visible = true;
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
            search_focus_handle: cx.focus_handle(),
            display_map,
            theme,
            current_scroll_x: 0.0,
            target_scroll_x: 0.0,
            current_scroll_y: 0.0,
            target_scroll_y: 0.0,
            max_code_width: 0.0,
            last_viewport_height: 0.0,
            cache: Rc::new(RefCell::new(ShapeCache::new())),
            last_event_time: None,
            last_frame_time: None,
            locked_scroll_axis: None,
            is_dragging_scrollbar: false,
            is_hovering_scrollbar: false,
            scrollbar_drag_offset_y: 0.0,
            last_scroll_activity: None,
            last_scroll_x_activity: None,
            hovered_close_file: None,
            hovered_preview_file: None,
            hovered_expand_line: None,
            selection: None,
            is_selecting: false,
            selection_mode: SelectionMode::Char,
            goal_char_col: None,
            cursor_visible: true,
            last_cursor_activity: Instant::now(),
            _blink_task,
            search: SearchState::default(),
            is_editable: false,
            inline_quote_enabled: false,
            inline_quote_slots: Vec::new(),
            pending_inline_focus: None,
            file_icon_painter: None,
        }
    }

    pub fn reset_cursor_blink(&mut self) {
        self.cursor_visible = true;
        self.last_cursor_activity = Instant::now();
    }

    pub fn with_editable(mut self, editable: bool) -> Self {
        self.is_editable = editable;
        self
    }

    pub fn set_editable(&mut self, editable: bool, cx: &mut Context<Self>) {
        if self.is_editable != editable {
            self.is_editable = editable;
            cx.notify();
        }
    }

    pub fn is_editing_enabled(&self) -> bool {
        self.is_editable
    }

    pub fn with_inline_quote_enabled(mut self, enabled: bool) -> Self {
        self.inline_quote_enabled = enabled;
        self
    }

    pub fn with_file_icon_painter(mut self, painter: Option<PaintFileIconFn>) -> Self {
        self.file_icon_painter = painter;
        self
    }

    pub fn set_file_icon_painter(
        &mut self,
        painter: Option<PaintFileIconFn>,
        cx: &mut Context<Self>,
    ) {
        self.file_icon_painter = painter;
        cx.notify();
    }

    pub fn set_pending_inline_focus(&mut self, focus: FocusHandle, cx: &mut Context<Self>) {
        self.pending_inline_focus = Some(focus);
        cx.notify();
    }

    pub fn set_inline_quote_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.inline_quote_enabled != enabled {
            self.inline_quote_enabled = enabled;
            cx.notify();
        }
    }

    pub fn inline_quote_total_lines(&self) -> usize {
        self.inline_quote_slots
            .iter()
            .map(|s| s.block.height_in_lines.max(1))
            .sum()
    }

    pub fn inline_quote_slot_height(&self, block_id: u64) -> Option<usize> {
        self.inline_quote_slots
            .iter()
            .find(|s| s.block.id == block_id)
            .map(|s| s.block.height_in_lines.max(1))
    }

    pub fn find_inline_quote_slot(
        &self,
        start_excerpt_index: usize,
        start_code_offset: usize,
        start_col: usize,
        end_excerpt_index: usize,
        end_code_offset: usize,
        end_col: usize,
    ) -> Option<u64> {
        self.inline_quote_slots
            .iter()
            .find(|s| {
                s.highlight.start_excerpt_index == start_excerpt_index
                    && s.highlight.start_code_offset == start_code_offset
                    && s.highlight.start_col == start_col
                    && s.highlight.end_excerpt_index == end_excerpt_index
                    && s.highlight.end_code_offset == end_code_offset
                    && s.highlight.end_col == end_col
            })
            .map(|s| s.block.id)
    }

    pub fn insert_inline_quote_slot(&mut self, slot: InlineQuoteSlot, cx: &mut Context<Self>) {
        let block_id = slot.block.id;
        self.selection = None;
        self.is_selecting = false;
        self.goal_char_col = None;
        if let Some(existing) = self
            .inline_quote_slots
            .iter_mut()
            .find(|s| s.block.id == block_id)
        {
            *existing = slot;
        } else {
            self.inline_quote_slots.push(slot);
        }
        self.rebuild_display_map_for_inline_blocks();
        if let Some(range) = self.display_map.inline_block_display_range(block_id) {
            self.ensure_display_line_visible(range.end.saturating_sub(1));
        }
        cx.notify();
    }

    pub fn set_inline_quote_height(
        &mut self,
        block_id: u64,
        height_in_lines: usize,
        cx: &mut Context<Self>,
    ) {
        let clamped = height_in_lines.max(1);
        let Some(slot) = self
            .inline_quote_slots
            .iter_mut()
            .find(|s| s.block.id == block_id)
        else {
            return;
        };
        if slot.block.height_in_lines == clamped {
            return;
        }
        let grew = clamped > slot.block.height_in_lines;
        slot.block.height_in_lines = clamped;
        self.rebuild_display_map_for_inline_blocks();
        if grew && let Some(range) = self.display_map.inline_block_display_range(block_id) {
            self.ensure_display_line_visible(range.end.saturating_sub(1));
        }
        cx.notify();
    }

    pub fn remove_inline_quote_slot(&mut self, block_id: u64, cx: &mut Context<Self>) {
        let before = self.inline_quote_slots.len();
        self.inline_quote_slots.retain(|s| s.block.id != block_id);
        if self.inline_quote_slots.len() != before {
            self.rebuild_display_map_for_inline_blocks();
            cx.notify();
        }
    }

    pub fn clear_inline_quote_slots(&mut self, cx: &mut Context<Self>) {
        if self.inline_quote_slots.is_empty() {
            return;
        }
        self.inline_quote_slots.clear();
        self.rebuild_display_map_for_inline_blocks();
        cx.notify();
    }

    fn rebuild_display_map_for_inline_blocks(&mut self) {
        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = Arc::new(self.display_map.with_inline_blocks(blocks));
        self.cache.borrow_mut().clear();
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
    }

    pub fn ensure_display_line_visible(&mut self, row: usize) {
        if self.last_viewport_height <= 0.0 {
            return;
        }
        let line_h = f64::from(self.theme.line_height);
        let total_h = self
            .display_map
            .total_height(self.theme.line_height, HEADER_HEIGHT)
            .max(1.0);
        let max_scroll = (total_h - self.last_viewport_height).max(0.0);
        let row_top = self
            .display_map
            .y_for_line(row, self.theme.line_height, HEADER_HEIGHT);
        let row_bottom = row_top + line_h;
        let top_clearance = if row > 0 && self.display_map.show_headers {
            f64::from(HEADER_HEIGHT)
        } else {
            0.0
        };
        let mut next_scroll = self.current_scroll_y;
        if row_top < next_scroll + top_clearance {
            next_scroll = (row_top - top_clearance).max(0.0);
        } else if row_bottom > next_scroll + self.last_viewport_height {
            next_scroll = (row_bottom - self.last_viewport_height).min(max_scroll);
        }
        if (next_scroll - self.current_scroll_y).abs() > 0.5 {
            self.current_scroll_y = next_scroll;
            self.target_scroll_y = next_scroll;
            self.last_frame_time = None;
            self.last_scroll_activity = Some(Instant::now());
        }
    }

    pub fn set_display_map(&mut self, display_map: Arc<DisplayMap>, cx: &mut Context<Self>) {
        let mut pruned_ids = Vec::new();
        let mut remapped = Vec::new();
        if !self.inline_quote_slots.is_empty() {
            let old_slots = std::mem::take(&mut self.inline_quote_slots);
            let mut preserved = Vec::with_capacity(old_slots.len());
            for mut slot in old_slots {
                let start = Self::remap_code_anchor(
                    &self.display_map,
                    &display_map,
                    slot.highlight.start_excerpt_index,
                    slot.highlight.start_code_offset,
                );
                let end = Self::remap_code_anchor(
                    &self.display_map,
                    &display_map,
                    slot.highlight.end_excerpt_index,
                    slot.highlight.end_code_offset,
                );
                let anchor = Self::remap_code_anchor(
                    &self.display_map,
                    &display_map,
                    slot.block.excerpt_index,
                    slot.block.after_code_offset,
                );
                if let (
                    Some((s_ex, s_off, s_len)),
                    Some((e_ex, e_off, e_len)),
                    Some((b_ex, b_off, _)),
                ) = (start, end, anchor)
                {
                    slot.highlight.start_excerpt_index = s_ex;
                    slot.highlight.start_code_offset = s_off;
                    slot.highlight.start_col = slot.highlight.start_col.min(s_len);
                    slot.highlight.end_excerpt_index = e_ex;
                    slot.highlight.end_code_offset = e_off;
                    slot.highlight.end_col = slot.highlight.end_col.min(e_len);
                    slot.block.excerpt_index = b_ex;
                    slot.block.after_code_offset = b_off;
                    remapped.push(RemappedInlineQuoteSlot {
                        block_id: slot.block.id,
                        start_excerpt_index: s_ex,
                        start_code_offset: s_off,
                        start_col: slot.highlight.start_col,
                        end_excerpt_index: e_ex,
                        end_code_offset: e_off,
                        end_col: slot.highlight.end_col,
                        start_lineno: display_map.line_number_for_code_anchor(s_ex, s_off),
                        end_lineno: display_map.line_number_for_code_anchor(e_ex, e_off),
                    });
                    preserved.push(slot);
                } else {
                    pruned_ids.push(slot.block.id);
                }
            }
            self.inline_quote_slots = preserved;
        }
        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = if blocks.is_empty() {
            display_map
        } else {
            Arc::new(display_map.with_inline_blocks(blocks))
        };
        self.cache.borrow_mut().clear();
        self.current_scroll_x = 0.0;
        self.target_scroll_x = 0.0;
        self.max_code_width = 0.0;
        self.hovered_close_file = None;
        self.hovered_preview_file = None;
        self.hovered_expand_line = None;
        self.selection = None;
        self.is_selecting = false;
        self.goal_char_col = None;
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        if !pruned_ids.is_empty() {
            cx.emit(MultiBufferEvent::InlineQuoteSlotsRemoved(pruned_ids));
        }
        if !remapped.is_empty() {
            cx.emit(MultiBufferEvent::InlineQuoteSlotsRemapped(remapped));
        }
        cx.notify();
    }

    fn remap_code_anchor(
        old_dm: &DisplayMap,
        new_dm: &DisplayMap,
        old_ex_idx: usize,
        old_off: usize,
    ) -> Option<(usize, usize, usize)> {
        let old_excerpt = old_dm.multi_buffer.excerpts.get(old_ex_idx)?;
        let old_file = old_excerpt.file_path.clone();
        let old_text = old_dm.code_text_for_anchor(old_ex_idx, old_off);

        let candidates: Vec<usize> = new_dm
            .multi_buffer
            .excerpts
            .iter()
            .enumerate()
            .filter_map(|(idx, ex)| {
                (ex.file_path == old_file && new_dm.excerpt_code_line_count(idx) > 0).then_some(idx)
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }

        if let Some(target_text) = old_text {
            if candidates.contains(&old_ex_idx)
                && new_dm.code_text_for_anchor(old_ex_idx, old_off) == Some(target_text)
            {
                return Some((old_ex_idx, old_off, target_text.len()));
            }
            for &ex_idx in &candidates {
                if new_dm.code_text_for_anchor(ex_idx, old_off) == Some(target_text) {
                    return Some((ex_idx, old_off, target_text.len()));
                }
            }
            if !target_text.trim().is_empty() {
                let mut best: Option<(usize, usize, usize)> = None;
                for &ex_idx in &candidates {
                    let count = new_dm.excerpt_code_line_count(ex_idx);
                    for off in 0..count {
                        if new_dm.code_text_for_anchor(ex_idx, off) == Some(target_text) {
                            let dist = off.abs_diff(old_off);
                            if best.is_none_or(|(_, _, best_dist)| dist < best_dist) {
                                best = Some((ex_idx, off, dist));
                            }
                        }
                    }
                }
                if let Some((ex_idx, off, _)) = best {
                    return Some((ex_idx, off, target_text.len()));
                }
            }
        }

        let fallback_ex = if candidates.contains(&old_ex_idx) {
            old_ex_idx
        } else {
            candidates[0]
        };
        let count = new_dm.excerpt_code_line_count(fallback_ex);
        let clamped_off = old_off.min(count.saturating_sub(1));
        let line_len = new_dm
            .code_text_for_anchor(fallback_ex, clamped_off)
            .map_or(0, str::len);
        Some((fallback_ex, clamped_off, line_len))
    }

    /// Replaces `display_map` while preserving cursor/selection, scroll position, and inline quote slots.
    pub fn update_display_map_preserving_state(
        &mut self,
        display_map: Arc<DisplayMap>,
        cx: &mut Context<Self>,
    ) {
        let old_anchor_buf = self.selection.and_then(|sel| {
            self.display_map
                .display_point_to_buffer(sel.anchor.row, sel.anchor.col)
                .filter(|loc| !loc.is_deleted)
                .map(|loc| {
                    let was_full = self
                        .display_map
                        .multi_buffer
                        .buffer(loc.buffer_id)
                        .is_some_and(|b| b.is_full_file);
                    let code_anchor = self.display_map.code_line_anchor(sel.anchor.row);
                    (
                        loc.buffer_id,
                        loc.point,
                        was_full,
                        code_anchor,
                        sel.anchor.col,
                    )
                })
        });
        let old_head_buf = self.selection.and_then(|sel| {
            self.display_map
                .display_point_to_buffer(sel.head.row, sel.head.col)
                .filter(|loc| !loc.is_deleted)
                .map(|loc| {
                    let was_full = self
                        .display_map
                        .multi_buffer
                        .buffer(loc.buffer_id)
                        .is_some_and(|b| b.is_full_file);
                    let code_anchor = self.display_map.code_line_anchor(sel.head.row);
                    (
                        loc.buffer_id,
                        loc.point,
                        was_full,
                        code_anchor,
                        sel.head.col,
                    )
                })
        });

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = if blocks.is_empty() {
            display_map
        } else {
            Arc::new(display_map.with_inline_blocks(blocks))
        };
        self.cache.borrow_mut().clear();
        self.hovered_expand_line = None;
        if let Some(sel) = self.selection {
            let remap_saved = |saved: Option<(
                crate::multibuffer::BufferId,
                BufferPoint,
                bool,
                Option<CodeLineAnchor>,
                usize,
            )>| {
                let (bid, pt, was_full, code_anchor, col) = saved?;
                let now_full = self
                    .display_map
                    .multi_buffer
                    .buffer(bid)
                    .is_some_and(|b| b.is_full_file);
                if !was_full
                    && now_full
                    && let Some(anchor) = code_anchor
                    && let Some((row, _, _)) = self.display_map.resolve_code_line_anchor(&anchor)
                {
                    let len = self.code_line_text(row).map_or(0, str::len);
                    return Some(DisplayPoint::new(row, col.min(len)));
                }
                self.display_map
                    .buffer_point_to_display(bid, pt)
                    .map(|(r, c)| DisplayPoint::new(r, c))
            };
            let remapped_anchor = remap_saved(old_anchor_buf);
            let remapped_head = remap_saved(old_head_buf);

            self.selection = if let (Some(a), Some(h)) = (remapped_anchor, remapped_head) {
                Some(Selection { anchor: a, head: h })
            } else {
                let anchor_row = self.nearest_code_line(sel.anchor.row, true);
                let head_row = self.nearest_code_line(sel.head.row, true);
                match (anchor_row, head_row) {
                    (Some(ar), Some(hr)) => {
                        let a_text = self.code_line_text(ar).unwrap_or("");
                        let h_text = self.code_line_text(hr).unwrap_or("");
                        Some(Selection {
                            anchor: DisplayPoint::new(
                                ar,
                                clamp_char_boundary(a_text, sel.anchor.col),
                            ),
                            head: DisplayPoint::new(hr, clamp_char_boundary(h_text, sel.head.col)),
                        })
                    }
                    _ => None,
                }
            };
        }
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.notify();
    }

    fn set_display_map_preserving_quotes(
        &mut self,
        display_map: Arc<DisplayMap>,
        cx: &mut Context<Self>,
    ) {
        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = if blocks.is_empty() {
            display_map
        } else {
            Arc::new(display_map.with_inline_blocks(blocks))
        };
        self.cache.borrow_mut().clear();
        self.current_scroll_x = 0.0;
        self.target_scroll_x = 0.0;
        self.max_code_width = 0.0;
        self.hovered_close_file = None;
        self.hovered_preview_file = None;
        self.hovered_expand_line = None;
        self.selection = None;
        self.is_selecting = false;
        self.goal_char_col = None;
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.notify();
    }

    /// Expands an excerpt via clicking a gutter expand button on `line_idx`.
    pub fn expand_from_gutter(
        &mut self,
        line_idx: usize,
        expand_info: ExpandInfo,
        is_up_half: bool,
        full_expand: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if line_idx >= self.display_map.total_display_lines() {
            return false;
        }
        let scroll_anchor = self.display_map.code_line_anchor(line_idx);
        let original_screen_y =
            self.display_map
                .y_for_line(line_idx, self.theme.line_height, HEADER_HEIGHT)
                - self.current_scroll_y;

        self.apply_expand(
            scroll_anchor,
            original_screen_y,
            move |mb| {
                if full_expand {
                    mb.expand_excerpt_all(expand_info.excerpt_index);
                } else {
                    match expand_info.direction {
                        ExpandDirection::Up => {
                            mb.expand_excerpt(expand_info.excerpt_index, 5, 0);
                        }
                        ExpandDirection::Down => {
                            mb.expand_excerpt(expand_info.excerpt_index, 0, 5);
                        }
                        ExpandDirection::UpAndDown => {
                            if is_up_half {
                                mb.expand_excerpt(expand_info.excerpt_index, 5, 0);
                            } else {
                                mb.expand_excerpt(expand_info.excerpt_index, 0, 5);
                            }
                        }
                    }
                }
            },
            cx,
        )
    }

    fn apply_expand(
        &mut self,
        scroll_anchor: Option<CodeLineAnchor>,
        original_screen_y: f64,
        mutate_mb: impl FnOnce(&mut MultiBuffer),
        cx: &mut Context<Self>,
    ) -> bool {
        let saved_anchor = self.selection.and_then(|sel| {
            self.display_map
                .code_line_anchor(sel.anchor.row)
                .map(|code| (code, sel.anchor.col))
        });
        let saved_head = self.selection.and_then(|sel| {
            self.display_map
                .code_line_anchor(sel.head.row)
                .map(|code| (code, sel.head.col))
        });

        struct SavedQuoteAnchors {
            block_anchor: Option<CodeLineAnchor>,
            start_anchor: Option<CodeLineAnchor>,
            end_anchor: Option<CodeLineAnchor>,
        }
        let old_dm = self.display_map.clone();
        let saved_quotes: Vec<SavedQuoteAnchors> = self
            .inline_quote_slots
            .iter()
            .map(|slot| {
                let anchor_for = |ex_idx: usize, off: usize| {
                    old_dm
                        .display_line_for_code_anchor(ex_idx, off)
                        .and_then(|r| old_dm.code_line_anchor(r))
                };
                SavedQuoteAnchors {
                    block_anchor: anchor_for(
                        slot.block.excerpt_index,
                        slot.block.after_code_offset,
                    ),
                    start_anchor: anchor_for(
                        slot.highlight.start_excerpt_index,
                        slot.highlight.start_code_offset,
                    ),
                    end_anchor: anchor_for(
                        slot.highlight.end_excerpt_index,
                        slot.highlight.end_code_offset,
                    ),
                }
            })
            .collect();

        let old_version = self.display_map.multi_buffer.version;
        let mut mb = (*self.display_map.multi_buffer).clone();
        mutate_mb(&mut mb);
        if mb.version == old_version {
            return false;
        }

        let show_headers = self.display_map.show_headers;
        let base_dm = DisplayMap::from_shared_with_options(Arc::new(mb), Vec::new(), show_headers);

        let mut remapped_quotes = Vec::new();
        if !self.inline_quote_slots.is_empty() {
            for (slot, anchors) in self.inline_quote_slots.iter_mut().zip(saved_quotes) {
                let mut changed = false;
                if let Some(ref b_anchor) = anchors.block_anchor
                    && let Some((_, b_ex, b_off)) = base_dm.resolve_code_line_anchor(b_anchor)
                    && (slot.block.excerpt_index != b_ex || slot.block.after_code_offset != b_off)
                {
                    slot.block.excerpt_index = b_ex;
                    slot.block.after_code_offset = b_off;
                    changed = true;
                }
                if let Some(ref s_anchor) = anchors.start_anchor
                    && let Some((_, s_ex, s_off)) = base_dm.resolve_code_line_anchor(s_anchor)
                {
                    let max_col = base_dm
                        .code_text_for_anchor(s_ex, s_off)
                        .map_or(0, str::len);
                    let next_col = slot.highlight.start_col.min(max_col);
                    if slot.highlight.start_excerpt_index != s_ex
                        || slot.highlight.start_code_offset != s_off
                        || slot.highlight.start_col != next_col
                    {
                        slot.highlight.start_excerpt_index = s_ex;
                        slot.highlight.start_code_offset = s_off;
                        slot.highlight.start_col = next_col;
                        changed = true;
                    }
                }
                if let Some(ref e_anchor) = anchors.end_anchor
                    && let Some((_, e_ex, e_off)) = base_dm.resolve_code_line_anchor(e_anchor)
                {
                    let max_col = base_dm
                        .code_text_for_anchor(e_ex, e_off)
                        .map_or(0, str::len);
                    let next_col = slot.highlight.end_col.min(max_col);
                    if slot.highlight.end_excerpt_index != e_ex
                        || slot.highlight.end_code_offset != e_off
                        || slot.highlight.end_col != next_col
                    {
                        slot.highlight.end_excerpt_index = e_ex;
                        slot.highlight.end_code_offset = e_off;
                        slot.highlight.end_col = next_col;
                        changed = true;
                    }
                }
                if changed {
                    remapped_quotes.push(RemappedInlineQuoteSlot {
                        block_id: slot.block.id,
                        start_excerpt_index: slot.highlight.start_excerpt_index,
                        start_code_offset: slot.highlight.start_code_offset,
                        start_col: slot.highlight.start_col,
                        end_excerpt_index: slot.highlight.end_excerpt_index,
                        end_code_offset: slot.highlight.end_code_offset,
                        end_col: slot.highlight.end_col,
                        start_lineno: base_dm.line_number_for_code_anchor(
                            slot.highlight.start_excerpt_index,
                            slot.highlight.start_code_offset,
                        ),
                        end_lineno: base_dm.line_number_for_code_anchor(
                            slot.highlight.end_excerpt_index,
                            slot.highlight.end_code_offset,
                        ),
                    });
                }
            }
        }

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = if blocks.is_empty() {
            Arc::new(base_dm)
        } else {
            Arc::new(base_dm.with_inline_blocks(blocks))
        };
        self.cache.borrow_mut().clear();
        self.hovered_expand_line = None;

        if self.selection.is_some() {
            let resolve_pt = |saved: Option<(CodeLineAnchor, usize)>| {
                let (anchor, col) = saved?;
                let (row, _, _) = self.display_map.resolve_code_line_anchor(&anchor)?;
                let text = self.code_line_text(row).unwrap_or("");
                Some(DisplayPoint::new(row, clamp_char_boundary(text, col)))
            };
            self.selection = match (resolve_pt(saved_anchor), resolve_pt(saved_head)) {
                (Some(a), Some(h)) => Some(Selection { anchor: a, head: h }),
                (_, Some(h)) => Some(Selection::caret(h)),
                (Some(a), _) => Some(Selection::caret(a)),
                (None, None) => None,
            };
        }

        if let Some(code_anchor) = scroll_anchor {
            let new_abs_y =
                self.display_map
                    .resolve_code_line_anchor(&code_anchor)
                    .map(|(row, _, _)| {
                        self.display_map
                            .y_for_line(row, self.theme.line_height, HEADER_HEIGHT)
                    });
            if let Some(abs_y) = new_abs_y {
                let total_h = self
                    .display_map
                    .total_height(self.theme.line_height, HEADER_HEIGHT);
                let max_scroll = if self.last_viewport_height > 0.0 {
                    (total_h - self.last_viewport_height).max(0.0)
                } else {
                    total_h.max(0.0)
                };
                let next_scroll = clamp_finite_f64(abs_y - original_screen_y, 0.0, max_scroll);
                self.current_scroll_y = next_scroll;
                self.target_scroll_y = next_scroll;
                self.last_frame_time = None;
            }
        }

        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        if !remapped_quotes.is_empty() {
            cx.emit(MultiBufferEvent::InlineQuoteSlotsRemapped(remapped_quotes));
        }
        cx.emit(MultiBufferEvent::ExcerptExpanded);
        cx.notify();
        true
    }

    pub fn set_theme(&mut self, theme: Arc<MultiBufferTheme>, cx: &mut Context<Self>) {
        self.theme = theme;
        self.cache.borrow_mut().clear();
        cx.notify();
    }

    pub fn request_close_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        cx.emit(MultiBufferEvent::CloseFileRequested(file_path));
    }

    pub fn request_preview_markdown(&mut self, file_path: String, cx: &mut Context<Self>) {
        cx.emit(MultiBufferEvent::PreviewMarkdownRequested(file_path));
    }

    pub fn toggle_collapse(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        let mut mb = (*self.display_map.multi_buffer).clone();
        mb.toggle_collapse(excerpt_idx);
        let dm = Arc::new(DisplayMap::from_shared_with_options(
            Arc::new(mb),
            Vec::new(),
            self.display_map.show_headers,
        ));
        self.set_display_map_preserving_quotes(dm, cx);
    }

    pub fn are_all_collapsed(&self) -> bool {
        let excerpts = &self.display_map.multi_buffer.excerpts;
        !excerpts.is_empty() && excerpts.iter().all(|ex| ex.is_collapsed)
    }

    pub fn toggle_collapse_all(&mut self, cx: &mut Context<Self>) {
        let mut mb = (*self.display_map.multi_buffer).clone();
        if self.are_all_collapsed() {
            mb.expand_all();
        } else {
            mb.collapse_all();
        }
        let dm = Arc::new(DisplayMap::from_shared_with_options(
            Arc::new(mb),
            Vec::new(),
            self.display_map.show_headers,
        ));
        self.set_display_map_preserving_quotes(dm, cx);
    }

    pub fn scroll_to_file_line(&mut self, file_path: &str, line: usize, cx: &mut Context<Self>) {
        for (excerpt_idx, ex) in self.display_map.multi_buffer.excerpts.iter().enumerate() {
            if ex.file_path.as_ref() != file_path {
                continue;
            }
            if let Some(loc) = self.display_map.excerpt_locations.get(excerpt_idx) {
                for row in loc.display_range.clone() {
                    if let Some(ResolvedDisplayLine::Code {
                        new_lineno,
                        old_lineno,
                        ..
                    }) = self.display_map.resolve_display_line(row)
                        && (new_lineno == Some(line) || old_lineno == Some(line))
                    {
                        self.ensure_display_line_visible(row);
                        cx.notify();
                        return;
                    }
                }
            }
        }
        if let Some(excerpt_idx) = self
            .display_map
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == file_path)
        {
            self.scroll_to_excerpt(excerpt_idx, cx);
        }
    }

    pub fn scroll_to_excerpt(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        if let Some(loc) = self.display_map.excerpt_locations.get(excerpt_idx) {
            let target = self.display_map.y_for_line(
                loc.display_range.start,
                self.theme.line_height,
                HEADER_HEIGHT,
            );
            self.target_scroll_y = target;
            self.current_scroll_y = target;
            self.last_frame_time = None;
            self.last_scroll_activity = Some(Instant::now());
            cx.notify();
        }
    }

    pub fn code_line_text(&self, display_line: usize) -> Option<&str> {
        match self.display_map.resolve_display_line(display_line)? {
            ResolvedDisplayLine::Code { text, .. } => Some(text),
            _ => None,
        }
    }

    pub fn first_code_line(&self) -> Option<usize> {
        let total = self.display_map.total_display_lines();
        (0..total).find(|&row| self.code_line_text(row).is_some())
    }

    pub fn last_code_line(&self) -> Option<usize> {
        let total = self.display_map.total_display_lines();
        (0..total)
            .rev()
            .find(|&row| self.code_line_text(row).is_some())
    }

    pub fn next_code_line(&self, from: usize) -> Option<usize> {
        let total = self.display_map.total_display_lines();
        ((from + 1)..total).find(|&row| self.code_line_text(row).is_some())
    }

    pub fn prev_code_line(&self, from: usize) -> Option<usize> {
        (0..from)
            .rev()
            .find(|&row| self.code_line_text(row).is_some())
    }

    pub fn nearest_code_line(&self, display_line: usize, prefer_down: bool) -> Option<usize> {
        let total = self.display_map.total_display_lines();
        if total == 0 {
            return None;
        }
        let clamped = display_line.min(total - 1);
        if self.code_line_text(clamped).is_some() {
            return Some(clamped);
        }
        if prefer_down {
            self.next_code_line(clamped)
                .or_else(|| self.prev_code_line(clamped))
        } else {
            self.prev_code_line(clamped)
                .or_else(|| self.next_code_line(clamped))
        }
    }

    pub fn selected_text(&self) -> String {
        let Some(sel) = self.selection else {
            return String::new();
        };
        if sel.is_empty() {
            return String::new();
        }
        let (start, end) = sel.range();
        let mut out = String::new();
        let mut first = true;
        self.display_map
            .for_each_code_line(start.row, end.row, |row, text| {
                if !first {
                    out.push('\n');
                }
                first = false;

                let s_col = if row == start.row {
                    clamp_char_boundary(text, start.col)
                } else {
                    0
                };
                let e_col = if row == end.row {
                    clamp_char_boundary(text, end.col)
                } else {
                    text.len()
                };
                if s_col <= e_col {
                    out.push_str(&text[s_col..e_col]);
                }
            });
        out
    }

    pub fn ensure_cursor_visible(&mut self) {
        let Some(sel) = self.selection else {
            return;
        };
        if self.last_viewport_height <= 0.0 {
            return;
        }
        let line_h = f64::from(self.theme.line_height);
        let total_h = self
            .display_map
            .total_height(self.theme.line_height, HEADER_HEIGHT)
            .max(1.0);
        let max_scroll = (total_h - self.last_viewport_height).max(0.0);

        let cursor_top =
            self.display_map
                .y_for_line(sel.head.row, self.theme.line_height, HEADER_HEIGHT);
        let cursor_bottom = cursor_top + line_h;

        // Leave clearance for the sticky header when scrolling up
        let top_clearance = if sel.head.row > 0 {
            f64::from(HEADER_HEIGHT)
        } else {
            0.0
        };
        let mut next_scroll = self.current_scroll_y;
        if cursor_top < next_scroll + top_clearance {
            next_scroll = (cursor_top - top_clearance).max(0.0);
        } else if cursor_bottom > next_scroll + self.last_viewport_height {
            next_scroll = (cursor_bottom - self.last_viewport_height).min(max_scroll);
        }

        if (next_scroll - self.current_scroll_y).abs() > 0.5 {
            self.current_scroll_y = next_scroll;
            self.target_scroll_y = next_scroll;
            self.last_frame_time = None;
            self.last_scroll_activity = Some(Instant::now());
        }
    }

    fn set_cursor(&mut self, point: DisplayPoint, extend: bool, clear_goal: bool) {
        if clear_goal {
            self.goal_char_col = None;
        }
        self.selection = Some(match (extend, self.selection) {
            (true, Some(prev)) => Selection {
                anchor: prev.anchor,
                head: point,
            },
            _ => Selection::caret(point),
        });
        self.ensure_cursor_visible();
        self.reset_cursor_blink();
    }

    fn current_or_first_head(&self) -> Option<DisplayPoint> {
        if let Some(sel) = self.selection {
            Some(sel.head)
        } else {
            self.first_code_line().map(|row| DisplayPoint::new(row, 0))
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.selection else {
            return;
        };
        if sel.is_empty() {
            return;
        }
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if self.is_editing_enabled() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return;
        };
        if !text.is_empty() {
            self.insert_text_at_selection(&text, false, cx);
        }
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.delete_backward_char(cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.delete_forward_char(cx);
    }

    fn delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col > 0 {
            let prev = prev_word_boundary(text, col);
            self.replace_display_range(
                DisplayPoint::new(head.row, prev),
                DisplayPoint::new(head.row, col),
                "",
                false,
                cx,
            );
        } else {
            self.delete_backward_char(cx);
        }
    }

    fn delete_word_forward(
        &mut self,
        _: &DeleteWordForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col < text.len() {
            let next = next_word_boundary(text, col);
            self.replace_display_range(
                DisplayPoint::new(head.row, col),
                DisplayPoint::new(head.row, next),
                "",
                false,
                cx,
            );
        } else {
            self.delete_forward_char(cx);
        }
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editing_enabled() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            self.replace_display_range(s, e, "", false, cx);
            return;
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        if col > 0 {
            self.replace_display_range(
                DisplayPoint::new(head.row, 0),
                DisplayPoint::new(head.row, col),
                "",
                false,
                cx,
            );
        } else {
            self.delete_backward_char(cx);
        }
    }

    fn insert_newline(&mut self, _: &InsertNewline, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.insert_text_at_selection(
            "
", false, cx,
        );
    }

    fn insert_tab(&mut self, _: &InsertTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            return;
        }
        self.insert_text_at_selection("    ", false, cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_undo_redo(false, cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_undo_redo(true, cx);
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            cx.propagate();
            return;
        }
        cx.emit(MultiBufferEvent::SaveRequested);
    }

    pub fn insert_text_at_selection(
        &mut self,
        text: &str,
        is_typing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_editing_enabled() {
            return false;
        }
        let Some(sel) = self.selection else {
            return false;
        };
        let (s, e) = sel.range();
        self.replace_display_range(s, e, text, is_typing, cx)
    }

    pub fn delete_backward_char(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            return self.replace_display_range(s, e, "", false, cx);
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return false;
        };
        let col = clamp_char_boundary(text, head.col);
        if col > 0 {
            let prev = prev_char_boundary(text, col);
            return self.replace_display_range(
                DisplayPoint::new(head.row, prev),
                DisplayPoint::new(head.row, col),
                "",
                false,
                cx,
            );
        }
        let Some(loc) = self.display_map.display_point_to_buffer(head.row, 0) else {
            return false;
        };
        if loc.is_deleted {
            return false;
        }
        let Some(buf) = self.display_map.multi_buffer.buffer(loc.buffer_id) else {
            return false;
        };
        let mut mb = (*self.display_map.multi_buffer).clone();
        let (target_buf_row, target_col) = if !buf.is_full_file {
            if !mb.promote_buffer_to_full_file(loc.buffer_id) {
                return false;
            }
            let promoted_dm = self.display_map.rebuild_for_edited_buffer(
                Arc::new(mb),
                loc.buffer_id,
                self.display_map.inline_blocks.as_ref().clone(),
            );
            let Some(promoted_loc) = promoted_dm.display_point_to_buffer(head.row, 0) else {
                return false;
            };
            mb = Arc::unwrap_or_clone(promoted_dm.multi_buffer);
            if promoted_loc.is_deleted || promoted_loc.point.row == 0 {
                return false;
            }
            (promoted_loc.point.row, promoted_loc.point.col)
        } else {
            if loc.point.row == 0 {
                return false;
            }
            (loc.point.row, loc.point.col)
        };
        let Some(prev_len) = mb
            .buffer(loc.buffer_id)
            .and_then(|b| b.line(target_buf_row - 1))
            .map(str::len)
        else {
            return false;
        };
        self.apply_buffer_edit_on_mb(
            mb,
            loc.buffer_id,
            BufferPoint::new(target_buf_row - 1, prev_len),
            BufferPoint::new(target_buf_row, target_col),
            "",
            false,
            cx,
        )
    }

    pub fn delete_forward_char(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        if !sel.is_empty() {
            let (s, e) = sel.range();
            return self.replace_display_range(s, e, "", false, cx);
        }
        let head = sel.head;
        let Some(text) = self.code_line_text(head.row) else {
            return false;
        };
        let col = clamp_char_boundary(text, head.col);
        if col < text.len() {
            let next = next_char_boundary(text, col);
            return self.replace_display_range(
                DisplayPoint::new(head.row, col),
                DisplayPoint::new(head.row, next),
                "",
                false,
                cx,
            );
        }
        let Some(loc) = self.display_map.display_point_to_buffer(head.row, col) else {
            return false;
        };
        if loc.is_deleted {
            return false;
        }
        let Some(buf) = self.display_map.multi_buffer.buffer(loc.buffer_id) else {
            return false;
        };
        let mut mb = (*self.display_map.multi_buffer).clone();
        let (target_buf_row, target_col) = if !buf.is_full_file {
            if !mb.promote_buffer_to_full_file(loc.buffer_id) {
                return false;
            }
            let promoted_dm = self.display_map.rebuild_for_edited_buffer(
                Arc::new(mb),
                loc.buffer_id,
                self.display_map.inline_blocks.as_ref().clone(),
            );
            let Some(promoted_loc) = promoted_dm.display_point_to_buffer(head.row, col) else {
                return false;
            };
            mb = Arc::unwrap_or_clone(promoted_dm.multi_buffer);
            if promoted_loc.is_deleted {
                return false;
            }
            (promoted_loc.point.row, promoted_loc.point.col)
        } else {
            (loc.point.row, loc.point.col)
        };
        let total_rows = mb.buffer(loc.buffer_id).map_or(0, |b| b.line_count());
        if target_buf_row + 1 >= total_rows {
            return false;
        }
        self.apply_buffer_edit_on_mb(
            mb,
            loc.buffer_id,
            BufferPoint::new(target_buf_row, target_col),
            BufferPoint::new(target_buf_row + 1, 0),
            "",
            false,
            cx,
        )
    }

    fn replace_display_range(
        &mut self,
        start: DisplayPoint,
        end: DisplayPoint,
        replacement: &str,
        is_typing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_editing_enabled() || self.display_map.multi_buffer.excerpts.is_empty() {
            return false;
        }
        let (s, e) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if self.display_map.range_has_deleted_lines(s.row, e.row) {
            return false;
        }

        let Some(loc_s) = self.display_map.display_point_to_buffer(s.row, s.col) else {
            return false;
        };
        let Some(loc_e) = self.display_map.display_point_to_buffer(e.row, e.col) else {
            return false;
        };
        if loc_s.is_deleted || loc_e.is_deleted || loc_s.buffer_id != loc_e.buffer_id {
            return false;
        }

        let mut mb = (*self.display_map.multi_buffer).clone();
        let buffer_id = loc_s.buffer_id;
        let is_full = mb.buffer(buffer_id).is_some_and(|b| b.is_full_file);
        let (buf_start, buf_end) = if !is_full {
            if !mb.promote_buffer_to_full_file(buffer_id) {
                return false;
            }
            let promoted_dm = self.display_map.rebuild_for_edited_buffer(
                Arc::new(mb),
                buffer_id,
                self.display_map.inline_blocks.as_ref().clone(),
            );
            let Some(ps) = promoted_dm.display_point_to_buffer(s.row, s.col) else {
                return false;
            };
            let Some(pe) = promoted_dm.display_point_to_buffer(e.row, e.col) else {
                return false;
            };
            mb = Arc::unwrap_or_clone(promoted_dm.multi_buffer);
            if ps.is_deleted || pe.is_deleted || ps.buffer_id != pe.buffer_id {
                return false;
            }
            (ps.point, pe.point)
        } else {
            (loc_s.point, loc_e.point)
        };

        self.apply_buffer_edit_on_mb(
            mb,
            buffer_id,
            buf_start,
            buf_end,
            replacement,
            is_typing,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_buffer_edit_on_mb(
        &mut self,
        mut mb: MultiBuffer,
        buffer_id: crate::multibuffer::BufferId,
        buf_start: BufferPoint,
        buf_end: BufferPoint,
        replacement: &str,
        is_typing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let sel_before = self.selection;
        let cursor_before_mb = sel_before.and_then(|s| {
            self.display_map
                .display_point_to_mb_point(s.head.row, s.head.col)
        });
        let anchor_before_mb = sel_before.and_then(|s| {
            (!s.is_empty())
                .then(|| {
                    self.display_map
                        .display_point_to_mb_point(s.anchor.row, s.anchor.col)
                })
                .flatten()
        });

        let Some(edit) = mb.replace_buffer_range(buffer_id, buf_start, buf_end, replacement) else {
            return false;
        };
        let next_buf_cursor = edit.range.end;
        let edited_paths = mb
            .buffer(edit.buffer_id)
            .map(|b| vec![b.file_path.to_string()])
            .unwrap_or_default();

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        let mut dm =
            self.display_map
                .rebuild_for_edited_buffer(Arc::new(mb), edit.buffer_id, blocks);

        let next_disp_pt = dm
            .buffer_point_to_display(edit.buffer_id, next_buf_cursor)
            .map(|(r, c)| DisplayPoint::new(r, c))
            .or_else(|| self.first_code_line().map(|r| DisplayPoint::new(r, 0)));
        let cursor_after_mb =
            next_disp_pt.and_then(|pt| dm.display_point_to_mb_point(pt.row, pt.col));

        let mut tx = EditTransaction::new(vec![edit]);
        tx.cursor_before = cursor_before_mb;
        tx.anchor_before = anchor_before_mb;
        tx.cursor_after = cursor_after_mb;
        tx.anchor_after = None;
        tx.is_typing = is_typing;
        Arc::make_mut(&mut dm.multi_buffer).undo_manager.push(tx);

        let dirty_files = dm.multi_buffer.dirty_file_paths();
        self.display_map = Arc::new(dm);
        self.cache.borrow_mut().clear();
        if let Some(pt) = next_disp_pt {
            self.selection = Some(Selection::caret(pt));
            self.goal_char_col = None;
            self.ensure_cursor_visible();
            self.reset_cursor_blink();
        }
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.emit(MultiBufferEvent::Edited {
            dirty_files,
            edited_paths,
        });
        cx.notify();
        true
    }

    pub fn apply_undo_redo(&mut self, is_redo: bool, cx: &mut Context<Self>) -> bool {
        if !self.is_editing_enabled() {
            return false;
        }
        let mut mb = (*self.display_map.multi_buffer).clone();
        let tx = if is_redo { mb.redo() } else { mb.undo() };
        let Some(tx) = tx else {
            return false;
        };

        let mut edited_paths = Vec::new();
        let mut single_buffer_id: Option<crate::multibuffer::BufferId> = None;
        let mut multi_buffer_touched = false;
        for edit in &tx.edits {
            match single_buffer_id {
                None => single_buffer_id = Some(edit.buffer_id),
                Some(prev) if prev != edit.buffer_id => multi_buffer_touched = true,
                _ => {}
            }
            if let Some(buf) = mb.buffer(edit.buffer_id)
                && !edited_paths.iter().any(|p| p == buf.file_path.as_ref())
            {
                edited_paths.push(buf.file_path.to_string());
            }
        }

        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        let dm = Arc::new(match (single_buffer_id, multi_buffer_touched) {
            (Some(buf_id), false) => {
                self.display_map
                    .rebuild_for_edited_buffer(Arc::new(mb), buf_id, blocks)
            }
            _ => DisplayMap::from_shared_with_options(
                Arc::new(mb),
                blocks,
                self.display_map.show_headers,
            ),
        });

        let restored_sel = if is_redo {
            let head = tx
                .cursor_after
                .and_then(|pt| dm.mb_point_to_display_point(pt))
                .or_else(|| {
                    tx.edits
                        .last()
                        .and_then(|e| dm.buffer_point_to_display(e.buffer_id, e.range.end))
                });
            let anchor = tx
                .anchor_after
                .and_then(|pt| dm.mb_point_to_display_point(pt));
            head.map(|(hr, hc)| {
                let hp = DisplayPoint::new(hr, hc);
                match anchor {
                    Some((ar, ac)) => Selection {
                        anchor: DisplayPoint::new(ar, ac),
                        head: hp,
                    },
                    None => Selection::caret(hp),
                }
            })
        } else {
            let head = tx
                .cursor_before
                .and_then(|pt| dm.mb_point_to_display_point(pt))
                .or_else(|| {
                    tx.edits.first().and_then(|e| {
                        let pt = e.old_range.as_ref().map_or(e.range.start, |r| r.start);
                        dm.buffer_point_to_display(e.buffer_id, pt)
                    })
                });
            let anchor = tx
                .anchor_before
                .and_then(|pt| dm.mb_point_to_display_point(pt));
            head.map(|(hr, hc)| {
                let hp = DisplayPoint::new(hr, hc);
                match anchor {
                    Some((ar, ac)) => Selection {
                        anchor: DisplayPoint::new(ar, ac),
                        head: hp,
                    },
                    None => Selection::caret(hp),
                }
            })
        };

        let dirty_files = dm.multi_buffer.dirty_file_paths();
        self.display_map = dm;
        self.cache.borrow_mut().clear();
        if let Some(sel) = restored_sel {
            self.selection = Some(sel);
            self.goal_char_col = None;
            self.ensure_cursor_visible();
            self.reset_cursor_blink();
        }
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.emit(MultiBufferEvent::Edited {
            dirty_files,
            edited_paths,
        });
        cx.notify();
        true
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let Some(first_row) = self.first_code_line() else {
            return;
        };
        let Some(last_row) = self.last_code_line() else {
            return;
        };
        let last_len = self.code_line_text(last_row).map_or(0, str::len);
        self.selection = Some(Selection {
            anchor: DisplayPoint::new(first_row, 0),
            head: DisplayPoint::new(last_row, last_len),
        });
        self.goal_char_col = None;
        cx.notify();
    }

    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.selection {
            if !sel.is_empty() {
                self.selection = Some(Selection::caret(sel.head));
            } else {
                self.selection = None;
            }
            self.goal_char_col = None;
            cx.notify();
        }
    }

    fn move_left_impl(&mut self, extend: bool, cx: &mut Context<Self>) {
        if !extend
            && let Some(sel) = self.selection
            && !sel.is_empty()
        {
            let (start, _) = sel.range();
            self.set_cursor(start, false, true);
            cx.notify();
            return;
        }
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        let next = if col > 0 {
            DisplayPoint::new(head.row, prev_char_boundary(text, col))
        } else if let Some(prev_row) = self.prev_code_line(head.row) {
            let prev_len = self.code_line_text(prev_row).map_or(0, str::len);
            DisplayPoint::new(prev_row, prev_len)
        } else {
            DisplayPoint::new(head.row, 0)
        };
        self.set_cursor(next, extend, true);
        cx.notify();
    }

    fn move_right_impl(&mut self, extend: bool, cx: &mut Context<Self>) {
        if !extend
            && let Some(sel) = self.selection
            && !sel.is_empty()
        {
            let (_, end) = sel.range();
            self.set_cursor(end, false, true);
            cx.notify();
            return;
        }
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        let next = if col < text.len() {
            DisplayPoint::new(head.row, next_char_boundary(text, col))
        } else if let Some(next_row) = self.next_code_line(head.row) {
            DisplayPoint::new(next_row, 0)
        } else {
            DisplayPoint::new(head.row, text.len())
        };
        self.set_cursor(next, extend, true);
        cx.notify();
    }

    fn move_vertical_impl(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(cur_text) = self.code_line_text(head.row) else {
            return;
        };
        let cur_len = cur_text.len();
        let cur_char_col = byte_to_char_col(cur_text, head.col);
        let goal = *self.goal_char_col.get_or_insert(cur_char_col);

        let target_row = if down {
            self.next_code_line(head.row)
        } else {
            self.prev_code_line(head.row)
        };

        let next = if let Some(row) = target_row {
            let target_text = self.code_line_text(row).unwrap_or("");
            DisplayPoint::new(row, char_col_to_byte(target_text, goal))
        } else if down {
            DisplayPoint::new(head.row, cur_len)
        } else {
            DisplayPoint::new(head.row, 0)
        };

        self.set_cursor(next, extend, false);
        cx.notify();
    }

    fn move_word_impl(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = clamp_char_boundary(text, head.col);
        let next = if forward {
            if col < text.len() {
                DisplayPoint::new(head.row, next_word_boundary(text, col))
            } else if let Some(next_row) = self.next_code_line(head.row) {
                DisplayPoint::new(next_row, 0)
            } else {
                head
            }
        } else if col > 0 {
            DisplayPoint::new(head.row, prev_word_boundary(text, col))
        } else if let Some(prev_row) = self.prev_code_line(head.row) {
            let prev_len = self.code_line_text(prev_row).map_or(0, str::len);
            DisplayPoint::new(prev_row, prev_len)
        } else {
            head
        };
        self.set_cursor(next, extend, true);
        cx.notify();
    }

    fn move_line_edge_impl(&mut self, to_end: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(head) = self.current_or_first_head() else {
            return;
        };
        let Some(text) = self.code_line_text(head.row) else {
            return;
        };
        let col = if to_end { text.len() } else { 0 };
        self.set_cursor(DisplayPoint::new(head.row, col), extend, true);
        cx.notify();
    }

    fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_left_impl(false, cx);
    }
    fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_right_impl(false, cx);
    }
    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(false, false, cx);
    }
    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(true, false, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_left_impl(true, cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_right_impl(true, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(false, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(true, true, cx);
    }
    fn move_to_prev_word(&mut self, _: &MoveToPrevWord, _: &mut Window, cx: &mut Context<Self>) {
        self.move_word_impl(false, false, cx);
    }
    fn move_to_next_word(&mut self, _: &MoveToNextWord, _: &mut Window, cx: &mut Context<Self>) {
        self.move_word_impl(true, false, cx);
    }
    fn select_to_prev_word(
        &mut self,
        _: &SelectToPrevWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(false, true, cx);
    }
    fn select_to_next_word(
        &mut self,
        _: &SelectToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(true, true, cx);
    }
    fn move_to_line_start(&mut self, _: &MoveToLineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_line_edge_impl(false, false, cx);
    }
    fn move_to_line_end(&mut self, _: &MoveToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_line_edge_impl(true, false, cx);
    }
    fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(false, true, cx);
    }
    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_line_edge_impl(true, true, cx);
    }

    fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = true;
        self.search.show_bar = true;
        if let Some(sel) = self.selection
            && !sel.is_empty()
        {
            let (start, end) = sel.range();
            if start.row == end.row {
                let text = self.selected_text();
                if !text.is_empty() && !text.contains('\n') {
                    self.search.push_undo();
                    self.search.query = text;
                }
            }
        }
        self.search.cursor = self.search.query.len();
        self.search.anchor = if self.search.query.is_empty() {
            None
        } else {
            Some(0)
        };
        self.recompute_search_matches(true);
        self.reset_cursor_blink();
        window.focus(&self.search_focus_handle, cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.show_bar = false;
        self.search.results = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step_match(true, cx);
    }

    fn find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.step_match(false, cx);
    }

    pub fn set_external_search_results(
        &mut self,
        matches: Vec<SearchMatch>,
        jump_to_first: bool,
        cx: &mut Context<Self>,
    ) {
        self.search.open = !matches.is_empty();
        self.search.show_bar = false;
        if matches.is_empty() {
            self.search.results = None;
        } else {
            self.search.results = Some(SearchResults {
                matches: Arc::from(matches),
                current: Some(0),
            });
            if jump_to_first {
                self.scroll_to_current_match();
            }
        }
        cx.notify();
    }

    pub fn step_search_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.step_match(forward, cx);
    }

    pub fn search_match_status(&self) -> (usize, Option<usize>) {
        match self.search.results {
            Some(ref r) => (r.matches.len(), r.current),
            None => (0, None),
        }
    }

    fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(ref mut results) = self.search.results else {
            return;
        };
        if results.matches.is_empty() {
            return;
        }
        let len = results.matches.len();
        let next = match results.current {
            Some(cur) => {
                if forward {
                    (cur + 1) % len
                } else {
                    (cur + len - 1) % len
                }
            }
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
        };
        results.current = Some(next);
        self.scroll_to_current_match();
        cx.notify();
    }

    fn recompute_search_matches(&mut self, jump_to_nearest: bool) {
        self.search.results = None;
        if self.search.query.is_empty() {
            return;
        }
        let query_lower = self.search.query.to_lowercase();
        let query_is_ascii = query_lower.is_ascii();
        let query_chars: Vec<char> = if query_is_ascii {
            Vec::new()
        } else {
            query_lower.chars().collect()
        };
        let mut found = Vec::new();
        let total = self.display_map.total_display_lines();
        for row in 0..total {
            if let Some(ResolvedDisplayLine::Code { text, .. }) =
                self.display_map.resolve_display_line(row)
            {
                find_case_insensitive_ascii_or_utf8(
                    text,
                    &query_lower,
                    &query_chars,
                    row,
                    &mut found,
                );
            }
        }
        if found.is_empty() {
            return;
        }
        let anchor_row = if jump_to_nearest {
            Some(self.selection.map(|s| s.head.row).unwrap_or_else(|| {
                self.display_map.line_at_y(
                    self.current_scroll_y,
                    self.theme.line_height,
                    HEADER_HEIGHT,
                )
            }))
        } else {
            None
        };
        let idx = anchor_row
            .and_then(|ar| found.iter().position(|m| m.row >= ar))
            .unwrap_or(0);
        self.search.results = Some(SearchResults {
            matches: Arc::from(found),
            current: Some(idx),
        });
        if jump_to_nearest {
            self.scroll_to_current_match();
        }
    }

    fn scroll_to_current_match(&mut self) {
        let Some(ref results) = self.search.results else {
            return;
        };
        let Some(idx) = results.current else {
            return;
        };
        let Some(&m) = results.matches.get(idx) else {
            return;
        };
        self.selection = Some(Selection::caret(DisplayPoint::new(m.row, m.start_col)));
        self.ensure_cursor_visible();
        self.reset_cursor_blink();
    }

    fn handle_search_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = parse_search_command(&ev.keystroke) else {
            return;
        };

        let mut text_changed = false;
        match cmd {
            SearchCommand::Consume => {}
            SearchCommand::Close => self.close_find(window, cx),
            SearchCommand::Step { forward } => self.step_match(forward, cx),
            SearchCommand::Move {
                forward,
                unit,
                extend,
            } => {
                let target = match (forward, unit) {
                    (false, SearchMoveUnit::Line) => 0,
                    (true, SearchMoveUnit::Line) => self.search.query.len(),
                    (false, SearchMoveUnit::Word) => {
                        prev_word_boundary(&self.search.query, self.search.cursor)
                    }
                    (true, SearchMoveUnit::Word) => {
                        next_word_boundary(&self.search.query, self.search.cursor)
                    }
                    (false, SearchMoveUnit::Char) => {
                        if !extend && let Some(r) = self.search.selection_range() {
                            r.start
                        } else {
                            prev_char_boundary(&self.search.query, self.search.cursor)
                        }
                    }
                    (true, SearchMoveUnit::Char) => {
                        if !extend && let Some(r) = self.search.selection_range() {
                            r.end
                        } else {
                            next_char_boundary(&self.search.query, self.search.cursor)
                        }
                    }
                };
                self.search.move_cursor(target, extend);
                self.reset_cursor_blink();
                cx.notify();
            }
            SearchCommand::SelectAll => {
                self.search.anchor = Some(0);
                self.search.cursor = self.search.query.len();
                self.reset_cursor_blink();
                cx.notify();
            }
            SearchCommand::Copy => {
                if let Some(r) = self.search.selection_range() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.search.query[r].to_string(),
                    ));
                }
            }
            SearchCommand::Cut => {
                if let Some(r) = self.search.selection_range() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.search.query[r].to_string(),
                    ));
                    self.search.replace_selection_or_insert("");
                    text_changed = true;
                }
            }
            SearchCommand::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    let clean: String = text.chars().filter(|&c| c != '\n' && c != '\r').collect();
                    if !clean.is_empty() {
                        self.search.replace_selection_or_insert(&clean);
                        text_changed = true;
                    }
                }
            }
            SearchCommand::Undo => {
                text_changed = self.search.apply_history(false);
            }
            SearchCommand::Redo => {
                text_changed = self.search.apply_history(true);
            }
            SearchCommand::Backspace(unit) => {
                text_changed = self.search.backspace(unit);
            }
            SearchCommand::Delete => {
                text_changed = self.search.delete_forward();
            }
            SearchCommand::Insert(ch) => {
                self.search.replace_selection_or_insert(ch);
                text_changed = true;
            }
        }

        if text_changed {
            self.recompute_search_matches(true);
            self.reset_cursor_blink();
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn render_search_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let count_text = if self.search.query.is_empty() {
            String::new()
        } else if let Some(ref results) = self.search.results {
            format!(
                "{}/{}",
                results.current.map_or(0, |i| i + 1),
                results.matches.len()
            )
        } else {
            "0/0".to_string()
        };
        let is_placeholder = self.search.query.is_empty();
        let display_text: SharedString = if is_placeholder {
            "Find in diff...".into()
        } else {
            self.search.query.clone().into()
        };
        let text_color = if is_placeholder {
            theme.fg_muted
        } else {
            theme.fg_primary
        };
        let sel_range = self.search.selection_range();
        let cursor_pos = self.search.cursor.min(self.search.query.len());
        let show_cursor = self.search_focus_handle.is_focused(window) && self.cursor_visible;
        let sel_bg = theme.selection_bg;
        let cursor_color = theme.cursor;
        let font_size = px(theme.font_size);
        let ui_font = font("Menlo");

        let shaped_line = window.text_system().shape_line(
            display_text,
            font_size,
            &[TextRun {
                len: if is_placeholder {
                    "Find in diff...".len()
                } else {
                    self.search.query.len()
                },
                font: ui_font,
                color: text_color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        let bounds_cell = Rc::clone(&self.search.input_bounds);
        let shaped_cell = Rc::clone(&self.search.shaped);
        let shaped_for_paint = shaped_line.clone();
        *shaped_cell.borrow_mut() = Some(shaped_line);

        let input_canvas = canvas(
            move |bounds, _, _| {
                bounds_cell.set(bounds);
            },
            move |bounds: Bounds<_>, (), window, cx| {
                let line_h = bounds.size.height;
                let text_y = bounds.origin.y + ((line_h - px(16.0)) * 0.5).max(px(0.0));
                if let Some(ref r) = sel_range
                    && !is_placeholder
                {
                    let sx = bounds.origin.x + shaped_for_paint.x_for_index(r.start);
                    let ex = bounds.origin.x + shaped_for_paint.x_for_index(r.end);
                    let cs = sx.max(bounds.origin.x).min(bounds.right());
                    let ce = ex.max(bounds.origin.x).min(bounds.right());
                    if ce > cs {
                        window.paint_quad(fill(
                            Bounds::new(point(cs, text_y), size(ce - cs, px(16.0))),
                            sel_bg,
                        ));
                    }
                }
                let _ = shaped_for_paint.paint(
                    point(bounds.origin.x, text_y),
                    px(16.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                if show_cursor {
                    let cx_pos = if is_placeholder {
                        bounds.origin.x
                    } else {
                        bounds.origin.x + shaped_for_paint.x_for_index(cursor_pos)
                    };
                    if cx_pos >= bounds.origin.x && cx_pos <= bounds.right() {
                        window.paint_quad(fill(
                            Bounds::new(point(cx_pos, text_y + px(1.0)), size(px(1.5), px(14.0))),
                            cursor_color,
                        ));
                    }
                }
            },
        )
        .w(px(170.))
        .h(px(22.));

        div()
            .id("multibuffer-search-bar")
            .track_focus(&self.search_focus_handle)
            .key_context("MultiBufferSearch")
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_prev))
            .on_key_down(cx.listener(Self::handle_search_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .top(px(8.))
            .right(px(14.))
            .h(px(30.))
            .px(px(10.))
            .rounded(px(8.))
            .bg(theme.bg_file_header)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("mb-search-input-area")
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            window.focus(&this.search_focus_handle, cx);
                            let col = this.search.col_for_x(ev.position.x);
                            if ev.click_count >= 3 {
                                this.search.anchor = Some(0);
                                this.search.cursor = this.search.query.len();
                                this.search.is_selecting = false;
                            } else if ev.click_count == 2 && !this.search.query.is_empty() {
                                let r = word_range_at(&this.search.query, col);
                                this.search.anchor = Some(r.start);
                                this.search.cursor = r.end;
                                this.search.is_selecting = false;
                            } else if ev.modifiers.shift {
                                if this.search.anchor.is_none() {
                                    this.search.anchor = Some(this.search.cursor);
                                }
                                this.search.cursor = col;
                                this.search.is_selecting = true;
                            } else {
                                this.search.anchor = Some(col);
                                this.search.cursor = col;
                                this.search.is_selecting = true;
                            }
                            this.reset_cursor_blink();
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if this.search.is_selecting {
                            let col = this.search.col_for_x(ev.position.x);
                            if col != this.search.cursor {
                                this.search.cursor = col;
                                this.reset_cursor_blink();
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, _| {
                            this.search.is_selecting = false;
                            if this.search.anchor == Some(this.search.cursor) {
                                this.search.anchor = None;
                            }
                        }),
                    )
                    .child(input_canvas),
            )
            .when(!count_text.is_empty(), |d| {
                d.child(
                    div()
                        .w(px(48.))
                        .flex()
                        .justify_end()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(theme.fg_muted)
                        .child(count_text),
                )
            })
            .child(
                div()
                    .id("mb-search-prev")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .text_color(theme.fg_secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(false, cx)))
                    .child("↑"),
            )
            .child(
                div()
                    .id("mb-search-next")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .text_color(theme.fg_secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(true, cx)))
                    .child("↓"),
            )
            .child(
                div()
                    .id("mb-search-close")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .text_color(theme.fg_secondary)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_find(window, cx);
                    }))
                    .child("×"),
            )
    }
    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) || self.is_selecting || self.search.open {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        if mods.platform || mods.control || mods.function {
            return;
        }
        let Some(ch) = ev.keystroke.key_char.as_deref() else {
            return;
        };
        if ch.is_empty() || ch.chars().any(char::is_control) {
            return;
        }
        if self.is_editing_enabled() {
            if self.selection.is_none() {
                if let Some(first_row) = self.first_code_line() {
                    self.selection = Some(Selection::caret(DisplayPoint::new(first_row, 0)));
                } else {
                    return;
                }
            }
            if self.insert_text_at_selection(ch, true, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if !self.inline_quote_enabled || ch.trim().is_empty() {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        let whole_line = sel.is_empty();
        let (start, end) = if whole_line {
            let row = sel.head.row;
            (DisplayPoint::new(row, 0), DisplayPoint::new(row, 0))
        } else {
            sel.range()
        };
        let mut code_rows: Vec<(usize, String)> = Vec::new();
        self.display_map
            .for_each_code_line(start.row, end.row, |row, text| {
                code_rows.push((row, text.to_string()));
            });
        let (Some((first_code_row, first_line_text)), Some((last_code_row, last_line_text))) =
            (code_rows.first(), code_rows.last())
        else {
            return;
        };
        let selected_text = if whole_line {
            first_line_text.clone()
        } else {
            self.selected_text()
        };
        if selected_text.trim().is_empty() {
            return;
        }
        let Some((start_excerpt_index, start_code_offset)) = self
            .display_map
            .code_anchor_for_display_line(*first_code_row)
        else {
            return;
        };
        let Some((end_excerpt_index, end_code_offset)) = self
            .display_map
            .code_anchor_for_display_line(*last_code_row)
        else {
            return;
        };
        let start_col = if whole_line {
            0
        } else if *first_code_row == start.row {
            clamp_char_boundary(first_line_text, start.col)
        } else {
            0
        };
        let end_col = if whole_line {
            last_line_text.len()
        } else if *last_code_row == end.row {
            clamp_char_boundary(last_line_text, end.col)
        } else {
            last_line_text.len()
        };

        let context_text = code_rows
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let start_excerpt = &self.display_map.multi_buffer.excerpts[start_excerpt_index];
        let end_excerpt = &self.display_map.multi_buffer.excerpts[end_excerpt_index];
        let file_path = start_excerpt.file_path.to_string();
        let end_file_path = (end_excerpt.file_path.as_ref() != file_path)
            .then(|| end_excerpt.file_path.to_string());
        let language = self
            .display_map
            .multi_buffer
            .buffer(end_excerpt.buffer_id)
            .map_or("txt", |b| b.language);
        let start_lineno = self
            .display_map
            .line_number_for_code_anchor(start_excerpt_index, start_code_offset);
        let end_lineno = self
            .display_map
            .line_number_for_code_anchor(end_excerpt_index, end_code_offset);

        cx.emit(MultiBufferEvent::InlineQuoteRequested {
            start_excerpt_index,
            start_code_offset,
            start_col,
            end_excerpt_index,
            end_code_offset,
            end_col,
            file_path,
            end_file_path,
            language,
            start_lineno,
            end_lineno,
            selected_text,
            context_text,
            initial_char: ch.to_string(),
        });
        cx.stop_propagation();
    }
}

impl Render for MultiBufferView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.pending_inline_focus.take() {
            window.focus(&focus, cx);
        }
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .size_full()
                    .track_focus(&self.focus_handle)
                    .key_context("MultiBuffer")
                    .cursor(
                        if self.hovered_close_file.is_some()
                            || self.hovered_preview_file.is_some()
                            || self.hovered_expand_line.is_some()
                        {
                            CursorStyle::PointingHand
                        } else {
                            CursorStyle::IBeam
                        },
                    )
                    .on_action(cx.listener(Self::find))
                    .on_action(cx.listener(Self::find_next))
                    .on_action(cx.listener(Self::find_prev))
                    .on_action(cx.listener(Self::copy))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    .on_action(cx.listener(Self::save))
                    .on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(Self::delete))
                    .on_action(cx.listener(Self::delete_word_backward))
                    .on_action(cx.listener(Self::delete_word_forward))
                    .on_action(cx.listener(Self::delete_to_line_start))
                    .on_action(cx.listener(Self::insert_newline))
                    .on_action(cx.listener(Self::insert_tab))
                    .on_action(cx.listener(Self::select_all))
                    .on_action(cx.listener(Self::clear_selection))
                    .on_action(cx.listener(Self::move_left))
                    .on_action(cx.listener(Self::move_right))
                    .on_action(cx.listener(Self::move_up))
                    .on_action(cx.listener(Self::move_down))
                    .on_action(cx.listener(Self::select_left))
                    .on_action(cx.listener(Self::select_right))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_action(cx.listener(Self::move_to_prev_word))
                    .on_action(cx.listener(Self::move_to_next_word))
                    .on_action(cx.listener(Self::select_to_prev_word))
                    .on_action(cx.listener(Self::select_to_next_word))
                    .on_action(cx.listener(Self::move_to_line_start))
                    .on_action(cx.listener(Self::move_to_line_end))
                    .on_action(cx.listener(Self::select_to_line_start))
                    .on_action(cx.listener(Self::select_to_line_end))
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(MultiBufferElement {
                        view: cx.entity().clone(),
                        display_map: self.display_map.clone(),
                        theme: self.theme.clone(),
                        cache: self.cache.clone(),
                    }),
            )
            .when(self.search.open && self.search.show_bar, |d| {
                d.child(self.render_search_bar(window, cx))
            })
    }
}

pub(crate) fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub(crate) fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub(crate) fn next_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i >= s.len() {
        return s.len();
    }
    i += 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn byte_to_char_col(s: &str, byte_idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_idx);
    s[..clamped].chars().count()
}

fn char_col_to_byte(s: &str, char_col: usize) -> usize {
    s.char_indices()
        .nth(char_col)
        .map_or(s.len(), |(idx, _)| idx)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(crate) fn word_range_at(s: &str, byte_offset: usize) -> Range<usize> {
    if s.is_empty() {
        return 0..0;
    }
    let idx = clamp_char_boundary(s, byte_offset);
    let mut target = idx;
    if target == s.len() && target > 0 {
        target = prev_char_boundary(s, target);
    }
    let ch = s[target..].chars().next().unwrap_or(' ');
    let target_is_word = is_word_char(ch);

    let mut start = target;
    while start > 0 {
        let prev = prev_char_boundary(s, start);
        let c = s[prev..start].chars().next().unwrap_or(' ');
        if is_word_char(c) != target_is_word || c.is_whitespace() != ch.is_whitespace() {
            break;
        }
        start = prev;
    }

    let mut end = next_char_boundary(s, target);
    while end < s.len() {
        let c = s[end..].chars().next().unwrap_or(' ');
        if is_word_char(c) != target_is_word || c.is_whitespace() != ch.is_whitespace() {
            break;
        }
        end = next_char_boundary(s, end);
    }
    start..end
}

pub(crate) fn prev_word_boundary(s: &str, byte_offset: usize) -> usize {
    let mut i = clamp_char_boundary(s, byte_offset);
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let c = s[prev..i].chars().next().unwrap_or(' ');
        if !c.is_whitespace() {
            break;
        }
        i = prev;
    }
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let c = s[prev..i].chars().next().unwrap_or(' ');
        if c.is_whitespace() || !is_word_char(c) {
            break;
        }
        i = prev;
    }
    if i == clamp_char_boundary(s, byte_offset) && i > 0 {
        prev_char_boundary(s, i)
    } else {
        i
    }
}

pub(crate) fn next_word_boundary(s: &str, byte_offset: usize) -> usize {
    let mut i = clamp_char_boundary(s, byte_offset);
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if !c.is_whitespace() {
            break;
        }
        i = next_char_boundary(s, i);
    }
    while i < s.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        if c.is_whitespace() || !is_word_char(c) {
            break;
        }
        i = next_char_boundary(s, i);
    }
    if i == clamp_char_boundary(s, byte_offset) && i < s.len() {
        next_char_boundary(s, i)
    } else {
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_selection_range_ordering() {
        let a = DisplayPoint::new(2, 5);
        let b = DisplayPoint::new(1, 10);
        let sel = Selection { anchor: a, head: b };
        assert!(!sel.is_empty());
        assert_eq!(sel.range(), (b, a));

        let caret = Selection::caret(a);
        assert!(caret.is_empty());
        assert_eq!(caret.range(), (a, a));
    }

    #[test]
    fn test_word_range_and_utf8_boundaries() {
        let s = "let foo_bar = \"привет\";";
        assert_eq!(&s[word_range_at(s, 5)], "foo_bar");
        assert_eq!(&s[word_range_at(s, 0)], "let");

        let cyr_start = s.find("привет").expect("cyrillic word present");
        assert_eq!(&s[word_range_at(s, cyr_start + 2)], "привет");
        assert_eq!(clamp_char_boundary(s, cyr_start + 1), cyr_start);
        assert_eq!(prev_word_boundary(s, 11), 4);
        assert_eq!(next_word_boundary(s, 4), 11);
    }

    #[gpui::test]
    fn test_search_matches_stepping_and_undo_redo(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

        let mut mb = MultiBuffer::new();
        let buf = Buffer::new(
            "test.rs",
            vec![
                "let alpha = 1;".into(),
                "let beta = 2;".into(),
                "let alpha_two = 3;".into(),
            ],
            1,
            0,
            0,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "test.rs",
            FileDiffStatus::Modified,
            0..3,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let view = cx.new(|cx| MultiBufferView::new(dm, theme, cx));

        view.update(cx, |v, cx| {
            v.search.open = true;
            v.search.replace_selection_or_insert("alpha");
            v.recompute_search_matches(true);
            assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 2);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(0));

            v.step_match(true, cx);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));
            v.step_match(true, cx);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(0));
            v.step_match(false, cx);
            assert_eq!(v.search.results.as_ref().and_then(|r| r.current), Some(1));

            // Select all, replace with "beta", then undo
            v.search.anchor = Some(0);
            v.search.cursor = v.search.query.len();
            v.search.replace_selection_or_insert("beta");
            v.recompute_search_matches(true);
            assert_eq!(v.search.query, "beta");
            assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 1);

            assert!(v.search.apply_history(false));
            v.recompute_search_matches(true);
            assert_eq!(v.search.query, "alpha");
            assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 2);
        });
    }

    #[gpui::test]
    fn test_inline_quote_mode_flag_and_slot_insertion(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
        use std::cell::RefCell;

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let buf = Buffer::new(
            "src/demo.rs",
            vec![
                "fn first() {".into(),
                "    let alpha = 1;".into(),
                "    let beta = 2;".into(),
                "}".into(),
            ],
            1,
            0,
            0,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/demo.rs",
            FileDiffStatus::Modified,
            0..4,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new_headless(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));

        let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sub = events.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
                events_sub.borrow_mut().push(ev.clone());
            })
            .detach();
            view.update(cx, |v, cx| {
                assert!(!v.inline_quote_enabled, "inline quote mode must be opt-in");
                v.selection = Some(Selection {
                    anchor: DisplayPoint::new(1, 4),
                    head: DisplayPoint::new(2, 12),
                });
                window.focus(&v.focus_handle, cx);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        // With flag disabled, typing over selection must NOT trigger InlineQuoteRequested.
        cx.simulate_keystrokes("x");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(events.borrow().is_empty());
            view.update(cx, |v, cx| {
                v.set_inline_quote_enabled(true, cx);
            });
            window.draw(cx).clear(cx);
        });

        // With flag enabled, typing starts inline quote anchored after last selected line (row 2).
        cx.simulate_keystrokes("q");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let evs = events.borrow();
            assert_eq!(evs.len(), 1);
            match &evs[0] {
                MultiBufferEvent::InlineQuoteRequested {
                    start_code_offset,
                    start_col,
                    end_code_offset,
                    end_col,
                    file_path,
                    start_lineno,
                    end_lineno,
                    initial_char,
                    ..
                } => {
                    assert_eq!(*start_code_offset, 1);
                    assert_eq!(*start_col, 4);
                    assert_eq!(*end_code_offset, 2);
                    assert_eq!(*end_col, 12);
                    assert_eq!(file_path, "src/demo.rs");
                    assert_eq!(*start_lineno, Some(2));
                    assert_eq!(*end_lineno, Some(3));
                    assert_eq!(initial_char, "q");
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });

        view.update(cx, |v, cx| {
            assert_eq!(v.display_map.total_display_lines(), 4);
            v.insert_inline_quote_slot(
                InlineQuoteSlot {
                    block: InlineQuoteBlock {
                        id: 42,
                        excerpt_index: 0,
                        after_code_offset: 2,
                        height_in_lines: 1,
                    },
                    highlight: QuoteHighlightRange {
                        block_id: 42,
                        start_excerpt_index: 0,
                        start_code_offset: 1,
                        start_col: 4,
                        end_excerpt_index: 0,
                        end_code_offset: 2,
                        end_col: 12,
                    },
                    render: Arc::new(|_, _| div().into_any_element()),
                },
                cx,
            );
            assert!(v.selection.is_none());
            assert_eq!(v.display_map.total_display_lines(), 5);
            assert!(matches!(
                v.display_map.resolve_display_line(3),
                Some(ResolvedDisplayLine::InlineQuote { block_id: 42, .. })
            ));
            v.set_inline_quote_height(42, 2, cx);
            assert_eq!(v.display_map.total_display_lines(), 6);
            v.remove_inline_quote_slot(42, cx);
            assert_eq!(v.display_map.total_display_lines(), 4);
        });
    }

    #[gpui::test]
    fn test_inline_quote_from_collapsed_cursor_quotes_whole_line(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
        use std::cell::RefCell;

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let line1 = "    let alpha = 1;";
        let buf = Buffer::new(
            "src/demo.rs",
            vec!["fn first() {".into(), line1.into(), "}".into()],
            1,
            0,
            0,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/demo.rs",
            FileDiffStatus::Modified,
            0..3,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new_headless(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) = cx.add_window_view(|_, cx| {
            MultiBufferView::new(dm, theme, cx).with_inline_quote_enabled(true)
        });

        let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sub = events.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
                events_sub.borrow_mut().push(ev.clone());
            })
            .detach();
            view.update(cx, |v, cx| {
                // Collapsed cursor (empty selection) in the middle of row 1.
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 8)));
                window.focus(&v.focus_handle, cx);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("c");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let evs = events.borrow();
            assert_eq!(evs.len(), 1);
            match &evs[0] {
                MultiBufferEvent::InlineQuoteRequested {
                    start_code_offset,
                    start_col,
                    end_code_offset,
                    end_col,
                    selected_text,
                    context_text,
                    start_lineno,
                    end_lineno,
                    initial_char,
                    ..
                } => {
                    assert_eq!(*start_code_offset, 1);
                    assert_eq!(*end_code_offset, 1);
                    assert_eq!(*start_col, 0);
                    assert_eq!(*end_col, line1.len());
                    assert_eq!(selected_text, line1);
                    assert_eq!(context_text, line1);
                    assert_eq!(*start_lineno, Some(2));
                    assert_eq!(*end_lineno, Some(2));
                    assert_eq!(initial_char, "c");
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });
    }

    #[gpui::test]
    fn test_set_display_map_preserves_and_remaps_inline_quote_slots(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
        use std::cell::RefCell;

        cx.update(crate::init);

        let mut mb1 = MultiBuffer::new();
        let buf_b1 = Buffer::new(
            "src/b.rs",
            vec!["let b1 = 1;".into(), "let b2 = 2;".into()],
            1,
            0,
            0,
        );
        let id_b1 = mb1.add_buffer(buf_b1);
        mb1.add_excerpt(Excerpt::new(
            id_b1,
            "src/b.rs",
            FileDiffStatus::Modified,
            0..2,
            None,
            true,
        ));
        let dm1 = Arc::new(DisplayMap::new(mb1));
        let theme = Arc::new(MultiBufferTheme::default());
        let slot_h = theme.line_height * 2.0;
        let (view, cx) = cx.add_window_view(|_, cx| {
            MultiBufferView::new(dm1, theme, cx).with_inline_quote_enabled(true)
        });

        let removed_events: Rc<RefCell<Vec<Vec<u64>>>> = Rc::new(RefCell::new(Vec::new()));
        let removed_sub = removed_events.clone();
        let remapped_events: Rc<RefCell<Vec<Vec<RemappedInlineQuoteSlot>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let remapped_sub = remapped_events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| match ev {
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    removed_sub.borrow_mut().push(ids.clone());
                }
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    remapped_sub.borrow_mut().push(remapped.clone());
                }
                _ => {}
            })
            .detach();

            view.update(cx, |v, cx| {
                v.insert_inline_quote_slot(
                    InlineQuoteSlot {
                        block: InlineQuoteBlock {
                            id: 77,
                            excerpt_index: 0,
                            after_code_offset: 1,
                            height_in_lines: 2,
                        },
                        highlight: QuoteHighlightRange {
                            block_id: 77,
                            start_excerpt_index: 0,
                            start_code_offset: 0,
                            start_col: 0,
                            end_excerpt_index: 0,
                            end_code_offset: 1,
                            end_col: 11,
                        },
                        render: Arc::new(move |_, _| div().h(px(slot_h)).into_any_element()),
                    },
                    cx,
                );
            });
        });

        // Refresh DisplayMap with a new file prepended AND a line inserted at top of src/b.rs.
        let mut mb2 = MultiBuffer::new();
        let buf_a2 = Buffer::new("src/a.rs", vec!["// new file".into()], 1, 0, 0);
        let id_a2 = mb2.add_buffer(buf_a2);
        mb2.add_excerpt(Excerpt::new(
            id_a2,
            "src/a.rs",
            FileDiffStatus::Added,
            0..1,
            None,
            true,
        ));
        let buf_b2 = Buffer::new(
            "src/b.rs",
            vec![
                "// inserted".into(),
                "let b1 = 1;".into(),
                "let b2 = 2;".into(),
            ],
            1,
            0,
            0,
        );
        let id_b2 = mb2.add_buffer(buf_b2);
        mb2.add_excerpt(Excerpt::new(
            id_b2,
            "src/b.rs",
            FileDiffStatus::Modified,
            0..3,
            None,
            true,
        ));
        let dm2 = Arc::new(DisplayMap::new(mb2));

        cx.update(|_, cx| {
            view.update(cx, |v, cx| v.set_display_map(dm2, cx));
            let v = view.read(cx);
            assert_eq!(v.inline_quote_slots.len(), 1);
            assert_eq!(v.inline_quote_slots[0].block.excerpt_index, 1);
            assert_eq!(v.inline_quote_slots[0].block.after_code_offset, 2);
            assert_eq!(v.inline_quote_slots[0].block.height_in_lines, 2);
            assert_eq!(v.inline_quote_slots[0].highlight.start_excerpt_index, 1);
            assert_eq!(v.inline_quote_slots[0].highlight.start_code_offset, 1);
            assert_eq!(v.inline_quote_slots[0].highlight.end_code_offset, 2);
            assert!(removed_events.borrow().is_empty());
        });
        cx.run_until_parked();
        assert_eq!(remapped_events.borrow().len(), 1);
        assert_eq!(remapped_events.borrow()[0][0].start_excerpt_index, 1);
        assert_eq!(remapped_events.borrow()[0][0].start_code_offset, 1);
        assert_eq!(remapped_events.borrow()[0][0].start_lineno, Some(2));
        assert_eq!(remapped_events.borrow()[0][0].end_lineno, Some(3));

        // Refresh DisplayMap where src/b.rs is completely gone -> slot removed & event emitted.
        let mut mb3 = MultiBuffer::new();
        let buf_a3 = Buffer::new("src/a.rs", vec!["// only a".into()], 1, 0, 0);
        let id_a3 = mb3.add_buffer(buf_a3);
        mb3.add_excerpt(Excerpt::new(
            id_a3,
            "src/a.rs",
            FileDiffStatus::Added,
            0..1,
            None,
            true,
        ));
        let dm3 = Arc::new(DisplayMap::new(mb3));

        cx.update(|_, cx| {
            view.update(cx, |v, cx| v.set_display_map(dm3, cx));
            let v = view.read(cx);
            assert!(v.inline_quote_slots.is_empty());
        });
        cx.run_until_parked();
        assert_eq!(*removed_events.borrow(), vec![vec![77]]);
    }

    #[gpui::test]
    fn test_custom_file_icon_painter_invoked_for_headers(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
        let mut mb = MultiBuffer::new();
        let buf = Buffer::new("src/main.rs", vec!["fn main() {}".into()], 1, 0, 0);
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/main.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let painted_paths: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let paths_for_painter = Arc::clone(&painted_paths);
        let painter: PaintFileIconFn = Arc::new(move |file_path, bounds, _, _, _, _, _| {
            assert!(f32::from(bounds.size.width) > 0.0);
            assert!(f32::from(bounds.size.height) > 0.0);
            if let Ok(mut guard) = paths_for_painter.lock() {
                guard.push(file_path.to_string());
            }
        });

        let (_view, _window) = cx.add_window_view(|_, cx| {
            MultiBufferView::new(dm, theme, cx).with_file_icon_painter(Some(painter))
        });
        cx.run_until_parked();

        let recorded = painted_paths.lock().expect("lock").clone();
        assert!(
            recorded.iter().any(|p| p == "src/main.rs"),
            "expected header icon painter to receive src/main.rs, got {recorded:?}"
        );
    }

    #[gpui::test]
    fn test_markdown_header_preview_button_emits_event(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
        use std::cell::RefCell;

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let buf = Buffer::new("docs/README.md", vec!["# Hello".into()], 1, 0, 0);
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "docs/README.md",
            FileDiffStatus::Unmodified,
            0..1,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));

        let events: Rc<RefCell<Vec<MultiBufferEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sub = events.clone();
        let preview_pt = cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
                events_sub.borrow_mut().push(ev.clone());
            })
            .detach();
            window.draw(cx).clear(cx);
            let vp = window.viewport_size();
            point(vp.width - px(44.0), px(17.0))
        });

        cx.simulate_mouse_move(preview_pt, None, gpui::Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(
                view.read(cx).hovered_preview_file.as_deref(),
                Some("docs/README.md")
            );
        });

        cx.simulate_mouse_down(preview_pt, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(preview_pt, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(
                *events.borrow(),
                vec![MultiBufferEvent::PreviewMarkdownRequested(
                    "docs/README.md".to_string()
                )]
            );
        });
    }

    #[gpui::test]
    fn test_editable_typing_undo_redo_and_deleted_line_guard(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{
            Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
        };
        use std::cell::RefCell;

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let hunk = DiffHunk::new(
            1..3,
            1..3,
            vec![
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "fn main() {".into(),
                    old_lineno: Some(1),
                    new_lineno: Some(1),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "    old();".into(),
                    old_lineno: Some(2),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "    new();".into(),
                    old_lineno: None,
                    new_lineno: Some(2),
                    word_diff_ranges: None,
                },
            ],
        );
        let buf = Buffer::new(
            "src/main.rs",
            vec!["fn main() {".into(), "    new();".into()],
            1,
            1,
            1,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/main.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(Arc::new(hunk)),
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        let edited_events: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let edited_sub = edited_events.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
                if let MultiBufferEvent::Edited { dirty_files, .. } = ev {
                    edited_sub.borrow_mut().push(dirty_files.clone());
                }
            })
            .detach();
            view.update(cx, |v, cx| {
                // Row 2 is the Deleted line ("    old();") - typing on it must be rejected.
                v.selection = Some(Selection::caret(DisplayPoint::new(2, 4)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("x");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                edited_events.borrow().is_empty(),
                "must not edit Deleted diff line"
            );
            view.update(cx, |v, cx| {
                // Row 3 is the Added line ("    new();"), place caret at end.
                v.selection = Some(Selection::caret(DisplayPoint::new(3, 10)));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        // Typing burst " abc" (includes space!) coalesces into 1 undo step.
        cx.simulate_keystrokes("space a");
        cx.simulate_keystrokes("b");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(v.code_line_text(3), Some("    new(); ab"));
            assert!(v.display_map.multi_buffer.has_dirty_buffers());
        });

        // Undo coalesced burst
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.apply_undo_redo(false, cx));
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(v.code_line_text(3), Some("    new();"));
        });

        // Redo restores coalesced burst
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.apply_undo_redo(true, cx));
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(v.code_line_text(3), Some("    new(); ab"));
        });

        // Insert newline & backspace back
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.insert_text_at_selection("\n    tail();", false, cx));
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(v.code_line_text(3), Some("    new(); ab"));
            assert_eq!(v.code_line_text(4), Some("    tail();"));
        });
    }

    #[gpui::test]
    fn test_editing_clean_file_shows_live_diff_lines_and_undo_restores_clean(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::display::ResolvedDisplayLine;
        use crate::multibuffer::{Buffer, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer};

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_lines(
            "src/clean.rs",
            vec![
                "fn greet() {".into(),
                "    println!(\"hi\");".into(),
                "}".into(),
            ],
            true,
            None,
            None,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/clean.rs",
            FileDiffStatus::Unmodified,
            0..3,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                // Row 0 = Header, Row 1 = "fn greet() {", Row 2 = "    println!("hi");"
                v.selection = Some(Selection::caret(DisplayPoint::new(2, 16)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        // Typing '!' turns clean line 2 into Deleted (row 2) + Added (row 3) and places cursor on row 3.
        cx.simulate_keystrokes("!");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert!(matches!(
                v.display_map.resolve_display_line(2),
                Some(ResolvedDisplayLine::Code {
                    diff_kind: DiffLineKind::Deleted,
                    text: "    println!(\"hi\");",
                    ..
                })
            ));
            assert!(matches!(
                v.display_map.resolve_display_line(3),
                Some(ResolvedDisplayLine::Code {
                    diff_kind: DiffLineKind::Added,
                    text: "    println!(\"hi!\");",
                    word_diff_ranges,
                    ..
                }) if !word_diff_ranges.is_empty()
            ));
            assert_eq!(v.selection.map(|s| s.head.row), Some(3));
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.total_additions, 1);
            assert_eq!(b.total_deletions, 1);
        });

        // Subsequent keystroke keeps editing the Added line (row 3), not the Deleted line.
        cx.simulate_keystrokes("?");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(v.code_line_text(3), Some("    println!(\"hi!?\");"));
        });

        // Undo reverts the coalesced typing burst back to clean state without +/- lines.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.apply_undo_redo(false, cx));
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_none());
            assert!(matches!(
                v.display_map.resolve_display_line(2),
                Some(ResolvedDisplayLine::Code {
                    diff_kind: DiffLineKind::Unchanged,
                    text: "    println!(\"hi\");",
                    ..
                })
            ));
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.total_additions, 0);
            assert_eq!(b.total_deletions, 0);
        });
    }

    #[gpui::test]
    fn test_editable_clipboard_cut_copy_paste_and_multiline_selection_replace(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_lines(
            "src/clip.rs",
            vec!["alpha beta".into(), "gamma delta".into()],
            true,
            None,
            None,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/clip.rs",
            FileDiffStatus::Unmodified,
            0..2,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        // Select "alpha" on row 1 via shift-right, copy, paste at end of row 2.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("shift-right shift-right shift-right shift-right shift-right");
        cx.simulate_keystrokes("cmd-c");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).selected_text(), "alpha");
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(2, 11)));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("space cmd-v");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            // Row 1 = "alpha beta" (unchanged), Row 2 = Deleted("gamma delta"), Row 3 = Added("gamma delta alpha").
            assert_eq!(v.code_line_text(1), Some("alpha beta"));
            assert_eq!(v.code_line_text(3), Some("gamma delta alpha"));
        });

        // Selection spanning a Deleted row (row 2) is guarded by range_has_deleted_lines.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection = Some(Selection {
                    anchor: DisplayPoint::new(1, 6),
                    head: DisplayPoint::new(3, 6),
                });
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("cmd-x");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .lines_vec(),
                vec!["alpha beta".to_string(), "gamma delta alpha".to_string()]
            );
            // Split line 1 with Enter so two consecutive Added rows exist without a Deleted row between them.
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 6)));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            view.update(cx, |v, cx| {
                let row0 = (0..v.display_map.total_display_lines())
                    .find(|&r| v.code_line_text(r) == Some("alpha "))
                    .expect("row0");
                let row1 = (0..v.display_map.total_display_lines())
                    .find(|&r| v.code_line_text(r) == Some("beta"))
                    .expect("row1");
                v.selection = Some(Selection {
                    anchor: DisplayPoint::new(row0, 6),
                    head: DisplayPoint::new(row1, 4),
                });
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("cmd-x");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(
                v.display_map
                    .multi_buffer
                    .buffer(id)
                    .expect("buf")
                    .lines_vec(),
                vec!["alpha ".to_string(), "gamma delta alpha".to_string()]
            );
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()),
                Some("\nbeta".to_string())
            );
        });
        // Undo Cut -> Undo Enter -> Undo Paste -> restores clean 2 lines without Deleted rows.
        cx.simulate_keystrokes("cmd-z");
        cx.simulate_keystrokes("cmd-z");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(
                b.lines_vec(),
                vec!["alpha beta".to_string(), "gamma delta alpha".to_string()]
            );
        });

        // Undo Paste ("alpha"), then Undo typing (" ") -> restores clean 2 lines without Deleted rows.
        cx.simulate_keystrokes("cmd-z");
        cx.simulate_keystrokes("cmd-z");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_none());
        });

        // Select All + type replacement overwrites entire buffer in one edit, then Redo/Undo works.
        cx.simulate_keystrokes("cmd-a o k");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.lines_vec(), vec!["ok".to_string()]);
        });
        cx.simulate_keystrokes("cmd-z cmd-z");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(
                b.lines_vec(),
                vec!["alpha beta".to_string(), "gamma delta".to_string()]
            );
        });
        cx.simulate_keystrokes("cmd-shift-z cmd-shift-z");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.lines_vec(), vec!["ok".to_string()]);
        });
    }

    #[gpui::test]
    fn test_editable_backspace_delete_word_tab_enter_and_line_joining(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_lines(
            "src/keys.rs",
            vec!["foo bar baz".into(), "second".into()],
            true,
            None,
            None,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/keys.rs",
            FileDiffStatus::Unmodified,
            0..2,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        // Tab at start of row 1 inserts 4 spaces; alt-delete deletes "foo"; alt-backspace deletes word backward.
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("tab alt-delete");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line(0), Some("     bar baz"));
            // Move caret to end of buffer line 0 and alt-backspace ("baz").
            let added_row = (0..v.display_map.total_display_lines())
                .find(|&r| v.code_line_text(r) == Some("     bar baz"))
                .expect("added row");
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(added_row, 12)));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("alt-backspace");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line(0), Some("     bar "));
        });

        // Enter splits line at caret, then backspace at col 0 joins them back.
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line_count(), 3);
            assert_eq!(b.line(0), Some("     bar "));
            assert_eq!(b.line(1), Some(""));
            assert_eq!(b.line(2), Some("second"));
            assert_eq!(v.selection.map(|s| s.head.col), Some(0));
        });
        cx.simulate_keystrokes("backspace");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line_count(), 2);
            assert_eq!(b.line(0), Some("     bar "));
            assert_eq!(b.line(1), Some("second"));
        });

        // Delete at end of line 0 joins line 1 onto line 0, then cmd-backspace deletes to line start.
        cx.simulate_keystrokes("delete");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line_count(), 1);
            assert_eq!(b.line(0), Some("     bar second"));
        });
        cx.simulate_keystrokes("end cmd-backspace");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line(0), Some(""));
        });
    }

    #[gpui::test]
    fn test_editable_unicode_and_read_only_guard(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_lines(
            "src/i18n.rs",
            vec!["Привет 🌍 мир".into()],
            true,
            None,
            None,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "src/i18n.rs",
            FileDiffStatus::Unmodified,
            0..1,
            None,
            true,
        ));
        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        // Put caret at end of UTF-8 line and backspace multi-byte Cyrillic chars cleanly.
        let end_col = "Привет 🌍 мир".len();
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, end_col)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("backspace backspace backspace backspace !");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line(0), Some("Привет 🌍!"));
        });

        // Select "Привет" and copy while editable, then disable editing via set_editable(false).
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                let added_row = (0..v.display_map.total_display_lines())
                    .find(|&r| v.code_line_text(r) == Some("Привет 🌍!"))
                    .expect("added row");
                v.selection = Some(Selection {
                    anchor: DisplayPoint::new(added_row, 0),
                    head: DisplayPoint::new(added_row, "Привет".len()),
                });
                v.set_editable(false, cx);
            });
            window.draw(cx).clear(cx);
        });

        // Copy still works in read-only mode, while typing/cut/paste/backspace/enter/undo are blocked.
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some("Привет".to_string())
        );
        cx.simulate_keystrokes("x backspace enter tab cmd-x cmd-v cmd-z");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            let b = v.display_map.multi_buffer.buffer(id).expect("buf");
            assert_eq!(b.line(0), Some("Привет 🌍!"));
        });
    }

    #[gpui::test]
    fn test_editable_cross_excerpt_guard_and_live_search_matches(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
        use std::cell::RefCell;

        cx.update(crate::init);

        let mut mb = MultiBuffer::new();
        let b1 = Buffer::from_disk_lines("a.rs", vec!["let needle = 1;".into()], true, None, None);
        let b2 = Buffer::from_disk_lines("b.rs", vec!["let needle = 2;".into()], true, None, None);
        let id1 = mb.add_buffer(b1);
        let id2 = mb.add_buffer(b2);
        mb.add_excerpt(Excerpt::new(
            id1,
            "a.rs",
            FileDiffStatus::Unmodified,
            0..1,
            None,
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id2,
            "b.rs",
            FileDiffStatus::Unmodified,
            0..1,
            None,
            false,
        ));

        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        let edited_events: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
        let edited_count = edited_events.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| {
                if matches!(ev, MultiBufferEvent::Edited { .. }) {
                    *edited_count.borrow_mut() += 1;
                }
            })
            .detach();
            // Select across excerpt 1 and excerpt 2 (spanning file header) -> edit must be ignored.
            view.update(cx, |v, cx| {
                let first = v.first_code_line().expect("first");
                let last = v.last_code_line().expect("last");
                v.selection = Some(Selection {
                    anchor: DisplayPoint::new(first, 0),
                    head: DisplayPoint::new(last, 3),
                });
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("x backspace cmd-x");
        assert_eq!(*edited_events.borrow(), 0);

        // Open search for "needle" (2 matches), keep search bar visible while editing buffer,
        // and verify search match count updates live on edit and reverts on undo.
        cx.simulate_keystrokes("cmd-f n e e d l e");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(
                view.read(cx)
                    .search
                    .results
                    .as_ref()
                    .map_or(0, |r| r.matches.len()),
                2
            );
            view.update(cx, |v, cx| {
                let row1 = v.first_code_line().expect("row 1");
                v.selection = Some(Selection::caret(DisplayPoint::new(row1, 10)));
                assert!(v.insert_text_at_selection("_needle", false, cx));
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            // 1 match in Deleted("let needle = 1;") + 2 matches in Added("let needle_needle = 1;") + 1 in b.rs = 4
            assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 4);
        });
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.apply_undo_redo(false, cx));
            });
            window.draw(cx).clear(cx);
            let v = view.read(cx);
            assert_eq!(v.search.results.as_ref().map_or(0, |r| r.matches.len()), 2);
        });
    }

    #[gpui::test]
    fn test_1m_line_multibuffer_editing_latency_and_correctness(cx: &mut gpui::TestAppContext) {
        use crate::{Buffer, Excerpt, FileDiffStatus, init};
        use std::time::{Duration, Instant};

        cx.update(init);

        let mut mb = MultiBuffer::new();
        let file_count = 1_000usize;
        let lines_per_file = 1_000usize;
        let shared_lines: Vec<String> = (0..lines_per_file)
            .map(|row| format!("let line_{row} = {row};"))
            .collect();

        for i in 0..file_count {
            let path = format!("src/mod_{i:04}.rs");
            let buf = Buffer::new(path.as_str(), shared_lines.clone(), 1, 0, 0);
            let id = mb.add_buffer(buf);
            mb.add_excerpt(Excerpt::new(
                id,
                path.as_str(),
                FileDiffStatus::Modified,
                0..lines_per_file,
                None,
                true,
            ));
        }

        let dm = Arc::new(DisplayMap::new(mb));
        assert!(dm.total_display_lines() >= 1_000_000);
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) =
            cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx).with_editable(true));

        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 0)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        let mut max_key = Duration::ZERO;
        for ch in ["x", "y", "z", "backspace", "enter", "w", "cmd-z"] {
            let t = Instant::now();
            cx.simulate_keystrokes(ch);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            max_key = max_key.max(t.elapsed());
        }

        // After "xyz" -> backspace -> enter -> "w" -> cmd-z (undoes "w"),
        // buffer starts with Added("xy") followed by Unchanged("let line_0 = 0;").
        view.read_with(cx, |v, _| {
            assert_eq!(v.code_line_text(1), Some("xy"));
            assert_eq!(v.code_line_text(2), Some("let line_0 = 0;"));
            assert!(v.display_map.multi_buffer.has_dirty_buffers());
        });

        let budget = if cfg!(debug_assertions) {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(10)
        };
        assert!(
            max_key < budget,
            "1M-line MultiBuffer keystroke latency {max_key:?} exceeded budget {budget:?}"
        );
    }

    #[gpui::test]
    fn test_gutter_expand_preserves_cursor_quotes_scroll_and_fold_gap_is_non_interactive(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::multibuffer::{
            Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
        };
        use std::cell::RefCell;

        cx.update(crate::init);

        let dir = std::env::temp_dir().join(format!(
            "aera-view-expand-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("expand.rs");
        let content = (1..=110)
            .map(|i| format!("let line_{i} = {i};"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, content).expect("write file");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());
        let h1 = Arc::new(DiffHunk::new(
            10..11,
            10..11,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "let line_10 = 10;".to_string(),
                old_lineno: None,
                new_lineno: Some(10),
                word_diff_ranges: None,
            }],
        ));
        let mut h2_lines = Vec::new();
        for i in 20..=90usize {
            h2_lines.push(DiffLine {
                kind: if i == 20 {
                    DiffLineKind::Added
                } else {
                    DiffLineKind::Unchanged
                },
                text: format!("let line_{i} = {i};"),
                old_lineno: (i != 20).then_some(i),
                new_lineno: Some(i),
                word_diff_ranges: None,
            });
        }
        let h2 = Arc::new(DiffHunk::new(20..91, 20..91, h2_lines));
        let mut buf = Buffer::new_lazy_diff("expand.rs", 2, 72, 2, 0);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "expand.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(h1),
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "expand.rs",
            FileDiffStatus::Modified,
            1..72,
            Some(h2),
            false,
        ));

        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));

        let expanded_events: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
        let remapped_events: Rc<RefCell<Vec<RemappedInlineQuoteSlot>>> =
            Rc::new(RefCell::new(Vec::new()));
        let exp_counter = expanded_events.clone();
        let remap_log = remapped_events.clone();

        let fold_gap_pt = cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &MultiBufferEvent, _| match ev {
                MultiBufferEvent::ExcerptExpanded => *exp_counter.borrow_mut() += 1,
                MultiBufferEvent::InlineQuoteSlotsRemapped(items) => {
                    remap_log.borrow_mut().extend(items.iter().cloned());
                }
                _ => {}
            })
            .detach();
            window.draw(cx).clear(cx);
            gpui::point(gpui::px(24.0), gpui::px(HEADER_HEIGHT + 8.0))
        });

        // Verify FoldGap row is strictly non-interactive: hovering or clicking it does nothing.
        cx.simulate_mouse_move(fold_gap_pt, None, gpui::Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(v.hovered_expand_line, None));
        cx.simulate_mouse_down(
            fold_gap_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            fold_gap_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert_eq!(*expanded_events.borrow(), 0);

        // Insert inline quote, selection and scroll offset, then expand UP via gutter on row 2 (line_10).
        let line_2_screen_y = cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                // Row layout before expand:
                // 0: Header, 1: FoldGap(top 9), 2: line_10 (UpAndDown), 3: FoldGap(mid 9), 4: line_20, 5: InlineQuote, 6: line_21, ...
                v.insert_inline_quote_slot(
                    InlineQuoteSlot {
                        block: InlineQuoteBlock {
                            id: 77,
                            excerpt_index: 1,
                            after_code_offset: 0,
                            height_in_lines: 1,
                        },
                        highlight: QuoteHighlightRange {
                            block_id: 77,
                            start_excerpt_index: 1,
                            start_code_offset: 0,
                            start_col: 4,
                            end_excerpt_index: 1,
                            end_code_offset: 0,
                            end_col: 11,
                        },
                        render: Arc::new(|_, _| gpui::Empty.into_any_element()),
                    },
                    cx,
                );
                v.selection = Some(Selection {
                    anchor: DisplayPoint::new(4, 4),
                    head: DisplayPoint::new(6, 8),
                });
                v.current_scroll_y = 60.0;
                v.target_scroll_y = 60.0;
            });
            window.draw(cx).clear(cx);
            view.read_with(cx, |v, _| {
                v.display_map
                    .y_for_line(2, v.theme.line_height, HEADER_HEIGHT)
                    - v.current_scroll_y
            })
        });

        cx.update(|window, cx| {
            let expand_info = match view.read(cx).display_map.resolve_display_line(2) {
                Some(ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => info,
                other => panic!("expected expandable code line, got {other:?}"),
            };
            let ok = view.update(cx, |v, cx| {
                v.expand_from_gutter(2, expand_info, true, false, cx)
            });
            assert!(ok);
            window.draw(cx).clear(cx);
        });

        view.read_with(cx, |v, _| {
            assert_eq!(*expanded_events.borrow(), 1);
            // Expanding excerpt 0 up did not change excerpt 1's (excerpt_index, code_offset).
            assert!(remapped_events.borrow().is_empty());
            let sel = v.selection.expect("selection preserved");
            assert_eq!(v.code_line_text(sel.anchor.row), Some("let line_20 = 20;"));
            assert_eq!(v.code_line_text(sel.head.row), Some("let line_21 = 21;"));
            assert_eq!(sel.anchor.col, 4);
            assert_eq!(sel.head.col, 8);

            // Row 2 (line_10) moved down to row 7; pixel scroll anchor kept it at line_2_screen_y!
            assert_eq!(v.code_line_text(7), Some("let line_10 = 10;"));
            let new_line_10_screen_y =
                v.display_map
                    .y_for_line(7, v.theme.line_height, HEADER_HEIGHT)
                    - v.current_scroll_y;
            assert!((new_line_10_screen_y - line_2_screen_y).abs() < 0.01);
            assert!((v.target_scroll_y - v.current_scroll_y).abs() < 0.01);
            // Bottom fold gap now knows exact remaining count (20 lines: 91..=110)
            assert!(v.display_map.excerpt_locations[1].bottom_is_count_known);
            assert_eq!(v.display_map.excerpt_locations[1].bottom_hidden, 20);
        });

        // Now expand DOWN from excerpt 0's bottom code line twice (5 + 5 lines across the 9-line gap),
        // merging excerpt 0 + excerpt 1 and remapping the inline quote slot from excerpt 1 to excerpt 0!
        let (line_10_row, line_10_screen_y) = view.read_with(cx, |v, _| {
            let r = v.display_map.excerpt_locations[0].display_range.end - 2;
            let sy = v
                .display_map
                .y_for_line(r, v.theme.line_height, HEADER_HEIGHT)
                - v.current_scroll_y;
            (r, sy)
        });
        cx.update(|window, cx| {
            let info1 = match view.read(cx).display_map.resolve_display_line(line_10_row) {
                Some(ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => info,
                other => panic!("expected expandable bottom code line, got {other:?}"),
            };
            assert!(view.update(cx, |v, cx| v.expand_from_gutter(
                line_10_row,
                info1,
                false,
                false,
                cx
            )));
            window.draw(cx).clear(cx);

            let bottom_row_2 = view.read(cx).display_map.excerpt_locations[0]
                .display_range
                .end
                - 2;
            let info2 = match view.read(cx).display_map.resolve_display_line(bottom_row_2) {
                Some(ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => info,
                other => {
                    panic!("expected expandable bottom code line after first step, got {other:?}")
                }
            };
            assert!(view.update(cx, |v, cx| v.expand_from_gutter(
                bottom_row_2,
                info2,
                false,
                false,
                cx
            )));
            window.draw(cx).clear(cx);
        });

        view.read_with(cx, |v, _| {
            assert_eq!(*expanded_events.borrow(), 3);
            assert_eq!(v.display_map.excerpt_locations.len(), 1);
            assert!(!remapped_events.borrow().is_empty());

            let slot = &v.inline_quote_slots[0];
            assert_eq!(slot.highlight.start_excerpt_index, 0);
            assert_eq!(
                v.display_map.code_text_for_anchor(
                    slot.highlight.start_excerpt_index,
                    slot.highlight.start_code_offset,
                ),
                Some("let line_20 = 20;")
            );

            let sel = v.selection.expect("selection preserved across merge");
            assert_eq!(v.code_line_text(sel.anchor.row), Some("let line_20 = 20;"));
            assert_eq!(v.code_line_text(sel.head.row), Some("let line_21 = 21;"));
            assert_eq!(v.code_line_text(line_10_row), Some("let line_10 = 10;"));
            let merged_line_10_screen_y =
                v.display_map
                    .y_for_line(line_10_row, v.theme.line_height, HEADER_HEIGHT)
                    - v.current_scroll_y;
            assert!((merged_line_10_screen_y - line_10_screen_y).abs() < 0.01);
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn test_shift_click_expand_all_and_one_line_hunk_split_hit_test(cx: &mut gpui::TestAppContext) {
        use crate::multibuffer::{
            Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
        };

        cx.update(crate::init);

        let dir = std::env::temp_dir().join(format!(
            "aera-view-click-expand-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("split.rs");
        let content = (1..=30)
            .map(|i| format!("row_{i}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, content).expect("write file");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());
        let h1 = Arc::new(DiffHunk::new(
            15..16,
            15..16,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "row_15".to_string(),
                old_lineno: None,
                new_lineno: Some(15),
                word_diff_ranges: None,
            }],
        ));
        let mut buf = Buffer::new_lazy_diff("split.rs", 1, 1, 1, 0);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "split.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(h1),
            true,
        ));

        let dm = Arc::new(DisplayMap::new(mb));
        let theme = Arc::new(MultiBufferTheme::default());
        let (view, cx) = cx.add_window_view(|_, cx| MultiBufferView::new(dm, theme, cx));

        // 1-line hunk at display row 2 (Header=0, TopGap=1, row_15=2, BottomGap=3).
        // Simulate mouse move + top-half gutter click -> expands UP by 5 lines (rows 10..=15).
        let click_top = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let y2 = view.read_with(cx, |v, _| {
                (v.display_map
                    .y_for_line(2, v.theme.line_height, HEADER_HEIGHT)
                    - v.current_scroll_y) as f32
            });
            gpui::point(gpui::px(12.0), gpui::px(y2 + 4.0))
        });
        cx.simulate_mouse_move(click_top, None, gpui::Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(v.hovered_expand_line, Some(2)));
        cx.simulate_mouse_down(
            click_top,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            click_top,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        view.read_with(cx, |v, _| {
            assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 9..15);
            assert_eq!(v.code_line_text(2), Some("row_10"));
            assert_eq!(v.code_line_text(7), Some("row_15"));
        });

        // Now bottom line (row 7, "row_15") has ExpandDirection::Down; Shift+Click expands full file!
        let shift_pt = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let y7 = view.read_with(cx, |v, _| {
                (v.display_map
                    .y_for_line(7, v.theme.line_height, HEADER_HEIGHT)
                    - v.current_scroll_y) as f32
            });
            gpui::point(gpui::px(12.0), gpui::px(y7 + 12.0))
        });
        let shift_mods = gpui::Modifiers {
            shift: true,
            ..Default::default()
        };
        cx.simulate_mouse_down(shift_pt, gpui::MouseButton::Left, shift_mods);
        cx.simulate_mouse_up(shift_pt, gpui::MouseButton::Left, shift_mods);
        view.read_with(cx, |v, _| {
            assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 0..30);
            assert!(!v.display_map.excerpt_locations[0].has_top_gap);
            assert!(!v.display_map.excerpt_locations[0].has_bottom_gap);
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}
