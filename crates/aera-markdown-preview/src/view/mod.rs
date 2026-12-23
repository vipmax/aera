use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aera_mermaid::{MermaidCache, MermaidTheme};
use aera_syntax::{LexerState, SyntaxHighlighter, TokenType, normalize_code_language};
use gpui::{
    Anchor, AnyElement, App, AppContext as _, AvailableSpace, Bounds, ClipboardItem, Context,
    Corners, CursorStyle, Element, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    FontStyle, FontWeight, GlobalElementId, HighlightStyle, Hsla, ImageSource, InspectorElementId,
    InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    ObjectFit, ParentElement, Pixels, Point, Render, RenderImage, Resource, ScrollEvent,
    ScrollHandle, SharedString, SharedUri, StatefulInteractiveElement, StrikethroughStyle, Style,
    Styled, StyledText, Subscription, Task, UnderlineStyle, Window, actions, anchored, deferred,
    div, font, point, prelude::FluentBuilder as _, px, size, svg,
};

use crate::image_cache::{MarkdownImageCache, MarkdownImageSource};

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

use aera_ui::MONOSPACE_FONT as CODE_FONT;

const KEY_CONTEXT: &str = "MarkdownPreview";
const SEARCH_KEY_CONTEXT: &str = "MarkdownPreviewSearch";
const COPY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="7.5" height="8" rx="1.2"/><path d="M10.5 5.5V3.7a1.2 1.2 0 0 0-1.2-1.2H4.2A1.2 1.2 0 0 0 3 3.7v6.6a1.2 1.2 0 0 0 1.2 1.2h1.3"/></svg>"#;
const CHECK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5L6.5 11.5L12.5 4.5"/></svg>"#;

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
    aera_ui::text_input::bind_keys(cx);
    cx.bind_keys([
        aera_ui::key_binding(cx, "escape", ClearSelection, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "escape", ClearSelection, Some(SEARCH_KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-c", CopySelection, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-a", SelectAll, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-f", Find, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-g", FindNext, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-shift-g", FindPrev, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-f", Find, Some(SEARCH_KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-g", FindNext, Some(SEARCH_KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-shift-g", FindPrev, Some(SEARCH_KEY_CONTEXT)),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        aera_ui::key_binding(cx, "f3", FindNext, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "shift-f3", FindPrev, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "f3", FindNext, Some(SEARCH_KEY_CONTEXT)),
        aera_ui::key_binding(cx, "shift-f3", FindPrev, Some(SEARCH_KEY_CONTEXT)),
    ]);
}

pub type RenderMarkdownInlineQuoteFn = Arc<dyn Fn(&mut Window, &mut App) -> AnyElement>;
pub type DismissMarkdownInlineQuoteFn = Arc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownQuoteHighlightRange {
    pub slot_id: u64,
    pub start_block_id: usize,
    pub start_offset: usize,
    pub end_block_id: usize,
    pub end_offset: usize,
}

pub struct MarkdownInlineQuoteSlot {
    pub id: u64,
    pub after_block_id: usize,
    pub highlight: MarkdownQuoteHighlightRange,
    pub render: RenderMarkdownInlineQuoteFn,
    pub on_dismiss: Option<DismissMarkdownInlineQuoteFn>,
}

impl std::fmt::Debug for MarkdownInlineQuoteSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownInlineQuoteSlot")
            .field("id", &self.id)
            .field("after_block_id", &self.after_block_id)
            .field("highlight", &self.highlight)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownPreviewEvent {
    CloseRequested,
    OpenFileRequested {
        path: PathBuf,
        line: Option<usize>,
    },
    OpenExternalUrl(String),
    InlineQuoteRequested {
        file_path: String,
        start_block_id: usize,
        start_offset: usize,
        end_block_id: usize,
        end_offset: usize,
        start_lineno: Option<usize>,
        end_lineno: Option<usize>,
        selected_text: String,
        context_text: String,
        initial_char: String,
    },
    InlineQuoteSlotsRemoved(Vec<u64>),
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

#[derive(Clone)]
struct CachedCodeBlock {
    plain: SharedString,
    lang_label: SharedString,
    highlights: Rc<[(Range<usize>, HighlightStyle)]>,
}

pub struct MarkdownPreviewView {
    focus_handle: FocusHandle,
    search_focus_handle: FocusHandle,
    file_path: PathBuf,
    display_path: String,
    workspace_root: Option<PathBuf>,
    source: String,
    document: Arc<ParsedDocument>,
    plain_blocks: Vec<(usize, String)>,
    block_sources: HashMap<usize, BlockSourceInfo>,
    theme: Arc<MarkdownPreviewTheme>,
    mermaid_theme: Arc<MermaidTheme>,
    mermaid_theme_fingerprint: u64,
    mermaid_cache: MermaidCache,
    mermaid_states: HashMap<usize, mermaid::MermaidBlockState>,
    pending_mermaid_retain: bool,
    scroll_handle: ScrollHandle,
    outer_scroll_filter: mermaid::HorizontalScrollFilter,
    image_cache: Entity<MarkdownImageCache>,
    text_blocks: TextBlockRegistry,
    heading_bounds: HeadingBoundsRegistry,
    code_cache: RefCell<HashMap<usize, CachedCodeBlock>>,
    selection: Option<TextSelection>,
    is_selecting: bool,
    selection_mode: SelectionMode,
    mouse_down_pos: Option<Point<Pixels>>,
    hovered_url: Option<String>,
    copied_code_block: Option<usize>,
    copied_seq: u64,
    inline_quote_enabled: bool,
    inline_quote_slots: Vec<MarkdownInlineQuoteSlot>,
    pending_inline_focus: Option<FocusHandle>,
    context_menu: Option<Point<Pixels>>,

    search_open: bool,
    search_input: Entity<aera_ui::TextInput>,
    search_last_query: String,
    _search_sub: Subscription,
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
        let document = Arc::new(parse_markdown(&content));
        let (plain_blocks, block_sources) = collect_plain_blocks(&document);
        let mermaid_theme = mermaid::mermaid_theme_from_preview(&theme);
        let mermaid_theme_fingerprint = mermaid_theme.fingerprint();
        cx.on_release(|this, cx| {
            this.mermaid_cache.clear(cx);
        })
        .detach();
        let image_cache = MarkdownImageCache::global(cx);
        let search_input =
            cx.new(|cx| aera_ui::TextInput::new("Find in preview...", cx).with_compact(true));
        let search_focus_handle = search_input.read(cx).focus_handle(cx);
        let search_sub = cx.observe(&search_input, |this, _, cx| {
            if this.search_open {
                let query = this.search_input.read(cx).value();
                if query != this.search_last_query {
                    this.search_last_query = query.to_owned();
                    this.recompute_search(true);
                    cx.notify();
                }
            }
        });
        let this = Self {
            focus_handle: cx.focus_handle(),
            search_focus_handle,
            file_path,
            display_path,
            workspace_root,
            source: content,
            document,
            plain_blocks,
            block_sources,
            theme,
            mermaid_theme: Arc::new(mermaid_theme),
            mermaid_theme_fingerprint,
            mermaid_cache: MermaidCache::new(),
            mermaid_states: HashMap::new(),
            pending_mermaid_retain: false,
            scroll_handle: ScrollHandle::new(),
            outer_scroll_filter: mermaid::HorizontalScrollFilter::default(),
            image_cache,
            text_blocks: Rc::new(RefCell::new(Vec::new())),
            heading_bounds: Rc::new(RefCell::new(HashMap::new())),
            code_cache: RefCell::new(HashMap::new()),
            selection: None,
            is_selecting: false,
            selection_mode: SelectionMode::Char,
            mouse_down_pos: None,
            hovered_url: None,
            copied_code_block: None,
            copied_seq: 0,
            inline_quote_enabled: false,
            inline_quote_slots: Vec::new(),
            pending_inline_focus: None,
            context_menu: None,
            search_open: false,
            search_input,
            search_last_query: String::new(),
            _search_sub: search_sub,
            search_matches: Vec::new(),
            current_match: None,
        };
        this.prefetch_document_images(cx);
        this
    }

    #[must_use]
    pub fn with_inline_quote_enabled(mut self, enabled: bool) -> Self {
        self.inline_quote_enabled = enabled;
        self
    }

    pub fn set_inline_quote_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.inline_quote_enabled != enabled {
            self.inline_quote_enabled = enabled;
            cx.notify();
        }
    }

    pub fn inline_quote_slot_ids(&self) -> Vec<u64> {
        self.inline_quote_slots.iter().map(|s| s.id).collect()
    }

    pub fn find_inline_quote_slot(
        &self,
        start_block_id: usize,
        start_offset: usize,
        end_block_id: usize,
        end_offset: usize,
    ) -> Option<u64> {
        self.inline_quote_slots
            .iter()
            .find(|s| {
                s.highlight.start_block_id == start_block_id
                    && s.highlight.start_offset == start_offset
                    && s.highlight.end_block_id == end_block_id
                    && s.highlight.end_offset == end_offset
            })
            .map(|s| s.id)
    }

    pub fn insert_inline_quote_slot(
        &mut self,
        slot: MarkdownInlineQuoteSlot,
        cx: &mut Context<Self>,
    ) {
        let slot_id = slot.id;
        let after_block_id = slot.after_block_id;
        self.selection = None;
        self.is_selecting = false;
        self.context_menu = None;
        if let Some(existing) = self.inline_quote_slots.iter_mut().find(|s| s.id == slot_id) {
            *existing = slot;
        } else {
            self.inline_quote_slots.push(slot);
        }
        let target_bounds = self
            .text_blocks
            .borrow()
            .iter()
            .find(|b| b.block_id == after_block_id)
            .map(|b| b.bounds);
        if let Some(bounds) = target_bounds {
            self.scroll_bounds_into_view(bounds);
        }
        cx.notify();
    }

    pub fn remove_inline_quote_slot(&mut self, slot_id: u64, cx: &mut Context<Self>) {
        let before = self.inline_quote_slots.len();
        self.inline_quote_slots.retain(|s| s.id != slot_id);
        if self.inline_quote_slots.len() != before {
            cx.notify();
        }
    }

    pub fn clear_inline_quote_slots(&mut self, cx: &mut Context<Self>) {
        if self.inline_quote_slots.is_empty() {
            return;
        }
        self.inline_quote_slots.clear();
        cx.notify();
    }

    pub fn set_pending_inline_focus(&mut self, focus: FocusHandle, cx: &mut Context<Self>) {
        self.pending_inline_focus = Some(focus);
        cx.notify();
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|s| !s.is_empty())
    }

    pub fn has_context_menu(&self) -> bool {
        self.context_menu.is_some()
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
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
        let old_plain = std::mem::take(&mut self.plain_blocks);
        self.source = content;
        self.document = Arc::new(parse_markdown(&self.source));
        let (plain_blocks, block_sources) = collect_plain_blocks(&self.document);
        self.plain_blocks = plain_blocks;
        self.block_sources = block_sources;
        self.code_cache.borrow_mut().clear();
        let mut active_keys = HashSet::new();
        mermaid::collect_active_mermaid_keys(
            &self.document.blocks,
            &self.document.footnotes,
            self.mermaid_theme_fingerprint,
            &mut active_keys,
        );
        self.mermaid_cache.retain(&active_keys, cx);
        self.mermaid_states.clear();
        self.pending_mermaid_retain = false;
        self.outer_scroll_filter = mermaid::HorizontalScrollFilter::default();
        self.selection = None;
        self.is_selecting = false;
        self.context_menu = None;
        if !self.inline_quote_slots.is_empty() {
            let mut removed_ids = Vec::new();
            let new_plain = &self.plain_blocks;
            self.inline_quote_slots.retain(|slot| {
                let h = &slot.highlight;
                let sel = TextSelection {
                    anchor: TextPos {
                        block_id: h.start_block_id,
                        offset: h.start_offset,
                    },
                    head: TextPos {
                        block_id: h.end_block_id,
                        offset: h.end_offset,
                    },
                };
                let old_text = extract_selected_text(&old_plain, sel);
                let new_text = extract_selected_text(new_plain, sel);
                let end_exists = new_plain
                    .binary_search_by_key(&slot.after_block_id, |(id, _)| *id)
                    .is_ok();
                if end_exists && !old_text.is_empty() && old_text == new_text {
                    true
                } else {
                    removed_ids.push(slot.id);
                    false
                }
            });
            if !removed_ids.is_empty() {
                cx.emit(MarkdownPreviewEvent::InlineQuoteSlotsRemoved(removed_ids));
            }
        }
        self.prefetch_document_images(cx);
        self.recompute_search(false);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: Arc<MarkdownPreviewTheme>, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            self.code_cache.borrow_mut().clear();
            let next_mermaid_theme = mermaid::mermaid_theme_from_preview(&self.theme);
            let next_fp = next_mermaid_theme.fingerprint();
            if next_fp != self.mermaid_theme_fingerprint {
                self.mermaid_theme = Arc::new(next_mermaid_theme);
                self.mermaid_theme_fingerprint = next_fp;
                self.pending_mermaid_retain = true;
            }
            cx.notify();
        }
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        self.search_input.update(cx, |input, cx| {
            input.select_all_text(cx);
        });
        window.focus(&self.search_focus_handle, cx);
        self.recompute_search(true);
        cx.notify();
    }

    pub fn close_search(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search_last_query.clear();
        self.search_input.update(cx, |input, cx| {
            if !input.value().is_empty() {
                input.set_value("", cx);
            }
        });
        self.search_matches.clear();
        self.current_match = None;
        if let Some(win) = window {
            win.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub fn search_query(&self) -> &str {
        &self.search_last_query
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_last_query.clone_from(&query);
        self.search_input.update(cx, |input, cx| {
            input.set_value(query, cx);
        });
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
        self.search_matches = find_matches_in_blocks(&self.plain_blocks, &self.search_last_query);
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

        let resolved = if candidate_path.is_absolute() || decoded.starts_with('/') {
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
        match self.resolve_markdown_image(url)? {
            MarkdownImageSource::Remote(uri) => Some(ImageSource::Resource(Resource::Uri(uri))),
            MarkdownImageSource::Local(path) => Some(ImageSource::Resource(Resource::Path(path))),
            MarkdownImageSource::DataUri(_) => None,
        }
    }

    fn resolve_markdown_image(&self, url: &str) -> Option<MarkdownImageSource> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with("data:") {
            return Some(MarkdownImageSource::DataUri(SharedString::from(
                trimmed.to_string(),
            )));
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Some(MarkdownImageSource::Remote(SharedUri::from(
                trimmed.to_string(),
            )));
        }

        let decoded = percent_decode(trimmed.strip_prefix("file://").unwrap_or(trimmed));
        let path_part = decoded.split('#').next().unwrap_or(&decoded);
        let path = Path::new(path_part);

        let resolved = if path.is_absolute() || path_part.starts_with('/') {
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
            .then(|| MarkdownImageSource::Local(Arc::from(normalized.as_path())))
    }

    fn prefetch_document_images(&self, cx: &mut App) {
        let mut urls = Vec::new();
        collect_document_image_urls(&self.document.blocks, &mut urls);
        collect_document_image_urls(&self.document.footnotes, &mut urls);
        if urls.is_empty() {
            return;
        }
        let mut seen = HashSet::new();
        let sources: Vec<MarkdownImageSource> = urls
            .into_iter()
            .filter_map(|url| self.resolve_markdown_image(url))
            .filter(|source| seen.insert(source.cache_key()))
            .collect();
        if sources.is_empty() {
            return;
        }
        self.image_cache.update(cx, |cache, cx| {
            for source in &sources {
                cache.prefetch(source, cx);
            }
        });
    }

    fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_string(text),
            );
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
        if self.context_menu.take().is_some() {
            cx.notify();
            return;
        }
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

    fn line_numbers_for_selection(
        &self,
        start: TextPos,
        end: TextPos,
    ) -> (Option<usize>, Option<usize>) {
        if start.block_id == end.block_id {
            let Some(info) = self.block_sources.get(&start.block_id) else {
                return (None, None);
            };
            let plain = self.plain_block_text(start.block_id);
            match block_line_range(&self.source, info, plain, Some(start.offset..end.offset)) {
                Some((s, e)) => (Some(s), Some(e)),
                None => (None, None),
            }
        } else {
            let start_line = self.block_sources.get(&start.block_id).and_then(|info| {
                let plain = self.plain_block_text(start.block_id);
                let end_off = plain.map_or(start.offset, str::len);
                block_line_range(&self.source, info, plain, Some(start.offset..end_off))
                    .map(|(s, _)| s)
            });
            let end_line = self.block_sources.get(&end.block_id).and_then(|info| {
                let plain = self.plain_block_text(end.block_id);
                block_line_range(&self.source, info, plain, Some(0..end.offset)).map(|(_, e)| e)
            });
            (start_line, end_line.or(start_line))
        }
    }

    pub fn request_inline_quote_from_selection(
        &mut self,
        initial_char: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.inline_quote_enabled {
            return false;
        }
        let Some(sel) = self.selection.filter(|s| !s.is_empty()) else {
            return false;
        };
        let (start, end) = sel.ordered();
        let selected_raw = extract_selected_text(&self.plain_blocks, sel);
        let selected_text = selected_raw.trim().to_string();
        if selected_text.is_empty() {
            return false;
        }

        let context_text = if start.block_id == end.block_id {
            self.plain_block_text(start.block_id).map_or_else(
                || selected_text.clone(),
                |plain| extract_context_for_selection(plain, start.offset..end.offset),
            )
        } else {
            selected_text.clone()
        };

        let (start_lineno, end_lineno) = self.line_numbers_for_selection(start, end);
        self.context_menu = None;
        cx.emit(MarkdownPreviewEvent::InlineQuoteRequested {
            file_path: self.display_path.clone(),
            start_block_id: start.block_id,
            start_offset: start.offset,
            end_block_id: end.block_id,
            end_offset: end.offset,
            start_lineno,
            end_lineno,
            selected_text,
            context_text,
            initial_char: initial_char.to_string(),
        });
        true
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.inline_quote_enabled
            || !self.focus_handle.is_focused(window)
            || self.is_selecting
            || self.search_open
            || self.context_menu.is_some()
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
        if ch.is_empty() || ch.chars().any(char::is_control) || ch.trim().is_empty() {
            return;
        }
        if self.request_inline_quote_from_selection(ch, cx) {
            cx.stop_propagation();
        }
    }

    fn on_right_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.context_menu = Some(ev.position);
        cx.stop_propagation();
        cx.notify();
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

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.context_menu = None;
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

        if self.context_menu.is_some() {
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
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(code),
        );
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

    fn quote_ranges_for_block(&self, block_id: usize, block_len: usize) -> Vec<Range<usize>> {
        if self.inline_quote_slots.is_empty() || block_len == 0 {
            return Vec::new();
        }
        let mut ranges = Vec::new();
        for slot in &self.inline_quote_slots {
            let h = &slot.highlight;
            if block_id < h.start_block_id || block_id > h.end_block_id {
                continue;
            }
            let s = if block_id == h.start_block_id {
                h.start_offset.min(block_len)
            } else {
                0
            };
            let e = if block_id == h.end_block_id {
                h.end_offset.min(block_len)
            } else {
                block_len
            };
            if s < e {
                ranges.push(s..e);
            }
        }
        ranges
    }

    fn quote_highlight_colors(&self) -> (Hsla, Hsla) {
        let accent = self.theme.accent;
        let bg = accent.opacity(if self.theme.is_dark { 0.22 } else { 0.20 });
        let ul = accent.opacity(if self.theme.is_dark { 0.72 } else { 0.65 });
        (bg, ul)
    }

    fn wrap_with_inline_quote_slots(
        &self,
        element: AnyElement,
        block_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.inline_quote_slots.is_empty() {
            return element;
        }
        let matching: Vec<(
            u64,
            RenderMarkdownInlineQuoteFn,
            Option<DismissMarkdownInlineQuoteFn>,
        )> = self
            .inline_quote_slots
            .iter()
            .filter(|s| block_range.contains(&s.after_block_id))
            .map(|s| (s.id, Arc::clone(&s.render), s.on_dismiss.clone()))
            .collect();
        if matching.is_empty() {
            return element;
        }
        let mut container = div().w_full().flex().flex_col().gap(px(8.0)).child(element);
        for (slot_id, render_fn, on_dismiss) in matching {
            let rendered = (render_fn)(window, cx);
            container = container.child(
                div()
                    .id(("md-iq-slot", slot_id))
                    .w_full()
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .capture_action(move |_: &ClearSelection, window, cx| {
                        cx.stop_propagation();
                        if let Some(ref dismiss) = on_dismiss {
                            dismiss(window, cx);
                        }
                    })
                    .child(rendered),
            );
        }
        container.into_any_element()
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
        let quote_ranges = self.quote_ranges_for_block(block_id, rich.plain.len());
        let (quote_bg, quote_ul) = self.quote_highlight_colors();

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
        .with_quote_ranges(quote_ranges, quote_bg, quote_ul)
        .into_any_element()
    }

    fn render_block(
        &mut self,
        block: &MdBlock,
        cursor: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        match block {
            MdBlock::Heading {
                level, slug, text, ..
            } => {
                let block_id = *cursor;
                *cursor += 1;
                let (size_px, top_pad) = match level {
                    1 => (theme.font_size * 1.85, 8.0),
                    2 => (theme.font_size * 1.48, 12.0),
                    3 => (theme.font_size * 1.24, 10.0),
                    4 => (theme.font_size * 1.08, 8.0),
                    5 => (theme.font_size * 0.98, 6.0),
                    _ => (theme.font_size * 0.92, 6.0),
                };
                let color = if *level == 6 {
                    theme.fg_muted
                } else {
                    theme.fg
                };
                let heading_el = div()
                    .w_full()
                    .pt(px(top_pad))
                    .text_size(px(size_px))
                    .line_height(px(size_px * 1.32))
                    .font_weight(FontWeight::BOLD)
                    .child(self.render_rich_text(block_id, text, color, true, false));
                let el =
                    TrackHeadingSlug::new(slug.clone(), self.heading_bounds.clone(), heading_el)
                        .into_any_element();
                self.wrap_with_inline_quote_slots(el, block_id..(block_id + 1), window, cx)
            }
            MdBlock::Paragraph { text, .. } => {
                let block_id = *cursor;
                *cursor += 1;
                let el = div()
                    .w_full()
                    .text_size(px(theme.font_size))
                    .line_height(px(theme.font_size * 1.6))
                    .child(self.render_rich_text(block_id, text, theme.fg, false, false))
                    .into_any_element();
                self.wrap_with_inline_quote_slots(el, block_id..(block_id + 1), window, cx)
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
                .render_list(*ordered, *start, items, cursor, window, cx)
                .into_any_element(),
            MdBlock::BlockQuote { alert, blocks, .. } => {
                self.render_blockquote(*alert, blocks, cursor, window, cx)
            }
            MdBlock::CodeBlock {
                language,
                info,
                code,
                fence_closed,
                ..
            } => {
                let block_id = *cursor;
                *cursor += 1;
                let el = self.render_code_block(block_id, language, info, code, *fence_closed, cx);
                self.wrap_with_inline_quote_slots(el, block_id..(block_id + 1), window, cx)
            }
            MdBlock::Table {
                alignments,
                headers,
                rows,
                ..
            } => self.render_table(alignments, headers, rows, cursor, window, cx),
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
                let quote_ranges = self.quote_ranges_for_block(block_id, content.len());
                let (quote_bg, quote_ul) = self.quote_highlight_colors();
                let el = div()
                    .w_full()
                    .rounded(px(8.0))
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
                            .child(
                                SelectableRichText::new(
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
                                )
                                .with_quote_ranges(
                                    quote_ranges,
                                    quote_bg,
                                    quote_ul,
                                ),
                            ),
                    )
                    .into_any_element();
                self.wrap_with_inline_quote_slots(el, block_id..(block_id + 1), window, cx)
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
                let quote_ranges = self.quote_ranges_for_block(block_id, raw.len());
                let (quote_bg, quote_ul) = self.quote_highlight_colors();
                let el = div()
                    .w_full()
                    .rounded(px(6.0))
                    .bg(theme.surface)
                    .px(px(10.0))
                    .py(px(6.0))
                    .font(font(CODE_FONT))
                    .text_size(px(theme.code_font_size * 0.92))
                    .line_height(px(theme.code_font_size * 1.45))
                    .child(
                        SelectableRichText::new(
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
                        )
                        .with_quote_ranges(
                            quote_ranges,
                            quote_bg,
                            quote_ul,
                        ),
                    )
                    .into_any_element();
                self.wrap_with_inline_quote_slots(el, block_id..(block_id + 1), window, cx)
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
                    body = body.child(self.render_block(b, cursor, window, cx));
                }
                container = container.child(body);
                container.into_any_element()
            }
        }
    }

    fn render_list(
        &mut self,
        ordered: bool,
        start: u64,
        items: &[MdListItem],
        cursor: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, item) in items.iter().enumerate() {
            let theme = &self.theme;
            let marker: AnyElement = if let Some(checked) = item.checked {
                div()
                    .w(px(15.0))
                    .h(px(15.0))
                    .mt(px(3.5))
                    .rounded(px(3.5))
                    .bg(if checked {
                        theme.accent.opacity(0.22)
                    } else {
                        theme.surface_elevated
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(aera_ui::rem_px(10.5))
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
                content_col = content_col.child(self.render_block(b, cursor, window, cx));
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
        &mut self,
        alert: Option<MdAlertKind>,
        blocks: &[MdBlock],
        cursor: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let alert_color = alert.map(|kind| match kind {
            MdAlertKind::Note => theme.alert_note,
            MdAlertKind::Tip => theme.alert_tip,
            MdAlertKind::Important => theme.alert_important,
            MdAlertKind::Warning => theme.alert_warning,
            MdAlertKind::Caution => theme.alert_caution,
        });
        let bg = match alert_color {
            Some(accent) => accent.opacity(0.08),
            None => theme.blockquote_bg,
        };

        let mut inner = div().flex_1().min_w_0().flex().flex_col().gap(px(6.0));
        if let (Some(kind), Some(accent)) = (alert, alert_color) {
            inner = inner.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(accent)
                    .child(kind.label()),
            );
        }
        for b in blocks {
            inner = inner.child(self.render_block(b, cursor, window, cx));
        }

        div()
            .w_full()
            .rounded(px(6.0))
            .bg(bg)
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .child(inner)
            .into_any_element()
    }

    fn cached_code_block(&self, block_id: usize, language: &str, code: &str) -> CachedCodeBlock {
        let mut cache = self.code_cache.borrow_mut();
        if let Some(entry) = cache.get(&block_id) {
            return entry.clone();
        }
        let theme = &self.theme;
        let lang_label: SharedString = if language.is_empty() {
            SharedString::from("text")
        } else {
            language.to_string().into()
        };
        let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut offset = 0usize;
        let syn_lang = normalize_code_language(language);
        let mut lex_state = LexerState::Normal;
        for line in code.split_inclusive('\n') {
            let line_no_nl = line.trim_end_matches(['\r', '\n']);
            if !line_no_nl.is_empty() {
                lex_state = SyntaxHighlighter::for_each_token(
                    line_no_nl,
                    syn_lang,
                    lex_state,
                    |range, token_type| {
                        if range.is_empty() {
                            return;
                        }
                        let color: Hsla = match token_type {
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
                        let font_weight = match token_type {
                            TokenType::Keyword => Some(FontWeight::BOLD),
                            _ => None,
                        };
                        runs.push((
                            (offset + range.start)..(offset + range.end),
                            HighlightStyle {
                                color: Some(color),
                                font_weight,
                                ..Default::default()
                            },
                        ));
                    },
                );
            }
            offset += line.len();
        }

        let entry = CachedCodeBlock {
            plain: code.to_string().into(),
            lang_label,
            highlights: Rc::from(runs),
        };
        cache.insert(block_id, entry.clone());
        entry
    }

    fn render_code_block(
        &mut self,
        block_id: usize,
        language: &str,
        info: &str,
        code: &str,
        fence_closed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(scale_pct) = mermaid::is_mermaid_block(info, code) {
            return self.render_mermaid_block(
                block_id,
                language,
                code,
                scale_pct,
                fence_closed,
                cx,
            );
        }
        self.render_plain_code_block(block_id, language, code, None, cx)
    }

    pub(super) fn render_copy_button(
        &self,
        block_id: usize,
        code: SharedString,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let is_copied = self.copied_code_block == Some(block_id);
        let hover_bg = theme.surface_elevated;
        let (icon_bytes, text_color, hover_fg) = if is_copied {
            (CHECK_SVG, theme.accent, theme.accent)
        } else {
            (COPY_SVG, theme.fg_muted, theme.fg)
        };

        div()
            .id(("md-copy-code", block_id))
            .debug_selector(move || format!("md-copy-code-{block_id}"))
            .group("md-copy-code-btn")
            .p(px(4.0))
            .rounded(px(4.0))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .justify_center()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy_code_block(block_id, code.to_string(), cx);
            }))
            .child(
                svg()
                    .data(icon_bytes)
                    .size(aera_ui::icon_px(13.0))
                    .flex_shrink_0()
                    .text_color(text_color)
                    .group_hover("md-copy-code-btn", move |s| s.text_color(hover_fg)),
            )
            .into_any_element()
    }

    pub(super) fn render_code_body(
        &self,
        block_id: usize,
        language: &str,
        code: &str,
    ) -> AnyElement {
        let theme = &self.theme;
        let cached = self.cached_code_block(block_id, language, code);
        let plain = cached.plain;
        let styled =
            StyledText::new(plain.clone()).with_highlights(cached.highlights.iter().cloned());
        let sel_range = self
            .selection
            .and_then(|sel| sel.range_for_block(block_id, code.len()));
        let search_ranges = self.search_ranges_for_block(block_id);
        let quote_ranges = self.quote_ranges_for_block(block_id, code.len());
        let (quote_bg, quote_ul) = self.quote_highlight_colors();

        div()
            .id(("md-code-scroll", block_id))
            .w_full()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .px(px(12.0))
            .py(px(10.0))
            .font(font(CODE_FONT))
            .text_size(px(theme.code_font_size))
            .line_height(px(theme.code_font_size * 1.5))
            .child(
                SelectableRichText::new(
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
                )
                .with_quote_ranges(quote_ranges, quote_bg, quote_ul),
            )
            .into_any_element()
    }

    pub(super) fn render_plain_code_block(
        &self,
        block_id: usize,
        language: &str,
        code: &str,
        status_badge: Option<&'static str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let cached = self.cached_code_block(block_id, language, code);
        let code_for_copy = cached.plain;
        let lang_label = cached.lang_label;

        div()
            .w_full()
            .rounded(px(8.0))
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
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font(font(CODE_FONT))
                                    .text_color(theme.fg_dim)
                                    .child(lang_label),
                            )
                            .when_some(status_badge, |el, badge| {
                                el.child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(theme.surface)
                                        .text_xs()
                                        .text_color(theme.fg_muted)
                                        .child(badge),
                                )
                            }),
                    )
                    .child(self.render_copy_button(block_id, code_for_copy, cx)),
            )
            .child(self.render_code_body(block_id, language, code))
            .into_any_element()
    }

    fn render_table(
        &self,
        alignments: &[MdAlignment],
        headers: &[RichText],
        rows: &[Vec<RichText>],
        cursor: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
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
                    .font_weight(FontWeight::SEMIBOLD);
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
            let mut row_div = div().w_full().bg(row_bg).flex().items_stretch();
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
                    .line_height(px(theme.font_size * 1.4));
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

        let table_end = *cursor;
        let table_el = div()
            .id(("md-table-scroll", table_id))
            .w_full()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .rounded(px(8.0))
            .child(table_div)
            .into_any_element();
        self.wrap_with_inline_quote_slots(table_el, table_id..table_end, window, cx)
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
            if let Some(source) = self.resolve_markdown_image(&image.url) {
                let caption = if !image.title.is_empty() {
                    Some(image.title.clone())
                } else if !image.alt.is_empty() {
                    Some(image.alt.clone())
                } else {
                    None
                };
                let has_caption = caption.is_some();
                let placeholder_color = theme.fg_dim;
                let fallback_fg = theme.fg_muted;
                let fallback_label = if image.url.trim_start().starts_with("data:") {
                    if image.alt.is_empty() {
                        "Failed to load embedded image".to_string()
                    } else {
                        format!("Failed to load \"{}\"", image.alt)
                    }
                } else if image.alt.is_empty() {
                    format!("Failed to load image: {}", image.url)
                } else {
                    format!("Failed to load \"{}\" ({})", image.alt, image.url)
                };
                row = row.child(
                    div()
                        .max_w_full()
                        .rounded(px(8.0))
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
                                    source,
                                    image_cache: self.image_cache.clone(),
                                    max_doc_width,
                                    max_height: 460.0,
                                    has_caption,
                                    loading: Box::new(move || {
                                        div()
                                            .px(px(12.0))
                                            .py(px(10.0))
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
        let status = if self.search_last_query.is_empty() {
            String::new()
        } else if count == 0 {
            "0 / 0".to_string()
        } else {
            let cur = self.current_match.map_or(0, |i| i + 1);
            format!("{cur} / {count}")
        };

        let search_focus = self.search_focus_handle.clone();
        div()
            .id("md-preview-search-bar")
            .key_context(SEARCH_KEY_CONTEXT)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&search_focus, cx);
                cx.stop_propagation();
            })
            .capture_action(cx.listener(|this, _: &aera_ui::text_input::Up, _, cx| {
                this.find_prev(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &aera_ui::text_input::Down, _, cx| {
                this.find_next(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &aera_ui::text_input::Submit, _, cx| {
                this.find_next(cx);
                cx.stop_propagation();
            }))
            .capture_action(
                cx.listener(|this, _: &aera_ui::text_input::Newline, _, cx| {
                    this.find_prev(cx);
                    cx.stop_propagation();
                }),
            )
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                let no_non_shift =
                    !ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt;
                let no_mods = no_non_shift && !ks.modifiers.shift;
                if no_mods && ks.key == "escape" {
                    this.close_search(Some(window), cx);
                    cx.stop_propagation();
                } else if no_non_shift && ks.key == "enter" {
                    if ks.modifiers.shift {
                        this.find_prev(cx);
                    } else {
                        this.find_next(cx);
                    }
                    cx.stop_propagation();
                } else if no_mods && ks.key == "up" {
                    this.find_prev(cx);
                    cx.stop_propagation();
                } else if no_mods && ks.key == "down" {
                    this.find_next(cx);
                    cx.stop_propagation();
                } else if aera_ui::is_primary_modifier_only(&ks.modifiers) && ks.key == "f" {
                    this.search_input.update(cx, |input, cx| {
                        input.select_all_text(cx);
                    });
                    cx.stop_propagation();
                } else if (aera_ui::is_primary_modifier(&ks.modifiers)
                    && !ks.modifiers.alt
                    && ks.key == "g")
                    || (no_non_shift && ks.key == "f3")
                {
                    if ks.modifiers.shift {
                        this.find_prev(cx);
                    } else {
                        this.find_next(cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .w_full()
            .px(px(14.0))
            .py(px(7.0))
            .bg(theme.surface)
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
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w_0().child(self.search_input.clone()))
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
    fn render_context_menu(&self, anchor: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let theme = &self.theme;
        let can_copy = self.has_selection();
        let can_reply = self.inline_quote_enabled && can_copy;
        let hover_bg = theme.surface_elevated;
        let fg = theme.fg;
        let fg_muted = theme.fg_muted;
        let fg_dim = theme.fg_dim;

        let menu_row =
            move |id: &'static str, label: &'static str, shortcut: &'static str, enabled: bool| {
                div()
                    .id(id)
                    .w_full()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .text_size(aera_ui::rem_px(12.0))
                    .text_color(if enabled { fg } else { fg_dim })
                    .when(enabled, |d| {
                        d.hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                    })
                    .child(label)
                    .when(!shortcut.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(aera_ui::rem_px(11.0))
                                .text_color(if enabled { fg_muted } else { fg_dim })
                                .child(shortcut),
                        )
                    })
            };

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(anchor)
                .snap_to_window_with_margin(px(8.0))
                .child(
                    div()
                        .id("md-preview-context-menu")
                        .w(px(216.0))
                        .p(px(5.0))
                        .rounded(px(10.0))
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_md()
                        .occlude()
                        .cursor(CursorStyle::Arrow)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.close_context_menu(cx);
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .child(
                            menu_row(
                                "md-ctx-copy",
                                "Copy",
                                aera_ui::shortcut_label!("C"),
                                can_copy,
                            )
                            .when(can_copy, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(text) = this.selected_text() {
                                        cx.write_clipboard(
                                            gpui::ClipboardKind::Standard,
                                            ClipboardItem::new_string(text),
                                        );
                                    }
                                    this.close_context_menu(cx);
                                }))
                            }),
                        )
                        .when(self.inline_quote_enabled, |menu| {
                            menu.child(
                                menu_row("md-ctx-reply", "Reply to Selection", "", can_reply).when(
                                    can_reply,
                                    |d| {
                                        d.on_click(cx.listener(|this, _, _, cx| {
                                            this.close_context_menu(cx);
                                            this.request_inline_quote_from_selection("", cx);
                                        }))
                                    },
                                ),
                            )
                        })
                        .child(
                            menu_row(
                                "md-ctx-find",
                                "Find in Preview",
                                aera_ui::shortcut_label!("F"),
                                true,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.close_context_menu(cx);
                                    this.open_search(window, cx);
                                },
                            )),
                        )
                        .when(can_copy, |menu| {
                            menu.child(
                                div()
                                    .h(px(1.0))
                                    .my(px(2.0))
                                    .mx(px(4.0))
                                    .bg(theme.border_subtle),
                            )
                            .child(
                                menu_row("md-ctx-clear", "Clear Selection", "Esc", true).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.context_menu = None;
                                        this.selection = None;
                                        this.is_selecting = false;
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                ),
        )
        .into_any_element()
    }
}

