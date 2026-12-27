use crate::display::{
    CodeLineAnchor, DisplayMap, ExpandDirection, ExpandInfo, InlineQuoteBlock, ResolvedDisplayLine,
    ScrollAnchor,
};
#[cfg(test)]
use crate::element::HEADER_HEIGHT;
use crate::element::{MultiBufferElement, ShapeCache, clamp_finite_f64};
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
    StatefulInteractiveElement, Styled, Subscription, TextAlign, TextRun, Window, actions, canvas,
    div, fill, point, prelude::*, px, size,
};
use std::cell::{Cell, RefCell};
use std::ops::Range;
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
        DeleteToLineEnd,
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
        MoveToDocStart,
        MoveToDocEnd,
        SelectToDocStart,
        SelectToDocEnd,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        Find,
        FindNext,
        FindPrev,
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("MultiBuffer")),
        KeyBinding::new("delete", Delete, Some("MultiBuffer")),
        KeyBinding::new("enter", InsertNewline, Some("MultiBuffer")),
        KeyBinding::new("tab", InsertTab, Some("MultiBuffer")),
        KeyBinding::new("escape", ClearSelection, Some("MultiBuffer")),
        KeyBinding::new("left", MoveLeft, Some("MultiBuffer")),
        KeyBinding::new("right", MoveRight, Some("MultiBuffer")),
        KeyBinding::new("up", MoveUp, Some("MultiBuffer")),
        KeyBinding::new("down", MoveDown, Some("MultiBuffer")),
        KeyBinding::new("shift-left", SelectLeft, Some("MultiBuffer")),
        KeyBinding::new("shift-right", SelectRight, Some("MultiBuffer")),
        KeyBinding::new("shift-up", SelectUp, Some("MultiBuffer")),
        KeyBinding::new("shift-down", SelectDown, Some("MultiBuffer")),
        KeyBinding::new("home", MoveToLineStart, Some("MultiBuffer")),
        KeyBinding::new("end", MoveToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("shift-home", SelectToLineStart, Some("MultiBuffer")),
        KeyBinding::new("shift-end", SelectToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("pageup", PageUp, Some("MultiBuffer")),
        KeyBinding::new("pagedown", PageDown, Some("MultiBuffer")),
        KeyBinding::new("shift-pageup", SelectPageUp, Some("MultiBuffer")),
        KeyBinding::new("shift-pagedown", SelectPageDown, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-f", Find, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-g", FindNext, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-shift-g", FindPrev, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-g", FindNext, Some("MultiBufferSearch")),
        aera_ui::key_binding(cx, "secondary-shift-g", FindPrev, Some("MultiBufferSearch")),
        aera_ui::key_binding(cx, "secondary-c", Copy, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-x", Cut, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-v", Paste, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-z", Undo, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-shift-z", Redo, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-s", Save, Some("MultiBuffer")),
        aera_ui::key_binding(cx, "secondary-a", SelectAll, Some("MultiBuffer")),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("alt-backspace", DeleteWordBackward, Some("MultiBuffer")),
        KeyBinding::new("alt-delete", DeleteWordForward, Some("MultiBuffer")),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-delete", DeleteToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("alt-left", MoveToPrevWord, Some("MultiBuffer")),
        KeyBinding::new("alt-right", MoveToNextWord, Some("MultiBuffer")),
        KeyBinding::new("alt-shift-left", SelectToPrevWord, Some("MultiBuffer")),
        KeyBinding::new("alt-shift-right", SelectToNextWord, Some("MultiBuffer")),
        KeyBinding::new("cmd-left", MoveToLineStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-right", MoveToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-left", SelectToLineStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-right", SelectToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("cmd-up", MoveToDocStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-down", MoveToDocEnd, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-up", SelectToDocStart, Some("MultiBuffer")),
        KeyBinding::new("cmd-shift-down", SelectToDocEnd, Some("MultiBuffer")),
        KeyBinding::new("ctrl-a", MoveToLineStart, Some("MultiBuffer")),
        KeyBinding::new("ctrl-e", MoveToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("ctrl-k", DeleteToLineEnd, Some("MultiBuffer")),
        KeyBinding::new("ctrl-u", DeleteToLineStart, Some("MultiBuffer")),
        KeyBinding::new("ctrl-w", DeleteWordBackward, Some("MultiBuffer")),
        KeyBinding::new("ctrl-d", Delete, Some("MultiBuffer")),
        KeyBinding::new("ctrl-h", Backspace, Some("MultiBuffer")),
        KeyBinding::new("ctrl-b", MoveLeft, Some("MultiBuffer")),
        KeyBinding::new("ctrl-f", MoveRight, Some("MultiBuffer")),
        KeyBinding::new("ctrl-p", MoveUp, Some("MultiBuffer")),
        KeyBinding::new("ctrl-n", MoveDown, Some("MultiBuffer")),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("f3", FindNext, Some("MultiBuffer")),
        KeyBinding::new("shift-f3", FindPrev, Some("MultiBuffer")),
        KeyBinding::new("f3", FindNext, Some("MultiBufferSearch")),
        KeyBinding::new("shift-f3", FindPrev, Some("MultiBufferSearch")),
        KeyBinding::new("ctrl-y", Redo, Some("MultiBuffer")),
        KeyBinding::new("ctrl-backspace", DeleteWordBackward, Some("MultiBuffer")),
        KeyBinding::new("ctrl-delete", DeleteWordForward, Some("MultiBuffer")),
        KeyBinding::new("ctrl-left", MoveToPrevWord, Some("MultiBuffer")),
        KeyBinding::new("ctrl-right", MoveToNextWord, Some("MultiBuffer")),
        KeyBinding::new("ctrl-shift-left", SelectToPrevWord, Some("MultiBuffer")),
        KeyBinding::new("ctrl-shift-right", SelectToNextWord, Some("MultiBuffer")),
        KeyBinding::new("ctrl-home", MoveToDocStart, Some("MultiBuffer")),
        KeyBinding::new("ctrl-end", MoveToDocEnd, Some("MultiBuffer")),
        KeyBinding::new("ctrl-shift-home", SelectToDocStart, Some("MultiBuffer")),
        KeyBinding::new("ctrl-shift-end", SelectToDocEnd, Some("MultiBuffer")),
    ]);
}

/// Returns `true` if `path` has a recognized Markdown file extension.
pub fn is_markdown_file(path: &str) -> bool {
    aera_text::is_markdown_path(path)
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

/// Predicate returning `true` when an enclosing vertical scroll container (e.g. a chat
/// list) owns the active vertical scroll gesture and this embedded multi-buffer should
/// let vertical scroll events bubble through instead of hijacking momentum mid-scroll.
pub type DeferVerticalScrollFn = Rc<dyn Fn(&gpui::ScrollEvent) -> bool>;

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
    pub(crate) pending_reveal_row: Option<usize>,
    pub cache: Rc<RefCell<ShapeCache>>,
    pub last_event_time: Option<Instant>,
    pub last_frame_time: Option<Instant>,
    pub locked_scroll_axis: Option<ScrollAxis>,
    pub is_dragging_scrollbar: bool,
    pub is_hovering_scrollbar: bool,
    pub scrollbar_drag_offset_y: f64,
    pub last_scroll_activity: Option<Instant>,
    pub last_scroll_x_activity: Option<Instant>,
    pub(crate) last_vertical_scroll_move: Option<Instant>,
    pub(crate) last_vertical_scroll_event: Option<Instant>,
    pub(crate) vertical_gesture_locked: bool,
    pub hovered_close_file: Option<SharedString>,
    pub hovered_preview_file: Option<SharedString>,
    pub hovered_expand_line: Option<usize>,

    pub selection: Option<Selection>,
    pub is_selecting: bool,
    pub selection_mode: SelectionMode,
    pub goal_char_col: Option<usize>,
    pub cursor_visible: bool,
    last_cursor_activity: Instant,
    last_blink_activity: Instant,
    last_blink_selection: Option<Selection>,
    blink_task: Option<gpui::Task<()>>,
    blink_subscribed_window: Option<gpui::WindowId>,
    blink_focus_subscriptions: Vec<Subscription>,
    blink_painted_visible: Rc<Cell<bool>>,
    caret_painted_visible: Rc<Cell<bool>>,

    pub search: SearchState,

    pub is_editable: bool,
    pub inline_quote_enabled: bool,
    pub inline_quote_slots: Vec<InlineQuoteSlot>,
    pub pending_inline_focus: Option<FocusHandle>,
    pub file_icon_painter: Option<PaintFileIconFn>,
    pub(crate) defer_vertical_scroll: Option<DeferVerticalScrollFn>,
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

mod editing;
mod inline_quotes;
mod navigation;
mod search_bar;
#[cfg(test)]
mod tests;

impl MultiBufferView {
    pub fn new(
        display_map: Arc<DisplayMap>,
        theme: Arc<MultiBufferTheme>,
        cx: &mut Context<Self>,
    ) -> Self {
        let now = Instant::now();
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
            pending_reveal_row: None,
            cache: Rc::new(RefCell::new(ShapeCache::new())),
            last_event_time: None,
            last_frame_time: None,
            locked_scroll_axis: None,
            is_dragging_scrollbar: false,
            is_hovering_scrollbar: false,
            scrollbar_drag_offset_y: 0.0,
            last_scroll_activity: None,
            last_scroll_x_activity: None,
            last_vertical_scroll_move: None,
            last_vertical_scroll_event: None,
            vertical_gesture_locked: false,
            hovered_close_file: None,
            hovered_preview_file: None,
            hovered_expand_line: None,
            selection: None,
            is_selecting: false,
            selection_mode: SelectionMode::Char,
            goal_char_col: None,
            cursor_visible: true,
            last_cursor_activity: now,
            last_blink_activity: now,
            last_blink_selection: None,
            blink_task: None,
            blink_subscribed_window: None,
            blink_focus_subscriptions: Vec::new(),
            blink_painted_visible: Rc::new(Cell::new(false)),
            caret_painted_visible: Rc::new(Cell::new(true)),
            search: SearchState::default(),
            is_editable: false,
            inline_quote_enabled: false,
            inline_quote_slots: Vec::new(),
            pending_inline_focus: None,
            file_icon_painter: None,
            defer_vertical_scroll: None,
        }
    }

    #[must_use]
    pub(crate) fn has_blink_task(&self) -> bool {
        self.blink_task.is_some()
    }

    #[must_use]
    pub(crate) fn is_caret_painted_visible(&self) -> bool {
        self.caret_painted_visible.get()
    }

    pub(crate) fn set_blink_visible(&self, visible: bool) {
        self.caret_painted_visible.set(visible);
        self.blink_painted_visible.set(visible);
    }

    pub(crate) fn pause_blink_if_active(&mut self) {
        if self.blink_task.take().is_some() {
            self.cursor_visible = true;
        }
        self.blink_painted_visible.set(false);
        self.last_blink_activity = self.last_cursor_activity;
        self.last_blink_selection = self.selection;
    }

    pub(crate) fn resume_blink_from_paint(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.caret_painted_visible.set(true);
        self.blink_painted_visible.set(true);
        let window_active = window.is_window_active();
        let main_focused = self.focus_handle.is_focused(window);
        let search_focused = self.search_focus_handle.is_focused(window);
        if !self.should_blink_for_focus(window_active, main_focused, search_focused) {
            if self.blink_task.take().is_some() {
                self.cursor_visible = true;
            }
            self.blink_painted_visible.set(false);
            return;
        }
        if self.blink_task.is_none() {
            self.spawn_blink_task(cx, true);
        }
    }

    fn should_blink_for_focus(
        &self,
        window_active: bool,
        main_focused: bool,
        search_focused: bool,
    ) -> bool {
        window_active
            && ((main_focused
                && self.selection.is_some()
                && self.display_map.total_display_lines() > 0)
                || (search_focused && self.search.open && self.search.show_bar))
    }

    fn ensure_blink_focus_subscriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_id = window.window_handle().window_id();
        if self.blink_subscribed_window == Some(window_id)
            && !self.blink_focus_subscriptions.is_empty()
        {
            return;
        }
        self.blink_focus_subscriptions.clear();
        self.blink_subscribed_window = Some(window_id);
        let main_focus = self.focus_handle.clone();
        let search_focus = self.search_focus_handle.clone();
        self.blink_focus_subscriptions.extend([
            cx.on_focus(&main_focus, window, |this, window, cx| {
                this.handle_blink_focus_change(true, true, window, cx);
            }),
            cx.on_focus_out(&main_focus, window, |this, _, window, cx| {
                this.handle_blink_focus_change(false, false, window, cx);
            }),
            cx.on_focus(&search_focus, window, |this, window, cx| {
                this.handle_blink_focus_change(true, true, window, cx);
            }),
            cx.on_focus_out(&search_focus, window, |this, _, window, cx| {
                this.handle_blink_focus_change(false, false, window, cx);
            }),
            cx.on_focus_lost(window, |this, window, cx| {
                this.handle_blink_focus_change(false, false, window, cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.handle_blink_focus_change(true, false, window, cx);
            }),
        ]);
    }

    fn handle_blink_focus_change(
        &mut self,
        allow_spawn: bool,
        reset_visibility: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let had_task = self.blink_task.is_some();
        if !allow_spawn {
            let window_active = window.is_window_active();
            let main_focused = self.focus_handle.is_focused(window);
            let search_focused = self.search_focus_handle.is_focused(window);
            if !self.should_blink_for_focus(window_active, main_focused, search_focused) {
                if self.blink_task.take().is_some() {
                    self.cursor_visible = true;
                }
                self.blink_painted_visible.set(false);
                if !main_focused && !search_focused {
                    self.caret_painted_visible.set(true);
                }
                if had_task {
                    cx.notify();
                }
            }
            return;
        }
        if reset_visibility {
            self.caret_painted_visible.set(true);
        }
        self.sync_blink_task(window, cx);
        if had_task || self.blink_task.is_some() {
            cx.notify();
        }
    }

    fn sync_blink_task(&mut self, window: &Window, cx: &mut Context<Self>) {
        let window_active = window.is_window_active();
        let main_focused = self.focus_handle.is_focused(window);
        let search_focused = self.search_focus_handle.is_focused(window);
        if !self.should_blink_for_focus(window_active, main_focused, search_focused) {
            if self.blink_task.take().is_some() {
                self.cursor_visible = true;
            }
            self.blink_painted_visible.set(false);
            if !main_focused && !search_focused {
                self.caret_painted_visible.set(true);
            }
            return;
        }
        if self.blink_task.is_some() {
            return;
        }
        if self.last_cursor_activity != self.last_blink_activity
            || self.selection != self.last_blink_selection
        {
            self.caret_painted_visible.set(true);
        }
        if !self.caret_painted_visible.get() {
            return;
        }
        self.spawn_blink_task(cx, false);
    }

    fn spawn_blink_task(&mut self, cx: &mut Context<Self>, already_painted_visible: bool) {
        self.blink_painted_visible.set(already_painted_visible);
        self.last_blink_activity = self.last_cursor_activity;
        self.last_blink_selection = self.selection;
        self.cursor_visible = true;
        let main_focus = self.focus_handle.clone();
        let search_focus = self.search_focus_handle.clone();
        let painted_visible = Rc::clone(&self.blink_painted_visible);
        let caret_visible = Rc::clone(&self.caret_painted_visible);
        self.blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let (window_active, main_focused, search_focused) = cx
                    .update(|cx| {
                        cx.windows().iter().find_map(|w| {
                            w.update(cx, |_, window, _| {
                                if !window.is_window_active() {
                                    return None;
                                }
                                let main = main_focus.is_focused(window);
                                let search = search_focus.is_focused(window);
                                (main || search).then_some((true, main, search))
                            })
                            .ok()
                            .flatten()
                        })
                    })
                    .unwrap_or((false, false, false));
                let keep_going = this
                    .update(cx, |view, cx| {
                        if !view.should_blink_for_focus(window_active, main_focused, search_focused)
                        {
                            view.cursor_visible = true;
                            view.blink_task = None;
                            painted_visible.set(false);
                            caret_visible.set(true);
                            return false;
                        }
                        if !painted_visible.replace(false) {
                            view.cursor_visible = true;
                            view.blink_task = None;
                            caret_visible.set(false);
                            return false;
                        }
                        if view.last_cursor_activity.elapsed() >= Duration::from_millis(500) {
                            view.cursor_visible = !view.cursor_visible;
                            cx.notify();
                        } else if !view.cursor_visible {
                            view.cursor_visible = true;
                            cx.notify();
                        } else {
                            painted_visible.set(true);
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

    pub fn with_file_icon_painter(mut self, painter: Option<PaintFileIconFn>) -> Self {
        self.file_icon_painter = painter;
        self
    }

    /// Defers vertical scroll to an outer scrollable container while `defer(event)` returns
    /// `true`, and allows vertical scroll at the top/bottom boundary to bubble out when resting.
    pub fn with_defer_vertical_scroll(mut self, defer: DeferVerticalScrollFn) -> Self {
        self.defer_vertical_scroll = Some(defer);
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

    pub(super) fn capture_scroll_anchor_for_view(&self) -> Option<ScrollAnchor> {
        if self.current_scroll_y <= 0.0 && self.target_scroll_y <= 0.0 {
            return None;
        }
        self.display_map.capture_scroll_anchor(
            self.current_scroll_y.max(0.0),
            self.theme.line_height,
            self.theme.header_height(),
        )
    }

    pub(super) fn apply_scroll_anchor_restore(&mut self, anchor: Option<&ScrollAnchor>) {
        if self.display_map.total_display_lines() == 0 {
            self.current_scroll_y = 0.0;
            self.target_scroll_y = 0.0;
            self.current_scroll_x = 0.0;
            self.target_scroll_x = 0.0;
            self.max_code_width = 0.0;
            self.last_frame_time = None;
            return;
        }

        let header_h = self.theme.header_height();
        let total_h = self
            .display_map
            .total_height(self.theme.line_height, header_h);
        let max_scroll = if self.last_viewport_height > 0.0 {
            (total_h - self.last_viewport_height).max(0.0)
        } else {
            total_h.max(0.0)
        };
        let pending_delta = if self.target_scroll_y.is_finite() && self.current_scroll_y.is_finite()
        {
            self.target_scroll_y - self.current_scroll_y
        } else {
            0.0
        };

        let next_scroll = if let Some(anchor) = anchor {
            if let Some((row, apply_pixel_offset)) = self.display_map.resolve_scroll_anchor(anchor)
            {
                let line_y = self
                    .display_map
                    .y_for_line(row, self.theme.line_height, header_h);
                let raw_y = if apply_pixel_offset && anchor.pixel_offset_in_line.is_finite() {
                    line_y + anchor.pixel_offset_in_line
                } else {
                    line_y
                };
                clamp_finite_f64(raw_y, 0.0, max_scroll)
            } else {
                clamp_finite_f64(self.current_scroll_y, 0.0, max_scroll)
            }
        } else {
            0.0
        };

        self.current_scroll_y = next_scroll;
        self.target_scroll_y = clamp_finite_f64(next_scroll + pending_delta, 0.0, max_scroll);
        self.current_scroll_x = if self.current_scroll_x.is_finite() {
            self.current_scroll_x.max(0.0)
        } else {
            0.0
        };
        self.target_scroll_x = if self.target_scroll_x.is_finite() {
            self.target_scroll_x.max(0.0)
        } else {
            0.0
        };
        self.last_frame_time = None;
    }

    pub(super) fn capture_selection_points(
        &self,
    ) -> Option<(SavedDisplayPoint, SavedDisplayPoint)> {
        let sel = self.selection?;
        Some((
            self.capture_single_point(sel.anchor),
            self.capture_single_point(sel.head),
        ))
    }

    fn capture_single_point(&self, pt: DisplayPoint) -> SavedDisplayPoint {
        let buffer_loc = self
            .display_map
            .display_point_to_buffer(pt.row, pt.col)
            .filter(|loc| !loc.is_deleted)
            .map(|loc| {
                let was_full = self
                    .display_map
                    .multi_buffer
                    .buffer(loc.buffer_id)
                    .is_some_and(|b| b.is_full_file);
                (loc.buffer_id, loc.point, was_full)
            });
        let code_anchor = self.display_map.code_line_anchor(pt.row);
        SavedDisplayPoint {
            buffer_loc,
            code_anchor,
            col: pt.col,
        }
    }

    pub(super) fn restore_selection_points(
        &self,
        saved: Option<(SavedDisplayPoint, SavedDisplayPoint)>,
    ) -> Option<Selection> {
        let (anchor, head) = saved?;
        let restored_anchor = self.restore_single_point(&anchor);
        let restored_head = self.restore_single_point(&head);
        match (restored_anchor, restored_head) {
            (Some(a), Some(h)) => Some(Selection { anchor: a, head: h }),
            (_, Some(h)) => Some(Selection::caret(h)),
            (Some(a), _) => Some(Selection::caret(a)),
            (None, None) => None,
        }
    }

    fn restore_single_point(&self, saved: &SavedDisplayPoint) -> Option<DisplayPoint> {
        if let Some((bid, pt, was_full)) = saved.buffer_loc
            && let Some(buf) = self.display_map.multi_buffer.buffer(bid)
        {
            if !was_full
                && buf.is_full_file
                && let Some(ref anchor) = saved.code_anchor
                && let Some((row, _, _)) = self.display_map.resolve_code_line_anchor(anchor)
            {
                let text = self.code_line_text(row).unwrap_or("");
                return Some(DisplayPoint::new(row, clamp_char_boundary(text, saved.col)));
            }
            if let Some((r, c)) = self.display_map.buffer_point_to_display(bid, pt) {
                return Some(DisplayPoint::new(r, c));
            }
        }

        if let Some(ref anchor) = saved.code_anchor {
            if let Some((row, _, _)) = self.display_map.resolve_code_line_anchor(anchor) {
                let text = self.code_line_text(row).unwrap_or("");
                return Some(DisplayPoint::new(row, clamp_char_boundary(text, saved.col)));
            }
            let scroll_fallback = ScrollAnchor {
                file_path: Arc::clone(&anchor.file_path),
                line_number: Some(anchor.line_number),
                is_header: false,
                is_deleted: anchor.is_deleted,
                inline_block: None,
                pixel_offset_in_line: 0.0,
            };
            if let Some((row, _)) = self.display_map.resolve_scroll_anchor(&scroll_fallback)
                && let Some(text) = self.code_line_text(row)
            {
                return Some(DisplayPoint::new(row, clamp_char_boundary(text, saved.col)));
            }
        }

        None
    }

    fn remap_inline_quote_slots_against(
        &mut self,
        target_dm: &DisplayMap,
    ) -> (Vec<u64>, Vec<RemappedInlineQuoteSlot>) {
        let mut pruned_ids = Vec::new();
        let mut remapped = Vec::new();
        if self.inline_quote_slots.is_empty() {
            return (pruned_ids, remapped);
        }

        let old_slots = std::mem::take(&mut self.inline_quote_slots);
        let mut preserved = Vec::with_capacity(old_slots.len());
        for mut slot in old_slots {
            let old_s_ex = slot.highlight.start_excerpt_index;
            let old_s_off = slot.highlight.start_code_offset;
            let old_s_col = slot.highlight.start_col;
            let old_e_ex = slot.highlight.end_excerpt_index;
            let old_e_off = slot.highlight.end_code_offset;
            let old_e_col = slot.highlight.end_col;
            let old_b_ex = slot.block.excerpt_index;
            let old_b_off = slot.block.after_code_offset;
            let old_s_lineno = self
                .display_map
                .line_number_for_code_anchor(old_s_ex, old_s_off);
            let old_e_lineno = self
                .display_map
                .line_number_for_code_anchor(old_e_ex, old_e_off);

            let start = Self::remap_code_anchor(&self.display_map, target_dm, old_s_ex, old_s_off);
            let end = Self::remap_code_anchor(&self.display_map, target_dm, old_e_ex, old_e_off);
            let anchor = Self::remap_code_anchor(&self.display_map, target_dm, old_b_ex, old_b_off);

            if let (
                Some((s_ex, s_off, s_len)),
                Some((e_ex, e_off, e_len)),
                Some((b_ex, b_off, _)),
            ) = (start, end, anchor)
            {
                let next_s_col = old_s_col.min(s_len);
                let next_e_col = old_e_col.min(e_len);
                let new_s_lineno = target_dm.line_number_for_code_anchor(s_ex, s_off);
                let new_e_lineno = target_dm.line_number_for_code_anchor(e_ex, e_off);
                let changed = s_ex != old_s_ex
                    || s_off != old_s_off
                    || next_s_col != old_s_col
                    || e_ex != old_e_ex
                    || e_off != old_e_off
                    || next_e_col != old_e_col
                    || b_ex != old_b_ex
                    || b_off != old_b_off
                    || new_s_lineno != old_s_lineno
                    || new_e_lineno != old_e_lineno;

                slot.highlight.start_excerpt_index = s_ex;
                slot.highlight.start_code_offset = s_off;
                slot.highlight.start_col = next_s_col;
                slot.highlight.end_excerpt_index = e_ex;
                slot.highlight.end_code_offset = e_off;
                slot.highlight.end_col = next_e_col;
                slot.block.excerpt_index = b_ex;
                slot.block.after_code_offset = b_off;

                if changed {
                    remapped.push(RemappedInlineQuoteSlot {
                        block_id: slot.block.id,
                        start_excerpt_index: s_ex,
                        start_code_offset: s_off,
                        start_col: next_s_col,
                        end_excerpt_index: e_ex,
                        end_code_offset: e_off,
                        end_col: next_e_col,
                        start_lineno: new_s_lineno,
                        end_lineno: new_e_lineno,
                    });
                }
                preserved.push(slot);
            } else {
                pruned_ids.push(slot.block.id);
            }
        }
        self.inline_quote_slots = preserved;
        (pruned_ids, remapped)
    }

    fn rebuild_display_map_for_inline_blocks(&mut self) {
        let scroll_anchor = self.capture_scroll_anchor_for_view();
        let saved_sel = self.capture_selection_points();
        let external_anchors = if self.search.open && !self.search.show_bar {
            self.search.results.as_ref().map(|res| {
                let anchored: Vec<_> = res
                    .matches
                    .iter()
                    .filter_map(|m| {
                        self.display_map
                            .code_anchor_for_display_line(m.row)
                            .map(|(ex_idx, code_off)| (ex_idx, code_off, m.start_col, m.end_col))
                    })
                    .collect();
                (anchored, res.current)
            })
        } else {
            None
        };
        let blocks: Vec<InlineQuoteBlock> = self
            .inline_quote_slots
            .iter()
            .map(|s| s.block.clone())
            .collect();
        self.display_map = Arc::new(self.display_map.with_inline_blocks(blocks));
        self.cache.borrow_mut().clear();
        if self.selection.is_some() {
            self.selection = self.restore_selection_points(saved_sel);
        }
        self.apply_scroll_anchor_restore(scroll_anchor.as_ref());
        if self.search.open && self.search.show_bar {
            self.recompute_search_matches(false);
        } else if let Some((anchored, prev_current)) = external_anchors {
            let remapped: Vec<SearchMatch> = anchored
                .into_iter()
                .filter_map(|(ex_idx, code_off, start_col, end_col)| {
                    self.display_map
                        .display_line_for_code_anchor(ex_idx, code_off)
                        .map(|row| SearchMatch {
                            row,
                            start_col,
                            end_col,
                        })
                })
                .collect();
            if remapped.is_empty() {
                self.search.results = None;
            } else {
                let current = prev_current.map(|c| c.min(remapped.len() - 1));
                self.search.results = Some(SearchResults {
                    matches: Arc::from(remapped),
                    current,
                });
            }
        }
    }

    pub fn ensure_display_line_visible(&mut self, row: usize) {
        if self.last_viewport_height <= 0.0 {
            self.pending_reveal_row = Some(row);
            return;
        }
        self.pending_reveal_row = None;
        let line_h = f64::from(self.theme.line_height);
        let header_h = self.theme.header_height();
        let total_h = self
            .display_map
            .total_height(self.theme.line_height, header_h)
            .max(1.0);
        let max_scroll = (total_h - self.last_viewport_height).max(0.0);
        let row_top = self
            .display_map
            .y_for_line(row, self.theme.line_height, header_h);
        let row_bottom = row_top + line_h;
        let top_clearance = if row > 0 && self.display_map.show_headers {
            f64::from(header_h)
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
        let scroll_anchor = self.capture_scroll_anchor_for_view();
        let (pruned_ids, remapped) = self.remap_inline_quote_slots_against(&display_map);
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
        self.pending_reveal_row = None;
        self.hovered_close_file = None;
        self.hovered_preview_file = None;
        self.hovered_expand_line = None;
        self.selection = None;
        self.is_selecting = false;
        self.goal_char_col = None;
        self.apply_scroll_anchor_restore(scroll_anchor.as_ref());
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

    /// Replaces `display_map` and resets viewport scroll, selection, hover state, and inline quotes.
    pub fn reset_display_map(&mut self, display_map: Arc<DisplayMap>, cx: &mut Context<Self>) {
        let pruned_ids: Vec<u64> = self
            .inline_quote_slots
            .drain(..)
            .map(|s| s.block.id)
            .collect();
        self.display_map = display_map;
        self.cache.borrow_mut().clear();
        self.current_scroll_x = 0.0;
        self.target_scroll_x = 0.0;
        self.current_scroll_y = 0.0;
        self.target_scroll_y = 0.0;
        self.max_code_width = 0.0;
        self.pending_reveal_row = None;
        self.last_frame_time = None;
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
        let scroll_anchor = self.capture_scroll_anchor_for_view();
        let saved_sel = self.capture_selection_points();
        let (pruned_ids, remapped) = self.remap_inline_quote_slots_against(&display_map);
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
        self.pending_reveal_row = None;
        self.hovered_close_file = None;
        self.hovered_preview_file = None;
        self.hovered_expand_line = None;
        if self.selection.is_some() {
            self.selection = self.restore_selection_points(saved_sel);
            if self.selection.is_none() {
                self.is_selecting = false;
                self.goal_char_col = None;
            }
        }
        self.apply_scroll_anchor_restore(scroll_anchor.as_ref());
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
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_string(text),
            );
        }
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing_enabled() {
            cx.propagate();
            return;
        }
        cx.emit(MultiBufferEvent::SaveRequested);
    }

    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.selection {
            if sel.is_empty() {
                self.selection = None;
            } else {
                self.selection = Some(Selection::caret(sel.head));
            }
            self.goal_char_col = None;
            cx.notify();
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.show_bar = false;
        self.search.results = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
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

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window)
            || self.is_selecting
            || (self.search.open && self.search.show_bar)
        {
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
        if self.emit_inline_quote_for_selection(ch.to_string(), cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn emit_inline_quote_for_selection(
        &self,
        initial_char: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sel) = self.selection else {
            return false;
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
            return false;
        };
        let selected_text = if whole_line {
            first_line_text.clone()
        } else {
            self.selected_text()
        };
        let Some((start_excerpt_index, start_code_offset)) = self
            .display_map
            .code_anchor_for_display_line(*first_code_row)
        else {
            return false;
        };
        let Some((end_excerpt_index, end_code_offset)) = self
            .display_map
            .code_anchor_for_display_line(*last_code_row)
        else {
            return false;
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
            initial_char,
        });
        true
    }
}

impl Render for MultiBufferView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.pending_inline_focus.take() {
            window.focus(&focus, cx);
        }
        self.ensure_blink_focus_subscriptions(window, cx);
        self.sync_blink_task(window, cx);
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
                    .on_action(cx.listener(Self::delete_to_line_end))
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
                    .on_action(cx.listener(Self::move_to_doc_start))
                    .on_action(cx.listener(Self::move_to_doc_end))
                    .on_action(cx.listener(Self::select_to_doc_start))
                    .on_action(cx.listener(Self::select_to_doc_end))
                    .on_action(cx.listener(Self::page_up))
                    .on_action(cx.listener(Self::page_down))
                    .on_action(cx.listener(Self::select_page_up))
                    .on_action(cx.listener(Self::select_page_down))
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

pub(crate) use aera_text::{
    clamp_char_boundary, next_char_boundary, next_word_boundary, prev_char_boundary,
    prev_word_boundary,
};

pub(super) struct SavedDisplayPoint {
    buffer_loc: Option<(crate::multibuffer::BufferId, BufferPoint, bool)>,
    code_anchor: Option<CodeLineAnchor>,
    col: usize,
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

pub(crate) fn word_range_at(s: &str, byte_offset: usize) -> Range<usize> {
    aera_text::token_range_at(s, byte_offset, false)
}
