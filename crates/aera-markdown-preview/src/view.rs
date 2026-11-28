use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aera_multibuffer::{SyntaxHighlighter, TokenType};
use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, ClipboardItem, Context, Corners,
    CursorStyle, Edges, Element, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    FontStyle, FontWeight, GlobalElementId, HighlightStyle, Hsla, ImageSource, InspectorElementId,
    InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, ObjectFit, ParentElement, Render, RenderImage, Resource, RetainAllImageCache,
    ScrollHandle, SharedString, SharedUri, StatefulInteractiveElement, StrikethroughStyle, Style,
    Styled, StyledText, Task, UnderlineStyle, Window, actions, canvas, div, font, point,
    prelude::FluentBuilder as _, px, quad, size,
};

use crate::parser::{
    MdAlertKind, MdAlignment, MdBlock, MdImage, MdListItem, ParsedDocument, RichText,
    generate_heading_slug, parse_markdown,
};
use crate::selection::{
    FrameSetupElement, HeadingBoundsRegistry, SearchMatch, SelectableRichText, TextBlockRegistry,
    TextPos, TextSelection, TrackHeadingSlug, extract_selected_text, find_matches_in_blocks,
    hit_test_blocks, hit_test_direct, hit_test_link, word_range_at,
};
use crate::theme::MarkdownPreviewTheme;

#[cfg(target_os = "macos")]
const CODE_FONT: &str = "Menlo";
#[cfg(target_os = "windows")]
const CODE_FONT: &str = "Cascadia Code";
#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
const CODE_FONT: &str = "DejaVu Sans Mono";

const KEY_CONTEXT: &str = "MarkdownPreview";
const SEARCH_KEY_CONTEXT: &str = "MarkdownPreviewSearch";
const SCROLLBAR_IDLE_MS: u64 = 900;

actions!(
    markdown_preview,
    [
        CopySelection,
        SelectAll,
        ClearSelection,
        Find,
        FindNext,
        FindPrev
    ]
);

/// Registers key bindings for [`MarkdownPreviewView`].
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", CopySelection, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-a", SelectAll, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", ClearSelection, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-f", Find, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-g", FindNext, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-g", FindPrev, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-f", Find, Some(SEARCH_KEY_CONTEXT)),
        KeyBinding::new("cmd-g", FindNext, Some(SEARCH_KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-g", FindPrev, Some(SEARCH_KEY_CONTEXT)),
        KeyBinding::new("escape", ClearSelection, Some(SEARCH_KEY_CONTEXT)),
    ]);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownPreviewEvent {
    CloseRequested,
    OpenFileRequested { path: PathBuf, line: Option<usize> },
    OpenExternalUrl(String),
}

impl EventEmitter<MarkdownPreviewEvent> for MarkdownPreviewView {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedLink {
    Anchor(String),
    LocalFile { path: PathBuf, line: Option<usize> },
    External(String),
}

#[derive(Clone, Copy)]
enum SelectionMode {
    Char,
    Word {
        base_start: TextPos,
        base_end: TextPos,
    },
    Block {
        base_block_id: usize,
    },
}

pub struct MarkdownPreviewView {
    focus_handle: FocusHandle,
    search_focus_handle: FocusHandle,
    file_path: PathBuf,
    display_path: String,
    workspace_root: Option<PathBuf>,
    source: String,
    document: ParsedDocument,
    plain_blocks: Vec<(usize, String)>,
    theme: Arc<MarkdownPreviewTheme>,
    scroll_handle: ScrollHandle,
    image_cache: Entity<RetainAllImageCache>,
    text_blocks: TextBlockRegistry,
    heading_bounds: HeadingBoundsRegistry,
    selection: Option<TextSelection>,
    is_selecting: bool,
    selection_mode: SelectionMode,
    mouse_down_pos: Option<gpui::Point<gpui::Pixels>>,
    hovered_url: Option<String>,
    copied_code_block: Option<usize>,
    copied_seq: u64,
    last_scroll_activity: Option<Instant>,
    scrollbar_seq: u64,

    search_open: bool,
    search_query: String,
    search_matches: Vec<SearchMatch>,
    current_match: Option<usize>,
}

impl std::fmt::Debug for MarkdownPreviewView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownPreviewView")
            .field("display_path", &self.display_path)
            .field("blocks", &self.document.blocks.len())
            .field("search_open", &self.search_open)
            .finish_non_exhaustive()
    }
}

impl Focusable for MarkdownPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MarkdownPreviewView {
    pub fn new(
        file_path: PathBuf,
        display_path: String,
        workspace_root: Option<PathBuf>,
        content: String,
        theme: Arc<MarkdownPreviewTheme>,
        cx: &mut Context<Self>,
    ) -> Self {
        let document = parse_markdown(&content);
        let plain_blocks = collect_plain_blocks(&document);
        Self {
            focus_handle: cx.focus_handle(),
            search_focus_handle: cx.focus_handle(),
            file_path,
            display_path,
            workspace_root,
            source: content,
            document,
            plain_blocks,
            theme,
            scroll_handle: ScrollHandle::new(),
            image_cache: RetainAllImageCache::new(cx),
            text_blocks: Rc::new(RefCell::new(Vec::new())),
            heading_bounds: Rc::new(RefCell::new(HashMap::new())),
            selection: None,
            is_selecting: false,
            selection_mode: SelectionMode::Char,
            mouse_down_pos: None,
            hovered_url: None,
            copied_code_block: None,
            copied_seq: 0,
            last_scroll_activity: None,
            scrollbar_seq: 0,
            search_open: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            current_match: None,
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn display_path(&self) -> &str {
        &self.display_path
    }

    pub fn is_search_open(&self) -> bool {
        self.search_open
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window) || self.search_focus_handle.is_focused(window)
    }

    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let text = extract_selected_text(&self.plain_blocks, sel);
        (!text.is_empty()).then_some(text)
    }

    fn plain_block_text(&self, block_id: usize) -> Option<&str> {
        self.plain_blocks
            .binary_search_by_key(&block_id, |(id, _)| *id)
            .ok()
            .map(|idx| self.plain_blocks[idx].1.as_str())
    }

    pub fn set_content(&mut self, content: String, cx: &mut Context<Self>) {
        if self.source == content {
            return;
        }
        self.source = content;
        self.document = parse_markdown(&self.source);
        self.plain_blocks = collect_plain_blocks(&self.document);
        self.selection = None;
        self.is_selecting = false;
        self.recompute_search(false);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: Arc<MarkdownPreviewTheme>, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        window.focus(&self.search_focus_handle, cx);
        self.recompute_search(true);
        cx.notify();
    }