impl Render for MarkdownPreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.pending_inline_focus.take() {
            window.focus(&focus, cx);
        }
        let doc = Arc::clone(&self.document);
        let max_width = self.theme.max_width;
        let fg_dim = self.theme.fg_dim;
        let border_subtle = self.theme.border_subtle;
        let mut cursor = 0usize;

        let mut doc_column = div()
            .w_full()
            .max_w(px(max_width))
            .mx_auto()
            .px(px(28.0))
            .py(px(22.0))
            .flex()
            .flex_col()
            .gap(px(14.0));

        if doc.blocks.is_empty() {
            doc_column = doc_column.child(
                div()
                    .py(px(32.0))
                    .text_sm()
                    .text_color(fg_dim)
                    .child("Empty Markdown document"),
            );
        } else {
            for block in &doc.blocks {
                doc_column = doc_column.child(self.render_block(block, &mut cursor, window, cx));
            }
            if !doc.footnotes.is_empty() {
                doc_column = doc_column.child(
                    div()
                        .w_full()
                        .pt(px(10.0))
                        .child(div().w_full().h(px(1.0)).bg(border_subtle)),
                );
                for fn_block in &doc.footnotes {
                    doc_column =
                        doc_column.child(self.render_block(fn_block, &mut cursor, window, cx));
                }
            }
        }
        self.prune_mermaid_cache_after_theme_change(cx);

        let theme = &self.theme;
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

        let context_menu_el = self
            .context_menu
            .map(|anchor| self.render_context_menu(anchor, cx));

        div()
            .id("markdown-preview-root")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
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
                            .restrict_scroll_to_axis()
                            .track_scroll(&self.scroll_handle)
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(Self::on_right_mouse_down),
                            )
                            .cursor(if self.hovered_url.is_some() {
                                CursorStyle::PointingHand
                            } else {
                                CursorStyle::IBeam
                            })
                            .child(frame_setup)
                            .child(
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                        if this
                                            .outer_scroll_filter
                                            .should_stop_propagation(ev, window.line_height())
                                        {
                                            cx.stop_propagation();
                                        }
                                    }))
                                    .child(doc_column),
                            ),
                    )
                    .child(aera_ui::OverlayScrollbar::scroll(
                        "markdown-preview-scrollbar",
                        self.scroll_handle.clone(),
                        theme.scrollbar,
                    ))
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
                                .text_xs()
                                .text_color(theme.fg_muted)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(url.clone()),
                        )
                    })
                    .when_some(context_menu_el, ParentElement::child),
            )
    }
}

