use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::avatar_settings::{
    AvatarPopoverState, DEFAULT_AVATAR_SIZE, MAX_AVATAR_SIZE, MIN_AVATAR_SIZE,
    load_avatar_image_from_path,
};

/// Custom element renderer for file icons in chat cards.
pub type RenderFileIconFn = Arc<dyn Fn(&str, f32, gpui::Rgba) -> AnyElement + Send + Sync>;

use agent_client_protocol::v1::schema::{
    ContentBlock, ImageContent, SessionId, SessionUpdate, TextContent,
};
use gpui::{
    Anchor, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity,
    EntityInputHandler as _, EventEmitter, FocusHandle, Focusable as _, FontWeight, HighlightStyle,
    Hsla, Image, ImageFormat, IntoElement, KeyBinding, KeyDownEvent, ListAlignment, ListOffset,
    MouseButton, Pixels, Point, SharedString, Subscription, WeakEntity, Window, WindowControlArea,
    actions, anchored, deferred, div, prelude::*, px, svg,
};

use crate::acp_client::{
    AcpCommand, AcpEvent, AcpLaunchConfig, PermissionKind, PermissionOptionChoice,
    run_acp_connection,
};
use crate::acp_mock;
use crate::blocks_ui::AuraState;
use crate::chat_list::{ChatListState, chat_list};
use crate::chat_search::{ChatSearchMatch, ChatSearchResults, ChatSearchState, recompute_matches};
use crate::chat_selection::SelectionMode;
use crate::image_viewer::{ImageViewerClosed, ImageViewerModal, OpenImageViewerRequested};
use crate::model::{AuthorRole, BlockKind, ChatSessionModel, ListOp};
use crate::quote::{
    InlineQuoteDraft, MultibufferQuoteTarget, OpenedTerminalInlineQuote,
    RenderTerminalInlineQuoteSlotFn, TerminalInlineQuoteRequest, TerminalQuoteCallbacks,
    TerminalQuoteTarget, extract_context_for_selection, format_code_location_range,
    format_code_quote_prompt, format_inline_quote_prompt, format_terminal_quote_prompt,
    terminal_source_label,
};
use crate::selection::{
    ChatSelection, MarkdownLink, PostListSync, PrepaintReset, QuoteBoundsRegistry,
    RenderedTextBlock, clamp_char_boundary, plain_text_for_item,
};
use crate::text_input::{
    Down, INLINE_IMAGE_FALLBACK_SIZE, INLINE_IMAGE_MARKER, InlineImage, Newline,
    OpenImageRequested, PromptInput, PromptPart, Submit, SubmitPrompt, Up, fit_inline_image_size,
    step_inline_zoom,
};
use crate::theme::{CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, ChatTheme};
use crate::turn_diff::{EditedFilesSummary, TurnCheckpoint, TurnDiffBackend, TurnDiffSnapshot};

actions!(
    chat_view,
    [
        CopySelection,
        ClearSelection,
        CloseWindow,
        Find,
        FindNext,
        FindPrev
    ]
);

pub fn bind_chat_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", CopySelection, Some("ChatView")),
        KeyBinding::new("escape", ClearSelection, Some("ChatView")),
        KeyBinding::new("cmd-f", Find, Some("ChatView")),
        KeyBinding::new("cmd-g", FindNext, Some("ChatView")),
        KeyBinding::new("cmd-shift-g", FindPrev, Some("ChatView")),
        KeyBinding::new("cmd-w", CloseWindow, None),
    ]);
}

const AGENT_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_agent.png");
const USER_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_user.png");

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StickyAvatarState {
    pub active_turn_id: Option<i32>,
    pub active_role: AuthorRole,
    pub is_sticking: bool,
    pub sticky_y: Pixels,
}

#[derive(Clone, Debug)]
pub(crate) struct ConfigMenuState {
    pub anchor: Point<Pixels>,
    pub active_option_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PendingPermission {
    pub title: String,
    pub tool_kind: Option<String>,
    pub detail: Option<String>,
    pub options: Vec<PermissionOptionChoice>,
    pub reply: async_channel::Sender<Option<String>>,
}

#[derive(Clone, Debug)]
pub struct QueuedPrompt {
    pub id: u64,
    pub parts: Vec<PromptPart>,
}

#[derive(Clone, Debug)]
pub struct ConfigOptionSelected {
    pub option_id: String,
    pub value: String,
}

impl EventEmitter<ConfigOptionSelected> for ChatView {}

#[derive(Clone, Debug)]
pub struct ConfigMenuOpened;

impl EventEmitter<ConfigMenuOpened> for ChatView {}

#[derive(Clone, Debug)]
pub struct ReviewDiffsRequested {
    pub diffs: Vec<crate::model::ToolDiff>,
    pub raw_patch: Option<String>,
    pub focus_path: Option<String>,
    pub turn_label: Option<String>,
    pub turn_key: Option<(gpui::EntityId, i32)>,
    pub is_live_update: bool,
}

impl EventEmitter<ReviewDiffsRequested> for ChatView {}

#[derive(Clone, Debug)]
pub struct WorkingTreeChanged;

impl EventEmitter<WorkingTreeChanged> for ChatView {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewMarkdownRequested {
    pub path: String,
}

impl EventEmitter<PreviewMarkdownRequested> for ChatView {}

impl EventEmitter<OpenImageViewerRequested> for ChatView {}

#[derive(Clone, Debug)]
pub(crate) struct CheckpointMenuState {
    pub turn_id: i32,
    pub anchor: Point<Pixels>,
}

pub type RenderedRowBounds = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

pub(crate) const CHAT_LIST_OVERDRAW: Pixels = px(120.);
pub(crate) const CHAT_LIST_ESTIMATED_ROW_HEIGHT: Pixels = px(48.);

pub const MIN_CHAT_CONTENT_WIDTH: f32 = 360.0;
pub const MAX_CHAT_CONTENT_WIDTH: f32 = 1600.0;
pub const DEFAULT_CUSTOM_CHAT_TEXT_WIDTH: f32 = 720.0;
pub const DEFAULT_CUSTOM_CHAT_TOOL_WIDTH: f32 = 920.0;
pub const CHAT_CONTENT_WIDTH_STEP: f32 = 20.0;

pub fn clamp_optional_chat_width(width: Option<f32>) -> Option<f32> {
    width.filter(|w| w.is_finite()).map(|w| {
        w.round()
            .clamp(MIN_CHAT_CONTENT_WIDTH, MAX_CHAT_CONTENT_WIDTH)
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChatLayoutWidths {
    /// Maximum width in pixels for prose messages, quotes, and composer (`None` = full width).
    pub text_max_width: Option<f32>,
    /// Maximum width in pixels for tool calls, tool groups, code blocks, and edited files (`None` = full width).
    pub tool_max_width: Option<f32>,
}

impl ChatLayoutWidths {
    pub fn clamped(self) -> Self {
        Self {
            text_max_width: clamp_optional_chat_width(self.text_max_width),
            tool_max_width: clamp_optional_chat_width(self.tool_max_width),
        }
    }
}

pub(crate) struct CachedTextBlock {
    pub(crate) source: String,
    pub(crate) is_heading: bool,
    pub(crate) allow_incomplete_links: bool,
    pub(crate) base_color: Hsla,
    pub(crate) bold_color: Hsla,
    pub(crate) plain: SharedString,
    pub(crate) highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub(crate) links: Vec<MarkdownLink>,
}

pub(crate) struct CachedCodeBlock {
    pub(crate) raw_text: SharedString,
    pub(crate) code_lang: String,
    pub(crate) lang_upper: SharedString,
    pub(crate) highlights: Vec<(Range<usize>, HighlightStyle)>,
}

pub(crate) struct CachedTableCell {
    pub(crate) plain: SharedString,
    pub(crate) highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub(crate) links: Vec<MarkdownLink>,
    pub(crate) base_offset: usize,
}

pub(crate) struct CachedTableBlock {
    pub(crate) source: String,
    pub(crate) allow_incomplete_links: bool,
    pub(crate) header_color: Hsla,
    pub(crate) body_color: Hsla,
    pub(crate) bold_color: Hsla,
    pub(crate) alignments: Vec<crate::markdown::TableAlign>,
    pub(crate) header_cells: Vec<CachedTableCell>,
    pub(crate) body_rows: Vec<Vec<CachedTableCell>>,
    pub(crate) plain_len: usize,
}

pub struct ChatView {
    pub model: ChatSessionModel,
    pub list_state: ChatListState,
    pub focus_handle: FocusHandle,
    pub input_state: Entity<PromptInput>,
    pub search: ChatSearchState,
    pub selection: Option<ChatSelection>,
    pub(crate) selection_mode: SelectionMode,
    pub is_selecting: bool,
    pub drag_pos: Option<Point<Pixels>>,
    pub autoscroll_active: bool,
    pub rendered_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    pub rendered_row_bounds: RenderedRowBounds,
    pub rendered_inline_quote_bounds: QuoteBoundsRegistry,
    pub(crate) last_render_sticky: StickyAvatarState,
    pub last_render_scrolled_up: bool,
    pub agent_avatar: Arc<Image>,
    pub user_avatar: Arc<Image>,
    pub agent_avatar_bytes: Arc<Vec<u8>>,
    pub user_avatar_bytes: Arc<Vec<u8>>,
    pub avatar_size: f32,
    pub layout_widths: ChatLayoutWidths,
    pub agent_id: String,
    pub agent_label: String,
    pub available_agent_profiles: Vec<(String, String)>,
    pub saved_agent_avatar_paths: BTreeMap<String, PathBuf>,
    pub(crate) avatar_popover: Option<AvatarPopoverState>,
    pub(crate) inline_image_zooms: HashMap<u64, f32>,
    pub(crate) zoom_pill: crate::text_input::ZoomPillTimer,
    pub image_viewer: Option<Entity<ImageViewerModal>>,
    pub(crate) external_image_viewer: bool,
    image_viewer_sub: Option<Subscription>,
    pub theme: ChatTheme,
    pub toast: Option<SharedString>,
    pub toast_seq: u64,
    pub(crate) last_escape_at: Option<Instant>,
    scrollbar_visible: bool,
    scrollbar_seq: u64,
    pub fading_aura_turn: Option<i32>,
    fading_aura_seq: usize,
    pub(crate) config_menu: Option<ConfigMenuState>,
    pub(crate) checkpoint_menu: Option<CheckpointMenuState>,
    saved_config_options: BTreeMap<String, String>,
    pub(crate) tool_multibuffers:
        RefCell<BTreeMap<u64, (usize, Entity<aera_multibuffer::MultiBufferView>)>>,
    pub(crate) tool_multibuffer_subs: RefCell<BTreeMap<u64, Vec<Subscription>>>,
    pub(crate) tool_mb_theme: Arc<aera_multibuffer::MultiBufferTheme>,
    pub(crate) text_render_cache: RefCell<HashMap<u64, CachedTextBlock>>,
    pub(crate) code_render_cache: RefCell<HashMap<u64, CachedCodeBlock>>,
    pub(crate) table_render_cache: RefCell<HashMap<u64, Rc<CachedTableBlock>>>,
    show_titlebar: bool,
    pub(crate) is_top_aligned: bool,
    follow_tail_on_overflow: bool,
    scroll_handler_attached: bool,
    pub is_connecting: bool,
    pub connecting_tick: u8,
    pub(crate) pending_replay_clear: bool,
    replay_buffer: Vec<agent_client_protocol::v1::schema::SessionNotification>,
    pub working_dir: Option<PathBuf>,
    pub(crate) turn_diff_backend: Option<Arc<dyn TurnDiffBackend>>,
    pub(crate) file_icon_renderer: Option<RenderFileIconFn>,
    pub(crate) file_icon_painter: Option<aera_multibuffer::PaintFileIconFn>,
    pub(crate) active_turn_snapshot: Option<(i32, PathBuf, TurnDiffSnapshot)>,
    pub(crate) live_diff_in_flight: bool,
    pub(crate) live_diff_pending: bool,
    pub(crate) finalizing_turn_diff: bool,
    pub(crate) turn_diff_generation: u64,
    pub(crate) reverting_item_ids: HashSet<u64>,
    pub(crate) restoring_checkpoint_turns: HashSet<i32>,
    pub(crate) active_prompt_task: Option<gpui::Task<()>>,
    pub(crate) turn_diff_task: Option<gpui::Task<()>>,
    pub(crate) live_diff_task: Option<gpui::Task<()>>,
    pub(crate) acp_cmd_tx: Option<async_channel::Sender<AcpCommand>>,
    pub(crate) is_acp_session: bool,
    pub(crate) pending_permission: Option<PendingPermission>,
    pub queued_prompts: Vec<QueuedPrompt>,
    pub(crate) stashed_input_draft: Option<Vec<PromptPart>>,
    next_queued_id: u64,
    pub inline_quote_drafts: Vec<InlineQuoteDraft>,
    next_inline_quote_id: u64,
    pending_restore_focus: bool,
    pending_focus_handle: Option<FocusHandle>,
    pending_reveal_inline_quote: Option<(u64, u64)>,
    pending_reveal_composer: bool,
    restore_tail_on_inline_quote_dismiss: bool,
    mock_stream_task: Option<gpui::Task<()>>,
    _acp_tasks: Vec<gpui::Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ChatView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatView")
            .field("agent_id", &self.agent_id)
            .field("agent_label", &self.agent_label)
            .field("items", &self.model.items.len())
            .field("is_streaming", &self.model.is_streaming)
            .field("queued_prompts", &self.queued_prompts.len())
            .finish_non_exhaustive()
    }
}

fn tool_multibuffer_theme(chat_theme: &ChatTheme) -> aera_multibuffer::MultiBufferTheme {
    let mut theme = (*chat_theme.syntax).clone();
    theme.bg_editor = chat_theme.bg.into();
    theme.bg_file_header = chat_theme.control.into();
    theme.bg_hunk_header = chat_theme.surface.into();
    theme.border = chat_theme.border.into();
    theme
}

impl ChatView {
    pub fn has_sendable_inline_quotes(&self, cx: &App) -> bool {
        self.inline_quote_drafts.iter().any(|d| {
            !d.input.read(cx).parts().is_empty() || !d.composer_input.read(cx).parts().is_empty()
        })
    }

    fn inline_quote_sort_key(
        &self,
        d: &InlineQuoteDraft,
    ) -> (usize, usize, usize, usize, usize, u64) {
        let item_ix = if d.item_id == u64::MAX {
            usize::MAX
        } else {
            self.model
                .items
                .iter()
                .position(|b| b.id == d.item_id)
                .unwrap_or(usize::MAX)
        };
        if let Some(ref mb) = d.multibuffer {
            (
                item_ix,
                1,
                mb.start_excerpt_index,
                mb.start_code_offset,
                mb.start_col,
                d.id,
            )
        } else if let Some(ref term) = d.terminal {
            (
                usize::MAX,
                2,
                usize::try_from(term.tab_id).unwrap_or(usize::MAX),
                term.start_line_idx,
                term.start_col,
                d.id,
            )
        } else {
            (item_ix, 0, d.selected_range.start, 0, 0, d.id)
        }
    }

    pub(crate) fn ordered_inline_quote_drafts(&self) -> Vec<&InlineQuoteDraft> {
        let mut drafts: Vec<&InlineQuoteDraft> = self.inline_quote_drafts.iter().collect();
        drafts.sort_by_key(|d| self.inline_quote_sort_key(d));
        drafts
    }

    pub fn can_send(&self, cx: &App) -> bool {
        !self.model.is_streaming
            && (!self.is_acp_session || self.acp_cmd_tx.is_some())
            && (!self.input_state.read(cx).parts().is_empty()
                || self.has_sendable_inline_quotes(cx))
    }

    fn sync_input_placeholder(&self, cx: &mut Context<Self>) {
        let placeholder =
            if self.model.is_streaming || self.is_connecting || self.pending_permission.is_some() {
                "Queue a follow-up… (Enter)"
            } else {
                "Ask anything…"
            };
        self.input_state.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
        });
    }
    pub fn input_focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.input_state.focus_handle(cx)
    }

    pub fn with_titlebar(mut self, show: bool) -> Self {
        self.show_titlebar = show;
        self
    }

    pub fn with_working_dir(mut self, cwd: Option<PathBuf>) -> Self {
        self.working_dir = cwd;
        self
    }

    pub fn with_turn_diff_backend(mut self, backend: Option<Arc<dyn TurnDiffBackend>>) -> Self {
        self.turn_diff_backend = backend;
        self
    }

    pub fn set_turn_diff_backend(
        &mut self,
        backend: Option<Arc<dyn TurnDiffBackend>>,
        cx: &mut Context<Self>,
    ) {
        self.turn_diff_backend = backend;
        if self.turn_diff_backend.is_none() {
            self.active_turn_snapshot = None;
            self.live_diff_in_flight = false;
            self.live_diff_pending = false;
            self.live_diff_task = None;
        }
        cx.notify();
    }

    pub fn with_restored_items(mut self, session_id: &str, items_json: &str) -> Self {
        self.model.session_id =
            agent_client_protocol::v1::schema::SessionId::new(session_id.to_string());
        let op = self.model.restore_items(items_json);
        self.apply_ops(vec![op]);
        if !self.model.items.is_empty() {
            let total = self.model.items.len() + 1;
            self.list_state = ChatListState::new(total, ListAlignment::Bottom, CHAT_LIST_OVERDRAW)
                .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);
            self.is_top_aligned = false;
            self.scroll_handler_attached = false;
        }
        self
    }