    pub fn close_search(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search_query.clear();
        self.search_matches.clear();
        self.current_match = None;
        if let Some(win) = window {
            win.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_query = query;
        self.recompute_search(true);
        cx.notify();
    }

    pub fn search_match_count(&self) -> usize {
        self.search_matches.len()
    }

    pub fn current_match_index(&self) -> Option<usize> {
        self.current_match
    }

    pub fn find_next(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        let next = match self.current_match {
            Some(idx) => (idx + 1) % self.search_matches.len(),
            None => 0,
        };
        self.current_match = Some(next);
        self.scroll_to_current_match();
        cx.notify();
    }

    pub fn find_prev(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        let prev = match self.current_match {
            Some(0) | None => self.search_matches.len() - 1,
            Some(idx) => idx - 1,
        };
        self.current_match = Some(prev);
        self.scroll_to_current_match();
        cx.notify();
    }

    fn recompute_search(&mut self, reset_index: bool) {
        self.search_matches = find_matches_in_blocks(&self.plain_blocks, &self.search_query);
        if self.search_matches.is_empty() {
            self.current_match = None;
        } else if reset_index {
            self.current_match = Some(0);
            self.scroll_to_current_match();
        } else if let Some(idx) = self.current_match {
            self.current_match = Some(idx.min(self.search_matches.len() - 1));
        }
    }

    fn scroll_to_current_match(&self) {
        let Some(idx) = self.current_match else {
            return;
        };
        let Some(m) = self.search_matches.get(idx) else {
            return;
        };
        let blocks = self.text_blocks.borrow();
        let Some(rec) = blocks.iter().find(|b| b.block_id == m.block_id) else {
            return;
        };
        self.scroll_bounds_into_view(rec.bounds);
    }

    pub fn scroll_to_slug(&self, raw_slug: &str) -> bool {
        let normalized = raw_slug.trim_start_matches('#');
        let headings = self.heading_bounds.borrow();
        let target = headings.get(normalized).copied().or_else(|| {
            let generated = generate_heading_slug(normalized);
            headings.get(&generated).copied()
        });
        let Some(bounds) = target else {
            return false;
        };
        self.scroll_to_top_of_bounds(bounds);
        true
    }

    fn scroll_to_top_of_bounds(&self, target_bounds: Bounds<gpui::Pixels>) {
        let vp = self.scroll_handle.bounds();
        if f32::from(vp.size.height) <= 1.0 {
            return;
        }
        let cur = self.scroll_handle.offset();
        let content_y = f32::from(target_bounds.top() - vp.top()) - f32::from(cur.y);
        let max_y = f32::from(self.scroll_handle.max_offset().y).max(0.0);
        let next_y = -(content_y - 16.0).clamp(0.0, max_y);
        self.scroll_handle.set_offset(point(cur.x, px(next_y)));
    }

    fn scroll_bounds_into_view(&self, target_bounds: Bounds<gpui::Pixels>) {
        let vp = self.scroll_handle.bounds();
        if f32::from(vp.size.height) <= 1.0 {
            return;
        }
        if target_bounds.top() >= vp.top() + px(24.0)
            && target_bounds.bottom() <= vp.bottom() - px(24.0)
        {
            return;
        }
        let cur = self.scroll_handle.offset();
        let content_y = f32::from(target_bounds.top() - vp.top()) - f32::from(cur.y);
        let desired_top = (content_y - f32::from(vp.size.height) * 0.25).max(0.0);
        let max_y = f32::from(self.scroll_handle.max_offset().y).max(0.0);
        let next_y = -desired_top.clamp(0.0, max_y);
        self.scroll_handle.set_offset(point(cur.x, px(next_y)));
    }

    pub fn resolve_link(&self, url: &str) -> ResolvedLink {
        let trimmed = url.trim();
        if let Some(fragment) = trimmed.strip_prefix('#') {
            return ResolvedLink::Anchor(fragment.to_string());
        }
        if trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with("mailto:")
        {
            return ResolvedLink::External(trimmed.to_string());
        }

        let (path_part, fragment) = match trimmed.split_once('#') {
            Some((p, frag)) => (p, Some(frag)),
            None => (trimmed, None),
        };
        let (path_part, line_from_colon) = split_line_suffix(path_part);
        let line = line_from_colon.or_else(|| {
            fragment.and_then(|frag| frag.strip_prefix('L').and_then(|s| s.parse().ok()))
        });

        let candidate_str = path_part.strip_prefix("file://").unwrap_or(path_part);
        let decoded = percent_decode(candidate_str);
        let candidate_path = Path::new(&decoded);

        let resolved = if candidate_path.is_absolute() {
            if let Some(stripped) = decoded.strip_prefix('/')
                && let Some(root) = &self.workspace_root
            {
                let ws_candidate = root.join(stripped);
                if ws_candidate.exists() {
                    ws_candidate
                } else {
                    candidate_path.to_path_buf()
                }
            } else {
                candidate_path.to_path_buf()
            }
        } else if let Some(parent) = self.file_path.parent() {
            parent.join(candidate_path)
        } else if let Some(root) = &self.workspace_root {
            root.join(candidate_path)
        } else {
            candidate_path.to_path_buf()
        };

        let normalized = normalize_path(&resolved);
        if normalized.exists() {
            ResolvedLink::LocalFile {
                path: normalized,
                line,
            }
        } else {
            ResolvedLink::External(trimmed.to_string())
        }
    }

    pub fn resolve_image_source(&self, url: &str) -> Option<ImageSource> {
        self.resolve_image_resource(url).map(ImageSource::Resource)
    }

    fn resolve_image_resource(&self, url: &str) -> Option<Resource> {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.starts_with("data:") {
            return None;
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Some(Resource::Uri(SharedUri::from(trimmed.to_string())));
        }

        let decoded = percent_decode(trimmed.strip_prefix("file://").unwrap_or(trimmed));
        let path_part = decoded.split('#').next().unwrap_or(&decoded);
        let path = Path::new(path_part);

        let resolved = if path.is_absolute() {
            if let Some(stripped) = path_part.strip_prefix('/')
                && let Some(root) = &self.workspace_root
            {
                let ws_path = root.join(stripped);
                if ws_path.exists() {
                    ws_path
                } else {
                    path.to_path_buf()
                }
            } else {
                path.to_path_buf()
            }
        } else if let Some(parent) = self.file_path.parent() {
            let rel_file = parent.join(path);
            if rel_file.exists() {
                rel_file
            } else if let Some(root) = &self.workspace_root {
                root.join(path)
            } else {
                rel_file
            }
        } else if let Some(root) = &self.workspace_root {
            root.join(path)
        } else {
            path.to_path_buf()
        };

        let normalized = normalize_path(&resolved);
        normalized
            .exists()
            .then(|| Resource::Path(Arc::from(normalized.as_path())))
    }

    fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let Some((first_id, _)) = self.plain_blocks.first() else {
            return;
        };
        let Some((last_id, last_text)) = self.plain_blocks.last() else {
            return;
        };
        self.selection = Some(TextSelection {
            anchor: TextPos {
                block_id: *first_id,
                offset: 0,
            },
            head: TextPos {
                block_id: *last_id,
                offset: last_text.len(),
            },
        });
        cx.notify();
    }

    fn clear_selection(&mut self, _: &ClearSelection, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_open {
            self.close_search(Some(window), cx);
            return;
        }
        if self.selection.take().is_some() || self.is_selecting {
            self.is_selecting = false;
            cx.notify();
            return;
        }
        cx.emit(MarkdownPreviewEvent::CloseRequested);
    }