const IMAGE_LOADING_DELAY: Duration = Duration::from_millis(200);

fn collect_document_image_urls<'a>(blocks: &'a [MdBlock], out: &mut Vec<&'a str>) {
    for block in blocks {
        match block {
            MdBlock::Images { images, .. } => {
                for image in images {
                    out.push(image.url.as_str());
                }
            }
            MdBlock::List { items, .. } => {
                for item in items {
                    collect_document_image_urls(&item.blocks, out);
                }
            }
            MdBlock::BlockQuote { blocks, .. } | MdBlock::FootnoteDefinition { blocks, .. } => {
                collect_document_image_urls(blocks, out);
            }
            MdBlock::Heading { .. }
            | MdBlock::Paragraph { .. }
            | MdBlock::CodeBlock { .. }
            | MdBlock::Table { .. }
            | MdBlock::ThematicBreak
            | MdBlock::MetadataBlock { .. }
            | MdBlock::HtmlBlock { .. } => {}
        }
    }
}

mod image_element;
mod links;
mod mermaid;
#[cfg(test)]
mod tests;

use image_element::MarkdownImageElement;
use links::{
    BlockSourceInfo, block_line_range, collect_plain_blocks, extract_context_for_selection,
    normalize_path, percent_decode, split_line_suffix,
};
