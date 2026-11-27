use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::avatar_settings::{
    AvatarPopoverState, DEFAULT_AVATAR_SIZE, MAX_AVATAR_SIZE, MIN_AVATAR_SIZE,
    load_avatar_image_from_path,
};

use agent_client_protocol::v1::schema::{
    ContentBlock, ImageContent, SessionId, SessionUpdate, TextContent,
};
use gpui::{
    Anchor, AnyElement, App, Bounds, Context, CursorStyle, Entity, EntityInputHandler as _,
    EventEmitter, FocusHandle, Focusable as _, FontWeight, HighlightStyle, Hsla, Image,
    ImageFormat, IntoElement, KeyBinding, KeyDownEvent, ListAlignment, ListOffset, ListState,
    MouseButton, Pixels, Point, SharedString, Subscription, WeakEntity, Window, WindowControlArea,
    actions, anchored, deferred, div, list, prelude::*, px,
};

use crate::acp_client::{
    AcpCommand, AcpEvent, AcpLaunchConfig, PermissionKind, PermissionOptionChoice,
    run_acp_connection,
};
use crate::acp_mock;
use crate::blocks_ui::AuraState;
use crate::chat_search::{ChatSearchResults, ChatSearchState, recompute_matches};
use crate::chat_selection::SelectionMode;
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
    Down, INLINE_IMAGE_MARKER, InlineImage, Newline, PromptInput, PromptPart, Submit, SubmitPrompt,
    Up,
};
use crate::theme_vesper as v;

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
const CHEVRON_RIGHT_SVG: &[u8] = include_bytes!("../assets/icon_chevron.svg");
const CHEVRON_DOWN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M3.5 6 L8 10.5 L12.5 6" fill="none" stroke="#7E7E88" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##;
const CHEVRON_LEFT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <path d="M10 3.5 L5.5 8 L10 12.5" fill="none" stroke="#7E7E88" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##;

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
}

impl EventEmitter<ReviewDiffsRequested> for ChatView {}

pub type RenderedRowBounds = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

pub(crate) const CHAT_LIST_OVERDRAW: Pixels = px(120.);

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