    fn action_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        self.open_search(window, cx);
    }

    fn action_find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        self.find_next(cx);
    }

    fn action_find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.find_prev(cx);
    }

    fn flash_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.last_scroll_activity = Some(Instant::now());
        self.scrollbar_seq = self.scrollbar_seq.wrapping_add(1);
        let seq = self.scrollbar_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SCROLLBAR_IDLE_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.scrollbar_seq == seq {
                    view.last_scroll_activity = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.mouse_down_pos = Some(ev.position);
        let hit = {
            let blocks = self.text_blocks.borrow();
            if ev.click_count >= 2 {
                hit_test_direct(&blocks, ev.position)
            } else {
                hit_test_blocks(&blocks, ev.position)
            }
        };
        let Some(hit) = hit else {
            self.selection = None;
            self.is_selecting = false;
            cx.notify();
            return;
        };

        if ev.click_count >= 3 {
            let block_len = self
                .plain_block_text(hit.block_id)
                .map_or(hit.offset, str::len);
            self.selection = Some(TextSelection {
                anchor: TextPos {
                    block_id: hit.block_id,
                    offset: 0,
                },
                head: TextPos {
                    block_id: hit.block_id,
                    offset: block_len,
                },
            });
            self.selection_mode = SelectionMode::Block {
                base_block_id: hit.block_id,
            };
            self.is_selecting = true;
            cx.notify();
            return;
        }

        if ev.click_count == 2 {
            let range = self
                .plain_block_text(hit.block_id)
                .map_or(hit.offset..hit.offset, |text| {
                    word_range_at(text, hit.offset)
                });
            let base_start = TextPos {
                block_id: hit.block_id,
                offset: range.start,
            };
            let base_end = TextPos {
                block_id: hit.block_id,
                offset: range.end,
            };
            self.selection = Some(TextSelection {
                anchor: base_start,
                head: base_end,
            });
            self.selection_mode = SelectionMode::Word {
                base_start,
                base_end,
            };
            self.is_selecting = true;
            cx.notify();
            return;
        }

        if ev.modifiers.shift
            && let Some(prev) = self.selection
        {
            self.selection = Some(TextSelection {
                anchor: prev.anchor,
                head: hit,
            });
        } else {
            self.selection = Some(TextSelection {
                anchor: hit,
                head: hit,
            });
        }
        self.selection_mode = SelectionMode::Char;
        self.is_selecting = true;
        cx.notify();
    }

    fn on_global_mouse_move(
        &mut self,
        pos: gpui::Point<gpui::Pixels>,
        dragging: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting && dragging {
            let hit = {
                let blocks = self.text_blocks.borrow();
                hit_test_blocks(&blocks, pos)
            };
            if let Some(hit) = hit
                && let Some(cur) = self.selection
            {
                let next = match self.selection_mode {
                    SelectionMode::Char => TextSelection {
                        anchor: cur.anchor,
                        head: hit,
                    },
                    SelectionMode::Word {
                        base_start,
                        base_end,
                    } => {
                        let range = self
                            .plain_block_text(hit.block_id)
                            .map_or(hit.offset..hit.offset, |text| {
                                word_range_at(text, hit.offset)
                            });
                        let w_start = TextPos {
                            block_id: hit.block_id,
                            offset: range.start,
                        };
                        let w_end = TextPos {
                            block_id: hit.block_id,
                            offset: range.end,
                        };
                        if hit < base_start {
                            TextSelection {
                                anchor: base_end,
                                head: w_start,
                            }
                        } else {
                            TextSelection {
                                anchor: base_start,
                                head: w_end,
                            }
                        }
                    }
                    SelectionMode::Block { base_block_id } => {
                        let base_len = self.plain_block_text(base_block_id).map_or(0, str::len);
                        let hit_len = self.plain_block_text(hit.block_id).map_or(0, str::len);
                        if hit.block_id < base_block_id {
                            TextSelection {
                                anchor: TextPos {
                                    block_id: base_block_id,
                                    offset: base_len,
                                },
                                head: TextPos {
                                    block_id: hit.block_id,
                                    offset: 0,
                                },
                            }
                        } else {
                            TextSelection {
                                anchor: TextPos {
                                    block_id: base_block_id,
                                    offset: 0,
                                },
                                head: TextPos {
                                    block_id: hit.block_id,
                                    offset: hit_len,
                                },
                            }
                        }
                    }
                };
                if next != cur {
                    self.selection = Some(next);
                    cx.notify();
                }
            }
            return;
        }

        let vp = self.scroll_handle.bounds();
        let in_viewport = f32::from(vp.size.height) <= 0.0 || vp.contains(&pos);
        let hovered = if in_viewport {
            let blocks = self.text_blocks.borrow();
            hit_test_link(&blocks, pos)
        } else {
            None
        };
        if self.hovered_url != hovered {
            self.hovered_url = hovered;
            cx.notify();
        }
    }

    fn on_global_mouse_up(&mut self, pos: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let down_pos = self.mouse_down_pos.take();
        let was_selecting = self.is_selecting;
        self.is_selecting = false;

        if was_selecting
            && self.selection.is_some_and(TextSelection::is_empty)
            && let Some(down) = down_pos
            && (f32::from(pos.x - down.x).abs() <= 4.0)
            && (f32::from(pos.y - down.y).abs() <= 4.0)
        {
            let clicked_url = {
                let blocks = self.text_blocks.borrow();
                hit_test_link(&blocks, pos)
            };
            if let Some(url) = clicked_url {
                self.handle_link_click(&url, cx);
            }
        }
    }

    fn handle_link_click(&mut self, url: &str, cx: &mut Context<Self>) {
        match self.resolve_link(url) {
            ResolvedLink::Anchor(slug) => {
                self.scroll_to_slug(&slug);
                cx.notify();
            }
            ResolvedLink::LocalFile { path, line } => {
                cx.emit(MarkdownPreviewEvent::OpenFileRequested { path, line });
            }
            ResolvedLink::External(target) => {
                cx.open_url(&target);
                cx.emit(MarkdownPreviewEvent::OpenExternalUrl(target));
            }
        }
    }

    fn copy_code_block(&mut self, block_id: usize, code: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.copied_code_block = Some(block_id);
        self.copied_seq = self.copied_seq.wrapping_add(1);
        let seq = self.copied_seq;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1400))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.copied_seq == seq {
                    view.copied_code_block = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn handle_search_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        if ev.keystroke.modifiers.platform && key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                let clean = text.replace(['\r', '\n'], " ");
                self.search_query.push_str(&clean);
                self.recompute_search(true);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if ev.keystroke.modifiers.platform || ev.keystroke.modifiers.control {
            return;
        }
        match key {
            "backspace" => {
                if !self.search_query.is_empty() {
                    self.search_query.pop();
                    self.recompute_search(true);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "enter" => {
                if ev.keystroke.modifiers.shift {
                    self.find_prev(cx);
                } else {
                    self.find_next(cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                self.close_search(Some(window), cx);
                cx.stop_propagation();
            }
            _ => {
                if let Some(ref ch) = ev.keystroke.key_char
                    && !ch.chars().any(char::is_control)
                {
                    self.search_query.push_str(ch);
                    self.recompute_search(true);
                    cx.notify();
                    cx.stop_propagation();
                }
            }
        }
    }

    fn search_ranges_for_block(&self, block_id: usize) -> Vec<(Range<usize>, bool)> {
        if !self.search_open || self.search_matches.is_empty() {
            return Vec::new();
        }
        let start = self
            .search_matches
            .partition_point(|m| m.block_id < block_id);
        let mut out = Vec::new();
        for (offset, m) in self.search_matches[start..].iter().enumerate() {
            if m.block_id != block_id {
                break;
            }
            let is_active = self.current_match == Some(start + offset);
            out.push((m.start..m.end, is_active));
        }
        out
    }

    fn render_rich_text(
        &self,
        block_id: usize,
        rich: &RichText,
        base_color: Hsla,
        base_bold: bool,
        base_italic: bool,
    ) -> AnyElement {
        let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(rich.spans.len());
        let theme = &self.theme;
        for span in &rich.spans {
            if span.range.start >= span.range.end || span.range.end > rich.plain.len() {
                continue;
            }
            let mut style = HighlightStyle {
                color: Some(base_color),
                ..Default::default()
            };
            if base_bold || span.bold {
                style.font_weight = Some(FontWeight::BOLD);
            }
            if base_italic || span.italic {
                style.font_style = Some(FontStyle::Italic);
            }
            if span.strikethrough {
                style.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: None,
                });
            }
            if span.code {
                style.background_color = Some(theme.inline_code_bg);
                style.color = Some(theme.inline_code_fg);
            }
            if span.footnote_ref {
                style.color = Some(theme.accent);
                style.font_weight = Some(FontWeight::SEMIBOLD);
            }
            if span.link_url.is_some() {
                style.color = Some(theme.accent);
                style.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.accent),
                    wavy: false,
                });
            }
            runs.push((span.range.clone(), style));
        }

        let plain: SharedString = rich.plain.clone().into();
        let styled = StyledText::new(plain.clone()).with_highlights(runs);
        let sel_range = self
            .selection
            .and_then(|sel| sel.range_for_block(block_id, rich.plain.len()));
        let search_ranges = self.search_ranges_for_block(block_id);

        SelectableRichText::new(
            styled,
            block_id,
            plain,
            rich.links.clone(),
            sel_range,
            theme.selection_bg,
            search_ranges,
            theme.search_match_bg,
            theme.search_match_active_bg,
            self.text_blocks.clone(),
        )
        .into_any_element()
    }

    fn render_block(&self, block: &MdBlock, cursor: &mut usize, cx: &Context<Self>) -> AnyElement {
        let theme = &self.theme;
        match block {
            MdBlock::Heading {
                level, slug, text, ..
            } => {
                let block_id = *cursor;
                *cursor += 1;
                let (size_px, top_pad, bottom_border) = match level {
                    1 => (theme.font_size * 1.85, 8.0, true),
                    2 => (theme.font_size * 1.48, 12.0, true),
                    3 => (theme.font_size * 1.24, 10.0, false),
                    4 => (theme.font_size * 1.08, 8.0, false),
                    5 => (theme.font_size * 0.98, 6.0, false),
                    _ => (theme.font_size * 0.92, 6.0, false),
                };
                let color = if *level == 6 {
                    theme.fg_muted
                } else {
                    theme.fg
                };
                let heading_el = div()
                    .w_full()
                    .pt(px(top_pad))
                    .when(bottom_border, |el| {
                        el.pb(px(6.0))
                            .border_b_1()
                            .border_color(theme.border_subtle)
                    })
                    .text_size(px(size_px))
                    .line_height(px(size_px * 1.32))
                    .font_weight(FontWeight::BOLD)
                    .child(self.render_rich_text(block_id, text, color, true, false));
                TrackHeadingSlug::new(slug.clone(), self.heading_bounds.clone(), heading_el)
                    .into_any_element()
            }
            MdBlock::Paragraph { text, .. } => {
                let block_id = *cursor;
                *cursor += 1;
                div()
                    .w_full()
                    .text_size(px(theme.font_size))
                    .line_height(px(theme.font_size * 1.6))
                    .child(self.render_rich_text(block_id, text, theme.fg, false, false))
                    .into_any_element()
            }
            MdBlock::Images { images, .. } => {
                let block_id = *cursor;
                *cursor += 1;
                self.render_images(images, block_id).into_any_element()
            }
            MdBlock::List {
                ordered,
                start,
                items,
                ..
            } => self
                .render_list(*ordered, *start, items, cursor, cx)
                .into_any_element(),
            MdBlock::BlockQuote { alert, blocks, .. } => {
                self.render_blockquote(*alert, blocks, cursor, cx)
            }
            MdBlock::CodeBlock { language, code, .. } => {
                let block_id = *cursor;
                *cursor += 1;
                self.render_code_block(block_id, language, code, cx)
            }
            MdBlock::Table {
                alignments,
                headers,
                rows,
                ..
            } => self.render_table(alignments, headers, rows, cursor),
            MdBlock::ThematicBreak => div()
                .w_full()
                .py(px(6.0))
                .child(div().w_full().h(px(1.0)).bg(theme.border))
                .into_any_element(),
            MdBlock::MetadataBlock {
                delimiter, content, ..
            } => {
                let block_id = *cursor;
                *cursor += 1;
                let plain: SharedString = content.clone().into();
                let styled = StyledText::new(plain.clone()).with_highlights(vec![(
                    0..content.len(),
                    HighlightStyle {
                        color: Some(theme.fg_muted),
                        ..Default::default()
                    },
                )]);
                let sel_range = self
                    .selection
                    .and_then(|sel| sel.range_for_block(block_id, content.len()));
                let search_ranges = self.search_ranges_for_block(block_id);
                div()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.surface)
                    .px(px(12.0))
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg_dim)
                            .child(format!("Frontmatter ({delimiter})")),
                    )
                    .child(
                        div()
                            .font(font(CODE_FONT))
                            .text_size(px(theme.code_font_size * 0.92))
                            .line_height(px(theme.code_font_size * 1.45))
                            .child(SelectableRichText::new(
                                styled,
                                block_id,
                                plain,
                                Vec::new(),
                                sel_range,
                                theme.selection_bg,
                                search_ranges,
                                theme.search_match_bg,
                                theme.search_match_active_bg,
                                self.text_blocks.clone(),
                            )),
                    )
                    .into_any_element()
            }
            MdBlock::HtmlBlock { raw, .. } => {
                let block_id = *cursor;
                *cursor += 1;
                let plain: SharedString = raw.clone().into();
                let styled = StyledText::new(plain.clone()).with_highlights(vec![(
                    0..raw.len(),
                    HighlightStyle {
                        color: Some(theme.fg_muted),
                        ..Default::default()
                    },
                )]);
                let sel_range = self
                    .selection
                    .and_then(|sel| sel.range_for_block(block_id, raw.len()));
                let search_ranges = self.search_ranges_for_block(block_id);
                div()
                    .w_full()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.surface)
                    .px(px(10.0))
                    .py(px(6.0))
                    .font(font(CODE_FONT))
                    .text_size(px(theme.code_font_size * 0.92))
                    .line_height(px(theme.code_font_size * 1.45))
                    .child(SelectableRichText::new(
                        styled,
                        block_id,
                        plain,
                        Vec::new(),
                        sel_range,
                        theme.selection_bg,
                        search_ranges,
                        theme.search_match_bg,
                        theme.search_match_active_bg,
                        self.text_blocks.clone(),
                    ))
                    .into_any_element()
            }
            MdBlock::FootnoteDefinition { label, blocks, .. } => {
                let mut container = div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .text_size(px(theme.font_size * 0.92))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("[{label}]")),
                    );
                let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(4.0));
                for b in blocks {
                    body = body.child(self.render_block(b, cursor, cx));
                }
                container = container.child(body);
                container.into_any_element()
            }
        }
    }

    fn render_list(
        &self,
        ordered: bool,
        start: u64,
        items: &[MdListItem],
        cursor: &mut usize,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = &self.theme;
        let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, item) in items.iter().enumerate() {
            let marker: AnyElement = if let Some(checked) = item.checked {
                div()
                    .w(px(15.0))
                    .h(px(15.0))
                    .mt(px(3.5))
                    .rounded(px(3.5))
                    .border_1()
                    .border_color(if checked { theme.accent } else { theme.border })
                    .bg(if checked {
                        theme.accent.opacity(0.22)
                    } else {
                        theme.surface
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.accent)
                    .when(checked, |el| el.child("✓"))
                    .into_any_element()
            } else {
                let marker_text = if ordered {
                    format!("{}.", start + idx as u64)
                } else {
                    "•".to_string()
                };
                div()
                    .min_w(px(16.0))
                    .pt(px(0.5))
                    .text_size(px(theme.font_size))
                    .line_height(px(theme.font_size * 1.6))
                    .text_color(theme.fg_muted)
                    .child(marker_text)
                    .into_any_element()
            };

            let mut content_col = div().flex_1().min_w_0().flex().flex_col().gap(px(4.0));
            for b in &item.blocks {
                content_col = content_col.child(self.render_block(b, cursor, cx));
            }

            list_col = list_col.child(
                div()
                    .w_full()
                    .pl(px(6.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(marker)
                    .child(content_col),
            );
        }
        list_col
    }

    fn render_blockquote(
        &self,
        alert: Option<MdAlertKind>,
        blocks: &[MdBlock],
        cursor: &mut usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let accent = match alert {
            Some(MdAlertKind::Note) => theme.alert_note,
            Some(MdAlertKind::Tip) => theme.alert_tip,
            Some(MdAlertKind::Important) => theme.alert_important,
            Some(MdAlertKind::Warning) => theme.alert_warning,
            Some(MdAlertKind::Caution) => theme.alert_caution,
            None => theme.blockquote_border,
        };
        let bg = if alert.is_some() {
            accent.opacity(0.08)
        } else {
            theme.blockquote_bg
        };

        let mut inner = div().flex_1().min_w_0().flex().flex_col().gap(px(6.0));
        if let Some(kind) = alert {
            inner = inner.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(accent)
                    .child(kind.label()),
            );
        }
        for b in blocks {
            inner = inner.child(self.render_block(b, cursor, cx));
        }

        div()
            .w_full()
            .rounded_r(px(6.0))
            .bg(bg)
            .border_l_4()
            .border_color(accent)
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .child(inner)
            .into_any_element()
    }

    fn render_code_block(
        &self,
        block_id: usize,
        language: &str,
        code: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let lang_label = if language.is_empty() {
            "text"
        } else {
            language
        };
        let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut offset = 0usize;
        let syn_lang = normalize_code_language(language);
        for line in code.split_inclusive('\n') {
            let line_no_nl = line.trim_end_matches(['\r', '\n']);
            if !line_no_nl.is_empty() {
                for span in SyntaxHighlighter::tokenize(line_no_nl, syn_lang) {
                    if span.range.is_empty() {
                        continue;
                    }
                    let color: Hsla = match span.token_type {
                        TokenType::Keyword => theme.syn_keyword.into(),
                        TokenType::Type => theme.syn_type.into(),
                        TokenType::Function => theme.syn_function.into(),
                        TokenType::String => theme.syn_string.into(),
                        TokenType::Number => theme.syn_number.into(),
                        TokenType::Comment => theme.syn_comment.into(),
                        TokenType::Property => theme.syn_property.into(),
                        TokenType::Operator => theme.syn_operator.into(),
                        TokenType::Punctuation => theme.syn_punctuation.into(),
                        TokenType::Plain => theme.fg,
                    };
                    let font_weight = match span.token_type {
                        TokenType::Keyword => Some(FontWeight::BOLD),
                        _ => None,
                    };
                    runs.push((
                        (offset + span.range.start)..(offset + span.range.end),
                        HighlightStyle {
                            color: Some(color),
                            font_weight,
                            ..Default::default()
                        },
                    ));
                }
            }
            offset += line.len();
        }
        if !code.ends_with('\n') && offset < code.len() {
            // handled by split_inclusive
        }

        let plain: SharedString = code.to_string().into();
        let styled = StyledText::new(plain.clone()).with_highlights(runs);
        let sel_range = self
            .selection
            .and_then(|sel| sel.range_for_block(block_id, code.len()));
        let search_ranges = self.search_ranges_for_block(block_id);
        let is_copied = self.copied_code_block == Some(block_id);
        let code_owned = code.to_string();

        div()
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.code_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .px(px(12.0))
                    .bg(theme.code_header_bg)
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font(font(CODE_FONT))
                            .text_color(theme.fg_dim)
                            .child(lang_label.to_string()),
                    )
                    .child(
                        div()
                            .id(("md-copy-code", block_id))
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.surface_elevated))
                            .text_xs()
                            .text_color(if is_copied {
                                theme.accent
                            } else {
                                theme.fg_muted
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_code_block(block_id, code_owned.clone(), cx);
                            }))
                            .child(if is_copied { "Copied" } else { "Copy" }),
                    ),
            )
            .child(
                div()
                    .id(("md-code-scroll", block_id))
                    .w_full()
                    .overflow_x_scroll()
                    .px(px(12.0))
                    .py(px(10.0))
                    .font(font(CODE_FONT))
                    .text_size(px(theme.code_font_size))
                    .line_height(px(theme.code_font_size * 1.5))
                    .child(SelectableRichText::new(
                        styled,
                        block_id,
                        plain,
                        Vec::new(),
                        sel_range,
                        theme.selection_bg,
                        search_ranges,
                        theme.search_match_bg,
                        theme.search_match_active_bg,
                        self.text_blocks.clone(),
                    )),
            )
            .into_any_element()
    }

    fn render_table(
        &self,
        alignments: &[MdAlignment],
        headers: &[RichText],
        rows: &[Vec<RichText>],
        cursor: &mut usize,
    ) -> AnyElement {
        let theme = &self.theme;
        let col_count = headers
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        let table_id = *cursor;

        let mut table_div = div().flex().flex_col().min_w_full();

        if !headers.is_empty() {
            let mut header_row = div()
                .w_full()
                .bg(theme.table_header_bg)
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_stretch();
            for col_idx in 0..col_count {
                let cell = headers.get(col_idx);
                let align = alignments
                    .get(col_idx)
                    .copied()
                    .unwrap_or(MdAlignment::None);
                let block_id = *cursor;
                *cursor += 1;
                let mut cell_div = div()
                    .flex_1()
                    .min_w(px(110.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .text_size(px(theme.font_size * 0.93))
                    .line_height(px(theme.font_size * 1.4))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(col_idx + 1 < col_count, |el| {
                        el.border_r_1().border_color(theme.border_subtle)
                    });
                cell_div = match align {
                    MdAlignment::Right => cell_div.text_right(),
                    MdAlignment::Center => cell_div.text_center(),
                    MdAlignment::Left | MdAlignment::None => cell_div.text_left(),
                };
                if let Some(rt) = cell {
                    cell_div =
                        cell_div.child(self.render_rich_text(block_id, rt, theme.fg, true, false));
                }
                header_row = header_row.child(cell_div);
            }
            table_div = table_div.child(header_row);
        }

        for (row_idx, row) in rows.iter().enumerate() {
            let row_bg = if row_idx % 2 == 1 {
                theme.table_stripe_bg
            } else {
                gpui::transparent_black()
            };
            let mut row_div = div()
                .w_full()
                .bg(row_bg)
                .when(row_idx + 1 < rows.len(), |el| {
                    el.border_b_1().border_color(theme.border_subtle)
                })
                .flex()
                .items_stretch();
            for col_idx in 0..col_count {
                let cell = row.get(col_idx);
                let align = alignments
                    .get(col_idx)
                    .copied()
                    .unwrap_or(MdAlignment::None);
                let block_id = *cursor;
                *cursor += 1;
                let mut cell_div = div()
                    .flex_1()
                    .min_w(px(110.0))
                    .px(px(10.0))
                    .py(px(6.5))
                    .text_size(px(theme.font_size * 0.93))
                    .line_height(px(theme.font_size * 1.4))
                    .when(col_idx + 1 < col_count, |el| {
                        el.border_r_1().border_color(theme.border_subtle)
                    });
                cell_div = match align {
                    MdAlignment::Right => cell_div.text_right(),
                    MdAlignment::Center => cell_div.text_center(),
                    MdAlignment::Left | MdAlignment::None => cell_div.text_left(),
                };
                if let Some(rt) = cell {
                    cell_div =
                        cell_div.child(self.render_rich_text(block_id, rt, theme.fg, false, false));
                }
                row_div = row_div.child(cell_div);
            }
            table_div = table_div.child(row_div);
        }

        div()
            .id(("md-table-scroll", table_id))
            .w_full()
            .overflow_x_scroll()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .child(table_div)
            .into_any_element()
    }

    fn render_images(&self, images: &[MdImage], block_id: usize) -> impl IntoElement {
        let theme = &self.theme;
        let max_doc_width = (theme.max_width - 58.0).max(120.0);
        let mut row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_start()
            .gap(px(10.0));
        for (idx, image) in images.iter().enumerate() {
            if let Some(resource) = self.resolve_image_resource(&image.url) {
                let caption = if !image.title.is_empty() {
                    Some(image.title.clone())
                } else if !image.alt.is_empty() {
                    Some(image.alt.clone())
                } else {
                    None
                };
                let has_caption = caption.is_some();
                let placeholder_bg = theme.surface_elevated;
                let placeholder_color = theme.fg_dim;
                let fallback_fg = theme.fg_muted;
                let fallback_label = if image.alt.is_empty() {
                    format!("Failed to load image: {}", image.url)
                } else {
                    format!("Failed to load \"{}\" ({})", image.alt, image.url)
                };
                row = row.child(
                    div()
                        .max_w_full()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.surface)
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            div()
                                .max_w_full()
                                .debug_selector(move || format!("md-img-{block_id}-{idx}"))
                                .child(MarkdownImageElement {
                                    id: ElementId::from((
                                        "md-image",
                                        block_id.wrapping_mul(1024).wrapping_add(idx),
                                    )),
                                    resource,
                                    image_cache: self.image_cache.clone(),
                                    max_doc_width,
                                    max_height: 460.0,
                                    has_caption,
                                    loading: Box::new(move || {
                                        div()
                                            .px(px(12.0))
                                            .py(px(10.0))
                                            .bg(placeholder_bg)
                                            .text_xs()
                                            .text_color(placeholder_color)
                                            .child("Loading image…")
                                            .into_any_element()
                                    }),
                                    fallback: Box::new(move || {
                                        div()
                                            .px(px(12.0))
                                            .py(px(10.0))
                                            .text_xs()
                                            .text_color(fallback_fg)
                                            .child(fallback_label.clone())
                                            .into_any_element()
                                    }),
                                }),
                        )
                        .when_some(caption, |el, cap| {
                            el.child(
                                div()
                                    .w_full()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .border_t_1()
                                    .border_color(theme.border_subtle)
                                    .text_xs()
                                    .text_color(theme.fg_muted)
                                    .child(cap),
                            )
                        }),
                );
            } else {
                let label = if image.alt.is_empty() {
                    image.url.clone()
                } else {
                    format!("{} ({})", image.alt, image.url)
                };
                row = row.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.surface)
                        .text_xs()
                        .text_color(theme.fg_muted)
                        .child(format!("[image: {label}]")),
                );
            }
        }
        row
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let count = self.search_matches.len();
        let status = if self.search_query.is_empty() {
            String::new()
        } else if count == 0 {
            "0 / 0".to_string()
        } else {
            let cur = self.current_match.map_or(0, |i| i + 1);
            format!("{cur} / {count}")
        };

        div()
            .id("md-preview-search-bar")
            .key_context(SEARCH_KEY_CONTEXT)
            .track_focus(&self.search_focus_handle)
            .on_key_down(cx.listener(Self::handle_search_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .w_full()
            .px(px(14.0))
            .py(px(7.0))
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(theme.bg)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(if self.search_query.is_empty() {
                                theme.fg_dim
                            } else {
                                theme.fg
                            })
                            .child(if self.search_query.is_empty() {
                                "Find in preview...".to_string()
                            } else {
                                self.search_query.clone()
                            }),
                    )
                    .when(!status.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.fg_muted)
                                .child(status),
                        )
                    }),
            )
            .child(
                div()
                    .id("md-search-prev")
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.surface_elevated))
                    .text_xs()
                    .text_color(theme.fg_muted)
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.find_prev(cx);
                    }))
                    .child("↑"),
            )
            .child(
                div()
                    .id("md-search-next")
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.surface_elevated))
                    .text_xs()
                    .text_color(theme.fg_muted)
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.find_next(cx);
                    }))
                    .child("↓"),
            )
            .child(
                div()
                    .id("md-search-close")
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.surface_elevated))
                    .text_xs()
                    .text_color(theme.fg_muted)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_search(Some(window), cx);
                    }))
                    .child("×"),
            )
    }

    fn render_scrollbar_overlay(&self) -> AnyElement {
        let scroll_handle = self.scroll_handle.clone();
        let color = self.theme.scrollbar;
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                let max_f = f32::from(scroll_handle.max_offset().y);
                let vp_f = f32::from(bounds.size.height);
                let cur_f = -f32::from(scroll_handle.offset().y);
                if !max_f.is_finite() || !vp_f.is_finite() || max_f <= 1.0 || vp_f <= 16.0 {
                    return;
                }
                let min_thumb = 28.0_f32.min(vp_f);
                let thumb_h = (vp_f * (vp_f / (max_f + vp_f))).clamp(min_thumb, vp_f);
                let max_travel = (vp_f - thumb_h).max(0.0);
                let top_off = (cur_f / max_f).clamp(0.0, 1.0) * max_travel;
                let thumb_bounds = Bounds::new(
                    point(bounds.right() - px(8.0), bounds.top() + px(top_off)),
                    size(px(6.0), px(thumb_h)),
                );
                window.paint_quad(quad(
                    thumb_bounds,
                    Corners::all(px(3.0)),
                    color,
                    Edges::default(),
                    gpui::transparent_black(),
                    BorderStyle::default(),
                ));
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

impl Render for MarkdownPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let mut cursor = 0usize;

        let mut doc_column = div()
            .w_full()
            .max_w(px(theme.max_width))
            .mx_auto()
            .px(px(28.0))
            .py(px(22.0))
            .flex()
            .flex_col()
            .gap(px(14.0));

        if self.document.blocks.is_empty() {
            doc_column = doc_column.child(
                div()
                    .py(px(32.0))
                    .text_sm()
                    .text_color(theme.fg_dim)
                    .child("Empty Markdown document"),
            );
        } else {
            for block in &self.document.blocks {
                doc_column = doc_column.child(self.render_block(block, &mut cursor, cx));
            }
            if !self.document.footnotes.is_empty() {
                doc_column = doc_column.child(
                    div()
                        .w_full()
                        .pt(px(10.0))
                        .child(div().w_full().h(px(1.0)).bg(theme.border_subtle)),
                );
                for fn_block in &self.document.footnotes {
                    doc_column = doc_column.child(self.render_block(fn_block, &mut cursor, cx));
                }
            }
        }

        let entity_move = cx.entity().clone();
        let entity_up = cx.entity().clone();
        let frame_setup = FrameSetupElement::new(
            self.text_blocks.clone(),
            self.heading_bounds.clone(),
            move |ev, _, cx| {
                let pos = ev.position;
                let dragging = ev.dragging();
                entity_move.update(cx, |this, cx| {
                    this.on_global_mouse_move(pos, dragging, cx);
                });
            },
            move |ev, _, cx| {
                let pos = ev.position;
                entity_up.update(cx, |this, cx| {
                    this.on_global_mouse_up(pos, cx);
                });
            },
        );

        let show_scrollbar = self.last_scroll_activity.is_some();

        div()
            .image_cache(self.image_cache.clone())
            .id("markdown-preview-root")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::copy_selection))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::clear_selection))
            .on_action(cx.listener(Self::action_find))
            .on_action(cx.listener(Self::action_find_next))
            .on_action(cx.listener(Self::action_find_prev))
            .size_full()
            .bg(theme.bg)
            .text_color(theme.fg)
            .flex()
            .flex_col()
            .when(self.search_open, |root| {
                root.child(self.render_search_bar(cx))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("markdown-preview-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .on_scroll(cx.listener(|this, _, _, cx| {
                                this.flash_scrollbar(cx);
                            }))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                            .cursor(if self.hovered_url.is_some() {
                                CursorStyle::PointingHand
                            } else {
                                CursorStyle::IBeam
                            })
                            .child(frame_setup)
                            .child(doc_column),
                    )
                    .when(show_scrollbar, |el| {
                        el.child(self.render_scrollbar_overlay())
                    })
                    .when_some(self.hovered_url.as_ref(), |el, url| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(12.0))
                                .bottom(px(10.0))
                                .max_w(px(520.0))
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(theme.surface_elevated)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.fg_muted)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(url.clone()),
                        )
                    }),
            )
    }
}