    pub fn default_user_avatar_bytes() -> &'static [u8] {
        USER_AVATAR_PNG
    }

    pub fn default_agent_avatar_bytes() -> &'static [u8] {
        AGENT_AVATAR_PNG
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_avatar_settings(
        mut self,
        agent_id: String,
        agent_label: String,
        available_agent_profiles: Vec<(String, String)>,
        saved_user_path: Option<PathBuf>,
        saved_agent_avatar_paths: BTreeMap<String, PathBuf>,
        avatar_size: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Self {
        self.agent_id = agent_id.clone();
        self.agent_label = agent_label;
        self.available_agent_profiles = available_agent_profiles;
        self.saved_agent_avatar_paths = saved_agent_avatar_paths.clone();
        if let Some(size) = avatar_size {
            self.avatar_size = size.clamp(MIN_AVATAR_SIZE, MAX_AVATAR_SIZE);
        }
        self.sync_composer_top_padding(cx);
        if let Some(path) = saved_user_path
            && let Some((bytes, img)) = load_avatar_image_from_path(&path)
        {
            self.user_avatar = img;
            self.user_avatar_bytes = Arc::new(bytes);
        }
        if let Some(path) = saved_agent_avatar_paths.get(&agent_id)
            && let Some((bytes, img)) = load_avatar_image_from_path(path)
        {
            self.agent_avatar = img;
            self.agent_avatar_bytes = Arc::new(bytes);
        }
        self
    }

    pub fn with_file_icon_providers(
        mut self,
        renderer: Option<RenderFileIconFn>,
        painter: Option<aera_multibuffer::PaintFileIconFn>,
    ) -> Self {
        self.file_icon_renderer = renderer;
        self.file_icon_painter = painter;
        self
    }

    pub fn set_file_icon_providers(
        &mut self,
        renderer: Option<RenderFileIconFn>,
        painter: Option<aera_multibuffer::PaintFileIconFn>,
        cx: &mut Context<Self>,
    ) {
        self.file_icon_renderer = renderer;
        self.file_icon_painter = painter.clone();
        for (_, mb_view) in self.tool_multibuffers.borrow().values() {
            let p = painter.clone();
            mb_view.update(cx, |view, cx| view.set_file_icon_painter(p, cx));
        }
        cx.notify();
    }

    pub fn with_layout_widths(mut self, widths: ChatLayoutWidths) -> Self {
        self.layout_widths = widths.clamped();
        self
    }

    pub fn set_layout_widths(&mut self, widths: ChatLayoutWidths, cx: &mut Context<Self>) {
        let normalized = widths.clamped();
        if self.layout_widths == normalized {
            return;
        }
        self.layout_widths = normalized;
        self.list_state
            .remeasure_items(0..self.list_state.item_count());
        cx.notify();
    }

    pub fn with_external_image_viewer(mut self, external: bool) -> Self {
        self.external_image_viewer = external;
        self
    }

    pub fn set_external_image_viewer(&mut self, external: bool, cx: &mut Context<Self>) {
        if self.external_image_viewer == external {
            return;
        }
        self.external_image_viewer = external;
        if external {
            self.image_viewer = None;
            self.image_viewer_sub = None;
            cx.notify();
        }
    }

    pub fn open_image_viewer(
        &mut self,
        req: OpenImageViewerRequested,
        _window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(req.clone());
        if self.external_image_viewer {
            return;
        }
        let viewer = cx.new(|cx| ImageViewerModal::new(req, self.theme.clone(), cx));
        let sub = cx.subscribe(&viewer, |this, _, _: &ImageViewerClosed, cx| {
            this.image_viewer = None;
            this.image_viewer_sub = None;
            cx.notify();
        });
        self.image_viewer = Some(viewer);
        self.image_viewer_sub = Some(sub);
        cx.notify();
    }

    pub fn close_image_viewer(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.take() else {
            return;
        };
        self.image_viewer_sub = None;
        if let Some(win) = window {
            let prev = viewer.update(cx, |v, _| v.previous_focus.take());
            if let Some(prev) = prev {
                win.focus(&prev, cx);
            }
        }
        cx.notify();
    }

    pub fn inline_image_zoom(&self, item_id: u64) -> f32 {
        self.inline_image_zooms
            .get(&item_id)
            .copied()
            .unwrap_or(1.0)
    }

    pub fn inline_image_zoom_pill_visible(&self, item_id: u64) -> bool {
        self.zoom_pill.is_visible(item_id)
    }

    pub(crate) fn inline_image_avail_width(&self) -> Option<f32> {
        let vp_w: f32 = self.list_state.viewport_bounds().size.width.into();
        let row_avail = (vp_w > 1.0).then(|| (vp_w - (self.avatar_size + 62.0)).max(120.0));
        match (row_avail, self.layout_widths.text_max_width) {
            (Some(r), Some(max_w)) => Some(r.min(max_w)),
            (Some(r), None) => Some(r),
            (None, Some(max_w)) => Some(max_w),
            (None, None) => None,
        }
    }

    pub fn zoom_inline_image_by(
        &mut self,
        item_id: u64,
        factor: f32,
        snap_threshold: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id && b.kind == BlockKind::Image)
        else {
            return;
        };
        let (nat_w, nat_h) = item.image_size.unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let avail_w = self.inline_image_avail_width();
        let cur = self.inline_image_zoom(item_id);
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
        if (next - 1.0).abs() < 0.005 {
            self.inline_image_zooms.remove(&item_id);
        } else {
            self.inline_image_zooms.insert(item_id, next);
        }
        self.remeasure_item_by_id(item_id);
        self.zoom_pill.flash(item_id, cx, |v| &mut v.zoom_pill);
        cx.notify();
    }

    pub fn reset_inline_image_zoom(&mut self, item_id: u64, cx: &mut Context<Self>) {
        let removed_zoom = self.inline_image_zooms.remove(&item_id).is_some();
        let removed_timer = self.zoom_pill.clear_for(item_id);
        if removed_zoom || removed_timer {
            if removed_zoom {
                self.remeasure_item_by_id(item_id);
            }
            cx.notify();
        }
    }

    pub fn with_theme(mut self, theme: ChatTheme) -> Self {
        self.tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));
        self.theme = theme;
        self
    }

    pub fn set_theme(&mut self, theme: ChatTheme, cx: &mut Context<Self>) {
        if self.theme == theme {
            return;
        }
        self.theme = theme.clone();
        if let Some(viewer) = &self.image_viewer {
            viewer.update(cx, |v, cx| v.set_theme(theme.clone(), cx));
        }
        self.text_render_cache.borrow_mut().clear();
        self.code_render_cache.borrow_mut().clear();
        self.table_render_cache.borrow_mut().clear();
        self.input_state.update(cx, |_, cx| cx.notify());
        self.search.input.update(cx, |_, cx| cx.notify());
        for draft in &self.inline_quote_drafts {
            draft.input.update(cx, |_, cx| cx.notify());
            draft.composer_input.update(cx, |_, cx| cx.notify());
        }
        let mb_theme = Arc::new(tool_multibuffer_theme(&theme));
        self.set_tool_mb_theme(mb_theme, cx);
    }

    fn set_tool_mb_theme(
        &mut self,
        theme: Arc<aera_multibuffer::MultiBufferTheme>,
        cx: &mut Context<Self>,
    ) {
        self.tool_mb_theme = theme.clone();
        let views: Vec<Entity<aera_multibuffer::MultiBufferView>> = self
            .tool_multibuffers
            .borrow()
            .values()
            .map(|(_, view)| view.clone())
            .collect();
        for view in views {
            view.update(cx, |v, cx| v.set_theme(theme.clone(), cx));
        }
        cx.notify();
    }

    pub fn with_saved_config_options(mut self, saved: BTreeMap<String, String>) -> Self {
        for opt in &mut self.model.config_options {
            if let Some(val) = saved.get(&opt.id)
                && opt.options.iter().any(|choice| choice.value == *val)
            {
                opt.current_value = val.clone();
            }
        }
        self.saved_config_options = saved;
        self
    }

    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();

        let total_rows = model.items.len() + 1;
        let list_state = ChatListState::new(total_rows, ListAlignment::Bottom, CHAT_LIST_OVERDRAW)
            .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);

        let input_state = cx.new(|cx| PromptInput::new("Ask anything…", cx));

        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_img = cx.subscribe(&input_state, |this, _, ev: &OpenImageRequested, cx| {
            this.open_image_viewer(
                OpenImageViewerRequested {
                    image: ev.image.clone(),
                    width: ev.width,
                    height: ev.height,
                    title: ev.label.clone(),
                },
                None,
                cx,
            );
        });
        let mut last_input_layout_rev = input_state.read(cx).layout_revision();
        let sub_input = cx.observe(&input_state, move |this, ent, cx| {
            let rev = ent.read(cx).layout_revision();
            if rev != last_input_layout_rev {
                last_input_layout_rev = rev;
                this.remeasure_composer_row();
            }
            cx.notify();
        });
        let (search, sub_search) = Self::init_search(cx);

        let png_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));
        let theme = ChatTheme::global(cx);
        let tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));

        Self {
            model,
            list_state,
            focus_handle: cx.focus_handle(),
            input_state,
            search,
            selection: None,
            selection_mode: SelectionMode::Char,
            is_selecting: false,
            drag_pos: None,
            autoscroll_active: false,
            rendered_texts: Rc::new(RefCell::new(Vec::new())),
            rendered_row_bounds: Rc::new(RefCell::new(Vec::new())),
            rendered_inline_quote_bounds: Rc::new(RefCell::new(Vec::new())),
            last_render_sticky: StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: px(8.),
            },
            last_render_scrolled_up: false,
            agent_avatar: png_img(AGENT_AVATAR_PNG),
            user_avatar: png_img(USER_AVATAR_PNG),
            agent_avatar_bytes: Arc::new(AGENT_AVATAR_PNG.to_vec()),
            user_avatar_bytes: Arc::new(USER_AVATAR_PNG.to_vec()),
            avatar_size: DEFAULT_AVATAR_SIZE,
            layout_widths: ChatLayoutWidths::default(),
            agent_id: "mock".to_string(),
            agent_label: "Mock Agent".to_string(),
            available_agent_profiles: vec![("mock".to_string(), "Mock Agent".to_string())],
            saved_agent_avatar_paths: BTreeMap::new(),
            avatar_popover: None,
            inline_image_zooms: HashMap::new(),
            zoom_pill: crate::text_input::ZoomPillTimer::default(),
            image_viewer: None,
            external_image_viewer: false,
            image_viewer_sub: None,
            theme,
            toast: None,
            toast_seq: 0,
            last_escape_at: None,
            scrollbar_visible: false,
            scrollbar_seq: 0,
            fading_aura_turn: None,
            fading_aura_seq: 0,
            config_menu: None,
            checkpoint_menu: None,
            saved_config_options: BTreeMap::new(),
            tool_multibuffers: RefCell::new(BTreeMap::new()),
            tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
            tool_mb_theme,
            text_render_cache: RefCell::new(HashMap::new()),
            code_render_cache: RefCell::new(HashMap::new()),
            table_render_cache: RefCell::new(HashMap::new()),
            show_titlebar: true,
            is_top_aligned: false,
            follow_tail_on_overflow: false,
            scroll_handler_attached: false,
            is_connecting: false,
            connecting_tick: 0,
            pending_replay_clear: false,
            replay_buffer: Vec::new(),
            working_dir: None,
            turn_diff_backend: None,
            file_icon_renderer: None,
            file_icon_painter: None,
            active_turn_snapshot: None,
            live_diff_in_flight: false,
            live_diff_pending: false,
            finalizing_turn_diff: false,
            turn_diff_generation: 0,
            reverting_item_ids: HashSet::new(),
            restoring_checkpoint_turns: HashSet::new(),
            active_prompt_task: None,
            turn_diff_task: None,
            live_diff_task: None,
            acp_cmd_tx: None,
            is_acp_session: false,
            pending_permission: None,
            queued_prompts: Vec::new(),
            stashed_input_draft: None,
            next_queued_id: 1,
            inline_quote_drafts: Vec::new(),
            next_inline_quote_id: 1,
            pending_restore_focus: false,
            pending_focus_handle: None,
            pending_reveal_inline_quote: None,
            pending_reveal_composer: false,
            restore_tail_on_inline_quote_dismiss: false,
            mock_stream_task: None,
            _acp_tasks: Vec::new(),
            _subscriptions: vec![sub_submit, sub_img, sub_input, sub_search],
        }
    }

    pub fn new_acp(config: AcpLaunchConfig, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.config_options.clear();
        model.context_usage = None;
        model.status_text = "Connecting…".to_string();

        let list_state = ChatListState::new(1, ListAlignment::Top, CHAT_LIST_OVERDRAW)
            .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);

        let input_state = cx.new(|cx| PromptInput::new("Queue a follow-up… (Enter)", cx));
        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_img = cx.subscribe(&input_state, |this, _, ev: &OpenImageRequested, cx| {
            this.open_image_viewer(
                OpenImageViewerRequested {
                    image: ev.image.clone(),
                    width: ev.width,
                    height: ev.height,
                    title: ev.label.clone(),
                },
                None,
                cx,
            );
        });
        let mut last_input_layout_rev = input_state.read(cx).layout_revision();
        let sub_input = cx.observe(&input_state, move |this, ent, cx| {
            let rev = ent.read(cx).layout_revision();
            if rev != last_input_layout_rev {
                last_input_layout_rev = rev;
                this.remeasure_composer_row();
            }
            cx.notify();
        });
        let (search, sub_search) = Self::init_search(cx);

        let png_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));
        let theme = ChatTheme::global(cx);
        let tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (event_tx, event_rx) = async_channel::unbounded();

        let working_dir = (!config.cwd.as_os_str().is_empty()).then(|| config.cwd.clone());
        let is_resuming = config.resume_session_id.is_some();
        let bg_task = cx
            .background_executor()
            .spawn(run_acp_connection(config, cmd_rx, event_tx));

        let ui_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = event_rx.recv().await {
                let updated = this.update(cx, |view, cx| {
                    view.handle_acp_event(event, cx);
                });
                if updated.is_err() {
                    break;
                }
            }
        });

        let tick_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        if !view.is_connecting {
                            return false;
                        }
                        view.connecting_tick = (view.connecting_tick + 1) % 4;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });

        Self {
            model,
            list_state,
            focus_handle: cx.focus_handle(),
            input_state,
            search,
            selection: None,
            selection_mode: SelectionMode::Char,
            is_selecting: false,
            drag_pos: None,
            autoscroll_active: false,
            rendered_texts: Rc::new(RefCell::new(Vec::new())),
            rendered_row_bounds: Rc::new(RefCell::new(Vec::new())),
            rendered_inline_quote_bounds: Rc::new(RefCell::new(Vec::new())),
            last_render_sticky: StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: px(8.),
            },
            last_render_scrolled_up: false,
            agent_avatar: png_img(AGENT_AVATAR_PNG),
            user_avatar: png_img(USER_AVATAR_PNG),
            agent_avatar_bytes: Arc::new(AGENT_AVATAR_PNG.to_vec()),
            user_avatar_bytes: Arc::new(USER_AVATAR_PNG.to_vec()),
            avatar_size: DEFAULT_AVATAR_SIZE,
            layout_widths: ChatLayoutWidths::default(),
            agent_id: "mock".to_string(),
            agent_label: "Mock Agent".to_string(),
            available_agent_profiles: vec![("mock".to_string(), "Mock Agent".to_string())],
            saved_agent_avatar_paths: BTreeMap::new(),
            avatar_popover: None,
            inline_image_zooms: HashMap::new(),
            zoom_pill: crate::text_input::ZoomPillTimer::default(),
            image_viewer: None,
            external_image_viewer: false,
            image_viewer_sub: None,
            theme,
            toast: None,
            toast_seq: 0,
            last_escape_at: None,
            scrollbar_visible: false,
            scrollbar_seq: 0,
            fading_aura_turn: None,
            fading_aura_seq: 0,
            config_menu: None,
            checkpoint_menu: None,
            saved_config_options: BTreeMap::new(),
            tool_multibuffers: RefCell::new(BTreeMap::new()),
            tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
            tool_mb_theme,
            text_render_cache: RefCell::new(HashMap::new()),
            code_render_cache: RefCell::new(HashMap::new()),
            table_render_cache: RefCell::new(HashMap::new()),
            show_titlebar: false,
            is_top_aligned: true,
            follow_tail_on_overflow: false,
            scroll_handler_attached: false,
            is_connecting: true,
            connecting_tick: 0,
            pending_replay_clear: is_resuming,
            replay_buffer: Vec::new(),
            working_dir,
            turn_diff_backend: None,
            file_icon_renderer: None,
            file_icon_painter: None,
            active_turn_snapshot: None,
            live_diff_in_flight: false,
            live_diff_pending: false,
            finalizing_turn_diff: false,
            turn_diff_generation: 0,
            reverting_item_ids: HashSet::new(),
            restoring_checkpoint_turns: HashSet::new(),
            active_prompt_task: None,
            turn_diff_task: None,
            live_diff_task: None,
            acp_cmd_tx: Some(cmd_tx),
            is_acp_session: true,
            pending_permission: None,
            queued_prompts: Vec::new(),
            stashed_input_draft: None,
            next_queued_id: 1,
            inline_quote_drafts: Vec::new(),
            next_inline_quote_id: 1,
            pending_restore_focus: false,
            pending_focus_handle: None,
            pending_reveal_inline_quote: None,
            pending_reveal_composer: false,
            restore_tail_on_inline_quote_dismiss: false,
            mock_stream_task: None,
            _acp_tasks: vec![bg_task, ui_task, tick_task],
            _subscriptions: vec![sub_submit, sub_img, sub_input, sub_search],
        }
    }

    pub(crate) fn handle_acp_event(&mut self, event: AcpEvent, cx: &mut Context<Self>) {
        match event {
            AcpEvent::Connected {
                session_id,
                agent_name,
                config_options,
            } => {
                self.is_connecting = false;
                self.pending_replay_clear = false;
                self.model.session_id = session_id;
                self.model.config_options = config_options;
                let overrides: Vec<(String, String)> = self
                    .model
                    .config_options
                    .iter()
                    .filter_map(|opt| {
                        let saved = self.saved_config_options.get(&opt.id)?;
                        if saved != &opt.current_value
                            && opt.options.iter().any(|choice| choice.value == *saved)
                        {
                            Some((opt.id.clone(), saved.clone()))
                        } else {
                            None
                        }
                    })
                    .collect();
                for (option_id, value) in overrides {
                    let _ = self.model.set_config_option(&option_id, value.clone());
                    if let Some(tx) = &self.acp_cmd_tx {
                        let _ = tx.try_send(AcpCommand::SetConfigOption {
                            config_id: option_id,
                            value,
                        });
                    }
                }
                let label = agent_name.unwrap_or_else(|| "ACP".to_string());
                self.model.status_text = format!("Connected · {label}");
                if !self.replay_buffer.is_empty() {
                    let has_replayed_history = self.replay_buffer.iter().any(|n| {
                        matches!(
                            n.update,
                            SessionUpdate::UserMessageChunk(_)
                                | SessionUpdate::AgentMessageChunk(_)
                                | SessionUpdate::AgentThoughtChunk(_)
                                | SessionUpdate::ToolCall(_)
                                | SessionUpdate::ToolCallUpdate(_)
                                | SessionUpdate::Plan(_)
                        )
                    });
                    if has_replayed_history {
                        let was_scrolled_up = !self.is_at_bottom();
                        let saved_top =
                            was_scrolled_up.then(|| self.list_state.logical_scroll_top());
                        let (exp_groups, exp_tools) = self.model.expanded_state_snapshot();
                        let saved_diffs = self.model.tool_diffs_snapshot();
                        let saved_user_images = self.model.user_images_snapshot();
                        let saved_checkpoints = self.model.user_checkpoints_snapshot();
                        let saved_edited_files = self.model.edited_files_snapshot();
                        let saved_draft_keys: Vec<(
                            u64,
                            BlockKind,
                            AuthorRole,
                            String,
                            String,
                            String,
                            usize,
                        )> = self
                            .inline_quote_drafts
                            .iter()
                            .filter(|d| d.item_id != u64::MAX)
                            .filter_map(|d| {
                                let idx =
                                    self.model.items.iter().position(|b| b.id == d.item_id)?;
                                let item = &self.model.items[idx];
                                let occ = self.model.items[..idx]
                                    .iter()
                                    .filter(|b| {
                                        b.kind == item.kind
                                            && b.author == item.author
                                            && b.raw_text == item.raw_text
                                            && b.tool_id == item.tool_id
                                            && b.tool_title == item.tool_title
                                    })
                                    .count();
                                Some((
                                    d.id,
                                    item.kind.clone(),
                                    item.author.clone(),
                                    item.raw_text.clone(),
                                    item.tool_id.clone(),
                                    item.tool_title.clone(),
                                    occ,
                                ))
                            })
                            .collect();
                        self.tool_multibuffers.borrow_mut().clear();
                        self.tool_multibuffer_subs.borrow_mut().clear();
                        self.inline_image_zooms.clear();
                        self.zoom_pill.clear();
                        let _ = self.model.clear_for_replay();
                        for notif in std::mem::take(&mut self.replay_buffer) {
                            let _ = self.model.apply_acp_notification(notif);
                        }
                        self.model.restore_tool_diffs(&saved_diffs);
                        self.model.restore_user_images(&saved_user_images);
                        self.model.restore_user_checkpoints(&saved_checkpoints);
                        self.model.restore_edited_files(&saved_edited_files);
                        let _ = self.model.restore_expanded_state(&exp_groups, &exp_tools);
                        if !saved_draft_keys.is_empty()
                            || self
                                .inline_quote_drafts
                                .iter()
                                .any(|d| d.item_id != u64::MAX)
                        {
                            let mut remapped_ids: HashMap<u64, u64> = HashMap::new();
                            for (draft_id, kind, author, raw_text, tool_id, tool_title, occ) in
                                saved_draft_keys
                            {
                                let matched = if !tool_id.is_empty() {
                                    self.model
                                        .items
                                        .iter()
                                        .find(|b| b.kind == kind && b.tool_id == tool_id)
                                } else {
                                    None
                                }
                                .or_else(|| {
                                    let mut matches = self.model.items.iter().filter(|b| {
                                        b.kind == kind
                                            && b.author == author
                                            && b.raw_text == raw_text
                                            && b.tool_title == tool_title
                                    });
                                    matches.clone().nth(occ).or_else(|| matches.next())
                                });
                                if let Some(item) = matched {
                                    remapped_ids.insert(draft_id, item.id);
                                }
                            }
                            let mut keep_flags = Vec::with_capacity(self.inline_quote_drafts.len());
                            for d in &self.inline_quote_drafts {
                                let keep = d.item_id == u64::MAX
                                    || remapped_ids.contains_key(&d.id)
                                    || !d.input.read(cx).parts().is_empty()
                                    || !d.composer_input.read(cx).parts().is_empty();
                                keep_flags.push(keep);
                            }
                            let mut idx = 0usize;
                            self.inline_quote_drafts.retain_mut(|d| {
                                let keep = keep_flags[idx];
                                idx += 1;
                                if !keep {
                                    return false;
                                }
                                if d.item_id == u64::MAX {
                                    return true;
                                }
                                if let Some(&new_id) = remapped_ids.get(&d.id) {
                                    d.item_id = new_id;
                                    if let Some(ref mut mb) = d.multibuffer {
                                        mb.item_id = Some(new_id);
                                    }
                                } else {
                                    d.item_id = u64::MAX;
                                    if let Some(ref mut mb) = d.multibuffer {
                                        mb.detached = true;
                                        mb.item_id = None;
                                    }
                                }
                                true
                            });
                            if let Some((old_item_id, draft_id)) = self.pending_reveal_inline_quote
                            {
                                if let Some(&new_id) = remapped_ids.get(&draft_id) {
                                    self.pending_reveal_inline_quote = Some((new_id, draft_id));
                                } else if old_item_id != u64::MAX {
                                    self.pending_reveal_inline_quote = None;
                                }
                            }
                        }
                        let count = self.model.items.len();
                        self.apply_ops(vec![ListOp::Reset(count)]);
                        if let Some(mut top) = saved_top {
                            if top.item_ix > count {
                                top.item_ix = count;
                                top.offset_in_item = px(0.);
                            }
                            self.list_state.scroll_to(top);
                        } else {
                            self.scroll_to_end();
                            if self.is_top_aligned {
                                self.pending_reveal_composer = true;
                            }
                        }
                    } else {
                        for notif in std::mem::take(&mut self.replay_buffer) {
                            let ops = self.model.apply_acp_notification(notif);
                            self.apply_ops(ops);
                        }
                    }
                }
                self.sync_input_placeholder(cx);
                let _ = self.dispatch_next_queued_if_ready(cx);
            }
            AcpEvent::Notification(notif) => {
                self.is_connecting = false;
                if self.pending_replay_clear {
                    self.replay_buffer.push(notif);
                    return;
                }
                let is_tool_event = matches!(
                    notif.update,
                    SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)
                );
                let ops = self.model.apply_acp_notification(notif);
                self.apply_ops(ops);
                if is_tool_event {
                    self.schedule_live_turn_diff(cx);
                }
            }
            AcpEvent::FsWrite {
                path,
                old_text,
                new_text,
            } => {
                let ops = self.model.apply_fs_write(&path, old_text, new_text);
                self.apply_ops(ops);
                self.schedule_live_turn_diff(cx);
            }
            AcpEvent::PermissionPrompt {
                title,
                tool_kind,
                detail,
                options,
                reply,
            } => {
                let at_bottom = self.is_at_bottom();
                self.pending_permission = Some(PendingPermission {
                    title,
                    tool_kind,
                    detail,
                    options,
                    reply,
                });
                if at_bottom {
                    self.follow_tail_on_overflow = true;
                }
                self.sync_input_placeholder(cx);
                self.remeasure_composer_row();
            }
            AcpEvent::ConfigOptionsUpdated(opts) => {
                self.model.config_options = opts;
            }
            AcpEvent::TurnFinished { stop_reason } => {
                let prev_turn = self.model.active_streaming_turn_id();
                let ops = self.model.finish_acp_turn(format!("Ready · {stop_reason}"));
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.sync_input_placeholder(cx);
                self.finalize_turn_diff(prev_turn, true, cx);
            }
            AcpEvent::Error(err) => {
                let prev_turn = self.model.active_streaming_turn_id();
                self.is_connecting = false;
                let ops = self.model.push_system_error(&err);
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.sync_input_placeholder(cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                if !self.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
            AcpEvent::Disconnected => {
                let prev_turn = self.model.active_streaming_turn_id();
                self.is_connecting = false;
                let ops = self.model.finish_acp_turn("Disconnected");
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.acp_cmd_tx = None;
                self.sync_input_placeholder(cx);
                self.finalize_turn_diff(prev_turn, false, cx);
                if self.pending_permission.take().is_some() || !self.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn remeasure_composer_row(&self) {
        let idx = self.model.items.len();
        if idx < self.list_state.item_count() {
            self.apply_ops(vec![ListOp::Remeasure(idx..idx + 1)]);
        }
    }

    pub fn respond_permission(&mut self, option_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(perm) = self.pending_permission.take() {
            let _ = perm.reply.try_send(option_id);
            self.sync_input_placeholder(cx);
            self.remeasure_composer_row();
            let _ = self.dispatch_next_queued_if_ready(cx);
            cx.notify();
        }
    }

    pub fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        self.last_escape_at = None;
        let had_perm = if let Some(perm) = self.pending_permission.take() {
            let _ = perm.reply.try_send(None);
            true
        } else {
            false
        };
        if let Some(tx) = &self.acp_cmd_tx {
            let _ = tx.try_send(AcpCommand::Cancel);
        }
        self.mock_stream_task.take();
        self.active_prompt_task.take();
        let was_streaming = self.model.is_streaming;
        if was_streaming {
            let prev_turn = self.model.active_streaming_turn_id();
            let ops = self.model.finish_acp_turn("Cancelled");
            self.apply_ops(ops);
            self.start_aura_fade_if_needed(prev_turn, cx);
            self.finalize_turn_diff(prev_turn, false, cx);
        }
        self.sync_input_placeholder(cx);
        if had_perm || (was_streaming && !self.queued_prompts.is_empty()) {
            self.remeasure_composer_row();
        }
        if had_perm || was_streaming {
            cx.notify();
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.acp_cmd_tx.take() {
            let _ = tx.try_send(AcpCommand::Shutdown);
        }
        self.mock_stream_task = None;
        self.active_prompt_task = None;
        self.turn_diff_task = None;
        self.live_diff_task = None;
        self.active_turn_snapshot = None;
        self.live_diff_in_flight = false;
        self.live_diff_pending = false;
        self.finalizing_turn_diff = false;
        self.turn_diff_generation = self.turn_diff_generation.wrapping_add(1);
        self.pending_permission = None;
        self.queued_prompts.clear();
        self.stashed_input_draft = None;
        self.inline_quote_drafts.clear();
        self.restore_tail_on_inline_quote_dismiss = false;
        self.tool_multibuffers.borrow_mut().clear();
        self.tool_multibuffer_subs.borrow_mut().clear();
        self._acp_tasks.clear();
    }

    pub fn toggle_config_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if self.config_menu.is_some() {
            self.config_menu = None;
        } else {
            self.config_menu = Some(ConfigMenuState {
                anchor,
                active_option_id: None,
            });
            cx.emit(ConfigMenuOpened);
        }
        cx.notify();
    }

    pub(crate) fn close_config_menu(&mut self, cx: &mut Context<Self>) {
        if self.config_menu.take().is_some() {
            cx.notify();
        }
    }

    fn start_aura_fade_if_needed(&mut self, prev_active_turn: Option<i32>, cx: &mut Context<Self>) {
        let Some(turn_id) = prev_active_turn else {
            return;
        };
        if self.model.active_streaming_turn_id().is_some() {
            return;
        }
        self.fading_aura_turn = Some(turn_id);
        self.fading_aura_seq = self.fading_aura_seq.wrapping_add(1);
        let seq = self.fading_aura_seq;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(460))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.fading_aura_seq == seq {
                    this.fading_aura_turn = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn flash_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.scrollbar_visible = true;
        self.scrollbar_seq = self.scrollbar_seq.wrapping_add(1);
        let seq = self.scrollbar_seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.scrollbar_seq == seq {
                    this.scrollbar_visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_config_submenu(&mut self, option_id: String, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.config_menu {
            menu.active_option_id = Some(option_id);
            cx.notify();
        }
    }

    fn back_to_config_root(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.config_menu {
            menu.active_option_id = None;
            cx.notify();
        }
    }

    fn select_config_option(&mut self, option_id: &str, value: String, cx: &mut Context<Self>) {
        let _ = self.model.set_config_option(option_id, value.clone());
        self.saved_config_options
            .insert(option_id.to_string(), value.clone());
        if let Some(tx) = &self.acp_cmd_tx {
            let _ = tx.try_send(AcpCommand::SetConfigOption {
                config_id: option_id.to_string(),
                value: value.clone(),
            });
        }
        cx.emit(ConfigOptionSelected {
            option_id: option_id.to_string(),
            value,
        });
        self.config_menu = None;
        cx.notify();
    }

    fn render_config_popover(&self, menu: &ConfigMenuState, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let fg = t.fg;
        let anchor = menu.anchor;
        let content = if let Some(active_id) = &menu.active_option_id
            && let Some(opt) = self
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == *active_id)
        {
            let opt_id = opt.id.clone();
            let opt_name = opt.name.clone();
            let current_val = opt.current_value.clone();
            let items: Vec<_> = opt
                .options
                .iter()
                .enumerate()
                .map(|(ix, val)| {
                    let is_selected = val.value == current_val;
                    let val_str = val.value.clone();
                    let label = val.name.clone();
                    let opt_id_click = opt_id.clone();

                    div()
                        .id(("cfg-val", ix))
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(if is_selected { t.fg } else { t.text })
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            div()
                                .w(px(14.))
                                .text_size(px(11.5))
                                .text_color(t.success)
                                .child(if is_selected { "✓" } else { "" }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_config_option(&opt_id_click, val_str.clone(), cx);
                        }))
                })
                .collect();

            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .id("cfg-back-btn")
                        .w_full()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.muted)
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            svg()
                                .data(CHEVRON_LEFT_SVG)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(t.muted),
                        )
                        .child(opt_name)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.back_to_config_root(cx);
                        })),
                )
                .child(div().h(px(1.)).w_full().my(px(2.)).bg(t.border))
                .children(items)
        } else {
            let rows: Vec<_> = self
                .model
                .config_options
                .iter()
                .enumerate()
                .map(|(ix, opt)| {
                    let opt_id = opt.id.clone();
                    let row_text = format!("{} — {}", opt.name, opt.current_label());

                    div()
                        .id(("cfg-opt", ix))
                        .w_full()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .text_size(px(12.5))
                        .text_color(t.fg)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .child(div().flex_1().min_w_0().truncate().child(row_text))
                        .child(
                            svg()
                                .data(CHEVRON_RIGHT_SVG)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(t.muted),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_config_submenu(opt_id.clone(), cx);
                        }))
                })
                .collect();

            div().flex().flex_col().gap(px(2.)).children(rows)
        };

        div()
            .id("config-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_config_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_config_menu(cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("config-menu-popover")
                            .w(px(264.))
                            .p(px(5.))
                            .rounded(px(10.))
                            .bg(t.surface_elevated)
                            .border_1()
                            .border_color(t.border_strong)
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(content),
                    ),
            ))
            .into_any_element()
    }

    fn attach_scroll_handler(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        self.list_state.set_scroll_handler(move |_, _, cx| {
            let _ = weak.update(cx, |this, cx| this.flash_scrollbar(cx));
        });
        self.scroll_handler_attached = true;
    }

    pub fn sync_after_list_prepaint(&mut self, cx: &mut Context<Self>) {
        if !self.scroll_handler_attached {
            self.attach_scroll_handler(cx);
        }
        if self.is_top_aligned && self.list_state.max_offset_for_scrollbar().y > px(0.) {
            let total = self.model.items.len() + 1;
            let prev_top = self.list_state.logical_scroll_top();
            let inline_quote_active = self.pending_reveal_inline_quote.is_some()
                || (!self.inline_quote_drafts.is_empty() && !self.pending_reveal_composer);
            let follow_tail =
                !inline_quote_active && (self.model.is_streaming || self.follow_tail_on_overflow);
            self.follow_tail_on_overflow = false;
            let bottom_state = ChatListState::new(total, ListAlignment::Bottom, CHAT_LIST_OVERDRAW)
                .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);
            self.list_state = bottom_state;
            self.is_top_aligned = false;
            self.attach_scroll_handler(cx);
            if follow_tail {
                self.scroll_to_end();
                self.pending_reveal_inline_quote = None;
                self.pending_reveal_composer = false;
            } else {
                self.list_state.scroll_to(prev_top);
            }
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            return;
        }
        if !self.is_top_aligned
            && self.list_state.viewport_bounds().size.height > px(1.)
            && self.list_state.max_offset_for_scrollbar().y <= px(0.)
        {
            let total = self.model.items.len() + 1;
            self.list_state = ChatListState::new(total, ListAlignment::Top, CHAT_LIST_OVERDRAW)
                .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);
            self.is_top_aligned = true;
            self.follow_tail_on_overflow = false;
            self.attach_scroll_handler(cx);
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            return;
        }
        self.follow_tail_on_overflow = false;
        let had_reveal_inline = self.pending_reveal_inline_quote.is_some();
        let mut adjusted_reveal = false;
        if let Some((reveal_item_id, draft_id)) = self.pending_reveal_inline_quote.take()
            && let Some(ix) = self.model.items.iter().position(|b| b.id == reveal_item_id)
        {
            let vp = self.list_state.viewport_bounds();
            if vp.size.height > px(1.) {
                if let Some(card) = self.inline_quote_bounds(draft_id) {
                    if card.top() < vp.top() {
                        self.list_state.scroll_by(card.top() - vp.top() - px(8.));
                        adjusted_reveal = true;
                    } else if card.bottom() > vp.bottom() {
                        let max_delta = (card.top() - vp.top()).max(px(0.));
                        let needed = (card.bottom() - vp.bottom() + px(8.)).min(max_delta);
                        if needed > px(0.5) {
                            self.list_state.scroll_by(needed);
                            adjusted_reveal = true;
                        }
                    }
                } else if let Some(row) = self.row_bounds(ix) {
                    if row.top() < vp.top() {
                        self.list_state.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(0.),
                        });
                        adjusted_reveal = true;
                    } else if row.bottom() > vp.bottom() {
                        let max_delta = (row.top() - vp.top()).max(px(0.));
                        let needed = (row.bottom() - vp.bottom() + px(8.)).min(max_delta);
                        if needed > px(0.5) {
                            self.list_state.scroll_by(needed);
                            adjusted_reveal = true;
                        }
                    }
                } else {
                    self.list_state.scroll_to_reveal_item(ix);
                    adjusted_reveal = true;
                }
            }
        }
        if self.pending_reveal_composer {
            self.pending_reveal_composer = false;
            let vp = self.list_state.viewport_bounds();
            if vp.size.height > px(1.) {
                let composer_ix = self.model.items.len();
                if let Some(row) = self.row_bounds(composer_ix) {
                    if row.bottom() > vp.bottom() {
                        let max_delta = (row.top() - vp.top()).max(px(0.));
                        let needed = (row.bottom() - vp.bottom()).min(max_delta);
                        if needed > px(0.5) {
                            self.list_state.scroll_by(needed);
                            adjusted_reveal = true;
                        }
                    } else if row.top() < vp.top() {
                        self.scroll_to_end();
                        adjusted_reveal = true;
                    }
                } else {
                    self.scroll_to_end();
                    adjusted_reveal = true;
                }
            }
        }
        if let Some(m) = self.search.pending_reveal_match.take() {
            let retries = self.search.pending_reveal_retries;
            self.search.pending_reveal_retries = 0;
            let vp = self.list_state.viewport_bounds();
            if vp.size.height <= px(1.) {
                if retries > 0 {
                    self.search.pending_reveal_match = Some(m);
                    self.search.pending_reveal_retries = retries - 1;
                    adjusted_reveal = true;
                }
            } else if let Some((m_top, m_bottom)) = self.search_match_y_range(m) {
                let top_pad = if vp.size.height > px(140.) {
                    px(52.)
                } else {
                    px(8.)
                };
                let bot_pad = if vp.size.height > px(140.) {
                    px(24.)
                } else {
                    px(8.)
                };
                let prev_top = self.list_state.logical_scroll_top();
                let mut scrolled = false;
                if m_top < vp.top() + top_pad - px(0.5) {
                    self.list_state.scroll_by(m_top - (vp.top() + top_pad));
                    scrolled = self.list_state.logical_scroll_top() != prev_top;
                } else if m_bottom > vp.bottom() - bot_pad + px(0.5) {
                    let max_delta = (m_top - (vp.top() + top_pad)).max(px(0.));
                    let needed = (m_bottom - (vp.bottom() - bot_pad)).min(max_delta);
                    if needed > px(0.5) {
                        self.list_state.scroll_by(needed);
                        scrolled = self.list_state.logical_scroll_top() != prev_top;
                    }
                }
                if scrolled {
                    adjusted_reveal = true;
                    if retries > 0 {
                        self.search.pending_reveal_match = Some(m);
                        self.search.pending_reveal_retries = retries - 1;
                    }
                }
            } else if retries > 0 {
                self.list_state.scroll_to_reveal_item(m.item_idx);
                self.search.pending_reveal_match = Some(m);
                self.search.pending_reveal_retries = retries - 1;
                adjusted_reveal = true;
            }
        }
        if adjusted_reveal {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
        if self.restore_tail_on_inline_quote_dismiss
            && !self.inline_quote_drafts.is_empty()
            && !self.is_top_aligned
            && !had_reveal_inline
            && self.row_bounds(self.model.items.len()).is_none()
            && !self.is_at_bottom()
        {
            self.restore_tail_on_inline_quote_dismiss = false;
        }
        let sticky = self.compute_sticky_avatar();
        let scrolled_up = !self.is_at_bottom();

        if sticky != self.last_render_sticky || scrolled_up != self.last_render_scrolled_up {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
    }

    pub fn apply_ops_raw(&self, ops: Vec<ListOp>) {
        if self.search.open && !ops.is_empty() {
            self.search.dirty.set(true);
        }
        for op in ops {
            match op {
                ListOp::Splice { range, count } => self.list_state.splice(range, count),
                ListOp::Remeasure(range) => {
                    self.list_state.remeasure_items(range);
                }
                ListOp::Reset(count) => {
                    self.text_render_cache.borrow_mut().clear();
                    self.code_render_cache.borrow_mut().clear();
                    self.table_render_cache.borrow_mut().clear();
                    self.list_state.reset(count + 1);
                }
            }
        }
    }

    pub fn apply_ops(&self, ops: Vec<ListOp>) {
        self.apply_ops_raw(ops);
    }

    pub fn current_scroll_y(&self) -> Pixels {
        let count = self.model.items.len() + 1;
        let raw_max = self.list_state.max_offset_for_scrollbar().y;
        let max_y = if f32::from(raw_max).is_finite() {
            raw_max.max(px(0.))
        } else {
            px(0.)
        };
        if self.list_state.logical_scroll_top().item_ix >= count {
            max_y
        } else {
            let raw_cur = -self.list_state.scroll_px_offset_for_scrollbar().y;
            if f32::from(raw_cur).is_finite() {
                raw_cur.clamp(px(0.), max_y)
            } else {
                px(0.)
            }
        }
    }

    pub fn is_at_bottom(&self) -> bool {
        let count = self.model.items.len() + 1;
        if self.list_state.logical_scroll_top().item_ix >= count {
            return true;
        }
        let raw_max = self.list_state.max_offset_for_scrollbar().y;
        let max_y = if f32::from(raw_max).is_finite() {
            raw_max.max(px(0.))
        } else {
            px(0.)
        };
        let raw_cur = -self.list_state.scroll_px_offset_for_scrollbar().y;
        let cur_y = if f32::from(raw_cur).is_finite() {
            raw_cur.clamp(px(0.), max_y)
        } else {
            px(0.)
        };
        max_y <= px(2.) || (max_y - cur_y) <= px(16.)
    }

    pub fn scroll_to_end(&mut self) {
        self.follow_tail_on_overflow = true;
        self.restore_tail_on_inline_quote_dismiss = false;
        let total = self.model.items.len() + 1;
        if self.list_state.viewport_bounds().size.height > px(1.) {
            // For `ListAlignment::Bottom`, setting scrollbar offset to bottom clears
            // `logical_scroll_top` (`None`), enabling native single-frame tail following.
            self.list_state
                .set_offset_from_scrollbar(Point::new(px(0.), px(-1_000_000.)));
        } else {
            self.list_state.scroll_to(ListOffset {
                item_ix: total,
                offset_in_item: px(0.),
            });
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some(msg.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.toast_seq == seq {
                    view.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_expanded(&mut self, idx: usize, cx: &mut Context<Self>) {
        let old_list_count = self.model.items.len() + 1;
        let top = self.list_state.logical_scroll_top();
        let prev_max_y = self.list_state.max_offset_for_scrollbar().y;
        let vp = self.list_state.viewport_bounds();
        let was_expanded = self.model.items.get(idx).is_some_and(|b| b.expanded);
        let idx_in_view = self
            .rendered_row_bounds
            .borrow()
            .iter()
            .any(|&(row_ix, _)| row_ix == idx);

        let anchor = if top.item_ix >= old_list_count {
            self.rendered_row_bounds
                .borrow()
                .iter()
                .min_by_key(|(ix, _)| *ix)
                .map(|&(first_ix, b)| ListOffset {
                    item_ix: first_ix,
                    offset_in_item: (vp.origin.y - b.origin.y).max(px(0.)),
                })
        } else {
            None
        };

        // Estimate height removed when collapsing so we can switch from `ListAlignment::Bottom`
        // to `ListAlignment::Top` synchronously before painting, avoiding a 1-frame top void.
        let estimated_removed_h = if !self.is_top_aligned && was_expanded && vp.size.height > px(1.)
        {
            if self
                .model
                .items
                .get(idx)
                .is_some_and(|b| b.kind == crate::model::BlockKind::ToolGroup)
            {
                let gid = self.model.items[idx].group_id;
                let mut end_ix = idx + 1;
                while self.model.items.get(end_ix).is_some_and(|b| {
                    b.kind == crate::model::BlockKind::ToolCall && b.group_id == gid
                }) {
                    end_ix += 1;
                }
                ((idx + 1)..end_ix)
                    .map(|i| {
                        self.list_state
                            .bounds_for_item(i)
                            .map(|b| b.size.height)
                            .unwrap_or(px(28.))
                    })
                    .fold(px(0.), |a, b| a + b)
            } else {
                self.list_state
                    .bounds_for_item(idx)
                    .map(|b| (b.size.height - px(28.)).max(px(0.)))
                    .unwrap_or(px(0.))
            }
        } else {
            px(0.)
        };

        let ops = self.model.toggle_expanded(idx);
        self.apply_ops(ops);
        let new_list_count = self.model.items.len() + 1;

        if !self.is_top_aligned && was_expanded && prev_max_y <= estimated_removed_h {
            self.list_state =
                ChatListState::new(new_list_count, ListAlignment::Top, CHAT_LIST_OVERDRAW)
                    .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);
            self.is_top_aligned = true;
            self.follow_tail_on_overflow = false;
            self.scroll_handler_attached = false;
            cx.notify();
            return;
        }

        if let Some(mut offset) = anchor {
            if !idx_in_view && idx < offset.item_ix {
                self.scroll_to_end();
                cx.notify();
                return;
            }
            if new_list_count < old_list_count {
                let removed = old_list_count - new_list_count;
                if offset.item_ix > idx + removed {
                    offset.item_ix -= removed;
                } else if offset.item_ix > idx {
                    offset.item_ix = idx;
                    offset.offset_in_item = px(0.);
                }
            }
            if offset.item_ix >= new_list_count {
                offset.item_ix = new_list_count.saturating_sub(1);
                offset.offset_in_item = px(0.);
            }
            self.list_state.scroll_to(offset);
        }
        cx.notify();
    }

    pub fn append_stress_history(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let ops = self.model.append_stress_history();
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();
    }

    pub fn append_stress_tools(&mut self, tool_count: usize, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let ops = self.model.append_stress_tools(tool_count);
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();
    }

    pub fn reset_demo(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        self.queued_prompts.clear();
        self.stashed_input_draft = None;
        self.inline_image_zooms.clear();
        self.zoom_pill.clear();
        self.clear_all_inline_quote_drafts(cx);
        self.tool_multibuffers.borrow_mut().clear();
        self.tool_multibuffer_subs.borrow_mut().clear();
        let op = self.model.reset_demo();
        self.apply_ops(vec![op]);
        self.remeasure_composer_row();
        self.sync_input_placeholder(cx);
        self.scroll_to_end();
        cx.notify();
    }

    pub(crate) fn pin_scroll_to_visual_top(&mut self) {
        if self.is_top_aligned {
            return;
        }
        let list_count = self.model.items.len() + 1;
        if self.list_state.logical_scroll_top().item_ix < list_count {
            return;
        }
        let vp = self.list_state.viewport_bounds();
        if vp.size.height <= px(1.) {
            return;
        }
        let anchor = self
            .rendered_row_bounds
            .borrow()
            .iter()
            .filter(|(_, b)| b.bottom() > vp.top() + px(0.5))
            .min_by_key(|(ix, _)| *ix)
            .map(|&(first_ix, b)| ListOffset {
                item_ix: first_ix,
                offset_in_item: (vp.top() - b.top()).max(px(0.)),
            });
        if let Some(offset) = anchor {
            if !self.inline_quote_drafts.is_empty() {
                self.restore_tail_on_inline_quote_dismiss = true;
            }
            self.list_state.scroll_to(offset);
        }
    }

    pub(crate) fn remeasure_item_by_id(&self, item_id: u64) {
        if let Some(idx) = self.model.items.iter().position(|b| b.id == item_id) {
            self.apply_ops(vec![ListOp::Remeasure(idx..idx + 1)]);
        }
    }

    pub fn open_inline_quote_from_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.open_inline_quote_from_selection_inner(window, cx);
    }

    pub(crate) fn on_chat_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus_handle.is_focused(window)
            || self.is_selecting
            || self.config_menu.is_some()
            || self.checkpoint_menu.is_some()
            || self.avatar_popover.is_some()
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
        let Some(sel) = self.selection.filter(|s| !s.is_empty()) else {
            return;
        };
        if sel.extract_text(&self.model.items).trim().is_empty() {
            return;
        }
        let Some(input) = self.open_inline_quote_from_selection_inner(window, cx) else {
            return;
        };
        input.update(cx, |inp, cx| {
            inp.replace_text_in_range(None, ch, window, cx);
        });
        cx.stop_propagation();
    }

    fn open_inline_quote_from_selection_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let sel = self.selection?;
        let (start_ix, end_ix, start, end) = sel.ordered(&self.model.items)?;

        let (target_ix, selected_range, selected_text, context_text) = if start_ix == end_ix {
            let item = &self.model.items[start_ix];
            let plain = plain_text_for_item(item)?;
            let s = clamp_char_boundary(&plain, start.offset);
            let e = clamp_char_boundary(&plain, end.offset);
            if s >= e {
                return None;
            }
            let selected = plain[s..e].trim().to_string();
            if selected.is_empty() {
                return None;
            }
            let context = extract_context_for_selection(&plain, s..e);
            (start_ix, s..e, selected, context)
        } else {
            let full_selected = sel.extract_text(&self.model.items);
            let selected = full_selected.trim().to_string();
            if selected.is_empty() {
                return None;
            }
            let target_ix = (start_ix..=end_ix)
                .rev()
                .find(|&ix| plain_text_for_item(&self.model.items[ix]).is_some())?;
            let plain = plain_text_for_item(&self.model.items[target_ix]).unwrap_or_default();
            let s = if target_ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if target_ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            let range = if s < e { s..e } else { 0..plain.len() };
            (target_ix, range, selected.clone(), selected)
        };

        let item_id = self.model.items[target_ix].id;
        self.selection = None;
        self.is_selecting = false;
        self.drag_pos = None;

        if let Some(existing) = self
            .inline_quote_drafts
            .iter()
            .find(|d| d.item_id == item_id && d.selected_range == selected_range)
        {
            let focus = existing.input.focus_handle(cx);
            let input = existing.input.clone();
            window.focus(&focus, cx);
            cx.notify();
            return Some(input);
        }

        let draft_id = self.next_inline_quote_id;
        self.next_inline_quote_id += 1;

        let source_label: SharedString = match self.model.items[target_ix].author {
            AuthorRole::Agent => "Agent response".into(),
            AuthorRole::User => "User message".into(),
        };

        let input = cx.new(|cx| PromptInput::new("Write a comment…", cx).with_compact(true));
        let composer_input = cx.new(|cx| PromptInput::new("Write a comment…", cx));

        let sub_submit = cx.subscribe(&input, move |this, _, _: &SubmitPrompt, cx| {
            this.submit_inline_quotes(cx);
        });
        let sub_composer_submit =
            cx.subscribe(&composer_input, move |this, _, _: &SubmitPrompt, cx| {
                this.submit_inline_quotes(cx);
            });
        let sub_img = cx.subscribe(&input, |this, _, ev: &OpenImageRequested, cx| {
            this.open_image_viewer(
                OpenImageViewerRequested {
                    image: ev.image.clone(),
                    width: ev.width,
                    height: ev.height,
                    title: ev.label.clone(),
                },
                None,
                cx,
            );
        });
        let sub_composer_img =
            cx.subscribe(&composer_input, |this, _, ev: &OpenImageRequested, cx| {
                this.open_image_viewer(
                    OpenImageViewerRequested {
                        image: ev.image.clone(),
                        width: ev.width,
                        height: ev.height,
                        title: ev.label.clone(),
                    },
                    None,
                    cx,
                );
            });

        let composer_peer = composer_input.clone();
        let mut last_zoom_rev = input.read(cx).zoom_revision();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let (val, imgs, len, img_count, zoom_rev) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                (val, imgs, len, img_count, inp.zoom_revision())
            };
            let synced = composer_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = zoom_rev != last_zoom_rev;
            last_zoom_rev = zoom_rev;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
                && (d.last_content_len != len || d.last_image_count != img_count)
            {
                d.last_content_len = len;
                d.last_image_count = img_count;
                size_changed = true;
            }
            if size_changed {
                this.pin_scroll_to_visual_top();
                this.pending_reveal_inline_quote = Some((item_id, draft_id));
                this.remeasure_item_by_id(item_id);
                this.remeasure_composer_row();
            }
            if synced || size_changed {
                cx.notify();
            }
        });

        let inline_peer = input.clone();
        let mut last_composer_zoom_rev = composer_input.read(cx).zoom_revision();
        let sub_composer_obs = cx.observe(&composer_input, move |this, ent, cx| {
            let (val, imgs, len, img_count, zoom_rev) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                (val, imgs, len, img_count, inp.zoom_revision())
            };
            let synced = inline_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = zoom_rev != last_composer_zoom_rev;
            last_composer_zoom_rev = zoom_rev;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
                && (d.last_content_len != len || d.last_image_count != img_count)
            {
                d.last_content_len = len;
                d.last_image_count = img_count;
                size_changed = true;
            }
            if size_changed {
                this.pending_reveal_composer = true;
                this.remeasure_item_by_id(item_id);
                this.remeasure_composer_row();
            }
            if synced || size_changed {
                cx.notify();
            }
        });

        let focus = input.focus_handle(cx);
        let return_input = input.clone();
        self.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id,
            source_label,
            selected_range,
            selected_text,
            context_text,
            input,
            composer_input,
            last_content_len: 0,
            last_image_count: 0,
            last_explicit_lines: 0,
            multibuffer: None,
            terminal: None,
            _subscriptions: vec![
                sub_submit,
                sub_composer_submit,
                sub_img,
                sub_composer_img,
                sub_obs,
                sub_composer_obs,
            ],
        });

        window.focus(&focus, cx);
        self.pin_scroll_to_visual_top();
        self.pending_reveal_inline_quote = Some((item_id, draft_id));
        self.remeasure_item_by_id(item_id);
        self.remeasure_composer_row();
        if self.row_bounds(target_ix).is_none() {
            self.list_state.scroll_to_reveal_item(target_ix);
        }
        cx.notify();
        Some(return_input)
    }

    pub(crate) fn update_inline_quote_mb_view(
        &mut self,
        draft_id: u64,
        mb_view: WeakEntity<aera_multibuffer::MultiBufferView>,
    ) {
        if let Some(d) = self
            .inline_quote_drafts
            .iter_mut()
            .find(|d| d.id == draft_id)
            && let Some(ref mut mb) = d.multibuffer
        {
            mb.mb_view = mb_view;
        }
    }

    pub(crate) fn make_multibuffer_inline_quote_render(
        weak_chat: WeakEntity<Self>,
        draft_id: u64,
        slot_input: Entity<PromptInput>,
        line_h: f32,
    ) -> aera_multibuffer::RenderInlineQuoteFn {
        Arc::new(move |_window, app| {
            let theme = ChatTheme::global(app);
            let danger_fg = theme.danger;
            let input_for_drop = slot_input.clone();
            let weak_esc = weak_chat.clone();
            let weak_action = weak_chat.clone();
            let weak_close = weak_chat.clone();
            div()
                .id(("mb-inline-quote", draft_id))
                .w_full()
                .rounded(px(4.))
                .bg(theme.surface)
                .flex()
                .flex_row()
                .items_stretch()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drop(move |paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input_for_drop.update(cx, |inp, cx| {
                        inp.insert_image_paths(paths, window, cx);
                    });
                })
                .capture_action({
                    let weak_action_mb = weak_action.clone();
                    move |_: &aera_multibuffer::view::ClearSelection, window, cx| {
                        cx.stop_propagation();
                        let _ = weak_action_mb.update(cx, |this, cx| {
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    }
                })
                .capture_action(move |_: &ClearSelection, window, cx| {
                    cx.stop_propagation();
                    let _ = weak_action.update(cx, |this, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                    });
                })
                .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let mods = &ev.keystroke.modifiers;
                    if ev.keystroke.key == "escape"
                        && !mods.platform
                        && !mods.control
                        && !mods.alt
                        && !mods.shift
                    {
                        cx.stop_propagation();
                        let _ = weak_esc.update(cx, |this, cx| {
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    }
                })
                .child(
                    div()
                        .w(px(3.))
                        .self_stretch()
                        .my(px(2.))
                        .flex_shrink_0()
                        .rounded(px(1.5))
                        .bg(theme.accent),
                )
                .child(div().flex_1().min_w_0().child(slot_input.clone()))
                .child(
                    div()
                        .id(("mb-iq-cancel", draft_id))
                        .w(px(line_h))
                        .h(px(line_h))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme.dim)
                        .hover(move |s| s.text_color(danger_fg))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = weak_close.update(cx, |this, cx| {
                                this.dismiss_inline_quote(draft_id, Some(window), cx);
                            });
                        })
                        .child("×"),
                )
                .into_any_element()
        })
    }

    pub(crate) fn make_terminal_inline_quote_render(
        weak_chat: WeakEntity<Self>,
        draft_id: u64,
        slot_input: Entity<PromptInput>,
        line_h: f32,
    ) -> RenderTerminalInlineQuoteSlotFn {
        Arc::new(move |_window, app| {
            let theme = ChatTheme::global(app);
            let danger_fg = theme.danger;
            let input_for_drop = slot_input.clone();
            let weak_esc = weak_chat.clone();
            let weak_action = weak_chat.clone();
            let weak_close = weak_chat.clone();
            div()
                .id(("term-inline-quote", draft_id))
                .w_full()
                .rounded(px(4.))
                .bg(theme.surface)
                .flex()
                .flex_row()
                .items_stretch()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drop(move |paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input_for_drop.update(cx, |inp, cx| {
                        inp.insert_image_paths(paths, window, cx);
                    });
                })
                .capture_action(move |_: &ClearSelection, window, cx| {
                    cx.stop_propagation();
                    let _ = weak_action.update(cx, |this, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                    });
                })
                .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let mods = &ev.keystroke.modifiers;
                    if ev.keystroke.key == "escape"
                        && !mods.platform
                        && !mods.control
                        && !mods.alt
                        && !mods.shift
                    {
                        cx.stop_propagation();
                        let _ = weak_esc.update(cx, |this, cx| {
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                        });
                    }
                })
                .child(
                    div()
                        .w(px(3.))
                        .self_stretch()
                        .my(px(2.))
                        .flex_shrink_0()
                        .rounded(px(1.5))
                        .bg(theme.accent),
                )
                .child(div().flex_1().min_w_0().child(slot_input.clone()))
                .child(
                    div()
                        .id(("term-iq-cancel", draft_id))
                        .w(px(line_h))
                        .h(px(line_h))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme.dim)
                        .hover(move |s| s.text_color(danger_fg))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = weak_close.update(cx, |this, cx| {
                                this.dismiss_inline_quote(draft_id, Some(window), cx);
                            });
                        })
                        .child("×"),
                )
                .into_any_element()
        })
    }

    pub fn focus_inline_quote_slot(
        &mut self,
        slot_id: u64,
        initial_char: &str,
        cx: &mut Context<Self>,
    ) -> Option<FocusHandle> {
        let input = self
            .inline_quote_drafts
            .iter()
            .find(|d| d.id == slot_id && d.terminal.as_ref().is_some_and(|t| !t.detached))
            .map(|d| d.input.clone())?;
        if !initial_char.is_empty() {
            input.update(cx, |inp, cx| inp.insert_text_at_cursor(initial_char, cx));
        }
        let focus = input.focus_handle(cx);
        self.pending_focus_handle = Some(focus.clone());
        cx.notify();
        Some(focus)
    }

    pub fn open_inline_quote_from_terminal(
        &mut self,
        req: TerminalInlineQuoteRequest,
        callbacks: TerminalQuoteCallbacks,
        cx: &mut Context<Self>,
    ) -> OpenedTerminalInlineQuote {
        let draft_id = self.next_inline_quote_id;
        self.next_inline_quote_id += 1;

        let line_h = req.line_height.max(12.0);
        let input =
            cx.new(|cx| PromptInput::new("Write a comment…", cx).with_inline_line_height(line_h));
        let composer_input = cx.new(|cx| PromptInput::new("Write a comment…", cx));

        if !req.initial_char.is_empty() {
            input.update(cx, |inp, cx| {
                inp.insert_text_at_cursor(&req.initial_char, cx)
            });
            composer_input.update(cx, |peer, cx| {
                peer.sync_from_peer(&req.initial_char, &[], cx);
            });
        }
        let initial_len = req.initial_char.len();
        let initial_lines = req.initial_char.matches('\n').count() + 1;

        let sub_submit = cx.subscribe(&input, move |this, _, _: &SubmitPrompt, cx| {
            this.submit_inline_quotes(cx);
        });
        let sub_composer_submit =
            cx.subscribe(&composer_input, move |this, _, _: &SubmitPrompt, cx| {
                this.submit_inline_quotes(cx);
            });
        let sub_img = cx.subscribe(&input, |this, _, ev: &OpenImageRequested, cx| {
            this.open_image_viewer(
                OpenImageViewerRequested {
                    image: ev.image.clone(),
                    width: ev.width,
                    height: ev.height,
                    title: ev.label.clone(),
                },
                None,
                cx,
            );
        });
        let sub_composer_img =
            cx.subscribe(&composer_input, |this, _, ev: &OpenImageRequested, cx| {
                this.open_image_viewer(
                    OpenImageViewerRequested {
                        image: ev.image.clone(),
                        width: ev.width,
                        height: ev.height,
                        title: ev.label.clone(),
                    },
                    None,
                    cx,
                );
            });

        let composer_peer = composer_input.clone();
        let mut last_zoom_rev = input.read(cx).zoom_revision();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines, zoom_rev) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (
                    val,
                    imgs,
                    len,
                    img_count,
                    explicit_lines,
                    inp.zoom_revision(),
                )
            };
            let synced = composer_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = zoom_rev != last_zoom_rev;
            last_zoom_rev = zoom_rev;
            let mut explicit_lines_changed = false;
            let mut grew = false;
            let mut term_cb = None;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                if d.last_explicit_lines != explicit_lines {
                    grew = explicit_lines > d.last_explicit_lines;
                    d.last_explicit_lines = explicit_lines;
                    explicit_lines_changed = true;
                }
                if d.last_content_len != len || d.last_image_count != img_count {
                    d.last_content_len = len;
                    d.last_image_count = img_count;
                    size_changed = true;
                }
                if explicit_lines_changed
                    && (grew || img_count == 0)
                    && let Some(ref term) = d.terminal
                    && !term.detached
                {
                    term_cb = Some((term.slot_id, term.callbacks.set_height.clone()));
                }
            }
            if let Some((slot_id, set_height)) = term_cb {
                set_height(slot_id, explicit_lines, cx);
            }
            if size_changed {
                this.remeasure_composer_row();
            }
            if synced || size_changed {
                cx.notify();
            }
        });

        let inline_peer = input.clone();
        let mut last_composer_zoom_rev = composer_input.read(cx).zoom_revision();
        let sub_composer_obs = cx.observe(&composer_input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines, zoom_rev) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (
                    val,
                    imgs,
                    len,
                    img_count,
                    explicit_lines,
                    inp.zoom_revision(),
                )
            };
            let synced = inline_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = zoom_rev != last_composer_zoom_rev;
            last_composer_zoom_rev = zoom_rev;
            let mut explicit_lines_changed = false;
            let mut grew = false;
            let mut term_cb = None;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                if d.last_explicit_lines != explicit_lines {
                    grew = explicit_lines > d.last_explicit_lines;
                    d.last_explicit_lines = explicit_lines;
                    explicit_lines_changed = true;
                }
                if d.last_content_len != len || d.last_image_count != img_count {
                    d.last_content_len = len;
                    d.last_image_count = img_count;
                    size_changed = true;
                }
                if explicit_lines_changed
                    && (grew || img_count == 0)
                    && let Some(ref term) = d.terminal
                    && !term.detached
                {
                    term_cb = Some((term.slot_id, term.callbacks.set_height.clone()));
                }
            }
            if let Some((slot_id, set_height)) = term_cb {
                set_height(slot_id, explicit_lines, cx);
            }
            if size_changed {
                this.pending_reveal_composer = true;
                this.remeasure_composer_row();
            }
            if synced || size_changed {
                cx.notify();
            }
        });

        let render_fn = Self::make_terminal_inline_quote_render(
            cx.weak_entity(),
            draft_id,
            input.clone(),
            line_h,
        );
        let focus = input.focus_handle(cx);
        let source_label: SharedString =
            terminal_source_label(&req.command, &req.working_directory).into();

        self.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id: u64::MAX,
            source_label,
            selected_range: req.start_col..req.end_col,
            selected_text: req.selected_text,
            context_text: req.context_text,
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: None,
            terminal: Some(TerminalQuoteTarget {
                slot_id: draft_id,
                tab_id: req.tab_id,
                start_block_id: req.start_block_id,
                start_line_idx: req.start_line_idx,
                start_col: req.start_col,
                end_block_id: req.end_block_id,
                end_line_idx: req.end_line_idx,
                end_col: req.end_col,
                command: req.command,
                working_directory: req.working_directory,
                detached: false,
                callbacks,
            }),
            _subscriptions: vec![
                sub_submit,
                sub_composer_submit,
                sub_img,
                sub_composer_img,
                sub_obs,
                sub_composer_obs,
            ],
        });

        self.pending_focus_handle = Some(focus.clone());
        self.remeasure_composer_row();
        cx.notify();

        OpenedTerminalInlineQuote {
            slot_id: draft_id,
            focus_handle: focus,
            render: render_fn,
        }
    }

    fn clear_all_inline_quote_drafts(&mut self, cx: &mut Context<Self>) {
        let drained = std::mem::take(&mut self.inline_quote_drafts);
        for draft in drained {
            if let Some(mb) = draft.multibuffer
                && !mb.detached
                && let Some(mb_ent) = mb.mb_view.upgrade()
            {
                mb_ent.update(cx, |v, cx| v.remove_inline_quote_slot(mb.block_id, cx));
            }
            if let Some(term) = draft.terminal
                && !term.detached
            {
                (term.callbacks.remove_slot)(term.slot_id, cx);
            }
        }
        self.restore_tail_on_inline_quote_dismiss = false;
    }

    pub fn open_inline_quote_from_multibuffer_event(
        &mut self,
        mb_view: &Entity<aera_multibuffer::MultiBufferView>,
        item_id: Option<u64>,
        ev: &aera_multibuffer::MultiBufferEvent,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PromptInput>> {
        let aera_multibuffer::MultiBufferEvent::InlineQuoteRequested {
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
        } = ev
        else {
            return None;
        };

        if let Some(existing_block_id) = mb_view.read(cx).find_inline_quote_slot(
            *start_excerpt_index,
            *start_code_offset,
            *start_col,
            *end_excerpt_index,
            *end_code_offset,
            *end_col,
        ) && let Some(existing) = self
            .inline_quote_drafts
            .iter()
            .find(|d| d.id == existing_block_id)
        {
            let input = existing.input.clone();
            if !initial_char.is_empty() {
                input.update(cx, |inp, cx| inp.insert_text_at_cursor(initial_char, cx));
            }
            let focus = input.focus_handle(cx);
            mb_view.update(cx, |v, cx| v.set_pending_inline_focus(focus.clone(), cx));
            self.pending_focus_handle = Some(focus);
            cx.notify();
            return Some(input);
        }

        let draft_id = self.next_inline_quote_id;
        self.next_inline_quote_id += 1;

        let line_h = mb_view.read(cx).theme.line_height;
        let input =
            cx.new(|cx| PromptInput::new("Write a comment…", cx).with_inline_line_height(line_h));
        let composer_input = cx.new(|cx| PromptInput::new("Write a comment…", cx));

        if !initial_char.is_empty() {
            input.update(cx, |inp, cx| inp.insert_text_at_cursor(initial_char, cx));
            composer_input.update(cx, |peer, cx| {
                peer.sync_from_peer(initial_char, &[], cx);
            });
        }
        let initial_len = initial_char.len();
        let initial_lines = initial_char.matches('\n').count() + 1;

        let sub_submit = cx.subscribe(&input, move |this, _, _: &SubmitPrompt, cx| {
            this.submit_inline_quotes(cx);
        });
        let sub_composer_submit =
            cx.subscribe(&composer_input, move |this, _, _: &SubmitPrompt, cx| {
                this.submit_inline_quotes(cx);
            });
        let sub_img = cx.subscribe(&input, |this, _, ev: &OpenImageRequested, cx| {
            this.open_image_viewer(
                OpenImageViewerRequested {
                    image: ev.image.clone(),
                    width: ev.width,
                    height: ev.height,
                    title: ev.label.clone(),
                },
                None,
                cx,
            );
        });
        let sub_composer_img =
            cx.subscribe(&composer_input, |this, _, ev: &OpenImageRequested, cx| {
                this.open_image_viewer(
                    OpenImageViewerRequested {
                        image: ev.image.clone(),
                        width: ev.width,
                        height: ev.height,
                        title: ev.label.clone(),
                    },
                    None,
                    cx,
                );
            });

        let composer_peer = composer_input.clone();
        let mut last_zoom_rev = input.read(cx).zoom_revision();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines, zoom_rev) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (
                    val,
                    imgs,
                    len,
                    img_count,
                    explicit_lines,
                    inp.zoom_revision(),
                )
            };
            let synced = composer_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = zoom_rev != last_zoom_rev;
            last_zoom_rev = zoom_rev;
            let mut explicit_lines_changed = false;
            let mut mb_ent = None;
            let mut cur_item_id = None;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                mb_ent = d
                    .multibuffer
                    .as_ref()
                    .filter(|mb| !mb.detached)
                    .and_then(|mb| mb.mb_view.upgrade());
                cur_item_id = (d.item_id != u64::MAX).then_some(d.item_id);
                if d.last_explicit_lines != explicit_lines {
                    d.last_explicit_lines = explicit_lines;
                    explicit_lines_changed = true;
                }
                if d.last_content_len != len || d.last_image_count != img_count {
                    d.last_content_len = len;
                    d.last_image_count = img_count;
                    size_changed = true;
                }
            }
            if size_changed {
                if explicit_lines_changed && let Some(mb_ent) = mb_ent {
                    mb_ent.update(cx, |v, cx| {
                        let cur_h = v.inline_quote_slot_height(draft_id).unwrap_or(1);
                        if explicit_lines > cur_h || img_count == 0 {
                            v.set_inline_quote_height(draft_id, explicit_lines, cx);
                        }
                    });
                }
                if let Some(chat_item_id) = cur_item_id {
                    this.pin_scroll_to_visual_top();
                    this.pending_reveal_inline_quote = Some((chat_item_id, draft_id));
                    this.remeasure_item_by_id(chat_item_id);
                }
                this.remeasure_composer_row();
            }
            if synced || size_changed {
                cx.notify();
            }
        });

        let inline_peer = input.clone();
        let mut last_composer_zoom_rev = composer_input.read(cx).zoom_revision();
        let sub_composer_obs = cx.observe(&composer_input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines, zoom_rev) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (
                    val,
                    imgs,
                    len,
                    img_count,
                    explicit_lines,
                    inp.zoom_revision(),
                )
            };
            let synced = inline_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = zoom_rev != last_composer_zoom_rev;
            last_composer_zoom_rev = zoom_rev;
            let mut explicit_lines_changed = false;
            let mut mb_ent = None;
            let mut cur_item_id = None;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                mb_ent = d
                    .multibuffer
                    .as_ref()
                    .filter(|mb| !mb.detached)
                    .and_then(|mb| mb.mb_view.upgrade());
                cur_item_id = (d.item_id != u64::MAX).then_some(d.item_id);
                if d.last_explicit_lines != explicit_lines {
                    d.last_explicit_lines = explicit_lines;
                    explicit_lines_changed = true;
                }
                if d.last_content_len != len || d.last_image_count != img_count {
                    d.last_content_len = len;
                    d.last_image_count = img_count;
                    size_changed = true;
                }
            }
            if size_changed {
                if explicit_lines_changed && let Some(mb_ent) = mb_ent {
                    mb_ent.update(cx, |v, cx| {
                        let cur_h = v.inline_quote_slot_height(draft_id).unwrap_or(1);
                        if explicit_lines > cur_h || img_count == 0 {
                            v.set_inline_quote_height(draft_id, explicit_lines, cx);
                        }
                    });
                }
                this.pending_reveal_composer = true;
                if let Some(chat_item_id) = cur_item_id {
                    this.remeasure_item_by_id(chat_item_id);
                }
                this.remeasure_composer_row();
            }
            if synced || size_changed {
                cx.notify();
            }
        });

        let render_fn = Self::make_multibuffer_inline_quote_render(
            cx.weak_entity(),
            draft_id,
            input.clone(),
            line_h,
        );

        let slot = aera_multibuffer::InlineQuoteSlot {
            block: aera_multibuffer::InlineQuoteBlock {
                id: draft_id,
                excerpt_index: *end_excerpt_index,
                after_code_offset: *end_code_offset,
                height_in_lines: initial_lines,
            },
            highlight: aera_multibuffer::QuoteHighlightRange {
                block_id: draft_id,
                start_excerpt_index: *start_excerpt_index,
                start_code_offset: *start_code_offset,
                start_col: *start_col,
                end_excerpt_index: *end_excerpt_index,
                end_code_offset: *end_code_offset,
                end_col: *end_col,
            },
            render: render_fn,
        };

        let focus = input.focus_handle(cx);
        mb_view.update(cx, |v, cx| {
            v.insert_inline_quote_slot(slot, cx);
            v.set_pending_inline_focus(focus.clone(), cx);
        });

        let location = format_code_location_range(
            file_path,
            end_file_path.as_deref(),
            *start_lineno,
            *end_lineno,
        );
        let source_label: SharedString = if location.is_empty() {
            "Code selection".into()
        } else {
            location.into()
        };

        let return_input = input.clone();
        self.inline_quote_drafts.push(InlineQuoteDraft {
            id: draft_id,
            item_id: item_id.unwrap_or(u64::MAX),
            source_label,
            selected_range: *start_col..*end_col,
            selected_text: selected_text.clone(),
            context_text: context_text.clone(),
            input,
            composer_input,
            last_content_len: initial_len,
            last_image_count: 0,
            last_explicit_lines: initial_lines,
            multibuffer: Some(MultibufferQuoteTarget {
                item_id,
                mb_view: mb_view.downgrade(),
                block_id: draft_id,
                start_excerpt_index: *start_excerpt_index,
                start_code_offset: *start_code_offset,
                start_col: *start_col,
                end_excerpt_index: *end_excerpt_index,
                end_code_offset: *end_code_offset,
                end_col: *end_col,
                file_path: file_path.clone(),
                end_file_path: end_file_path.clone(),
                language,
                start_lineno: *start_lineno,
                end_lineno: *end_lineno,
                detached: false,
            }),
            terminal: None,
            _subscriptions: vec![
                sub_submit,
                sub_composer_submit,
                sub_img,
                sub_composer_img,
                sub_obs,
                sub_composer_obs,
            ],
        });

        self.pending_focus_handle = Some(focus);
        if let Some(chat_item_id) = item_id {
            self.pin_scroll_to_visual_top();
            self.pending_reveal_inline_quote = Some((chat_item_id, draft_id));
            self.remeasure_item_by_id(chat_item_id);
            if let Some(target_ix) = self.model.items.iter().position(|b| b.id == chat_item_id)
                && self.row_bounds(target_ix).is_none()
            {
                self.list_state.scroll_to_reveal_item(target_ix);
            }
        }
        self.remeasure_composer_row();
        cx.notify();
        Some(return_input)
    }

    pub fn remap_inline_quotes(
        &mut self,
        remapped: &[aera_multibuffer::RemappedInlineQuoteSlot],
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for r in remapped {
            let Some(d) = self
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == r.block_id)
            else {
                continue;
            };
            let Some(ref mut mb) = d.multibuffer else {
                continue;
            };
            if mb.start_excerpt_index != r.start_excerpt_index
                || mb.start_code_offset != r.start_code_offset
                || mb.start_col != r.start_col
                || mb.end_excerpt_index != r.end_excerpt_index
                || mb.end_code_offset != r.end_code_offset
                || mb.end_col != r.end_col
                || mb.start_lineno != r.start_lineno
                || mb.end_lineno != r.end_lineno
            {
                mb.start_excerpt_index = r.start_excerpt_index;
                mb.start_code_offset = r.start_code_offset;
                mb.start_col = r.start_col;
                mb.end_excerpt_index = r.end_excerpt_index;
                mb.end_code_offset = r.end_code_offset;
                mb.end_col = r.end_col;
                mb.start_lineno = r.start_lineno;
                mb.end_lineno = r.end_lineno;
                let loc = format_code_location_range(
                    &mb.file_path,
                    mb.end_file_path.as_deref(),
                    mb.start_lineno,
                    mb.end_lineno,
                );
                if !loc.is_empty() {
                    d.source_label = loc.into();
                }
                changed = true;
            }
        }
        if changed {
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn detach_or_dismiss_inline_quote(&mut self, draft_id: u64, cx: &mut Context<Self>) {
        let Some(pos) = self
            .inline_quote_drafts
            .iter()
            .position(|d| d.id == draft_id)
        else {
            return;
        };
        let has_content = {
            let d = &self.inline_quote_drafts[pos];
            !d.input.read(cx).parts().is_empty() || !d.composer_input.read(cx).parts().is_empty()
        };
        if !has_content {
            self.dismiss_inline_quote(draft_id, None, cx);
            return;
        }
        let d = &mut self.inline_quote_drafts[pos];
        let old_item_id = d.item_id;
        d.item_id = u64::MAX;
        if let Some(ref mut mb) = d.multibuffer {
            mb.detached = true;
            mb.item_id = None;
        }
        if let Some(ref mut term) = d.terminal {
            term.detached = true;
        }
        if old_item_id != u64::MAX {
            self.remeasure_item_by_id(old_item_id);
        }
        self.pending_reveal_composer = true;
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn dismiss_inline_quote(
        &mut self,
        draft_id: u64,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(pos) = self
            .inline_quote_drafts
            .iter()
            .position(|d| d.id == draft_id)
        else {
            return;
        };
        let removed = self.inline_quote_drafts.remove(pos);
        let removed_mb_view = removed
            .multibuffer
            .as_ref()
            .filter(|mb| !mb.detached)
            .and_then(|mb| mb.mb_view.upgrade());
        if let Some(ref mb) = removed.multibuffer
            && let Some(ref mb_ent) = removed_mb_view
        {
            mb_ent.update(cx, |v, cx| v.remove_inline_quote_slot(mb.block_id, cx));
        }
        let removed_term_focus = removed.terminal.as_ref().filter(|t| !t.detached).map(|t| {
            (t.callbacks.remove_slot)(t.slot_id, cx);
            t.callbacks.focus_source.clone()
        });
        if removed.item_id != u64::MAX {
            self.remeasure_item_by_id(removed.item_id);
        }
        self.remeasure_composer_row();
        if self.inline_quote_drafts.is_empty()
            && std::mem::take(&mut self.restore_tail_on_inline_quote_dismiss)
        {
            self.scroll_to_end();
        }
        if let Some(window) = window {
            let from_composer = removed.composer_input.focus_handle(cx).is_focused(window);
            if let Some(last) = self.inline_quote_drafts.last() {
                let focus = if from_composer {
                    last.composer_input.focus_handle(cx)
                } else {
                    last.input.focus_handle(cx)
                };
                window.focus(&focus, cx);
            } else if from_composer {
                let focus = self.input_state.focus_handle(cx);
                window.focus(&focus, cx);
            } else if let Some(mb_ent) = removed_mb_view {
                let focus = mb_ent.focus_handle(cx);
                window.focus(&focus, cx);
            } else if let Some(focus_source) = removed_term_focus {
                focus_source(window, cx);
            } else {
                window.focus(&self.focus_handle, cx);
            }
        }
        cx.notify();
    }

    pub fn submit_inline_quotes(&mut self, cx: &mut Context<Self>) {
        self.submit_all_pending_inputs(cx);
    }

    pub fn submit_input(&mut self, cx: &mut Context<Self>) {
        self.submit_all_pending_inputs(cx);
    }

    fn collect_sendable_inline_quote_parts(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Vec<PromptPart>, Vec<u64>) {
        if self.inline_quote_drafts.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let mut ordered_indices: Vec<usize> = (0..self.inline_quote_drafts.len()).collect();
        ordered_indices.sort_by_key(|&i| self.inline_quote_sort_key(&self.inline_quote_drafts[i]));

        let mut text_blocks: Vec<String> = Vec::new();
        let mut images: Vec<InlineImage> = Vec::new();

        for i in ordered_indices {
            let draft = &self.inline_quote_drafts[i];
            let mut draft_parts = draft.input.read(cx).parts();
            if draft_parts.is_empty() {
                draft_parts = draft.composer_input.read(cx).parts();
            }
            if draft_parts.is_empty() {
                continue;
            }
            let mut draft_text_parts = Vec::new();
            for part in draft_parts {
                match part {
                    PromptPart::Text(t) => draft_text_parts.push(t),
                    PromptPart::Image(img) => images.push(img),
                }
            }
            let joined_user_text = draft_text_parts.join(
                "
",
            );
            let formatted = if let Some(ref mb) = draft.multibuffer {
                format_code_quote_prompt(
                    &mb.file_path,
                    mb.end_file_path.as_deref(),
                    mb.start_lineno,
                    mb.end_lineno,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else if let Some(ref term) = draft.terminal {
                format_terminal_quote_prompt(
                    &term.command,
                    &term.working_directory,
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            } else {
                format_inline_quote_prompt(
                    &draft.context_text,
                    &draft.selected_text,
                    &joined_user_text,
                )
            };
            if !formatted.is_empty() {
                text_blocks.push(formatted);
            }
        }

        if text_blocks.is_empty() && images.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let affected_item_ids: Vec<u64> = self
            .inline_quote_drafts
            .iter()
            .filter_map(|d| (d.item_id != u64::MAX).then_some(d.item_id))
            .collect();
        self.clear_all_inline_quote_drafts(cx);
        self.pending_restore_focus = true;

        let mut parts = Vec::new();
        if !text_blocks.is_empty() {
            parts.push(PromptPart::Text(text_blocks.join(
                "

",
            )));
        }
        for img in images {
            parts.push(PromptPart::Image(img));
        }
        (parts, affected_item_ids)
    }

    fn submit_all_pending_inputs(&mut self, cx: &mut Context<Self>) {
        let main_parts = self.input_state.read(cx).parts();
        let has_inline_sendable = self.has_sendable_inline_quotes(cx);
        if main_parts.is_empty() && !has_inline_sendable {
            return;
        }
        if self.is_acp_session && self.acp_cmd_tx.is_none() {
            self.show_toast("Agent disconnected", cx);
            return;
        }

        let (inline_parts, affected_item_ids) = self.collect_sendable_inline_quote_parts(cx);
        let mut combined_parts = Vec::new();
        for part in inline_parts.into_iter().chain(main_parts.iter().cloned()) {
            match (combined_parts.last_mut(), part) {
                (Some(PromptPart::Text(prev)), PromptPart::Text(next)) => {
                    if !prev.is_empty() && !next.is_empty() {
                        prev.push_str(
                            "

",
                        );
                    }
                    prev.push_str(&next);
                }
                (_, other) => combined_parts.push(other),
            }
        }

        if combined_parts.is_empty() {
            return;
        }

        if !affected_item_ids.is_empty() {
            for item_id in affected_item_ids {
                self.remeasure_item_by_id(item_id);
            }
            self.remeasure_composer_row();
        }

        if !main_parts.is_empty() {
            if let Some(draft) = self.stashed_input_draft.take() {
                self.input_state.update(cx, |state, cx| {
                    state.set_parts(draft, cx);
                });
                self.remeasure_composer_row();
            } else {
                self.input_state.update(cx, |state, cx| {
                    state.set_value("", cx);
                });
            }
        }

        if self.is_connecting
            || self.model.is_streaming
            || self.pending_replay_clear
            || self.pending_permission.is_some()
        {
            self.enqueue_parts(combined_parts, cx);
            return;
        }

        let _ = self.dispatch_prompt_parts(combined_parts, cx);
    }

    fn enqueue_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) {
        if parts.is_empty() {
            return;
        }
        let id = self.next_queued_id;
        self.next_queued_id += 1;
        let at_bottom = self.is_at_bottom();
        self.queued_prompts.push(QueuedPrompt { id, parts });
        if at_bottom {
            self.follow_tail_on_overflow = true;
        }
        self.remeasure_composer_row();
        if at_bottom {
            self.scroll_to_end();
        }
        self.sync_input_placeholder(cx);
        cx.notify();
    }

    fn dispatch_prompt_parts(&mut self, parts: Vec<PromptPart>, cx: &mut Context<Self>) -> bool {
        if parts.is_empty() {
            return false;
        }
        if self.is_acp_session && self.acp_cmd_tx.is_none() {
            self.show_toast("Agent disconnected", cx);
            return false;
        }

        let (seq, ops) = self.model.begin_user_parts_and_agent_turn(&parts);
        let user_turn_id = self.model.last_user_turn_id();
        self.apply_ops(ops);
        self.remeasure_composer_row();
        self.scroll_to_end();
        self.sync_input_placeholder(cx);
        cx.notify();

        let turn_id = self.model.active_streaming_turn_id().unwrap_or(0);
        let sid = self.model.session_id.clone();
        if let Some(tx) = self.acp_cmd_tx.clone() {
            let blocks: Vec<ContentBlock> = parts
                .into_iter()
                .map(|part| match part {
                    PromptPart::Text(text) => ContentBlock::Text(TextContent::new(text)),
                    PromptPart::Image(img) => ContentBlock::Image(ImageContent::new(
                        crate::model::encode_base64(&img.bytes),
                        img.mime_type,
                    )),
                })
                .collect();
            if let (Some(backend), Some(dir)) = (
                self.turn_diff_backend.clone(),
                self.working_dir.clone().filter(|d| d.exists()),
            ) {
                self.turn_diff_generation = self.turn_diff_generation.wrapping_add(1);
                let diff_gen = self.turn_diff_generation;
                self.live_diff_in_flight = false;
                self.live_diff_pending = false;
                self.active_turn_snapshot = None;
                let dir_bg = dir.clone();
                self.active_prompt_task = Some(cx.spawn(async move |this, cx| {
                    let (snapshot, cp_value) = cx
                        .background_executor()
                        .spawn(async move {
                            let snap = backend.capture_snapshot(&dir_bg);
                            let cp = snap
                                .as_ref()
                                .and_then(|s| backend.snapshot_to_checkpoint(s));
                            (snap, cp)
                        })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.active_prompt_task = None;
                        if view.turn_diff_generation != diff_gen
                            || !view.model.is_streaming
                            || view.model.active_streaming_turn_id() != Some(turn_id)
                        {
                            return;
                        }
                        if let Some(cp_val) = cp_value
                            && let Some(u_turn_id) = user_turn_id
                        {
                            let ops = view.model.set_checkpoint_for_turn(
                                u_turn_id,
                                TurnCheckpoint {
                                    snapshot: cp_val,
                                    undo_restore_snapshot: None,
                                },
                            );
                            view.apply_ops(ops);
                        }
                        if let Some(snap) = snapshot {
                            view.active_turn_snapshot = Some((turn_id, dir, snap));
                        }
                        if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
                            view.show_toast("Failed to send message", cx);
                        }
                    });
                }));
            } else if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
                self.show_toast("Failed to send message", cx);
            }
        } else {
            let text_summary: String = parts
                .into_iter()
                .map(|p| match p {
                    PromptPart::Text(t) => t,
                    PromptPart::Image(_) => "[image]".to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.model.bump_mock_context_usage();
            if let (Some(backend), Some(dir)) = (
                self.turn_diff_backend.clone(),
                self.working_dir.clone().filter(|d| d.exists()),
            ) {
                self.turn_diff_generation = self.turn_diff_generation.wrapping_add(1);
                let diff_gen = self.turn_diff_generation;
                self.live_diff_in_flight = false;
                self.live_diff_pending = false;
                self.active_turn_snapshot = None;
                let dir_bg = dir.clone();
                self.active_prompt_task = Some(cx.spawn(async move |this, cx| {
                    let (snapshot, cp_value) = cx
                        .background_executor()
                        .spawn(async move {
                            let snap = backend.capture_snapshot(&dir_bg);
                            let cp = snap
                                .as_ref()
                                .and_then(|s| backend.snapshot_to_checkpoint(s));
                            (snap, cp)
                        })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.active_prompt_task = None;
                        if view.turn_diff_generation != diff_gen
                            || !view.model.is_streaming
                            || view.model.active_streaming_turn_id() != Some(turn_id)
                        {
                            return;
                        }
                        if let Some(cp_val) = cp_value
                            && let Some(u_turn_id) = user_turn_id
                        {
                            let ops = view.model.set_checkpoint_for_turn(
                                u_turn_id,
                                TurnCheckpoint {
                                    snapshot: cp_val,
                                    undo_restore_snapshot: None,
                                },
                            );
                            view.apply_ops(ops);
                        }
                        if let Some(snap) = snapshot {
                            view.active_turn_snapshot = Some((turn_id, dir, snap));
                        }
                        view.spawn_stream_task(sid, text_summary, seq, cx);
                    });
                }));
            } else {
                self.spawn_stream_task(sid, text_summary, seq, cx);
            }
        }
        true
    }

    pub fn dispatch_next_queued_if_ready(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_connecting
            || self.model.is_streaming
            || self.finalizing_turn_diff
            || self.pending_replay_clear
            || self.pending_permission.is_some()
            || (self.is_acp_session && self.acp_cmd_tx.is_none())
            || self.queued_prompts.is_empty()
        {
            return false;
        }
        let next = self.queued_prompts.remove(0);
        if !self.dispatch_prompt_parts(next.parts.clone(), cx) {
            self.queued_prompts.insert(0, next);
            self.remeasure_composer_row();
            cx.notify();
            return false;
        }
        true
    }

    pub fn send_queued_prompt_now(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.is_connecting
            || self.model.is_streaming
            || self.pending_replay_clear
            || self.pending_permission.is_some()
            || (self.is_acp_session && self.acp_cmd_tx.is_none())
        {
            return;
        }
        let Some(ix) = self.queued_prompts.iter().position(|item| item.id == id) else {
            return;
        };
        if self.finalizing_turn_diff {
            if ix > 0 {
                let item = self.queued_prompts.remove(ix);
                self.queued_prompts.insert(0, item);
                self.remeasure_composer_row();
                cx.notify();
            }
            return;
        }
        let item = self.queued_prompts.remove(ix);
        if !self.dispatch_prompt_parts(item.parts.clone(), cx) {
            self.queued_prompts.insert(ix, item);
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn move_queued_prompt_up(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(ix) = self.queued_prompts.iter().position(|item| item.id == id)
            && ix > 0
        {
            self.queued_prompts.swap(ix, ix - 1);
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn remove_queued_prompt(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.queued_prompts.len();
        self.queued_prompts.retain(|item| item.id != id);
        if self.queued_prompts.len() != before {
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub fn clear_queued_prompts(&mut self, cx: &mut Context<Self>) {
        if self.queued_prompts.is_empty() {
            return;
        }
        self.queued_prompts.clear();
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn edit_queued_prompt(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.queued_prompts.iter().position(|item| item.id == id) else {
            return;
        };
        let existing = self.input_state.read(cx).parts();
        if !existing.is_empty() && self.stashed_input_draft.is_none() {
            self.stashed_input_draft = Some(existing);
        }
        let item = self.queued_prompts.remove(ix);
        self.input_state.update(cx, |input, cx| {
            input.set_parts(item.parts, cx);
        });
        let focus = self.input_state.focus_handle(cx);
        window.focus(&focus, cx);
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn restore_stashed_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.stashed_input_draft.take() else {
            return;
        };
        self.input_state.update(cx, |input, cx| {
            input.set_parts(draft, cx);
        });
        let focus = self.input_state.focus_handle(cx);
        window.focus(&focus, cx);
        self.remeasure_composer_row();
        cx.notify();
    }

    fn spawn_stream_task(
        &mut self,
        sid: SessionId,
        prompt: String,
        turn_seq: u32,
        cx: &mut Context<Self>,
    ) {
        let steps = acp_mock::mock_stream_steps(sid, prompt, turn_seq);
        self.mock_stream_task = Some(cx.spawn(async move |this, cx| {
            for (delay, notif) in steps {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |view, cx| {
                    let prev_turn = view.model.active_streaming_turn_id();
                    let was_streaming = view.model.is_streaming;
                    let ops = view.model.apply_acp_notification(notif);
                    view.apply_ops(ops);
                    view.start_aura_fade_if_needed(prev_turn, cx);
                    if was_streaming && !view.model.is_streaming {
                        view.sync_input_placeholder(cx);
                        view.finalize_turn_diff(prev_turn, true, cx);
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |view, cx| {
                if !view.model.is_streaming {
                    view.sync_input_placeholder(cx);
                    let _ = view.dispatch_next_queued_if_ready(cx);
                }
            });
        }));
    }

    pub(crate) fn schedule_live_turn_diff(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_streaming {
            return;
        }
        let Some(backend) = self.turn_diff_backend.clone() else {
            return;
        };
        let Some((turn_id, dir, snapshot)) = self.active_turn_snapshot.as_ref() else {
            return;
        };
        if !self.model.turn_has_tool_calls(*turn_id) {
            return;
        }
        if self.live_diff_in_flight {
            self.live_diff_pending = true;
            return;
        }
        self.live_diff_in_flight = true;
        let turn_id = *turn_id;
        let dir = dir.clone();
        let snapshot = snapshot.clone();
        let diff_gen = self.turn_diff_generation;

        self.live_diff_task = Some(cx.spawn(async move |this, cx| {
            let summary = cx
                .background_executor()
                .spawn(async move { backend.compute_summary(&dir, &snapshot) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.live_diff_in_flight = false;
                if view.turn_diff_generation == diff_gen
                    && view.model.is_streaming
                    && view.model.active_streaming_turn_id() == Some(turn_id)
                {
                    let ops = if let Some(sum) = summary {
                        view.model.upsert_edited_files_for_turn(turn_id, sum)
                    } else {
                        view.model.remove_edited_files_for_turn(turn_id)
                    };
                    if !ops.is_empty() {
                        view.apply_ops(ops);
                        view.emit_live_review_update(turn_id, cx);
                        cx.notify();
                    }
                }
                if view.live_diff_pending {
                    view.live_diff_pending = false;
                    view.schedule_live_turn_diff(cx);
                }
            });
        }));
    }

    pub(crate) fn finalize_turn_diff(
        &mut self,
        prev_turn: Option<i32>,
        drain_queue: bool,
        cx: &mut Context<Self>,
    ) {
        self.live_diff_in_flight = false;
        self.live_diff_pending = false;
        self.live_diff_task = None;
        self.turn_diff_generation = self.turn_diff_generation.wrapping_add(1);
        let diff_gen = self.turn_diff_generation;

        let snapshot_entry = self.active_turn_snapshot.take();
        if let Some(backend) = self.turn_diff_backend.clone()
            && let Some(turn_id) = prev_turn
            && self.model.turn_has_tool_calls(turn_id)
        {
            let fallback_diffs = self.model.turn_tool_diffs(turn_id);
            if let Some((snap_turn, dir, snapshot)) =
                snapshot_entry.filter(|(t, _, _)| *t == turn_id)
            {
                self.finalizing_turn_diff = drain_queue;
                let dir_bg = dir.clone();
                self.turn_diff_task = Some(cx.spawn(async move |this, cx| {
                    let computed = cx
                        .background_executor()
                        .spawn(async move { backend.compute_summary(&dir_bg, &snapshot) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.turn_diff_task = None;
                        view.finalizing_turn_diff = false;
                        if view.turn_diff_generation == diff_gen {
                            let resolved = computed.or_else(|| {
                                EditedFilesSummary::from_tool_diffs(&fallback_diffs, Some(&dir))
                            });
                            let ops = if let Some(summary) = resolved {
                                view.model.upsert_edited_files_for_turn(snap_turn, summary)
                            } else {
                                view.model.remove_edited_files_for_turn(snap_turn)
                            };
                            if !ops.is_empty() {
                                view.apply_ops(ops);
                                view.emit_live_review_update(snap_turn, cx);
                            }
                        }
                        if drain_queue
                            && !view.dispatch_next_queued_if_ready(cx)
                            && !view.queued_prompts.is_empty()
                        {
                            view.remeasure_composer_row();
                        }
                        cx.notify();
                    });
                }));
                return;
            }

            let working_dir = self.working_dir.clone();
            if let Some(summary) =
                EditedFilesSummary::from_tool_diffs(&fallback_diffs, working_dir.as_deref())
            {
                let ops = self.model.upsert_edited_files_for_turn(turn_id, summary);
                if !ops.is_empty() {
                    self.apply_ops(ops);
                    self.emit_live_review_update(turn_id, cx);
                }
            }
        }

        if drain_queue && !self.dispatch_next_queued_if_ready(cx) && !self.queued_prompts.is_empty()
        {
            self.remeasure_composer_row();
        }
    }

    fn emit_live_review_update(&self, turn_id: i32, cx: &mut Context<Self>) {
        let turn_key = Some((cx.entity_id(), turn_id));
        let turn_label = self.model.preceding_user_turn_text(turn_id);
        if let Some(summary) = self
            .model
            .items
            .iter()
            .find(|b| b.turn_id == turn_id && b.kind == BlockKind::EditedFiles)
            .and_then(|b| b.edited_files.as_ref())
        {
            if summary.raw_diff.as_deref().is_some_and(|s| !s.is_empty())
                || !summary.fallback_diffs.is_empty()
            {
                cx.emit(ReviewDiffsRequested {
                    diffs: summary.fallback_diffs.clone(),
                    raw_patch: summary.raw_diff.clone(),
                    focus_path: None,
                    turn_label,
                    turn_key,
                    is_live_update: true,
                });
            }
        } else {
            cx.emit(ReviewDiffsRequested {
                diffs: Vec::new(),
                raw_patch: None,
                focus_path: None,
                turn_label,
                turn_key,
                is_live_update: true,
            });
        }
    }

    pub fn review_edited_files(
        &mut self,
        item_id: u64,
        focus_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((turn_id, summary)) = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id && b.kind == BlockKind::EditedFiles)
            .and_then(|b| b.edited_files.as_ref().map(|s| (b.turn_id, s)))
        else {
            return;
        };
        let turn_key = Some((cx.entity_id(), turn_id));
        let turn_label = self.model.preceding_user_turn_text(turn_id);
        if summary.raw_diff.as_deref().is_some_and(|s| !s.is_empty())
            || !summary.fallback_diffs.is_empty()
        {
            cx.emit(ReviewDiffsRequested {
                diffs: summary.fallback_diffs.clone(),
                raw_patch: summary.raw_diff.clone(),
                focus_path,
                turn_label,
                turn_key,
                is_live_update: false,
            });
            return;
        }
        if let (Some(backend), Some(dir)) = (
            self.turn_diff_backend.clone(),
            self.working_dir.clone().filter(|d| d.exists()),
        ) {
            let summary_bg = summary.clone();
            cx.spawn(async move |this, cx| {
                let patch = cx
                    .background_executor()
                    .spawn(async move { backend.load_patch(&dir, &summary_bg) })
                    .await
                    .filter(|s| !s.trim().is_empty());
                let _ = this.update(cx, |view, cx| {
                    if let Some(raw_patch) = patch {
                        cx.emit(ReviewDiffsRequested {
                            diffs: Vec::new(),
                            raw_patch: Some(raw_patch),
                            focus_path,
                            turn_label,
                            turn_key,
                            is_live_update: false,
                        });
                        return;
                    }
                    view.show_toast("No diff available to review", cx);
                });
            })
            .detach();
        } else {
            self.show_toast("No diff available to review", cx);
        }
    }

    pub fn toggle_revert_edited_files(&mut self, item_id: u64, cx: &mut Context<Self>) {
        if self.reverting_item_ids.contains(&item_id) {
            return;
        }
        let Some(backend) = self.turn_diff_backend.clone() else {
            return;
        };
        let Some(mut summary) = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id && b.kind == BlockKind::EditedFiles)
            .and_then(|b| b.edited_files.clone())
        else {
            return;
        };
        let working_dir = self.working_dir.clone();
        let was_reverted = summary.is_reverted;
        self.reverting_item_ids.insert(item_id);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (ok, updated_summary) = cx
                .background_executor()
                .spawn(async move {
                    let ok = if was_reverted {
                        backend.restore_turn(working_dir.as_deref(), &mut summary)
                    } else {
                        backend.revert_turn(working_dir.as_deref(), &mut summary)
                    };
                    (ok, summary)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.reverting_item_ids.remove(&item_id);
                if ok {
                    let ops = view
                        .model
                        .set_edited_files_for_item(item_id, updated_summary);
                    view.apply_ops(ops);
                    cx.emit(WorkingTreeChanged);
                } else {
                    let msg = if was_reverted {
                        "Failed to restore turn changes"
                    } else {
                        "Failed to revert turn changes"
                    };
                    view.show_toast(msg, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_checkpoint_menu(
        &mut self,
        turn_id: i32,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.turn_diff_backend.is_none() || self.model.checkpoint_for_turn(turn_id).is_none() {
            return;
        }
        self.config_menu = None;
        self.avatar_popover = None;
        self.checkpoint_menu = Some(CheckpointMenuState { turn_id, anchor });
        cx.notify();
    }

    pub(crate) fn close_checkpoint_menu(&mut self, cx: &mut Context<Self>) {
        if self.checkpoint_menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn restore_checkpoint_for_turn(&mut self, turn_id: i32, cx: &mut Context<Self>) {
        if !self.restoring_checkpoint_turns.is_empty() {
            return;
        }
        if self.model.is_streaming {
            self.show_toast("Stop streaming before restoring checkpoint", cx);
            return;
        }
        let Some(backend) = self.turn_diff_backend.clone() else {
            return;
        };
        let Some(dir) = self.working_dir.clone().filter(|d| d.exists()) else {
            self.show_toast("Working directory unavailable", cx);
            return;
        };
        let Some(mut checkpoint) = self.model.checkpoint_for_turn(turn_id).cloned() else {
            return;
        };
        self.restoring_checkpoint_turns.insert(turn_id);
        cx.notify();

        let target_snapshot = checkpoint.snapshot.clone();
        let existing_undo = checkpoint.undo_restore_snapshot.clone();
        cx.spawn(async move |this, cx| {
            let (ok, pre_restore) = cx
                .background_executor()
                .spawn(async move {
                    let pre_restore = if existing_undo.is_none() {
                        backend
                            .capture_snapshot(&dir)
                            .and_then(|s| backend.snapshot_to_checkpoint(&s))
                    } else {
                        existing_undo
                    };
                    let ok = backend.restore_checkpoint(&dir, &target_snapshot);
                    (ok, pre_restore)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.restoring_checkpoint_turns.remove(&turn_id);
                if ok {
                    checkpoint.undo_restore_snapshot = pre_restore;
                    let mut ops = view.model.set_checkpoint_for_turn(turn_id, checkpoint);
                    ops.extend(view.model.set_checkpoint_reverted_after_turn(turn_id, true));
                    view.apply_ops(ops);
                    cx.emit(WorkingTreeChanged);
                    view.show_toast("Checkpoint restored", cx);
                } else {
                    view.show_toast("Failed to restore checkpoint", cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn undo_restore_checkpoint_for_turn(&mut self, turn_id: i32, cx: &mut Context<Self>) {
        if !self.restoring_checkpoint_turns.is_empty() {
            return;
        }
        if self.model.is_streaming {
            self.show_toast("Stop streaming before undoing restore", cx);
            return;
        }
        let Some(backend) = self.turn_diff_backend.clone() else {
            return;
        };
        let Some(dir) = self.working_dir.clone().filter(|d| d.exists()) else {
            self.show_toast("Working directory unavailable", cx);
            return;
        };
        let Some(mut checkpoint) = self.model.checkpoint_for_turn(turn_id).cloned() else {
            return;
        };
        let Some(undo_snapshot) = checkpoint.undo_restore_snapshot.clone() else {
            return;
        };
        self.restoring_checkpoint_turns.insert(turn_id);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let ok = cx
                .background_executor()
                .spawn(async move { backend.restore_checkpoint(&dir, &undo_snapshot) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.restoring_checkpoint_turns.remove(&turn_id);
                if ok {
                    checkpoint.undo_restore_snapshot = None;
                    let mut ops = view.model.set_checkpoint_for_turn(turn_id, checkpoint);
                    ops.extend(
                        view.model
                            .set_checkpoint_reverted_after_turn(turn_id, false),
                    );
                    view.apply_ops(ops);
                    cx.emit(WorkingTreeChanged);
                    view.show_toast("Checkpoint restore undone", cx);
                } else {
                    view.show_toast("Failed to undo checkpoint restore", cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_checkpoint_popover(
        &self,
        menu: &CheckpointMenuState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let turn_id = menu.turn_id;
        let anchor = menu.anchor;
        let hover_bg = t.hover;
        let is_restoring = !self.restoring_checkpoint_turns.is_empty();
        let can_undo_restore = self
            .model
            .checkpoint_for_turn(turn_id)
            .is_some_and(|cp| cp.undo_restore_snapshot.is_some());
        let msg_text = self.model.user_turn_text(turn_id);

        let mut rows = div().flex().flex_col().gap(px(2.));
        if can_undo_restore {
            rows = rows.child(
                div()
                    .id("checkpoint-menu-undo-restore")
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.5))
                    .text_color(if is_restoring { t.muted } else { t.info })
                    .when(!is_restoring, |d| {
                        d.hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_checkpoint_menu(cx);
                                this.undo_restore_checkpoint_for_turn(turn_id, cx);
                            }))
                    })
                    .child(if is_restoring {
                        "Undoing Restore..."
                    } else {
                        "Undo Restore"
                    }),
            );
        }
        rows = rows.child(
            div()
                .id("checkpoint-menu-restore")
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(12.5))
                .text_color(if is_restoring { t.muted } else { t.fg })
                .when(!is_restoring, |d| {
                    d.hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_checkpoint_menu(cx);
                            this.restore_checkpoint_for_turn(turn_id, cx);
                        }))
                })
                .child(if is_restoring {
                    "Restoring Checkpoint..."
                } else {
                    "Restore Checkpoint"
                }),
        );
        if !msg_text.is_empty() {
            rows = rows
                .child(div().h(px(1.)).mx(px(6.)).my(px(2.)).bg(t.border))
                .child(
                    div()
                        .id("checkpoint-menu-copy")
                        .w_full()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .text_size(px(12.5))
                        .text_color(t.fg)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(msg_text.clone()));
                            this.close_checkpoint_menu(cx);
                        }))
                        .child("Copy Message"),
                );
        }

        div()
            .id("checkpoint-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_checkpoint_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_checkpoint_menu(cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("checkpoint-menu-popover")
                            .w(px(210.))
                            .p(px(5.))
                            .rounded(px(10.))
                            .bg(t.surface_elevated)
                            .border_1()
                            .border_color(t.border_strong)
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(rows),
                    ),
            ))
            .into_any_element()
    }

    pub fn row_bounds(&self, ix: usize) -> Option<Bounds<Pixels>> {
        self.list_state.bounds_for_item(ix).or_else(|| {
            self.rendered_row_bounds
                .borrow()
                .iter()
                .find(|(row_ix, _)| *row_ix == ix)
                .map(|(_, bounds)| *bounds)
        })
    }

    pub fn inline_quote_bounds(&self, draft_id: u64) -> Option<Bounds<Pixels>> {
        self.rendered_inline_quote_bounds
            .borrow()
            .iter()
            .find(|(id, _)| *id == draft_id)
            .map(|(_, bounds)| *bounds)
    }

    pub(crate) fn compute_sticky_avatar(&self) -> StickyAvatarState {
        let item_count = self.model.items.len();
        let list_count = item_count + 1;
        let sticky_top = px(8.);
        let avatar_size = px(42.);
        let push_gap = px(10.);

        if item_count == 0 {
            return StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let vp = self.list_state.viewport_bounds();
        let top = self.list_state.logical_scroll_top();
        let active_ix = if top.item_ix >= list_count {
            // In `ListAlignment::Bottom` pinned mode (`logical_scroll_top == None`),
            // `bounds_for_item` returns `None`; read the prepainted row bounds instead.
            let mut best_le: Option<(usize, Bounds<Pixels>)> = None;
            let mut min_row: Option<(usize, Bounds<Pixels>)> = None;
            for &(ix, b) in self.rendered_row_bounds.borrow().iter() {
                if min_row.is_none_or(|(min_ix, _)| ix < min_ix) {
                    min_row = Some((ix, b));
                }
                if b.origin.y - vp.origin.y <= sticky_top
                    && best_le.is_none_or(|(best_ix, _)| ix > best_ix)
                {
                    best_le = Some((ix, b));
                }
            }
            match best_le.or(min_row) {
                Some((ix, _)) => ix,
                None => return self.last_render_sticky.clone(),
            }
        } else {
            // Advance active_ix to the item actually crossing `y = sticky_top`, so a turn
            // hands off cleanly to the next turn at `y == sticky_top` with zero jump.
            let mut ix = top.item_ix;
            while ix + 1 < list_count {
                if let Some(next_b) = self.row_bounds(ix + 1)
                    && next_b.origin.y - vp.origin.y <= sticky_top
                {
                    ix += 1;
                    continue;
                }
                break;
            }
            ix
        };

        if active_ix >= item_count {
            return StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::User,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let active_item = &self.model.items[active_ix];
        let turn_id = active_item.turn_id;
        let role = active_item.author.clone();

        let is_sticking = if let Some(first_ix) = self.model.turn_first_index(turn_id) {
            if first_ix < active_ix {
                true
            } else if let Some(b) = self.row_bounds(first_ix) {
                let extra_top = if first_ix == 0 { px(14.) } else { px(0.) };
                (b.origin.y - vp.origin.y) + extra_top < sticky_top
            } else {
                false
            }
        } else {
            false
        };

        if !is_sticking {
            return StickyAvatarState {
                active_turn_id: Some(turn_id),
                active_role: role,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let mut sticky_y = sticky_top;
        // Include the bottom composer row (`item_count`) so the last turn's sticky avatar
        // gets pushed upward cleanly when the composer avatar approaches from below.
        let next_ix = self
            .model
            .next_turn_start_index(turn_id)
            .unwrap_or(item_count);
        if let Some(next_bounds) = self.row_bounds(next_ix) {
            let next_rel_y = next_bounds.origin.y - vp.origin.y;
            sticky_y = sticky_top.min(next_rel_y - avatar_size - push_gap);
        }

        StickyAvatarState {
            active_turn_id: Some(turn_id),
            active_role: role,
            is_sticking: true,
            sticky_y,
        }
    }

    fn render_titlebar(
        &self,
        block_count: usize,
        is_streaming: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        div()
            .w_full()
            .h(px(40.))
            .pl(px(78.))
            .pr(px(14.))
            .bg(t.bg)
            .border_b_1()
            .border_color(t.border)
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |ev, window, _| {
                if ev.click_count == 2 {
                    window.zoom_window();
                }
            })
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .bg(t.surface)
                    .border_1()
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg)
                            .child("📁 aera"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(t.border))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.muted)
                            .child("⑂ main"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(t.border))
                    .child(
                        div()
                            .h(px(20.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(t.accent_tint_bg)
                            .border_1()
                            .border_color(t.accent_tint_border)
                            .flex()
                            .items_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent)
                            .child("ACP Mock v1"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("add-turns-btn")
                            .h(px(26.))
                            .px(px(10.))
                            .rounded_full()
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(if is_streaming { t.dim } else { t.muted })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(move |s| s.bg(hover_bg))
                            })
                            .child(format!("+3 turns ({block_count} blocks)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.append_stress_history(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("add-1k-tools-btn")
                            .h(px(26.))
                            .px(px(10.))
                            .rounded_full()
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(if is_streaming { t.dim } else { t.muted })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(move |s| s.bg(hover_bg))
                            })
                            .child("+1k tools")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.append_stress_tools(1000, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("reset-btn")
                            .w(px(26.))
                            .h(px(26.))
                            .rounded_full()
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .text_color(if is_streaming { t.dim } else { t.muted })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(move |s| s.bg(hover_bg))
                            })
                            .child("↺")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_demo(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_subheader(&self, is_streaming: bool, status_text: SharedString) -> AnyElement {
        let t = &self.theme;
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .h(px(36.))
            .px(px(18.))
            .bg(t.bg)
            .border_b_1()
            .border_color(t.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(16.))
                            .text_color(t.dim)
                            .child("‹"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .child("Agent Client Protocol"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(t.muted)
                            .child("Rust SDK v5 · GPUI"),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_full()
                            .bg(if is_streaming { t.accent } else { t.success }),
                    )
                    .child(
                        div()
                            .id("status-label")
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .child(status_text),
                    ),
            )
            .into_any_element()
    }
}

pub(crate) fn should_stack_permission_options(options: &[PermissionOptionChoice]) -> bool {
    if options.len() > 3 {
        return true;
    }
    let total_chars: usize = options.iter().map(|opt| opt.name.chars().count()).sum();
    total_chars > 64 || options.iter().any(|opt| opt.name.chars().count() > 26)
}

pub(crate) fn summarize_queued_parts(parts: &[PromptPart]) -> (SharedString, Vec<InlineImage>) {
    let mut text = String::new();
    let mut images = Vec::new();
    for part in parts {
        match part {
            PromptPart::Text(chunk) => {
                for word in chunk.split_whitespace() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(word);
                }
            }
            PromptPart::Image(img) => {
                images.push(img.clone());
            }
        }
    }
    (SharedString::from(text), images)
}

pub(crate) fn primary_allow_option_index(options: &[PermissionOptionChoice]) -> Option<usize> {
    options
        .iter()
        .position(|opt| opt.kind == PermissionKind::AllowOnce)
        .or_else(|| {
            options
                .iter()
                .position(|opt| opt.kind == PermissionKind::AllowAlways)
        })
        .or_else(|| {
            options
                .iter()
                .position(|opt| opt.kind == PermissionKind::Other)
        })
}

impl ChatView {
    pub(crate) fn render_permission_card(
        &self,
        perm: &PendingPermission,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let danger_border = t.danger_border;
        let hover_bg = t.hover;
        let border_strong = t.border_strong;
        let title = SharedString::from(perm.title.clone());
        let stacked = should_stack_permission_options(&perm.options);
        let primary_ix = primary_allow_option_index(&perm.options);
        let has_reject_option = perm.options.iter().any(|opt| {
            matches!(
                opt.kind,
                PermissionKind::RejectOnce | PermissionKind::RejectAlways
            )
        });
        let dismiss_label = if has_reject_option { "Dismiss" } else { "Deny" };

        let options_el = if stacked {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(perm.options.iter().enumerate().map(|(ix, opt)| {
                    let option_id = opt.option_id.clone();
                    let label = SharedString::from(opt.name.clone());
                    let is_primary = primary_ix == Some(ix);
                    let is_reject = matches!(
                        opt.kind,
                        PermissionKind::RejectOnce | PermissionKind::RejectAlways
                    );
                    let (badge_bg, badge_border, badge_fg) = if is_primary {
                        (t.accent_tint_bg, t.accent_tint_border, t.accent)
                    } else if is_reject {
                        (t.surface, t.border, t.danger)
                    } else {
                        (t.surface, t.border, t.muted)
                    };
                    div()
                        .id(("perm-opt", ix))
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(7.))
                        .bg(t.control)
                        .border_1()
                        .border_color(if is_primary {
                            t.accent_tint_border
                        } else {
                            t.border
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if is_reject { danger_bg } else { hover_bg })
                                .border_color(if is_reject {
                                    danger_border
                                } else {
                                    border_strong
                                })
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.respond_permission(Some(option_id.clone()), cx);
                            }),
                        )
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .mt(px(1.))
                                .w(px(18.))
                                .h(px(18.))
                                .flex_shrink_0()
                                .rounded(px(5.))
                                .bg(badge_bg)
                                .border_1()
                                .border_color(badge_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(badge_fg)
                                .child(format!("{}", ix + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .line_height(px(17.5))
                                .text_color(if is_reject { t.muted } else { t.text })
                                .child(label),
                        )
                }))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .children(perm.options.iter().enumerate().map(|(ix, opt)| {
                    let option_id = opt.option_id.clone();
                    let label = SharedString::from(opt.name.clone());
                    let is_primary = primary_ix == Some(ix);
                    let is_reject = matches!(
                        opt.kind,
                        PermissionKind::RejectOnce | PermissionKind::RejectAlways
                    );
                    let (bg, border, fg, btn_hover_bg, btn_hover_fg) = if is_primary {
                        (t.accent, t.accent, t.accent_fg, t.accent_hover, t.accent_fg)
                    } else if is_reject {
                        (t.control, t.border, t.muted, t.danger_bg, t.danger)
                    } else {
                        (t.control, t.border, t.fg, t.hover, t.fg)
                    };
                    div()
                        .id(("perm-opt", ix))
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .text_color(fg)
                        .text_size(px(12.))
                        .font_weight(if is_primary {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .cursor_pointer()
                        .hover(move |s| s.bg(btn_hover_bg).text_color(btn_hover_fg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.respond_permission(Some(option_id.clone()), cx);
                            }),
                        )
                        .child(label)
                }))
                .into_any_element()
        };

        div()
            .w_full()
            .rounded(px(10.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(t.accent))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.muted)
                                    .child("Permission Required"),
                            )
                            .when_some(perm.tool_kind.as_ref(), |d, kind| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(t.control)
                                        .border_1()
                                        .border_color(t.border)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.dim)
                                        .child(kind.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("perm-cancel")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .cursor_pointer()
                            .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.respond_permission(None, cx);
                                }),
                            )
                            .child(dismiss_label),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(px(18.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.fg)
                    .child(title),
            )
            .when_some(perm.detail.as_ref(), |d, detail| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(9.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.border)
                        .font(gpui::font("Menlo"))
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.muted)
                        .child(detail.clone()),
                )
            })
            .child(options_el)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    pub(crate) fn render_queued_prompts_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let accent_hover = t.accent_hover;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let hover_bg = t.hover;
        let fg = t.fg;
        let is_paused =
            !self.model.is_streaming && !self.is_connecting && self.pending_permission.is_none();
        let can_dispatch_now = is_paused && (!self.is_acp_session || self.acp_cmd_tx.is_some());
        let count = self.queued_prompts.len();

        div()
            .w_full()
            .rounded(px(10.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(if is_paused {
                                t.dim
                            } else {
                                t.accent
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.muted)
                                    .child(format!("Queued · {count}")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(t.control)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_paused { t.dim } else { t.accent })
                                    .child(if is_paused { "Paused" } else { "Sends next" }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(can_dispatch_now, |d| {
                                d.child(
                                    div()
                                        .id("queue-send-next")
                                        .px(px(8.))
                                        .py(px(2.))
                                        .rounded(px(5.))
                                        .bg(t.accent)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.accent_fg)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(accent_hover))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                let _ = this.dispatch_next_queued_if_ready(cx);
                                            }),
                                        )
                                        .child("Send next"),
                                )
                            })
                            .child(
                                div()
                                    .id("queue-clear")
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .text_size(px(11.5))
                                    .text_color(t.dim)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.clear_queued_prompts(cx);
                                        }),
                                    )
                                    .child("Clear"),
                            ),
                    ),
            )
            .child(div().w_full().flex().flex_col().gap(px(5.)).children(
                self.queued_prompts.iter().enumerate().map(|(ix, item)| {
                    let item_id = item.id;
                    let is_next = ix == 0 && !is_paused;
                    let (summary, images) = summarize_queued_parts(&item.parts);
                    let (badge_bg, badge_border, badge_fg) = if is_next {
                        (t.accent_tint_bg, t.accent_tint_border, t.accent)
                    } else {
                        (t.surface, t.border, t.muted)
                    };
                    let image_count = images.len();
                    let first_image = images.into_iter().next();
                    let display_text = if !summary.is_empty() {
                        summary
                    } else if image_count == 1 {
                        SharedString::from("Image attachment")
                    } else {
                        SharedString::from(format!("{image_count} images"))
                    };

                    div()
                        .id(("queued-item", item_id))
                        .w_full()
                        .min_w_0()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(t.control)
                        .border_1()
                        .border_color(if is_next {
                            t.accent_tint_border
                        } else {
                            t.border
                        })
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .w(px(18.))
                                .h(px(18.))
                                .flex_shrink_0()
                                .rounded(px(5.))
                                .bg(badge_bg)
                                .border_1()
                                .border_color(badge_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(badge_fg)
                                .child(format!("{}", ix + 1)),
                        )
                        .when_some(first_image, |d, img_data| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child({
                                        let click_img = img_data.gpui_image.clone();
                                        let click_w = img_data.width;
                                        let click_h = img_data.height;
                                        div()
                                            .id(("queued-img", item_id))
                                            .w(px(20.))
                                            .h(px(20.))
                                            .rounded(px(4.))
                                            .overflow_hidden()
                                            .border_1()
                                            .border_color(t.border)
                                            .bg(t.surface)
                                            .cursor(CursorStyle::PointingHand)
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_image_viewer(
                                                    OpenImageViewerRequested {
                                                        image: click_img.clone(),
                                                        width: click_w,
                                                        height: click_h,
                                                        title: Some("Queued image".to_string()),
                                                    },
                                                    Some(window),
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                gpui::img(img_data.gpui_image)
                                                    .w(px(20.))
                                                    .h(px(20.)),
                                            )
                                    })
                                    .when(image_count > 1, |d| {
                                        d.child(
                                            div()
                                                .px(px(4.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(t.surface)
                                                .border_1()
                                                .border_color(t.border)
                                                .text_size(px(10.))
                                                .text_color(t.muted)
                                                .child(format!("+{image_count}")),
                                        )
                                    }),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .line_height(px(17.))
                                .text_color(t.text)
                                .whitespace_nowrap()
                                .truncate()
                                .child(display_text),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .when(ix > 0, |d| {
                                    d.child(
                                        div()
                                            .id(("queued-up", item_id))
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .text_size(px(11.5))
                                            .text_color(t.muted)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.move_queued_prompt_up(item_id, cx);
                                                }),
                                            )
                                            .child("↑"),
                                    )
                                })
                                .child(
                                    div()
                                        .id(("queued-edit", item_id))
                                        .px(px(7.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.border)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.muted)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.edit_queued_prompt(item_id, window, cx);
                                            }),
                                        )
                                        .child("Edit"),
                                )
                                .child(
                                    div()
                                        .id(("queued-remove", item_id))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .text_size(px(12.))
                                        .text_color(t.dim)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.remove_queued_prompt(item_id, cx);
                                            }),
                                        )
                                        .child("×"),
                                ),
                        )
                }),
            ))
    }

    pub(crate) fn render_stashed_draft_bar(
        &self,
        draft: &[PromptPart],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let fg = t.fg;
        let (summary, images) = summarize_queued_parts(draft);
        let preview = if !summary.is_empty() {
            summary
        } else if images.len() == 1 {
            SharedString::from("Image attachment")
        } else {
            SharedString::from(format!("{} images", images.len()))
        };

        div()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted)
                            .child("Draft saved:"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(t.dim)
                            .whitespace_nowrap()
                            .truncate()
                            .child(preview),
                    ),
            )
            .child(
                div()
                    .id("draft-restore")
                    .flex_shrink_0()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(t.control)
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.restore_stashed_draft(window, cx);
                        }),
                    )
                    .child("Restore"),
            )
    }

    fn init_search(cx: &mut Context<Self>) -> (ChatSearchState, Subscription) {
        let search_input = cx.new(|cx| PromptInput::new("Find in chat...", cx));
        let sub_search = cx.observe(&search_input, |this, _, cx| {
            if this.search.open {
                let query = this.search.input.read(cx).value();
                if query != this.search.last_query {
                    this.recompute_search_matches(true, cx);
                    cx.notify();
                }
            }
        });
        (ChatSearchState::new(search_input), sub_search)
    }

    pub(crate) fn active_search_results(&self) -> Option<ChatSearchResults> {
        if self.search.open {
            self.search.results.clone()
        } else {
            None
        }
    }

    fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.search.open;
        self.search.open = true;
        let mut query_replaced = false;
        if let Some(sel) = self.selection {
            let text = sel.extract_text(&self.model.items);
            if !text.is_empty() && !text.contains('\n') && text.len() <= 200 {
                if self.search.input.read(cx).value() != text {
                    query_replaced = true;
                    self.search.input.update(cx, |input, cx| {
                        input.set_value(text, cx);
                        input.select_all_text(cx);
                    });
                } else {
                    self.search.input.update(cx, |input, cx| {
                        input.select_all_text(cx);
                    });
                }
            } else {
                self.search.input.update(cx, |input, cx| {
                    input.select_all_text(cx);
                });
            }
        } else {
            self.search.input.update(cx, |input, cx| {
                input.select_all_text(cx);
            });
        }
        if !was_open || query_replaced || self.search.results.is_none() {
            self.recompute_search_matches(true, cx);
        }
        let input_focus = self.search.input.focus_handle(cx);
        window.focus(&input_focus, cx);
        cx.notify();
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.results = None;
        self.search.last_query.clear();
        self.search.last_current_anchor = None;
        self.search.pending_reveal_match = None;
        self.search.pending_reveal_retries = 0;
        self.search.dirty.set(false);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.search.open {
            self.step_match(true, cx);
        }
    }

    fn find_prev(&mut self, _: &FindPrev, _: &mut Window, cx: &mut Context<Self>) {
        if self.search.open {
            self.step_match(false, cx);
        }
    }

    pub(crate) fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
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
        self.search.last_current_anchor = results.matches.get(next).and_then(|m| {
            self.model
                .items
                .get(m.item_idx)
                .map(|b| (b.id, m.start_col))
        });
        self.scroll_to_current_match();
        cx.notify();
    }

    fn recompute_search_matches(&mut self, jump_to_nearest: bool, cx: &App) {
        let query = self.search.input.read(cx).value();
        self.search.last_query = query.to_string();
        self.search.dirty.set(false);
        let prev_anchor = if jump_to_nearest {
            None
        } else {
            self.search.last_current_anchor
        };
        let prev_idx = self.search.results.as_ref().and_then(|r| r.current);
        let anchor_item_idx = if jump_to_nearest {
            let scroll_top = self.list_state.logical_scroll_top();
            if scroll_top.item_ix < self.model.items.len() {
                Some(scroll_top.item_ix)
            } else {
                let vp = self.list_state.viewport_bounds();
                self.rendered_row_bounds
                    .borrow()
                    .iter()
                    .filter(|(ix, b)| *ix < self.model.items.len() && b.bottom() > vp.top())
                    .map(|(ix, _)| *ix)
                    .min()
            }
        } else {
            None
        };
        self.search.results = recompute_matches(&self.model.items, query, anchor_item_idx);
        if jump_to_nearest && let Some(ref results) = self.search.results {
            let vp = self.list_state.viewport_bounds();
            if vp.size.height > px(1.) {
                let visible_idx = results.matches.iter().position(|m| {
                    self.search_match_y_range(*m)
                        .is_some_and(|(m_top, m_bottom)| {
                            m_bottom > vp.top() + px(2.) && m_top < vp.bottom() - px(2.)
                        })
                });
                if let Some(visible_idx) = visible_idx
                    && let Some(ref mut res_mut) = self.search.results
                {
                    res_mut.current = Some(visible_idx);
                }
            }
        }
        if !jump_to_nearest && let Some(ref mut results) = self.search.results {
            let preserved = prev_anchor.and_then(|(item_id, start_col)| {
                results.matches.iter().position(|m| {
                    self.model
                        .items
                        .get(m.item_idx)
                        .is_some_and(|b| b.id == item_id)
                        && m.start_col == start_col
                })
            });
            let idx = preserved
                .or_else(|| prev_idx.map(|i| i.min(results.matches.len().saturating_sub(1))))
                .unwrap_or(0);
            results.current = Some(idx);
        }
        self.search.last_current_anchor = self.search.results.as_ref().and_then(|res| {
            let m = res.matches.get(res.current?)?;
            self.model
                .items
                .get(m.item_idx)
                .map(|b| (b.id, m.start_col))
        });
        if jump_to_nearest {
            self.scroll_to_current_match();
        }
    }

    pub(crate) fn search_match_y_range(&self, m: ChatSearchMatch) -> Option<(Pixels, Pixels)> {
        let texts = self.rendered_texts.borrow();
        let mut min_top: Option<Pixels> = None;
        let mut max_bottom: Option<Pixels> = None;
        for b in texts.iter() {
            if b.idx != m.item_idx {
                continue;
            }
            let seg_start = b.base_offset;
            let seg_end = seg_start + b.plain.len();
            let local_s = m.start_col.max(seg_start);
            let local_e = m.end_col.min(seg_end);
            if local_s >= local_e {
                continue;
            }
            let rel_s = local_s - seg_start;
            let rel_e = local_e - seg_start;
            let line_height = b.layout.line_height();
            let mut cur_y = b.bounds.top();
            let mut line_start = 0usize;
            for line in b.layout.line_layouts() {
                let line_len = line.len();
                let line_end = line_start + line_len;
                let line_sz = line.size(line_height);
                if rel_s < line_end && rel_e > line_start {
                    let s0 = rel_s.max(line_start) - line_start;
                    let s1 = rel_e.min(line_end) - line_start;
                    if let (Some(p0), Some(p1)) = (
                        line.position_for_index(s0, line_height),
                        line.position_for_index(s1, line_height),
                    ) {
                        let t = cur_y + p0.y;
                        let bot = cur_y + p1.y + line_height;
                        min_top = Some(min_top.map_or(t, |prev| prev.min(t)));
                        max_bottom = Some(max_bottom.map_or(bot, |prev| prev.max(bot)));
                    }
                }
                cur_y += line_sz.height;
                line_start = line_end + 1;
            }
        }
        match (min_top, max_bottom) {
            (Some(t), Some(b)) => Some((t, b)),
            _ => None,
        }
    }

    fn scroll_to_current_match(&mut self) {
        let Some(ref results) = self.search.results else {
            self.search.pending_reveal_match = None;
            self.search.pending_reveal_retries = 0;
            return;
        };
        let Some(idx) = results.current else {
            self.search.pending_reveal_match = None;
            self.search.pending_reveal_retries = 0;
            return;
        };
        let Some(&m) = results.matches.get(idx) else {
            self.search.pending_reveal_match = None;
            self.search.pending_reveal_retries = 0;
            return;
        };
        self.autoscroll_active = false;
        self.search.pending_reveal_match = Some(m);
        self.search.pending_reveal_retries = 6;
        let vp = self.list_state.viewport_bounds();
        let in_viewport =
            vp.size.height > px(1.)
                && self.rendered_row_bounds.borrow().iter().any(|&(ix, b)| {
                    ix == m.item_idx && b.bottom() > vp.top() && b.top() < vp.bottom()
                });
        if !in_viewport {
            self.list_state.scroll_to_reveal_item(m.item_idx);
        }
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let text_fg = t.text;
        let query_empty = self.search.input.read(cx).value().is_empty();
        let count_text = if query_empty {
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

        div()
            .id("chat-search-bar")
            .absolute()
            .top(px(10.))
            .right(px(16.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                this.close_find(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Up, _, cx| {
                this.step_match(false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Down, _, cx| {
                this.step_match(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Submit, _, cx| {
                this.step_match(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Newline, _, cx| {
                this.step_match(false, cx);
                cx.stop_propagation();
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                let no_non_shift =
                    !ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt;
                let no_mods = no_non_shift && !ks.modifiers.shift;
                if no_mods && ks.key == "escape" {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                } else if no_non_shift && ks.key == "enter" {
                    this.step_match(!ks.modifiers.shift, cx);
                    cx.stop_propagation();
                } else if no_mods && ks.key == "up" {
                    this.step_match(false, cx);
                    cx.stop_propagation();
                } else if no_mods && ks.key == "down" {
                    this.step_match(true, cx);
                    cx.stop_propagation();
                } else if ks.modifiers.platform
                    && !ks.modifiers.shift
                    && !ks.modifiers.control
                    && !ks.modifiers.alt
                    && ks.key == "f"
                {
                    this.search.input.update(cx, |input, cx| {
                        input.select_all_text(cx);
                    });
                    cx.stop_propagation();
                } else if ks.modifiers.platform
                    && !ks.modifiers.control
                    && !ks.modifiers.alt
                    && ks.key == "g"
                {
                    this.step_match(!ks.modifiers.shift, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().w(px(190.)).min_w_0().child(self.search.input.clone()))
            .child(
                div()
                    .w(px(52.))
                    .text_size(px(11.))
                    .text_color(t.muted)
                    .text_right()
                    .child(count_text),
            )
            .child(
                div()
                    .id("chat-search-prev")
                    .debug_selector(|| "chat-search-prev".to_string())
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.text)
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.step_match(false, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("↑"),
            )
            .child(
                div()
                    .id("chat-search-next")
                    .debug_selector(|| "chat-search-next".to_string())
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.text)
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.step_match(true, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("↓"),
            )
            .child(
                div()
                    .id("chat-search-close")
                    .debug_selector(|| "chat-search-close".to_string())
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.muted)
                    .hover(move |s| s.bg(hover_bg).text_color(text_fg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.close_find(window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("✕"),
            )
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_restore_focus {
            self.pending_restore_focus = false;
            let focus = self.input_state.focus_handle(cx);
            window.focus(&focus, cx);
        } else if let Some(focus) = self.pending_focus_handle.take() {
            window.focus(&focus, cx);
        }
        if self.search.open && self.search.dirty.replace(false) {
            self.recompute_search_matches(false, cx);
        }
        let block_count = self.model.items.len();
        let is_streaming = self.model.is_streaming;
        let status_text = SharedString::from(self.model.status_text.clone());
        let sticky = self.compute_sticky_avatar();
        let scrolled_up = !self.is_at_bottom();
        let resolved_sel = self
            .selection
            .and_then(|sel| sel.resolve(&self.model.items));
        self.last_render_sticky = sticky.clone();
        self.last_render_scrolled_up = scrolled_up;

        let entity = cx.entity().clone();
        let sticky_for_list = sticky.clone();
        let chat_list = chat_list(self.list_state.clone(), move |idx, _window, cx| {
            entity.update(cx, |this, cx| {
                if idx == this.model.items.len() {
                    this.render_composer_row(cx)
                } else if let Some(item) = this.model.items.get(idx) {
                    this.render_row(idx, item, &sticky_for_list, resolved_sel, cx)
                } else {
                    div().into_any_element()
                }
            })
        });

        let sticky_aura_state = if sticky.is_sticking && sticky.active_role == AuthorRole::Agent {
            if self.model.active_streaming_turn_id().is_some()
                && sticky.active_turn_id == self.model.active_streaming_turn_id()
            {
                AuraState::Active
            } else if self.fading_aura_turn.is_some()
                && sticky.active_turn_id == self.fading_aura_turn
            {
                AuraState::Fading
            } else {
                AuraState::Hidden
            }
        } else {
            AuraState::Hidden
        };
        let sticky_avatar_el = if sticky.is_sticking {
            Some(div().absolute().left(px(18.)).top(sticky.sticky_y).child(
                self.render_avatar_with_aura(
                    &sticky.active_role,
                    sticky_aura_state,
                    "chat-sticky-aura",
                    cx,
                ),
            ))
        } else {
            None
        };

        div()
            .id("chat-view-root")
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && this.image_viewer.is_some() {
                    this.close_image_viewer(Some(window), cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(|_: &CloseWindow, window, _| {
                window.remove_window();
            })
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    this.input_state.update(cx, |input, cx| {
                        input.insert_image_paths(paths, window, cx);
                    });
                }),
            )
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(self.theme.bg)
            .text_color(self.theme.text)
            .when(self.show_titlebar, |d| {
                d.child(self.render_titlebar(block_count, is_streaming, cx))
                    .child(self.render_subheader(is_streaming, status_text))
            })
            .child(
                div()
                    .id("chat-viewport")
                    .key_context("ChatView")
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(Self::copy_selection))
                    .on_action(cx.listener(Self::clear_selection))
                    .on_action(cx.listener(Self::find))
                    .on_action(cx.listener(Self::find_next))
                    .on_action(cx.listener(Self::find_prev))
                    .on_key_down(cx.listener(Self::on_chat_key_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_chat_mouse_down))
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child({
                        let weak_move = cx.weak_entity();
                        let weak_up = cx.weak_entity();
                        PrepaintReset::new(
                            self.rendered_texts.clone(),
                            self.rendered_row_bounds.clone(),
                            self.rendered_inline_quote_bounds.clone(),
                            move |ev, _, cx| {
                                let _ = weak_move
                                    .update(cx, |this, cx| this.handle_global_mouse_move(ev, cx));
                            },
                            move |_, _, cx| {
                                let _ =
                                    weak_up.update(cx, |this, cx| this.handle_global_mouse_up(cx));
                            },
                        )
                    })
                    .child(chat_list)
                    .child({
                        let weak_sync = cx.weak_entity();
                        PostListSync::new(
                            self.list_state.clone(),
                            self.scrollbar_visible,
                            move |_, cx| {
                                let _ = weak_sync
                                    .update(cx, |this, cx| this.sync_after_list_prepaint(cx));
                            },
                        )
                    })
                    .when_some(sticky_avatar_el, |d, avatar| d.child(avatar))
                    .when(self.search.open, |d| d.child(self.render_search_bar(cx)))
                    .when_some(self.toast.clone(), |d, msg| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(10.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .px(px(12.))
                                        .py(px(5.))
                                        .rounded_full()
                                        .bg(self.theme.hover)
                                        .border_1()
                                        .border_color(self.theme.border)
                                        .text_xs()
                                        .text_color(self.theme.fg)
                                        .child(msg),
                                ),
                        )
                    })
                    .when(scrolled_up, |d| {
                        d.child(
                            div()
                                .id("scroll-to-bottom")
                                .absolute()
                                .right(px(22.))
                                .bottom(px(16.))
                                .w(px(34.))
                                .h(px(34.))
                                .rounded_full()
                                .bg(self.theme.control)
                                .border_1()
                                .border_color(self.theme.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover({
                                    let hover_bg = self.theme.hover;
                                    move |s| s.bg(hover_bg)
                                })
                                .text_size(px(15.))
                                .text_color(self.theme.fg)
                                .child("↓")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.scroll_to_end();
                                    cx.notify();
                                })),
                        )
                    })
                    .when_some(self.config_menu.as_ref(), |d, menu| {
                        d.child(self.render_config_popover(menu, cx))
                    })
                    .when_some(self.checkpoint_menu.as_ref(), |d, menu| {
                        d.child(self.render_checkpoint_popover(menu, cx))
                    })
                    .when_some(self.avatar_popover.as_ref(), |d, pop| {
                        d.child(self.render_avatar_popover(pop, cx))
                    }),
            )
            .when_some(self.image_viewer.as_ref(), |d, viewer| {
                d.child(viewer.clone())
            })
    }
}
