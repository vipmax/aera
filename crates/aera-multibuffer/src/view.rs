use crate::display::{DisplayMap, ResolvedDisplayLine};
use crate::element::{HEADER_HEIGHT, MultiBufferElement, ShapeCache};
use crate::search::{
    SearchCommand, SearchMatch, SearchMoveUnit, SearchResults, SearchState,
    find_case_insensitive_ascii_or_utf8, parse_search_command,
};
use crate::theme::MultiBufferTheme;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, TextAlign, TextRun, Window, actions, canvas, div, fill, font, point, prelude::*, px,
    size,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

actions!(
    multi_buffer,
    [
        Copy,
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
pub enum MultiBufferEvent {
    CloseFileRequested(String),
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

    pub selection: Option<Selection>,
    pub is_selecting: bool,
    pub selection_mode: SelectionMode,
    pub goal_char_col: Option<usize>,
    pub cursor_visible: bool,
    last_cursor_activity: Instant,
    _blink_task: gpui::Task<()>,

    pub search: SearchState,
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
            selection: None,
            is_selecting: false,
            selection_mode: SelectionMode::Char,
            goal_char_col: None,
            cursor_visible: true,
            last_cursor_activity: Instant::now(),
            _blink_task,
            search: SearchState::default(),
        }
    }

    pub fn reset_cursor_blink(&mut self) {
        self.cursor_visible = true;
        self.last_cursor_activity = Instant::now();
    }

    pub fn set_display_map(&mut self, display_map: Arc<DisplayMap>, cx: &mut Context<Self>) {
        self.display_map = display_map;
        self.cache.borrow_mut().clear();
        self.current_scroll_x = 0.0;
        self.target_scroll_x = 0.0;
        self.max_code_width = 0.0;
        self.hovered_close_file = None;
        self.selection = None;
        self.is_selecting = false;
        self.goal_char_col = None;
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        }
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: Arc<MultiBufferTheme>, cx: &mut Context<Self>) {
        self.theme = theme;
        self.cache.borrow_mut().clear();
        cx.notify();
    }

    pub fn request_close_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        cx.emit(MultiBufferEvent::CloseFileRequested(file_path));
    }

    pub fn toggle_collapse(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        let mut mb = (*self.display_map.multi_buffer).clone();
        mb.toggle_collapse(excerpt_idx);
        self.set_display_map(Arc::new(DisplayMap::new(mb)), cx);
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
        self.set_display_map(Arc::new(DisplayMap::new(mb)), cx);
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
        let font_size = px(12.0);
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
}

impl Render for MultiBufferView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .size_full()
                    .track_focus(&self.focus_handle)
                    .key_context("MultiBuffer")
                    .cursor(if self.hovered_close_file.is_some() {
                        CursorStyle::PointingHand
                    } else {
                        CursorStyle::IBeam
                    })
                    .on_action(cx.listener(Self::find))
                    .on_action(cx.listener(Self::find_next))
                    .on_action(cx.listener(Self::find_prev))
                    .on_action(cx.listener(Self::copy))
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
}