const IMAGE_LOADING_DELAY: Duration = Duration::from_millis(200);

fn fit_image_size(img_w: f32, img_h: f32, max_w: f32, max_h: f32) -> gpui::Size<gpui::Pixels> {
    if img_w <= 0.0 || img_h <= 0.0 {
        return size(px(0.0), px(0.0));
    }
    let scale_w = if max_w > 0.0 {
        (max_w / img_w).min(1.0)
    } else {
        1.0
    };
    let scale_h = if max_h > 0.0 {
        (max_h / img_h).min(1.0)
    } else {
        1.0
    };
    let scale = scale_w.min(scale_h);
    size(
        px((img_w * scale).round().max(1.0)),
        px((img_h * scale).round().max(1.0)),
    )
}

struct MarkdownImageState {
    frame_index: usize,
    last_frame_time: Option<Instant>,
    started_loading: Option<(Instant, Task<()>)>,
}

struct MarkdownImageLayoutState {
    frame_index: usize,
    image: Option<Arc<RenderImage>>,
    replacement: Option<AnyElement>,
}

struct MarkdownImageElement {
    id: ElementId,
    resource: Resource,
    image_cache: Entity<RetainAllImageCache>,
    max_doc_width: f32,
    max_height: f32,
    has_caption: bool,
    loading: Box<dyn Fn() -> AnyElement>,
    fallback: Box<dyn Fn() -> AnyElement>,
}