pub struct ChatView {
    pub model: ChatSessionModel,
    pub list_state: ListState,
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
    pub agent_id: String,
    pub agent_label: String,
    pub available_agent_profiles: Vec<(String, String)>,
    pub saved_agent_avatar_paths: BTreeMap<String, PathBuf>,
    pub(crate) avatar_popover: Option<AvatarPopoverState>,
    pub chevron_right: Arc<Image>,
    pub chevron_down: Arc<Image>,
    pub chevron_left: Arc<Image>,
    pub toast: Option<SharedString>,
    pub toast_seq: u64,
    pub(crate) last_escape_at: Option<Instant>,
    scrollbar_visible: bool,
    scrollbar_seq: u64,
    pub fading_aura_turn: Option<i32>,
    fading_aura_seq: usize,
    pub(crate) config_menu: Option<ConfigMenuState>,
    saved_config_options: BTreeMap<String, String>,
    pub(crate) tool_multibuffers:
        RefCell<BTreeMap<u64, (usize, Entity<aera_multibuffer::MultiBufferView>)>>,
    pub(crate) tool_multibuffer_subs: RefCell<BTreeMap<u64, Vec<Subscription>>>,
    pub(crate) tool_mb_theme: Arc<aera_multibuffer::MultiBufferTheme>,
    pub(crate) text_render_cache: RefCell<HashMap<u64, CachedTextBlock>>,
    pub(crate) code_render_cache: RefCell<HashMap<u64, CachedCodeBlock>>,
    show_titlebar: bool,
    pub(crate) is_top_aligned: bool,
    follow_tail_on_overflow: bool,
    scroll_handler_attached: bool,
    pub is_connecting: bool,
    pub connecting_tick: u8,
    pub(crate) pending_replay_clear: bool,
    replay_buffer: Vec<agent_client_protocol::v1::schema::SessionNotification>,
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

fn tool_multibuffer_theme() -> aera_multibuffer::MultiBufferTheme {
    let mut theme = aera_multibuffer::MultiBufferTheme::vesper();
    theme.bg_editor = gpui::rgb(v::BG);
    theme.bg_file_header = gpui::rgb(v::CONTROL);
    theme.bg_hunk_header = gpui::rgb(v::SURFACE);
    theme.border = gpui::rgb(v::BORDER);
    theme.font_size = 12.0;
    theme.gutter_font_size = 11.0;
    theme.line_height = 19.0;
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

    pub fn with_restored_items(mut self, session_id: &str, items_json: &str) -> Self {
        self.model.session_id =
            agent_client_protocol::v1::schema::SessionId::new(session_id.to_string());
        let op = self.model.restore_items(items_json);
        self.apply_ops(vec![op]);
        if !self.model.items.is_empty() {
            let total = self.model.items.len() + 1;
            self.list_state =
                ListState::new(total, ListAlignment::Bottom, CHAT_LIST_OVERDRAW).measure_all();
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

    pub fn with_avatar_settings(
        mut self,
        agent_id: String,
        agent_label: String,
        available_agent_profiles: Vec<(String, String)>,
        saved_user_path: Option<PathBuf>,
        saved_agent_avatar_paths: BTreeMap<String, PathBuf>,
        avatar_size: Option<f32>,
    ) -> Self {
        self.agent_id = agent_id.clone();
        self.agent_label = agent_label;
        self.available_agent_profiles = available_agent_profiles;
        self.saved_agent_avatar_paths = saved_agent_avatar_paths.clone();
        if let Some(size) = avatar_size {
            self.avatar_size = size.clamp(MIN_AVATAR_SIZE, MAX_AVATAR_SIZE);
        }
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
        let list_state =
            ListState::new(total_rows, ListAlignment::Bottom, CHAT_LIST_OVERDRAW).measure_all();

        let input_state = cx.new(|cx| PromptInput::new("Ask anything…", cx));

        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_input = cx.observe(&input_state, |_, _, cx| cx.notify());
        let (search, sub_search) = Self::init_search(cx);

        let svg_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()));
        let png_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));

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
            agent_id: "mock".to_string(),
            agent_label: "Mock Agent".to_string(),
            available_agent_profiles: vec![("mock".to_string(), "Mock Agent".to_string())],
            saved_agent_avatar_paths: BTreeMap::new(),
            avatar_popover: None,
            chevron_right: svg_img(CHEVRON_RIGHT_SVG),
            chevron_down: svg_img(CHEVRON_DOWN_SVG),
            chevron_left: svg_img(CHEVRON_LEFT_SVG),
            toast: None,
            toast_seq: 0,
            last_escape_at: None,
            scrollbar_visible: false,
            scrollbar_seq: 0,
            fading_aura_turn: None,
            fading_aura_seq: 0,
            config_menu: None,
            saved_config_options: BTreeMap::new(),
            tool_multibuffers: RefCell::new(BTreeMap::new()),
            tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
            tool_mb_theme: Arc::new(tool_multibuffer_theme()),
            text_render_cache: RefCell::new(HashMap::new()),
            code_render_cache: RefCell::new(HashMap::new()),
            show_titlebar: true,
            is_top_aligned: false,
            follow_tail_on_overflow: false,
            scroll_handler_attached: false,
            is_connecting: false,
            connecting_tick: 0,
            pending_replay_clear: false,
            replay_buffer: Vec::new(),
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
            _subscriptions: vec![sub_submit, sub_input, sub_search],
        }
    }

    pub fn new_acp(config: AcpLaunchConfig, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut model = ChatSessionModel::default();
        model.config_options.clear();
        model.context_usage = None;
        model.status_text = "Connecting…".to_string();

        let list_state = ListState::new(1, ListAlignment::Top, CHAT_LIST_OVERDRAW).measure_all();

        let input_state = cx.new(|cx| PromptInput::new("Queue a follow-up… (Enter)", cx));
        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_input = cx.observe(&input_state, |_, _, cx| cx.notify());
        let (search, sub_search) = Self::init_search(cx);

        let svg_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()));
        let png_img = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()));

        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (event_tx, event_rx) = async_channel::unbounded();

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
            agent_id: "mock".to_string(),
            agent_label: "Mock Agent".to_string(),
            available_agent_profiles: vec![("mock".to_string(), "Mock Agent".to_string())],
            saved_agent_avatar_paths: BTreeMap::new(),
            avatar_popover: None,
            chevron_right: svg_img(CHEVRON_RIGHT_SVG),
            chevron_down: svg_img(CHEVRON_DOWN_SVG),
            chevron_left: svg_img(CHEVRON_LEFT_SVG),
            toast: None,
            toast_seq: 0,
            last_escape_at: None,
            scrollbar_visible: false,
            scrollbar_seq: 0,
            fading_aura_turn: None,
            fading_aura_seq: 0,
            config_menu: None,
            saved_config_options: BTreeMap::new(),
            tool_multibuffers: RefCell::new(BTreeMap::new()),
            tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
            tool_mb_theme: Arc::new(tool_multibuffer_theme()),
            text_render_cache: RefCell::new(HashMap::new()),
            code_render_cache: RefCell::new(HashMap::new()),
            show_titlebar: false,
            is_top_aligned: true,
            follow_tail_on_overflow: false,
            scroll_handler_attached: false,
            is_connecting: true,
            connecting_tick: 0,
            pending_replay_clear: is_resuming,
            replay_buffer: Vec::new(),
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
            _subscriptions: vec![sub_submit, sub_input, sub_search],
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
                                let idx = self.model.items.iter().position(|b| b.id == d.item_id)?;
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
                        let _ = self.model.clear_for_replay();
                        for notif in std::mem::take(&mut self.replay_buffer) {
                            let _ = self.model.apply_acp_notification(notif);
                        }
                        self.model.restore_tool_diffs(&saved_diffs);
                        self.model.restore_user_images(&saved_user_images);
                        let _ = self.model.restore_expanded_state(&exp_groups, &exp_tools);
                        if !saved_draft_keys.is_empty()
                            || self.inline_quote_drafts.iter().any(|d| d.item_id != u64::MAX)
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
                            if let Some((old_item_id, draft_id)) = self.pending_reveal_inline_quote {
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
                let ops = self.model.apply_acp_notification(notif);
                self.apply_ops(ops);
            }
            AcpEvent::FsWrite {
                path,
                old_text,
                new_text,
            } => {
                let ops = self.model.apply_fs_write(&path, old_text, new_text);
                self.apply_ops(ops);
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
                if !self.dispatch_next_queued_if_ready(cx) && !self.queued_prompts.is_empty() {
                    self.remeasure_composer_row();
                }
            }
            AcpEvent::Error(err) => {
                let prev_turn = self.model.active_streaming_turn_id();
                self.is_connecting = false;
                let ops = self.model.push_system_error(&err);
                self.apply_ops(ops);
                self.start_aura_fade_if_needed(prev_turn, cx);
                self.sync_input_placeholder(cx);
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
        let was_streaming = self.model.is_streaming;
        if was_streaming {
            let prev_turn = self.model.active_streaming_turn_id();
            let ops = self.model.finish_acp_turn("Cancelled");
            self.apply_ops(ops);
            self.start_aura_fade_if_needed(prev_turn, cx);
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
                        .text_color(if is_selected {
                            v::c(v::FG)
                        } else {
                            v::c(v::TEXT)
                        })
                        .hover(|s| s.bg(v::c(v::HOVER)))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            div()
                                .w(px(14.))
                                .text_size(px(11.5))
                                .text_color(v::c(v::MINT))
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
                        .text_color(v::c(v::MUTED))
                        .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::FG)))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            gpui::img(self.chevron_left.clone())
                                .w(px(12.))
                                .h(px(12.))
                                .flex_shrink_0(),
                        )
                        .child(opt_name)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.back_to_config_root(cx);
                        })),
                )
                .child(div().h(px(1.)).w_full().my(px(2.)).bg(v::c(v::BORDER)))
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
                        .text_color(v::c(v::FG))
                        .hover(|s| s.bg(v::c(v::HOVER)))
                        .cursor(CursorStyle::PointingHand)
                        .child(div().flex_1().min_w_0().truncate().child(row_text))
                        .child(
                            gpui::img(self.chevron_right.clone())
                                .w(px(12.))
                                .h(px(12.))
                                .flex_shrink_0(),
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
                            .bg(v::c(v::SURFACE))
                            .border_1()
                            .border_color(v::c(0x303030))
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
            let follow_tail = !inline_quote_active
                && (self.model.is_streaming || self.follow_tail_on_overflow);
            self.follow_tail_on_overflow = false;
            let bottom_state =
                ListState::new(total, ListAlignment::Bottom, CHAT_LIST_OVERDRAW).measure_all();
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
            self.list_state =
                ListState::new(total, ListAlignment::Top, CHAT_LIST_OVERDRAW).measure_all();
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
        for op in ops {
            match op {
                ListOp::Splice { range, count } => self.list_state.splice(range, count),
                ListOp::Remeasure(range) => {
                    self.list_state.remeasure_items(range);
                }
                ListOp::Reset(count) => {
                    self.text_render_cache.borrow_mut().clear();
                    self.code_render_cache.borrow_mut().clear();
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
                ListState::new(new_list_count, ListAlignment::Top, CHAT_LIST_OVERDRAW)
                    .measure_all();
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

        let composer_peer = composer_input.clone();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let (val, imgs, len, img_count) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                (val, imgs, len, img_count)
            };
            let synced =
                composer_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = false;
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
        let sub_composer_obs = cx.observe(&composer_input, move |this, ent, cx| {
            let (val, imgs, len, img_count) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                (val, imgs, len, img_count)
            };
            let synced =
                inline_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = false;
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
        if let Some(d) = self.inline_quote_drafts.iter_mut().find(|d| d.id == draft_id)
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
        Arc::new(move |_window, _app| {
            let input_for_drop = slot_input.clone();
            let weak_esc = weak_chat.clone();
            let weak_action = weak_chat.clone();
            let weak_close = weak_chat.clone();
            div()
                .id(("mb-inline-quote", draft_id))
                .w_full()
                .rounded(px(4.))
                .bg(v::c(v::SURFACE))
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
                        .bg(v::c(v::PEACH)),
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
                        .text_color(v::c(v::DIM))
                        .hover(|s| s.text_color(v::c(v::RED)))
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
        Arc::new(move |_window, _app| {
            let input_for_drop = slot_input.clone();
            let weak_esc = weak_chat.clone();
            let weak_action = weak_chat.clone();
            let weak_close = weak_chat.clone();
            div()
                .id(("term-inline-quote", draft_id))
                .w_full()
                .rounded(px(4.))
                .bg(v::c(v::SURFACE))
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
                        .bg(v::c(v::PEACH)),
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
                        .text_color(v::c(v::DIM))
                        .hover(|s| s.text_color(v::c(v::RED)))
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
            input.update(cx, |inp, cx| inp.insert_text_at_cursor(&req.initial_char, cx));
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

        let composer_peer = composer_input.clone();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (val, imgs, len, img_count, explicit_lines)
            };
            let synced =
                composer_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = false;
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
        let sub_composer_obs = cx.observe(&composer_input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (val, imgs, len, img_count, explicit_lines)
            };
            let synced = inline_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = false;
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
        let input = cx.new(|cx| PromptInput::new("Write a comment…", cx).with_inline_line_height(line_h));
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

        let composer_peer = composer_input.clone();
        let sub_obs = cx.observe(&input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (val, imgs, len, img_count, explicit_lines)
            };
            let synced =
                composer_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = false;
            let mut explicit_lines_changed = false;
            let mut mb_ent = None;
            let mut cur_item_id = None;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                mb_ent = d.multibuffer.as_ref().filter(|mb| !mb.detached).and_then(|mb| mb.mb_view.upgrade());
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
                if explicit_lines_changed
                    && let Some(mb_ent) = mb_ent
                {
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
        let sub_composer_obs = cx.observe(&composer_input, move |this, ent, cx| {
            let (val, imgs, len, img_count, explicit_lines) = {
                let inp = ent.read(cx);
                let val = inp.value().to_string();
                let imgs = inp.images().to_vec();
                let len = val.len();
                let img_count = val.matches(INLINE_IMAGE_MARKER).count();
                let explicit_lines = val.matches('\n').count() + 1;
                (val, imgs, len, img_count, explicit_lines)
            };
            let synced = inline_peer.update(cx, |peer, cx| peer.sync_from_peer(&val, &imgs, cx));
            let mut size_changed = false;
            let mut explicit_lines_changed = false;
            let mut mb_ent = None;
            let mut cur_item_id = None;
            if let Some(d) = this
                .inline_quote_drafts
                .iter_mut()
                .find(|d| d.id == draft_id)
            {
                mb_ent = d.multibuffer.as_ref().filter(|mb| !mb.detached).and_then(|mb| mb.mb_view.upgrade());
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
                if explicit_lines_changed
                    && let Some(mb_ent) = mb_ent
                {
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
            !d.input.read(cx).parts().is_empty()
                || !d.composer_input.read(cx).parts().is_empty()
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
        let removed_term_focus = removed
            .terminal
            .as_ref()
            .filter(|t| !t.detached)
            .map(|t| {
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
        self.apply_ops(ops);
        self.remeasure_composer_row();
        self.scroll_to_end();
        self.sync_input_placeholder(cx);
        cx.notify();

        let sid = self.model.session_id.clone();
        if let Some(tx) = &self.acp_cmd_tx {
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
            if tx.try_send(AcpCommand::SendPrompt(blocks)).is_err() {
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
            self.spawn_stream_task(sid, text_summary, seq, cx);
        }
        true
    }

    pub fn dispatch_next_queued_if_ready(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_connecting
            || self.model.is_streaming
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
                        if !view.dispatch_next_queued_if_ready(cx)
                            && !view.queued_prompts.is_empty()
                        {
                            view.remeasure_composer_row();
                        }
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
        div()
            .w_full()
            .h(px(40.))
            .pl(px(78.))
            .pr(px(14.))
            .bg(v::c(v::BG))
            .border_b_1()
            .border_color(v::c(v::BORDER))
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
                    .bg(v::c(v::SURFACE))
                    .border_1()
                    .border_color(v::c(v::BORDER))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(v::c(v::FG))
                            .child("📁 aera"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(v::c(v::BORDER)))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(v::c(v::MUTED))
                            .child("⑂ main"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(v::c(v::BORDER)))
                    .child(
                        div()
                            .h(px(20.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(v::c(0x241D17))
                            .border_1()
                            .border_color(v::c(0x3A2D22))
                            .flex()
                            .items_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::PEACH))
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
                            .bg(v::c(v::CONTROL))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(if is_streaming {
                                v::c(v::DIM)
                            } else {
                                v::c(v::MUTED)
                            })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(|s| s.bg(v::c(v::HOVER)))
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
                            .bg(v::c(v::CONTROL))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(if is_streaming {
                                v::c(v::DIM)
                            } else {
                                v::c(v::MUTED)
                            })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(|s| s.bg(v::c(v::HOVER)))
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
                            .bg(v::c(v::CONTROL))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .text_color(if is_streaming {
                                v::c(v::DIM)
                            } else {
                                v::c(v::MUTED)
                            })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(|s| s.bg(v::c(v::HOVER)))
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
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .h(px(36.))
            .px(px(18.))
            .bg(v::c(v::BG))
            .border_b_1()
            .border_color(v::c(0x1B1B1B))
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
                            .text_color(v::c(v::DIM))
                            .child("‹"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::FG))
                            .child("Agent Client Protocol"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(v::c(v::MUTED))
                            .child("Rust SDK v5 · GPUI · Vesper"),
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
                            .bg(if is_streaming {
                                v::c(v::PEACH)
                            } else {
                                v::c(v::MINT)
                            }),
                    )
                    .child(
                        div()
                            .id("status-label")
                            .text_size(px(12.))
                            .text_color(v::c(v::MUTED))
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
                        (v::c(v::EDIT_PILL_BG), v::c(0x4A3423), v::c(v::PEACH))
                    } else if is_reject {
                        (v::c(v::SURFACE), v::c(v::BORDER), v::c(v::RED))
                    } else {
                        (v::c(v::SURFACE), v::c(v::BORDER), v::c(v::MUTED))
                    };
                    div()
                        .id(("perm-opt", ix))
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(7.))
                        .bg(v::c(v::CONTROL))
                        .border_1()
                        .border_color(if is_primary {
                            v::c(0x3D2E22)
                        } else {
                            v::c(v::BORDER)
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if is_reject {
                                v::c(0x241717)
                            } else {
                                v::c(v::HOVER)
                            })
                            .border_color(if is_reject {
                                v::c(0x472626)
                            } else {
                                v::c(0x3A3A3A)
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
                                .text_color(if is_reject {
                                    v::c(v::MUTED)
                                } else {
                                    v::c(v::TEXT)
                                })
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
                    let (bg, border, fg, hover_bg, hover_fg) = if is_primary {
                        (
                            v::c(v::PEACH),
                            v::c(v::PEACH),
                            v::c(v::BG),
                            gpui::rgb(0xFFD7B5).into(),
                            v::c(v::BG),
                        )
                    } else if is_reject {
                        (
                            v::c(v::CONTROL),
                            v::c(v::BORDER),
                            v::c(v::MUTED),
                            v::c(0x281A1A),
                            v::c(v::RED),
                        )
                    } else {
                        (
                            v::c(v::CONTROL),
                            v::c(v::BORDER),
                            v::c(v::FG),
                            v::c(v::HOVER),
                            v::c(v::FG),
                        )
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
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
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
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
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
                            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(v::c(v::PEACH)))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::MUTED))
                                    .child("Permission Required"),
                            )
                            .when_some(perm.tool_kind.as_ref(), |d, kind| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(v::c(v::CONTROL))
                                        .border_1()
                                        .border_color(v::c(v::BORDER))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(v::c(v::DIM))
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
                            .text_color(v::c(v::DIM))
                            .cursor_pointer()
                            .hover(|s| s.bg(v::c(0x281A1A)).text_color(v::c(v::RED)))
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
                    .text_color(v::c(v::FG))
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
                        .bg(v::c(v::BG))
                        .border_1()
                        .border_color(v::c(v::BORDER))
                        .font(gpui::font("Menlo"))
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(v::c(v::MUTED))
                        .child(detail.clone()),
                )
            })
            .child(options_el)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    pub(crate) fn render_queued_prompts_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_paused =
            !self.model.is_streaming && !self.is_connecting && self.pending_permission.is_none();
        let can_dispatch_now = is_paused && (!self.is_acp_session || self.acp_cmd_tx.is_some());
        let count = self.queued_prompts.len();

        div()
            .w_full()
            .rounded(px(10.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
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
                                v::c(v::DIM)
                            } else {
                                v::c(v::PEACH)
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::MUTED))
                                    .child(format!("Queued · {count}")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(v::c(v::CONTROL))
                                    .border_1()
                                    .border_color(v::c(v::BORDER))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_paused {
                                        v::c(v::DIM)
                                    } else {
                                        v::c(v::PEACH)
                                    })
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
                                        .bg(v::c(v::PEACH))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(v::c(v::BG))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(gpui::rgb(0xFFD7B5)))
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
                                    .text_color(v::c(v::DIM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(v::c(0x281A1A)).text_color(v::c(v::RED)))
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
                        (v::c(v::EDIT_PILL_BG), v::c(0x4A3423), v::c(v::PEACH))
                    } else {
                        (v::c(v::SURFACE), v::c(v::BORDER), v::c(v::MUTED))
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
                        .bg(v::c(v::CONTROL))
                        .border_1()
                        .border_color(if is_next {
                            v::c(0x3D2E22)
                        } else {
                            v::c(v::BORDER)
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
                                    .child(
                                        div()
                                            .w(px(20.))
                                            .h(px(20.))
                                            .rounded(px(4.))
                                            .overflow_hidden()
                                            .border_1()
                                            .border_color(v::c(v::BORDER))
                                            .bg(v::c(v::SURFACE))
                                            .child(
                                                gpui::img(img_data.gpui_image)
                                                    .w(px(20.))
                                                    .h(px(20.)),
                                            ),
                                    )
                                    .when(image_count > 1, |d| {
                                        d.child(
                                            div()
                                                .px(px(4.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(v::c(v::SURFACE))
                                                .border_1()
                                                .border_color(v::c(v::BORDER))
                                                .text_size(px(10.))
                                                .text_color(v::c(v::MUTED))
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
                                .text_color(v::c(v::TEXT))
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
                                            .text_color(v::c(v::MUTED))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::FG)))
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
                                        .bg(v::c(v::SURFACE))
                                        .border_1()
                                        .border_color(v::c(v::BORDER))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(v::c(v::MUTED))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::FG)))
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
                                        .text_color(v::c(v::DIM))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(v::c(0x281A1A)).text_color(v::c(v::RED)))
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
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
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
                            .text_color(v::c(v::MUTED))
                            .child("Draft saved:"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(v::c(v::DIM))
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
                    .bg(v::c(v::CONTROL))
                    .border_1()
                    .border_color(v::c(v::BORDER))
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(v::c(v::MUTED))
                    .cursor_pointer()
                    .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::FG)))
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
                this.recompute_search_matches(true, cx);
                cx.notify();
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
        self.search.open = true;
        if let Some(sel) = self.selection {
            let text = sel.extract_text(&self.model.items);
            if !text.is_empty() && !text.contains('\n') && text.len() <= 200 {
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
        self.recompute_search_matches(true, cx);
        let input_focus = self.search.input.focus_handle(cx);
        window.focus(&input_focus, cx);
        cx.notify();
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.results = None;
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
        self.scroll_to_current_match();
        cx.notify();
    }

    fn recompute_search_matches(&mut self, jump_to_nearest: bool, cx: &App) {
        let query = self.search.input.read(cx).value();
        let anchor_item_idx = if jump_to_nearest {
            let scroll_top = self.list_state.logical_scroll_top();
            Some(scroll_top.item_ix)
        } else {
            None
        };
        self.search.results = recompute_matches(&self.model.items, query, anchor_item_idx);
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
        self.autoscroll_active = false;
        self.list_state.scroll_to_reveal_item(m.item_idx);
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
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
                if ks.key == "escape" {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                } else if ks.key == "enter" {
                    this.step_match(!ks.modifiers.shift, cx);
                    cx.stop_propagation();
                } else if ks.key == "up" {
                    this.step_match(false, cx);
                    cx.stop_propagation();
                } else if ks.key == "down" {
                    this.step_match(true, cx);
                    cx.stop_propagation();
                } else if ks.modifiers.platform && ks.key == "f" {
                    cx.stop_propagation();
                } else if ks.modifiers.platform && ks.key == "g" {
                    this.step_match(!ks.modifiers.shift, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().w(px(190.)).min_w_0().child(self.search.input.clone()))
            .child(
                div()
                    .w(px(52.))
                    .text_size(px(11.))
                    .text_color(v::c(v::MUTED))
                    .text_right()
                    .child(count_text),
            )
            .child(
                div()
                    .id("chat-search-prev")
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(v::c(v::TEXT))
                    .hover(|s| s.bg(v::c(v::HOVER)))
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
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(v::c(v::TEXT))
                    .hover(|s| s.bg(v::c(v::HOVER)))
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
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(v::c(v::MUTED))
                    .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::TEXT)))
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
        let chat_list = list(self.list_state.clone(), move |idx, _window, cx| {
            entity.update(cx, |this, cx| {
                if idx == this.model.items.len() {
                    this.render_composer_row(cx)
                } else if let Some(item) = this.model.items.get(idx) {
                    this.render_row(idx, item, &sticky_for_list, resolved_sel, cx)
                } else {
                    div().into_any_element()
                }
            })
        })
        .size_full()
        .min_w_0()
        .min_h_0()
        .overflow_hidden();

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
            .bg(v::c(v::BG))
            .text_color(v::c(v::TEXT))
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
                                        .bg(v::c(v::HOVER))
                                        .border_1()
                                        .border_color(v::c(v::BORDER))
                                        .text_xs()
                                        .text_color(v::c(v::FG))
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
                                .bg(v::c(v::CONTROL))
                                .border_1()
                                .border_color(v::c(v::BORDER))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .text_size(px(15.))
                                .text_color(v::c(v::FG))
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
                    .when_some(self.avatar_popover.as_ref(), |d, pop| {
                        d.child(self.render_avatar_popover(pop, cx))
                    }),
            )
    }
}