impl Element for MarkdownImageElement {
    type RequestLayoutState = MarkdownImageLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let load_result = self
            .image_cache
            .update(cx, |cache, cx| cache.load(&self.resource, window, cx));

        window.with_optional_element_state(global_id, |state, window| {
            let mut state = state.map(|s| {
                s.unwrap_or(MarkdownImageState {
                    frame_index: 0,
                    last_frame_time: None,
                    started_loading: None,
                })
            });

            let mut frame_index = state.as_ref().map_or(0, |s| s.frame_index);
            let mut layout_state = MarkdownImageLayoutState {
                frame_index,
                image: None,
                replacement: None,
            };

            let layout_id = match load_result {
                Some(Ok(data)) if data.frame_count() > 0 => {
                    let frame_count = data.frame_count();
                    let max_frame = frame_count.saturating_sub(1);
                    if let Some(st) = &mut state {
                        st.started_loading = None;
                        st.frame_index = st.frame_index.min(max_frame);
                        if frame_count > 1 && !cx.reduce_motion() {
                            if window.is_window_active() {
                                let now = Instant::now();
                                if let Some(last) = st.last_frame_time {
                                    let elapsed = now - last;
                                    let delay = Duration::from(data.delay(st.frame_index));
                                    if elapsed >= delay {
                                        st.frame_index = (st.frame_index + 1) % frame_count;
                                        st.last_frame_time = now
                                            .checked_sub(elapsed.saturating_sub(delay))
                                            .or(Some(now));
                                    }
                                } else {
                                    st.last_frame_time = Some(now);
                                }
                                window.request_animation_frame();
                            } else {
                                st.last_frame_time = None;
                            }
                        } else {
                            st.last_frame_time = None;
                        }
                        frame_index = st.frame_index;
                    }

                    let img_size = data.size(frame_index);
                    #[allow(clippy::cast_precision_loss)]
                    let img_w = img_size.width.0 as f32;
                    #[allow(clippy::cast_precision_loss)]
                    let img_h = img_size.height.0 as f32;
                    let max_doc_width = self.max_doc_width;
                    let max_height = self.max_height;

                    layout_state.frame_index = frame_index;
                    layout_state.image = Some(data);

                    window.request_measured_layout(
                        Style::default(),
                        move |known, available, _window, _cx| {
                            let limit_w = match (known.width, available.width) {
                                (Some(w), _) | (None, AvailableSpace::Definite(w)) => f32::from(w),
                                (None, AvailableSpace::MaxContent | AvailableSpace::MinContent) => {
                                    max_doc_width
                                }
                            };
                            let limit_h = match (known.height, available.height) {
                                (Some(h), _) | (None, AvailableSpace::Definite(h)) => {
                                    f32::from(h).min(max_height)
                                }
                                (None, AvailableSpace::MaxContent | AvailableSpace::MinContent) => {
                                    max_height
                                }
                            };
                            fit_image_size(img_w, img_h, limit_w, limit_h)
                        },
                    )
                }
                Some(Ok(_) | Err(_)) => {
                    if let Some(st) = &mut state {
                        st.started_loading = None;
                    }
                    let mut el = (self.fallback)();
                    let child_id = el.request_layout(window, cx);
                    layout_state.replacement = Some(el);
                    window.request_layout(Style::default(), [child_id], cx)
                }
                None => {
                    let mut replacement_id = None;
                    if let Some(st) = &mut state {
                        if let Some((started_at, _)) = st.started_loading {
                            if started_at.elapsed() >= IMAGE_LOADING_DELAY {
                                let mut el = (self.loading)();
                                replacement_id = Some(el.request_layout(window, cx));
                                layout_state.replacement = Some(el);
                            }
                        } else {
                            let current_view = window.current_view();
                            let task = window.spawn(cx, async move |cx| {
                                cx.background_executor().timer(IMAGE_LOADING_DELAY).await;
                                let _ = cx.update(move |_, cx| {
                                    cx.notify(current_view);
                                });
                            });
                            st.started_loading = Some((Instant::now(), task));
                        }
                    }
                    window.request_layout(Style::default(), replacement_id, cx)
                }
            };

            ((layout_id, layout_state), state)
        })
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(replacement) = &mut request_layout.replacement {
            replacement.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(data) = request_layout.image.clone() {
            let image_size = data.size(request_layout.frame_index);
            let paint_bounds = ObjectFit::Contain.get_bounds(bounds, image_size);
            let corner_radii = if self.has_caption {
                Corners {
                    top_left: px(7.0),
                    top_right: px(7.0),
                    bottom_left: px(0.0),
                    bottom_right: px(0.0),
                }
            } else {
                Corners::all(px(7.0))
            };
            let _ = window.paint_image(
                bounds,
                paint_bounds,
                corner_radii,
                data,
                request_layout.frame_index,
                false,
            );
        } else if let Some(replacement) = &mut request_layout.replacement {
            replacement.paint(window, cx);
        }
    }
}

fn collect_plain_blocks(doc: &ParsedDocument) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for block in &doc.blocks {
        collect_block_plain(block, &mut cursor, &mut out);
    }
    for fn_block in &doc.footnotes {
        collect_block_plain(fn_block, &mut cursor, &mut out);
    }
    out
}

fn collect_block_plain(block: &MdBlock, cursor: &mut usize, out: &mut Vec<(usize, String)>) {
    match block {
        MdBlock::Heading { text, .. } | MdBlock::Paragraph { text, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, text.plain.clone()));
        }
        MdBlock::CodeBlock { code, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, code.clone()));
        }
        MdBlock::MetadataBlock { content, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, content.clone()));
        }
        MdBlock::HtmlBlock { raw, .. } => {
            let id = *cursor;
            *cursor += 1;
            out.push((id, raw.clone()));
        }
        MdBlock::List { items, .. } => {
            for item in items {
                for b in &item.blocks {
                    collect_block_plain(b, cursor, out);
                }
            }
        }
        MdBlock::BlockQuote { blocks, .. } | MdBlock::FootnoteDefinition { blocks, .. } => {
            for b in blocks {
                collect_block_plain(b, cursor, out);
            }
        }
        MdBlock::Table { headers, rows, .. } => {
            let col_count = headers
                .len()
                .max(rows.iter().map(Vec::len).max().unwrap_or(0))
                .max(1);
            if !headers.is_empty() {
                for col_idx in 0..col_count {
                    let id = *cursor;
                    *cursor += 1;
                    let text = headers.get(col_idx).map_or("", |rt| rt.plain.as_str());
                    out.push((id, text.to_string()));
                }
            }
            for row in rows {
                for col_idx in 0..col_count {
                    let id = *cursor;
                    *cursor += 1;
                    let text = row.get(col_idx).map_or("", |rt| rt.plain.as_str());
                    out.push((id, text.to_string()));
                }
            }
        }
        MdBlock::Images { .. } => {
            *cursor += 1;
        }
        MdBlock::ThematicBreak => {}
    }
}

fn normalize_code_language(lang: &str) -> &'static str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => "rust",
        "swift" => "swift",
        "ts" | "tsx" | "typescript" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" | "javascript" => "javascript",
        "py" | "python" => "python",
        "go" | "golang" => "go",
        "c" | "h" => "c",
        "cpp" | "c++" | "cc" | "cxx" | "hpp" => "cpp",
        "java" => "java",
        "kt" | "kts" | "kotlin" => "kotlin",
        "rb" | "ruby" => "ruby",
        "sh" | "bash" | "zsh" | "shell" => "shell",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" | "scss" | "sass" | "less" => "css",
        "md" | "markdown" => "markdown",
        "diff" | "patch" => "diff",
        "dockerfile" => "dockerfile",
        _ => "plaintext",
    }
}

fn split_line_suffix(path: &str) -> (&str, Option<usize>) {
    if let Some((prefix, tail)) = path.rsplit_once(':')
        && !prefix.is_empty()
        && let Ok(line) = tail.parse::<usize>()
    {
        return (prefix, Some(line));
    }
    (path, None)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn renders_and_supports_select_all_copy_and_search(cx: &mut TestAppContext) {
        cx.update(init);
        let md = "# Title\n\nHello **Markdown** world.\n\n```rust\nlet x = 42;\n```\n";
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreviewView::new(
                PathBuf::from("/tmp/README.md"),
                "README.md".to_string(),
                None,
                md.to_string(),
                Arc::new(MarkdownPreviewTheme::default()),
                cx,
            )
        });

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        view.update_in(cx, |v, window, cx| {
            v.select_all(&SelectAll, window, cx);
        });
        let selected = view.read_with(cx, |v, _| v.selected_text());
        assert!(
            selected
                .as_deref()
                .is_some_and(|s| s.contains("Title") && s.contains("Hello Markdown world."))
        );

        view.update_in(cx, |v, window, cx| {
            v.open_search(window, cx);
            v.set_search_query("markdown".to_string(), cx);
        });
        assert_eq!(view.read_with(cx, |v, _| v.search_match_count()), 1);

        view.update_in(cx, |v, window, cx| {
            v.close_search(Some(window), cx);
        });
        assert!(!view.read_with(cx, |v, _| v.is_search_open()));
    }

    #[gpui::test]
    fn resolves_anchors_and_relative_file_links(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!(
            "aera_md_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(dir.join("docs")).expect("temp dir");
        let md_path = dir.join("docs/guide.md");
        let target_rs = dir.join("src_file.rs");
        std::fs::write(&md_path, "# Section\n").expect("write md");
        std::fs::write(&target_rs, "fn ok() {}\n").expect("write rs");

        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreviewView::new(
                md_path.clone(),
                "docs/guide.md".to_string(),
                Some(dir.clone()),
                "# Section\n".to_string(),
                Arc::new(MarkdownPreviewTheme::default()),
                cx,
            )
        });

        let anchor = view.read_with(cx, |v, _| v.resolve_link("#section"));
        assert_eq!(anchor, ResolvedLink::Anchor("section".to_string()));

        let local = view.read_with(cx, |v, _| v.resolve_link("../src_file.rs:12"));
        assert_eq!(
            local,
            ResolvedLink::LocalFile {
                path: normalize_path(&target_rs),
                line: Some(12),
            }
        );

        let ext = view.read_with(cx, |v, _| v.resolve_link("https://example.com"));
        assert_eq!(
            ext,
            ResolvedLink::External("https://example.com".to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn keyboard_search_navigation_and_escape_hierarchy(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        cx.update(init);
        let md = "# Heading\n\nFirst alpha token and second alpha token.\n";
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreviewView::new(
                PathBuf::from("/tmp/README.md"),
                "README.md".to_string(),
                None,
                md.to_string(),
                Arc::new(MarkdownPreviewTheme::default()),
                cx,
            )
        });

        let close_count = Arc::new(AtomicUsize::new(0));
        let close_counter = close_count.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, ev: &MarkdownPreviewEvent, _| {
                if matches!(ev, MarkdownPreviewEvent::CloseRequested) {
                    close_counter.fetch_add(1, Ordering::SeqCst);
                }
            })
        });

        cx.update(|window, cx| {
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
        });

        // Open search via Cmd+F, type query, cycle matches with Cmd+G / Cmd+Shift+G.
        cx.simulate_keystrokes("cmd-f a l p h a");
        assert!(view.read_with(cx, |v, _| v.is_search_open()));
        assert_eq!(view.read_with(cx, |v, _| v.search_match_count()), 2);
        assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));

        cx.simulate_keystrokes("cmd-g");
        assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(1));

        cx.simulate_keystrokes("cmd-shift-g");
        assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));

        // Select all while search is open, then verify Esc layers:
        // 1st Esc closes search, 2nd Esc clears selection, 3rd Esc emits CloseRequested.
        view.update_in(cx, |v, window, cx| {
            v.select_all(&SelectAll, window, cx);
        });
        assert!(view.read_with(cx, |v, _| v.selected_text().is_some()));

        cx.simulate_keystrokes("escape");
        assert!(!view.read_with(cx, |v, _| v.is_search_open()));
        assert!(view.read_with(cx, |v, _| v.selected_text().is_some()));
        assert_eq!(close_count.load(Ordering::SeqCst), 0);

        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |v, _| v.selected_text().is_none()));
        assert_eq!(close_count.load(Ordering::SeqCst), 0);

        cx.simulate_keystrokes("escape");
        assert_eq!(close_count.load(Ordering::SeqCst), 1);
    }

    fn minimal_rgba_png(width: u32, height: u32) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFF_u32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }
        fn adler32(data: &[u8]) -> u32 {
            let mut a = 1u32;
            let mut b = 0u32;
            for &byte in data {
                a = (a + u32::from(byte)) % 65521;
                b = (b + a) % 65521;
            }
            (b << 16) | a
        }
        fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
            let len = u32::try_from(data.len()).expect("chunk length fits u32");
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&kind);
            out.extend_from_slice(data);
            let mut crc_buf = Vec::with_capacity(4 + data.len());
            crc_buf.extend_from_slice(&kind);
            crc_buf.extend_from_slice(data);
            out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
        }

        let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
        for _ in 0..height {
            raw.push(0); // filter type 0
            raw.extend(std::iter::repeat_n([40u8, 120, 200, 255], width as usize).flatten());
        }

        let mut zlib = vec![0x78, 0x01];
        let mut offset = 0usize;
        while offset < raw.len() {
            let end = (offset + 65535).min(raw.len());
            let is_last = u8::from(end == raw.len());
            let len = u16::try_from(end - offset).expect("deflate block <= 65535");
            zlib.push(is_last);
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(&raw[offset..end]);
            offset = end;
        }
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::from(*b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        push_chunk(&mut png, *b"IHDR", &ihdr);
        push_chunk(&mut png, *b"IDAT", &zlib);
        push_chunk(&mut png, *b"IEND", &[]);
        png
    }

    #[gpui::test]
    fn loads_remote_and_local_images_and_renders_fallback(cx: &mut TestAppContext) {
        use gpui::http_client::{AsyncBody, FakeHttpClient, Response};

        let png_bytes = minimal_rgba_png(1200, 600);
        let dir = std::env::temp_dir().join(format!(
            "aera_md_img_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let local_png = dir.join("local.png");
        std::fs::write(&local_png, &png_bytes).expect("write local png");

        let fake_http = FakeHttpClient::create({
            let png_bytes = png_bytes.clone();
            move |req| {
                let uri = req.uri().to_string();
                let bytes = png_bytes.clone();
                async move {
                    if uri.ends_with("/ok.png") {
                        Ok(Response::builder()
                            .status(200)
                            .header("Content-Type", "image/png")
                            .body(AsyncBody::from_bytes(bytes.into()))
                            .expect("200 response"))
                    } else {
                        Ok(Response::builder()
                            .status(404)
                            .body(AsyncBody::empty())
                            .expect("404 response"))
                    }
                }
            }
        });
        cx.update(|cx| {
            cx.set_http_client(fake_http);
        });

        let small_png = dir.join("small.png");
        std::fs::write(&small_png, minimal_rgba_png(64, 32)).expect("write small png");

        let md = "![remote ok](https://example.com/ok.png)\n\n![local](local.png)\n\n![small image with longer caption text](small.png)\n\n![broken](https://example.com/missing.png)\n";
        let (_view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreviewView::new(
                dir.join("README.md"),
                "README.md".to_string(),
                Some(dir.clone()),
                md.to_string(),
                Arc::new(MarkdownPreviewTheme::default()),
                cx,
            )
        });

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let remote_bounds = cx.debug_bounds("md-img-0-0").expect("remote img bounds");
        let local_bounds = cx.debug_bounds("md-img-1-0").expect("local img bounds");
        let small_bounds = cx.debug_bounds("md-img-2-0").expect("small img bounds");
        let broken_bounds = cx
            .debug_bounds("md-img-3-0")
            .expect("broken img fallback bounds");
        assert!(f32::from(remote_bounds.size.width) > 100.0);
        assert!(f32::from(remote_bounds.size.height) > 50.0);
        assert!(f32::from(local_bounds.size.width) > 100.0);
        assert!((f32::from(small_bounds.size.width) - 64.0).abs() < 1.0);
        assert!((f32::from(small_bounds.size.height) - 32.0).abs() < 1.0);
        assert!(f32::from(broken_bounds.size.height) > 10.0);
        let ratio = f32::from(remote_bounds.size.width) / f32::from(remote_bounds.size.height);
        assert!(
            (ratio - 2.0).abs() < 0.05,
            "expected 2:1 aspect ratio, got {ratio} ({remote_bounds:?})"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn plain_blocks_stay_aligned_with_rendered_text_blocks_across_images_and_blocks(
        cx: &mut TestAppContext,
    ) {
        cx.update(init);
        let md = "\
---\n\
title: test\n\
---\n\
\n\
# Main Title\n\
\n\
Intro paragraph with `inline` code.\n\
\n\
![first image](https://example.com/one.png)\n\
\n\
---\n\
\n\
## Features\n\
\n\
* **Alpha**: First item\n\
  * Nested item\n\
* **Beta**: Second item\n\
\n\
> Quoted paragraph\n\
\n\
![second image](https://example.com/two.png)\n\
\n\
| Col A | Col B |\n\
| --- | --- |\n\
| Cell 1 | Cell 2 |\n\
\n\
```rust\nlet n = 1;\n```\n\
\n\
Footnote ref[^1].\n\
\n\
[^1]: Footnote body text.\n\
";
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreviewView::new(
                PathBuf::from("/tmp/README.md"),
                "README.md".to_string(),
                None,
                md.to_string(),
                Arc::new(MarkdownPreviewTheme::default()),
                cx,
            )
        });

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        view.read_with(cx, |v, _| {
            let blocks = v.text_blocks.borrow();
            assert!(!blocks.is_empty());
            for rec in blocks.iter() {
                assert_eq!(
                    v.plain_block_text(rec.block_id),
                    Some(rec.plain.as_ref()),
                    "block_id {} drifted: rendered {:?} vs plain_blocks {:?}",
                    rec.block_id,
                    rec.plain,
                    v.plain_block_text(rec.block_id),
                );
            }
        });
    }

    #[gpui::test]
    fn double_click_triple_click_and_drag_selection_after_images(cx: &mut TestAppContext) {
        cx.update(init);
        let md = "\
# aera\n\
\n\
Intro paragraph.\n\
\n\
![aera workspace](https://example.com/workspace.png)\n\
\n\
## Features\n\
\n\
* **Project Files**: Powered by `aera-multibuffer`.\n\
* **Git History Graph**: Topological commit graph.\n\
* **Integrated Terminal**: Built-in PTY terminal.\n\
";
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownPreviewView::new(
                PathBuf::from("/tmp/README.md"),
                "README.md".to_string(),
                None,
                md.to_string(),
                Arc::new(MarkdownPreviewTheme::default()),
                cx,
            )
        });

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let (git_pt, history_pt, graph_pt, multibuffer_pt, term_pt) = view.read_with(cx, |v, _| {
            let blocks = v.text_blocks.borrow();
            let pt_for = |needle: &str| {
                let rec = blocks
                    .iter()
                    .find(|b| b.plain.contains(needle))
                    .unwrap_or_else(|| panic!("missing block containing {needle:?}"));
                let byte_idx = rec.plain.find(needle).expect("needle byte index");
                let pos = rec
                    .layout
                    .position_for_index(byte_idx)
                    .expect("position_for_index");
                let lh = rec.layout.line_height();
                gpui::point(pos.x + px(4.0), pos.y + lh * 0.5)
            };
            (
                pt_for("Git"),
                pt_for("History"),
                pt_for("Graph"),
                pt_for("multibuffer"),
                pt_for("Terminal"),
            )
        });

        // 1. Double-click "Git" after the image: must select "Git", never "Git Histor".
        cx.simulate_event(gpui::MouseDownEvent {
            position: git_pt,
            modifiers: gpui::Modifiers::default(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(git_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(
            view.read_with(cx, |v, _| v.selected_text()),
            Some("Git".to_string())
        );

        // 2. Double-click "History" and drag to "Graph".
        cx.simulate_event(gpui::MouseDownEvent {
            position: history_pt,
            modifiers: gpui::Modifiers::default(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        assert_eq!(
            view.read_with(cx, |v, _| v.selected_text()),
            Some("History".to_string())
        );
        cx.simulate_mouse_move(
            graph_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            graph_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.selected_text()),
            Some("History Graph".to_string())
        );

        // 3. Double-click inside inline code (`aera-multibuffer`).
        cx.simulate_event(gpui::MouseDownEvent {
            position: multibuffer_pt,
            modifiers: gpui::Modifiers::default(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(
            multibuffer_pt,
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.selected_text()),
            Some("multibuffer".to_string())
        );

        // 4. Triple-click selects the entire block.
        cx.simulate_event(gpui::MouseDownEvent {
            position: git_pt,
            modifiers: gpui::Modifiers::default(),
            button: gpui::MouseButton::Left,
            click_count: 3,
            first_mouse: false,
        });
        cx.simulate_mouse_up(git_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(
            view.read_with(cx, |v, _| v.selected_text()),
            Some("Git History Graph: Topological commit graph.".to_string())
        );

        // 5. Single-click + drag across two list items after the image.
        cx.simulate_mouse_down(git_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(term_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(term_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
        let dragged = view
            .read_with(cx, |v, _| v.selected_text())
            .unwrap_or_default();
        assert!(
            dragged.starts_with("Git History Graph:") && dragged.contains('\n'),
            "expected cross-block drag selection starting at Git, got {dragged:?}"
        );
    }
}
