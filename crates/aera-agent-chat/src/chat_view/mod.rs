use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::avatar_settings::{
    AvatarPopoverState, DEFAULT_AVATAR_SIZE, MAX_AVATAR_SIZE, MIN_AVATAR_SIZE, load_avatar_pair,
    resolve_agent_avatar_path,
};

/// Custom element renderer for file icons in chat cards.
pub type RenderFileIconFn = Arc<dyn Fn(&str, f32, gpui::Rgba) -> AnyElement + Send + Sync>;

use agent_client_protocol::v1::schema::{
    ContentBlock, ImageContent, SessionId, SessionUpdate, TextContent, ToolCallContent,
    ToolCallStatus,
};
use gpui::{
    Anchor, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity,
    EntityInputHandler as _, EventEmitter, FocusHandle, Focusable as _, Font, FontWeight, Hsla,
    Image, IntoElement, KeyDownEvent, ListAlignment, ListOffset, MouseButton, OngoingScroll,
    Pixels, Point, ScrollEvent, ScrollHandle, ShapedLine, SharedString, Subscription, TouchPhase,
    WeakEntity, Window, actions, anchored, deferred, div, prelude::*, px, svg,
};

use crate::acp_client::{
    AcpAuthMethod, AcpAuthMethodKind, AcpCommand, AcpEvent, AcpLaunchConfig, PermissionKind,
    PermissionOptionChoice, run_acp_connection,
};
#[cfg(debug_assertions)]
use crate::acp_mock;
use crate::chat_list::{ChatListState, chat_list_with_metrics};
use crate::chat_search::{
    ChatSearchMatch, ChatSearchResults, ChatSearchState, recompute_matches_incremental_with_cache,
};
use crate::chat_selection::SelectionMode;
use crate::image_viewer::{
    ImageViewerClosed, ImageViewerItem, ImageViewerModal, OpenImageViewerRequested,
};
use crate::inline_image::{
    BoundedInlineImageCache, INLINE_IMAGE_FALLBACK_SIZE, INLINE_IMAGE_MARKER, ZoomPillTimer,
    fit_inline_image_size, step_inline_zoom,
};
use crate::markdown::MarkdownLink;
use crate::model::{AuthorRole, BlockKind, ChatSessionModel, ListOp, ToolBadge};
use crate::quote::{
    InlineQuoteDraft, MarkdownInlineQuoteRequest, MarkdownQuoteCallbacks, MarkdownQuoteTarget,
    MultibufferQuoteTarget, OpenedMarkdownInlineQuote, OpenedTerminalInlineQuote,
    RenderMarkdownInlineQuoteSlotFn, RenderTerminalInlineQuoteSlotFn, SubagentQuoteTarget,
    TerminalInlineQuoteRequest, TerminalQuoteCallbacks, TerminalQuoteTarget,
    extract_context_for_selection, format_code_location, format_code_location_range,
    format_code_quote_prompt, format_inline_quote_prompt, format_subagent_quote_prompt,
    format_terminal_quote_prompt, terminal_source_label,
};
use crate::selection::{
    ActiveCaret, ChatSelection, HighlightRun, RenderedTextBlock, ShapedTextCache, SharedHighlights,
    SharedLinks, TextAnchor, clamp_char_boundary, plain_text_for_item,
};
use crate::text_input::{
    Down, Newline, OpenImageRequested, PromptInput, PromptPart, Submit, SubmitPrompt, Up,
};
use crate::theme::{CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, ChatTheme, SEARCH_ICON_SVG};
use crate::turn_diff::{EditedFilesSummary, TurnCheckpoint, TurnDiffBackend, TurnDiffSnapshot};
pub(crate) use tracking::{
    ChatCaretOverlay, InlineAvatarSlot, MarkComposerMounted, OffscreenComposerBridge, PostListSync,
    PrepaintReset, QuoteBoundsRegistry, StickyAvatarOverlay, TrackQuoteBounds, TrackRowBounds,
};

actions!(
    chat_view,
    [
        CopySelection,
        ClearSelection,
        SelectAll,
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
        MoveToPrevTurn,
        MoveToNextTurn,
        QuoteSelection,
        ActivateFocused,
        ActivateFocusedSecondary,
        RevertEditedFiles,
        OpenConfigMenu,
        OpenCheckpointMenu,
        Find,
        FindNext,
        FindPrev,
    ]
);

pub fn bind_chat_keys(cx: &mut App) {
    cx.bind_keys([
        aera_ui::key_binding(cx, "escape", ClearSelection, Some("ChatView")),
        aera_ui::key_binding(cx, "enter", QuoteSelection, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-enter", ActivateFocused, Some("ChatView")),
        aera_ui::key_binding(
            cx,
            "secondary-shift-enter",
            ActivateFocusedSecondary,
            Some("ChatView"),
        ),
        gpui::KeyBinding::new("shift-enter", ActivateFocusedSecondary, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-z", RevertEditedFiles, Some("ChatView")),
        aera_ui::key_binding(
            cx,
            "secondary-backspace",
            RevertEditedFiles,
            Some("ChatView"),
        ),
        aera_ui::key_binding(cx, "secondary-shift-m", OpenConfigMenu, Some("ChatView")),
        aera_ui::key_binding(
            cx,
            "secondary-shift-k",
            OpenCheckpointMenu,
            Some("ChatView"),
        ),
        gpui::KeyBinding::new("alt-enter", OpenCheckpointMenu, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-c", CopySelection, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-a", SelectAll, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-f", Find, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-g", FindNext, Some("ChatView")),
        aera_ui::key_binding(cx, "secondary-shift-g", FindPrev, Some("ChatView")),
        gpui::KeyBinding::new("left", MoveLeft, Some("ChatView")),
        gpui::KeyBinding::new("right", MoveRight, Some("ChatView")),
        gpui::KeyBinding::new("up", MoveUp, Some("ChatView")),
        gpui::KeyBinding::new("down", MoveDown, Some("ChatView")),
        gpui::KeyBinding::new("shift-left", SelectLeft, Some("ChatView")),
        gpui::KeyBinding::new("shift-right", SelectRight, Some("ChatView")),
        gpui::KeyBinding::new("shift-up", SelectUp, Some("ChatView")),
        gpui::KeyBinding::new("shift-down", SelectDown, Some("ChatView")),
        gpui::KeyBinding::new("home", MoveToLineStart, Some("ChatView")),
        gpui::KeyBinding::new("end", MoveToLineEnd, Some("ChatView")),
        gpui::KeyBinding::new("shift-home", SelectToLineStart, Some("ChatView")),
        gpui::KeyBinding::new("shift-end", SelectToLineEnd, Some("ChatView")),
        gpui::KeyBinding::new("pageup", PageUp, Some("ChatView")),
        gpui::KeyBinding::new("pagedown", PageDown, Some("ChatView")),
        gpui::KeyBinding::new("shift-pageup", SelectPageUp, Some("ChatView")),
        gpui::KeyBinding::new("shift-pagedown", SelectPageDown, Some("ChatView")),
        gpui::KeyBinding::new("alt-up", MoveToPrevTurn, Some("ChatView")),
        gpui::KeyBinding::new("alt-down", MoveToNextTurn, Some("ChatView")),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        gpui::KeyBinding::new("cmd-alt-up", MoveToPrevTurn, Some("ChatView")),
        gpui::KeyBinding::new("cmd-alt-down", MoveToNextTurn, Some("ChatView")),
        gpui::KeyBinding::new("alt-left", MoveToPrevWord, Some("ChatView")),
        gpui::KeyBinding::new("alt-right", MoveToNextWord, Some("ChatView")),
        gpui::KeyBinding::new("alt-shift-left", SelectToPrevWord, Some("ChatView")),
        gpui::KeyBinding::new("alt-shift-right", SelectToNextWord, Some("ChatView")),
        gpui::KeyBinding::new("cmd-left", MoveToLineStart, Some("ChatView")),
        gpui::KeyBinding::new("cmd-right", MoveToLineEnd, Some("ChatView")),
        gpui::KeyBinding::new("cmd-shift-left", SelectToLineStart, Some("ChatView")),
        gpui::KeyBinding::new("cmd-shift-right", SelectToLineEnd, Some("ChatView")),
        gpui::KeyBinding::new("cmd-up", MoveToDocStart, Some("ChatView")),
        gpui::KeyBinding::new("cmd-down", MoveToDocEnd, Some("ChatView")),
        gpui::KeyBinding::new("cmd-shift-up", SelectToDocStart, Some("ChatView")),
        gpui::KeyBinding::new("cmd-shift-down", SelectToDocEnd, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-a", MoveToLineStart, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-e", MoveToLineEnd, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-b", MoveLeft, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-f", MoveRight, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-p", MoveUp, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-n", MoveDown, Some("ChatView")),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        gpui::KeyBinding::new("ctrl-alt-up", MoveToPrevTurn, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-alt-down", MoveToNextTurn, Some("ChatView")),
        aera_ui::key_binding(cx, "f3", FindNext, Some("ChatView")),
        aera_ui::key_binding(cx, "shift-f3", FindPrev, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-left", MoveToPrevWord, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-right", MoveToNextWord, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-shift-left", SelectToPrevWord, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-shift-right", SelectToNextWord, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-home", MoveToDocStart, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-end", MoveToDocEnd, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-shift-home", SelectToDocStart, Some("ChatView")),
        gpui::KeyBinding::new("ctrl-shift-end", SelectToDocEnd, Some("ChatView")),
    ]);
}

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
    pub trigger_bounds: Option<Bounds<Pixels>>,
    pub active_option_id: Option<String>,
    pub scroll_handle: ScrollHandle,
    pub search_open: bool,
    pub selected_idx: usize,
    pub previous_focus: Option<FocusHandle>,
}

#[derive(Clone, Debug)]
pub struct PendingPermission {
    pub title: String,
    pub tool_kind: Option<String>,
    pub detail: Option<String>,
    pub options: Vec<PermissionOptionChoice>,
    pub reply: async_channel::Sender<Option<String>>,
}

pub struct QueuedPrompt {
    pub id: u64,
    pub input: Entity<PromptInput>,
    pub(crate) preview_cache: RefCell<Option<queue::QueuedPreviewCache>>,
    pub(crate) focus_subscribed: bool,
    pub(crate) subscriptions: Vec<Subscription>,
}

impl QueuedPrompt {
    pub fn parts(&self, cx: &App) -> Vec<PromptPart> {
        self.input.read(cx).parts()
    }

    pub(crate) fn has_quotes(&self, cx: &App) -> bool {
        self.preview_cache
            .borrow()
            .as_ref()
            .map_or_else(|| self.input.read(cx).has_quote_syntax(), |c| c.has_quotes)
    }
}

impl std::fmt::Debug for QueuedPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueuedPrompt")
            .field("id", &self.id)
            .field("input", &self.input)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct ConfigOptionSelected {
    pub option_id: String,
    pub value: String,
}

impl EventEmitter<ConfigOptionSelected> for ChatView {}

#[derive(Clone, Debug, PartialEq)]
pub enum AvatarSettingsChanged {
    Size(f32),
    UserPath(String),
    AgentPath { agent_id: String, path: String },
}

impl EventEmitter<AvatarSettingsChanged> for ChatView {}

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

pub use self::context_menu::{FilePathAction, FilePathActionRequested, PromptFileActionRequested};
pub(crate) use self::context_menu::{
    LinkContextMenuState, context_menu_card, context_menu_divider, context_menu_row,
    is_markdown_file_path, open_label_for_path, reveal_in_file_manager_label,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewMarkdownRequested {
    pub path: String,
}

impl EventEmitter<PreviewMarkdownRequested> for ChatView {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenFileRequested {
    pub path: String,
    pub line: Option<usize>,
}

impl EventEmitter<OpenFileRequested> for ChatView {}

impl EventEmitter<FilePathActionRequested> for ChatView {}

impl EventEmitter<OpenImageViewerRequested> for ChatView {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAttentionReason {
    TurnFinished,
    TurnFailed,
    PermissionRequested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentAttentionRequested {
    pub reason: AgentAttentionReason,
    pub sound_enabled: bool,
}

impl EventEmitter<AgentAttentionRequested> for ChatView {}

#[derive(Clone, Debug)]
pub(crate) struct CheckpointMenuState {
    pub turn_id: Option<i32>,
    pub role: AuthorRole,
    pub anchor: Point<Pixels>,
    pub selected_idx: usize,
    pub previous_focus: Option<FocusHandle>,
}

pub type RenderedRowBounds = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

pub(crate) const CHAT_LIST_OVERDRAW: Pixels = px(100.);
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

pub(crate) struct CachedListBody {
    pub(crate) marker: SharedString,
    pub(crate) base_offset: usize,
    pub(crate) plain: SharedString,
    pub(crate) highlights: SharedHighlights,
    pub(crate) links: SharedLinks,
}

pub(crate) struct CachedTextBlock {
    pub(crate) source: String,
    pub(crate) is_heading: bool,
    pub(crate) is_list_item: bool,
    pub(crate) allow_incomplete_links: bool,
    pub(crate) is_focused_quote: bool,
    pub(crate) quote_highlight: Option<std::ops::Range<usize>>,
    pub(crate) base_color: Hsla,
    pub(crate) bold_color: Hsla,
    pub(crate) plain: SharedString,
    pub(crate) highlights: SharedHighlights,
    pub(crate) links: SharedLinks,
    pub(crate) list_body: Option<Box<CachedListBody>>,
}

pub(crate) struct CachedCodeBlock {
    pub(crate) raw_text: SharedString,
    pub(crate) code_lang: String,
    pub(crate) lang_upper: SharedString,
    pub(crate) highlights: SharedHighlights,
    pub(crate) stable_bytes: usize,
    pub(crate) stable_runs_len: usize,
    pub(crate) stable_lexer_state: aera_syntax::LexerState,
}

pub(crate) struct CachedTableCell {
    pub(crate) plain: SharedString,
    pub(crate) highlights: SharedHighlights,
    pub(crate) links: SharedLinks,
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
    pub(crate) plain_text: SharedString,
}

struct CachedSlot<V> {
    last_used: Cell<u64>,
    value: V,
}

pub(crate) struct BoundedBlockCache<V> {
    entries: HashMap<u64, CachedSlot<V>>,
    clock: Cell<u64>,
}

impl<V> BoundedBlockCache<V> {
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: Cell::new(0),
        }
    }

    fn touch(&self) -> u64 {
        let next = self.clock.get().wrapping_add(1);
        self.clock.set(next);
        next
    }

    pub(crate) fn get(&self, id: u64) -> Option<&V> {
        let slot = self.entries.get(&id)?;
        slot.last_used.set(self.touch());
        Some(&slot.value)
    }

    pub(crate) fn peek(&self, id: u64) -> Option<&V> {
        self.entries.get(&id).map(|slot| &slot.value)
    }

    pub(crate) fn get_mut(&mut self, id: u64) -> Option<&mut V> {
        let tick = self.touch();
        let slot = self.entries.get_mut(&id)?;
        slot.last_used.set(tick);
        Some(&mut slot.value)
    }

    #[cfg(test)]
    pub(crate) fn contains_key(&self, id: u64) -> bool {
        self.entries.contains_key(&id)
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.clock.set(0);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn insert_bounded(&mut self, id: u64, value: V, limit: usize) {
        let limit = limit.max(1);
        if !self.entries.contains_key(&id) && self.entries.len() >= limit {
            let target = limit.saturating_sub(32).max(limit / 2).min(limit - 1);
            let drop_count = self.entries.len().saturating_sub(target);
            if drop_count > 0 {
                let mut ages: Vec<(u64, u64)> = self
                    .entries
                    .iter()
                    .map(|(&k, slot)| (slot.last_used.get(), k))
                    .collect();
                if drop_count < ages.len() {
                    ages.select_nth_unstable_by_key(drop_count - 1, |&(age, _)| age);
                }
                for &(_, k) in &ages[..drop_count.min(ages.len())] {
                    self.entries.remove(&k);
                }
            }
        }
        let tick = self.touch();
        self.entries.insert(
            id,
            CachedSlot {
                last_used: Cell::new(tick),
                value,
            },
        );
    }
}

#[derive(Debug, Default)]
pub(crate) struct TableScrollFilter {
    ongoing: OngoingScroll,
    locked_horizontal: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TableScrollEntry {
    pub(crate) handle: ScrollHandle,
    pub(crate) filter: Rc<RefCell<TableScrollFilter>>,
}

impl TableScrollEntry {
    pub(crate) fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            filter: Rc::new(RefCell::new(TableScrollFilter::default())),
        }
    }

    pub(crate) fn should_stop_scroll_propagation(
        &self,
        event: &ScrollEvent,
        line_height: Pixels,
    ) -> bool {
        if f32::from(self.handle.max_offset().x) <= 0.5 {
            return false;
        }
        let mut delta = event
            .delta
            .pixel_delta(line_height, gpui::size(line_height, line_height));
        let raw_delta = delta;
        if event.delta.precise() {
            let mut filter = self.filter.borrow_mut();
            filter.ongoing.filter(&mut delta, event.touch_phase);
            if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                let was_horizontal = filter.locked_horizontal;
                filter.locked_horizontal = false;
                was_horizontal || delta.x.abs() > delta.y.abs()
            } else {
                let stop = delta.x != px(0.)
                    || (delta.y == px(0.) && !(raw_delta.x == px(0.) && raw_delta.y == px(0.)));
                filter.locked_horizontal = stop;
                stop
            }
        } else {
            delta.x.abs() > delta.y.abs()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CachedToolHeaderKind {
    ToolGroup,
    ToolCall,
    Thought,
}

pub(crate) struct CachedToolHeader {
    pub(crate) kind: CachedToolHeaderKind,
    pub(crate) raw_len: usize,
    pub(crate) raw_prefix: Box<str>,
    pub(crate) flag: bool,
    pub(crate) elapsed_secs: Option<u32>,
    pub(crate) first_diff_path: Box<str>,
    pub(crate) file_icon_path: Option<SharedString>,
    pub(crate) diff_count: usize,
    pub(crate) added_lines: usize,
    pub(crate) deleted_lines: usize,
    pub(crate) title_color: Hsla,
    pub(crate) added_color: Hsla,
    pub(crate) deleted_color: Hsla,
    pub(crate) title_text: SharedString,
    pub(crate) title_font: Font,
    pub(crate) full_title: ShapedLine,
    pub(crate) truncated_title: Option<(Pixels, ShapedLine)>,
    pub(crate) added_shaped: Option<ShapedLine>,
    pub(crate) deleted_shaped: Option<ShapedLine>,
}

pub(crate) struct CachedEditedFileRow {
    pub(crate) filename: SharedString,
    pub(crate) directory: SharedString,
    pub(crate) added_label: Option<SharedString>,
    pub(crate) deleted_label: Option<SharedString>,
}

pub(crate) struct CachedEditedFilesCard {
    pub(crate) file_count: usize,
    pub(crate) total_additions: usize,
    pub(crate) total_deletions: usize,
    pub(crate) is_reverted: bool,
    pub(crate) fingerprint: u64,
    pub(crate) title: SharedString,
    pub(crate) total_added_label: Option<SharedString>,
    pub(crate) total_deleted_label: Option<SharedString>,
    pub(crate) rows: Vec<CachedEditedFileRow>,
}

pub(crate) struct ChatScrollState {
    pub(crate) autoscroll_active: bool,
    pub(crate) last_render_sticky: StickyAvatarState,
    pub(crate) frame_sticky: Rc<RefCell<StickyAvatarState>>,
    pub(crate) last_render_scrolled_up: bool,
    pub(crate) is_top_aligned: bool,
    pub(crate) follow_tail_on_overflow: bool,
    /// Prevents `sync_after_list_prepaint` from jumping to tail when a user expands
    /// a `ToolGroup` (`working` / `worked`) or zooms an inline image / diagram that
    /// causes a short chat to overflow.
    pub(crate) suppress_follow_tail_on_overflow: bool,
    pub(crate) pending_restore_focus: bool,
    pub(crate) pending_restore_focus_from: Vec<FocusHandle>,
    pub(crate) pending_focus_handle: Option<FocusHandle>,
    pub(crate) pending_reveal_inline_quote: Option<(u64, u64)>,
    pub(crate) pending_reveal_composer: bool,
    pub(crate) pending_reveal_caret: Option<(TextAnchor, u8)>,
    pub(crate) composer_mounted: Rc<Cell<bool>>,
    pub(crate) restore_tail_on_inline_quote_dismiss: bool,
}

pub(crate) struct ChatSelectionState {
    pub(crate) selection: Option<ChatSelection>,
    pub(crate) resolved_index_hint: Cell<Option<(u64, usize, u64, usize)>>,
    pub(crate) mode: SelectionMode,
    pub(crate) is_selecting: bool,
    pub(crate) drag_pos: Option<Point<Pixels>>,
    pub(crate) hovered_link: Option<String>,
    pub(crate) goal_x: Option<Pixels>,
    pub(crate) caret_visible: bool,
    pub(crate) caret_activity_epoch: u64,
    pub(crate) caret_last_blink_epoch: u64,
    pub(crate) caret_blink_task: Option<gpui::Task<()>>,
    pub(crate) caret_blink_window: Option<gpui::WindowId>,
    pub(crate) caret_blink_subs: Vec<Subscription>,
    pub(crate) caret_in_viewport: Cell<bool>,
    pub(crate) rendered_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    pub(crate) rendered_row_bounds: RenderedRowBounds,
    pub(crate) rendered_inline_quote_bounds: QuoteBoundsRegistry,
}

impl ChatSelectionState {
    pub(crate) fn clear(&mut self) {
        self.selection = None;
        self.resolved_index_hint.set(None);
        self.is_selecting = false;
        self.drag_pos = None;
        self.hovered_link = None;
        self.goal_x = None;
        self.caret_blink_task = None;
        self.caret_visible = true;
        self.caret_in_viewport.set(false);
    }
}

pub(crate) struct ChatAvatarState {
    pub(crate) agent_avatar: Option<Arc<Image>>,
    pub(crate) user_avatar: Option<Arc<Image>>,
    pub(crate) agent_avatar_bytes: Option<Arc<Vec<u8>>>,
    pub(crate) user_avatar_bytes: Option<Arc<Vec<u8>>>,
    pub(crate) size: f32,
    pub(crate) agent_id: String,
    pub(crate) agent_label: String,
    pub(crate) available_profiles: Vec<(String, String)>,
    pub(crate) saved_agent_paths: Arc<BTreeMap<String, PathBuf>>,
    pub(crate) popover: Option<AvatarPopoverState>,
}

pub(crate) struct ChatUiOverlays {
    pub(crate) zoom_pill: ZoomPillTimer,
    pub(crate) image_viewer: Option<Entity<ImageViewerModal>>,
    pub(crate) external_image_viewer: bool,
    pub(crate) image_viewer_sub: Option<Subscription>,
    pub(crate) toast: Option<SharedString>,
    pub(crate) toast_seq: u64,
    pub(crate) last_escape_at: Option<Instant>,
    pub(crate) fading_aura_turn: Option<i32>,
    pub(crate) fading_aura_seq: usize,
    pub(crate) config_menu: Option<ConfigMenuState>,
    pub(crate) config_menu_focus: FocusHandle,
    pub(crate) config_menu_filter: Entity<aera_ui::TextInput>,
    pub(crate) checkpoint_menu: Option<CheckpointMenuState>,
    pub(crate) checkpoint_menu_focus: FocusHandle,
    pub(crate) selection_menu: Option<Point<Pixels>>,
    pub(crate) link_menu: Option<LinkContextMenuState>,
    pub(crate) saved_config_options: BTreeMap<String, String>,
}

pub(crate) type ToolMultibufferCacheKey = (u64, usize, usize, usize);
pub(crate) const MAX_TOOL_MULTIBUFFERS: usize = 16;

pub(crate) struct ChatRenderCache {
    pub(crate) tool_multibuffers: RefCell<
        BTreeMap<
            u64,
            (
                ToolMultibufferCacheKey,
                Entity<aera_multibuffer::MultiBufferView>,
            ),
        >,
    >,
    pub(crate) tool_multibuffer_subs: RefCell<BTreeMap<u64, Vec<Subscription>>>,
    pub(crate) tool_multibuffer_last_used: RefCell<HashMap<u64, u64>>,
    pub(crate) tool_multibuffer_clock: Cell<u64>,
    pub(crate) pending_tool_mb_prune: Cell<bool>,
    pub(crate) last_pruned_tool_mb_vis: Cell<(usize, usize, usize, usize)>,
    pub(crate) last_pruned_image_state: Cell<(usize, usize, usize, usize)>,
    pub(crate) tool_mb_theme: Arc<aera_multibuffer::MultiBufferTheme>,
    pub(crate) inline_images: Rc<RefCell<BoundedInlineImageCache>>,
    pub(crate) inline_videos: RefCell<
        HashMap<
            crate::inline_video::InlineVideoSlotKey,
            (
                PathBuf,
                Entity<crate::inline_video::InlineVideoView>,
                Subscription,
            ),
        >,
    >,
    pub(crate) failed_inline_videos:
        RefCell<HashSet<(crate::inline_video::InlineVideoSlotKey, PathBuf)>>,
    pub(crate) markdown_images: RefCell<crate::blocks_ui::MarkdownImageCache>,
    pub(crate) text: RefCell<BoundedBlockCache<CachedTextBlock>>,
    pub(crate) code: RefCell<BoundedBlockCache<CachedCodeBlock>>,
    pub(crate) table: RefCell<BoundedBlockCache<Rc<CachedTableBlock>>>,
    pub(crate) session_messages:
        RefCell<BoundedBlockCache<Rc<crate::blocks_ui::CachedSessionMessage>>>,
    pub(crate) table_scrolls: RefCell<HashMap<u64, TableScrollEntry>>,
    pub(crate) mermaid: RefCell<aera_mermaid::MermaidCache>,
    pub(crate) mermaid_states: RefCell<HashMap<u64, crate::blocks_ui::MermaidBlockViewState>>,
    pub(crate) mermaid_theme: Arc<aera_mermaid::MermaidTheme>,
    pub(crate) mermaid_theme_fingerprint: u64,
    pub(crate) pending_mermaid_retain: Cell<bool>,
    pub(crate) tool_headers: Rc<RefCell<BoundedBlockCache<CachedToolHeader>>>,
    pub(crate) badge_labels: Rc<RefCell<Vec<(ToolBadge, Hsla, ShapedLine)>>>,
    pub(crate) edited_files: RefCell<BoundedBlockCache<CachedEditedFilesCard>>,
    pub(crate) pressed_tool_row: Rc<Cell<Option<(u64, bool)>>>,
    pub(crate) hovered_tool_row: Cell<Option<u64>>,
    pub(crate) hovered_review_item: Cell<Option<u64>>,
    pub(crate) shaped_texts: Rc<RefCell<ShapedTextCache>>,
    pub(crate) row_cache: ChatRowCache,
    pub(crate) empty_highlights: SharedHighlights,
    pub(crate) empty_links: SharedLinks,
}

impl ChatRenderCache {
    pub(crate) fn intern_highlights(&self, highlights: Vec<HighlightRun>) -> SharedHighlights {
        if highlights.is_empty() {
            Rc::clone(&self.empty_highlights)
        } else {
            Rc::from(highlights)
        }
    }

    pub(crate) fn intern_links(&self, links: Vec<MarkdownLink>) -> SharedLinks {
        if links.is_empty() {
            Rc::clone(&self.empty_links)
        } else {
            Rc::from(links)
        }
    }

    pub(crate) fn clear_for_session_reset(&self, cx: &mut App) {
        self.tool_multibuffers.borrow_mut().clear();
        self.tool_multibuffer_subs.borrow_mut().clear();
        self.tool_multibuffer_last_used.borrow_mut().clear();
        self.tool_multibuffer_clock.set(0);
        self.pending_tool_mb_prune.set(false);
        self.last_pruned_tool_mb_vis.set((0, 0, 0, 0));
        self.last_pruned_image_state.set((0, 0, 0, 0));
        self.text.borrow_mut().clear();
        self.code.borrow_mut().clear();
        self.table.borrow_mut().clear();
        self.session_messages.borrow_mut().clear();
        self.table_scrolls.borrow_mut().clear();
        self.mermaid.borrow_mut().clear(cx);
        self.inline_images.borrow_mut().clear(Some(cx));
        self.inline_videos.borrow_mut().clear();
        self.failed_inline_videos.borrow_mut().clear();
        self.markdown_images.borrow_mut().clear();
        self.mermaid_states.borrow_mut().clear();
        self.pending_mermaid_retain.set(false);
        self.tool_headers.borrow_mut().clear();
        self.edited_files.borrow_mut().clear();
        self.pressed_tool_row.set(None);
        self.hovered_tool_row.set(None);
        self.hovered_review_item.set(None);
        self.shaped_texts.borrow_mut().clear();
        self.row_cache.clear();
    }
}

pub(crate) struct ChatTurnDiffState {
    pub(crate) working_dir: Option<PathBuf>,
    pub(crate) watched_root: Option<PathBuf>,
    pub(crate) external_watcher_active: bool,
    pub(crate) saw_fs_change_in_turn: bool,
    pub(crate) backend: Option<Arc<dyn TurnDiffBackend>>,
    pub(crate) file_icon_renderer: Option<RenderFileIconFn>,
    pub(crate) file_icon_painter: Option<aera_multibuffer::PaintFileIconFn>,
    pub(crate) active_snapshot: Option<(i32, PathBuf, TurnDiffSnapshot)>,
    pub(crate) live_in_flight: bool,
    pub(crate) live_pending: bool,
    pub(crate) finalizing: bool,
    pub(crate) generation: u64,
    pub(crate) reverting_item_ids: HashSet<u64>,
    pub(crate) restoring_checkpoint_turns: HashSet<i32>,
    pub(crate) turn_diff_task: Option<gpui::Task<()>>,
    pub(crate) live_diff_task: Option<gpui::Task<()>>,
}

impl ChatTurnDiffState {
    pub(crate) fn refresh_external_watcher_active(&mut self) {
        self.external_watcher_active = match (&self.watched_root, &self.working_dir) {
            (Some(watched), Some(dir)) => {
                if dir.starts_with(watched) {
                    true
                } else if let (Ok(cw), Ok(cd)) = (watched.canonicalize(), dir.canonicalize()) {
                    cd.starts_with(&cw)
                } else {
                    false
                }
            }
            _ => false,
        };
    }

    pub(crate) fn reset(&mut self) {
        self.turn_diff_task = None;
        self.live_diff_task = None;
        self.active_snapshot = None;
        self.live_in_flight = false;
        self.live_pending = false;
        self.saw_fs_change_in_turn = false;
        self.finalizing = false;
        self.reverting_item_ids.clear();
        self.restoring_checkpoint_turns.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AcpAuthState {
    pub(crate) agent_name: Option<String>,
    pub(crate) methods: Vec<AcpAuthMethod>,
    pub(crate) is_authenticating: bool,
    pub(crate) auth_url: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) pending_method_id: Option<String>,
}

pub(crate) struct PendingConcurrentPrompt {
    pub(crate) parts: Vec<PromptPart>,
    pub(crate) user_turn_id: Option<i32>,
    pub(crate) agent_turn_id: i32,
    pub(crate) prev_turn_id: Option<i32>,
    pub(crate) prev_cursors: Option<crate::model::StreamingCursorSnapshot>,
    pub(crate) prev_turn_diff_snapshot: Option<(i32, PathBuf, TurnDiffSnapshot)>,
    pub(crate) prev_saw_fs_change: bool,
}

#[derive(Default)]
pub(crate) struct AcpRuntimeState {
    pub(crate) cmd_tx: Option<async_channel::Sender<AcpCommand>>,
    pub(crate) launch_config: Option<AcpLaunchConfig>,
    pub(crate) auth: Option<AcpAuthState>,
    pub(crate) disconnect_error: Option<String>,
    pub(crate) is_acp: bool,
    pub(crate) is_connecting: bool,
    pub(crate) supports_embedded_context: bool,
    pub(crate) connecting_tick: u8,
    pub(crate) last_seq: u64,
    pub(crate) reconnecting_attempt: Option<u8>,
    pub(crate) pending_replay_clear: bool,
    pub(crate) awaiting_attach_replay: bool,
    pub(crate) replay_buffer: Vec<agent_client_protocol::v1::schema::SessionNotification>,
    pub(crate) replay_task: Option<gpui::Task<()>>,
    pub(crate) replay_deferred: Vec<AcpEvent>,
    pub(crate) active_prompt_task: Option<gpui::Task<()>>,
    pub(crate) pending_concurrent_prompt: Option<PendingConcurrentPrompt>,
    #[cfg(debug_assertions)]
    pub(crate) mock_stream_task: Option<gpui::Task<()>>,
    pub(crate) cancel_cleanup_seq: u64,
    pub(crate) cancel_cleanup_task: Option<gpui::Task<()>>,
    pub(crate) tasks: Vec<gpui::Task<()>>,
}

impl AcpRuntimeState {
    pub(crate) fn is_auth_required(&self) -> bool {
        self.auth.is_some()
    }

    pub(crate) fn is_authenticating(&self) -> bool {
        self.auth.as_ref().is_some_and(|a| a.is_authenticating)
    }

    pub(crate) fn is_disconnected(&self) -> bool {
        self.is_acp
            && self.cmd_tx.is_none()
            && !self.is_connecting
            && !self.is_auth_required()
            && self.launch_config.is_some()
    }
}

pub(crate) const MAX_SESSION_NOTICES: usize = 16;

pub(crate) struct ComposerQueueState {
    pub(crate) pending_permission: Option<PendingPermission>,
    pub(crate) permission_focus_handle: FocusHandle,
    pub(crate) permission_selected_idx: Option<usize>,
    pub(crate) pending_elicitation: Option<PendingElicitation>,
    pub(crate) session_notices: Vec<crate::model::SessionNoticeEntry>,
    pub(crate) next_notice_id: u64,
    pub(crate) queued_prompts: Vec<QueuedPrompt>,
    pub(crate) next_queued_id: u64,
    pub(crate) queue_revision: u64,
    pub(crate) dispatch_on_connect: bool,
    pub(crate) inline_quote_drafts: Vec<InlineQuoteDraft>,
    pub(crate) next_inline_quote_id: u64,
}

pub(crate) struct ChatViewInit {
    pub(crate) model: ChatSessionModel,
    pub(crate) list_alignment: ListAlignment,
    pub(crate) placeholder: &'static str,
    pub(crate) show_titlebar: bool,
    pub(crate) working_dir: Option<PathBuf>,
    pub(crate) acp: AcpRuntimeState,
}

#[derive(Default)]
pub(crate) struct ToolBlobState {
    pub(crate) loader: Option<crate::agent_panel::LoadToolBlobFn>,
    pub(crate) in_flight: HashMap<u64, gpui::Task<()>>,
    pub(crate) pending_review: HashSet<u64>,
    pub(crate) pending_prepared: Vec<crate::model::PreparedToolBlob>,
    pub(crate) pending_prepared_gen: u64,
}

pub struct ChatView {
    pub model: ChatSessionModel,
    pub list_state: ChatListState,
    pub focus_handle: FocusHandle,
    pub input_state: Entity<PromptInput>,
    pub search: ChatSearchState,
    pub theme: ChatTheme,
    pub layout_widths: ChatLayoutWidths,
    pub smooth_scroll_enabled: bool,
    pub(crate) is_remote_session: bool,
    pub notifications_enabled: bool,
    show_titlebar: bool,
    pub(crate) scroll: ChatScrollState,
    pub(crate) selection_state: ChatSelectionState,
    pub(crate) avatars: ChatAvatarState,
    pub(crate) overlays: ChatUiOverlays,
    pub(crate) render_cache: ChatRenderCache,
    pub(crate) turn_diff: ChatTurnDiffState,
    pub(crate) tool_blobs: ToolBlobState,
    pub(crate) acp: AcpRuntimeState,
    pub(crate) queue: ComposerQueueState,
    pub(crate) subagent_role: Option<SubagentRoleState>,
    pub(crate) subagents: subagents::SubagentHostState,
    #[cfg(test)]
    pub(crate) render_count: Cell<usize>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ChatView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatView")
            .field("agent_id", &self.avatars.agent_id)
            .field("agent_label", &self.avatars.agent_label)
            .field("items", &self.model.items.len())
            .field("is_streaming", &self.model.is_streaming)
            .field("queued_prompts", &self.queue.queued_prompts.len())
            .finish_non_exhaustive()
    }
}

pub(super) fn tool_multibuffer_theme(chat_theme: &ChatTheme) -> aera_multibuffer::MultiBufferTheme {
    let mut theme = (*chat_theme.syntax).clone();
    theme.bg_editor = chat_theme.bg.into();
    theme.bg_file_header = chat_theme.control.into();
    theme.bg_hunk_header = chat_theme.surface.into();
    theme.border = chat_theme.border.into();
    theme
}

mod acp;
mod auth;
mod context_menu;
mod elicitation_ui;
mod inline_quotes;
pub(crate) mod popovers;
pub(crate) mod queue;
mod row_cache;
mod subagents;
pub(crate) use row_cache::ChatRowCache;
pub use subagents::{SubagentNavigateRequested, SubagentRoleState};
mod scroll;
mod search;
mod tracking;
mod turn_diff_ui;

#[cfg(test)]
pub(crate) use queue::{primary_allow_option_index, should_stack_permission_options};

use elicitation_ui::PendingElicitation;

impl ChatView {
    pub fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        self.notifications_enabled = !self.notifications_enabled;
        self.propagate_notifications_to_subagents(self.notifications_enabled, cx);
        cx.notify();
    }

    pub fn can_send(&self, cx: &App) -> bool {
        !self.model.is_streaming
            && !self.turn_diff.finalizing
            && !self.acp.is_auth_required()
            && (!self.acp.is_acp || self.acp.cmd_tx.is_some() || self.acp.launch_config.is_some())
            && (self.input_state.read(cx).has_sendable_content()
                || self.has_sendable_inline_quotes(cx))
    }

    fn sync_input_placeholder(&self, cx: &mut Context<Self>) {
        let placeholder = if self.acp.is_auth_required() {
            "Sign in to continue…"
        } else if self.acp.is_disconnected() {
            "Agent disconnected — send a message to reconnect…"
        } else {
            "Ask anything…"
        };
        self.input_state.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
        });
    }
    pub fn session_notices(&self) -> &[crate::model::SessionNoticeEntry] {
        &self.queue.session_notices
    }

    pub fn push_session_notice(
        &mut self,
        notice: &agent_client_protocol::v1::schema::Notice,
        cx: &mut Context<Self>,
    ) {
        let title = notice.title.trim();
        if title.is_empty() {
            return;
        }
        let description = notice
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let id = self.queue.next_notice_id;
        self.queue.next_notice_id = self.queue.next_notice_id.wrapping_add(1).max(1);
        if self.queue.session_notices.len() >= MAX_SESSION_NOTICES {
            self.queue.session_notices.remove(0);
        }
        self.queue
            .session_notices
            .push(crate::model::SessionNoticeEntry {
                id,
                severity: crate::model::SessionNoticeSeverity::from_acp(&notice.severity),
                title: title.to_string(),
                description,
            });
        self.remeasure_composer_row();
        cx.notify();
    }

    pub fn dismiss_session_notice(&mut self, notice_id: u64, cx: &mut Context<Self>) {
        let prev_len = self.queue.session_notices.len();
        self.queue.session_notices.retain(|n| n.id != notice_id);
        if self.queue.session_notices.len() != prev_len {
            self.remeasure_composer_row();
            cx.notify();
        }
    }

    pub(crate) fn clear_session_notices(&mut self) {
        self.queue.session_notices.clear();
    }

    pub fn input_focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.input_state.focus_handle(cx)
    }

    /// Focuses the prompt input and opens the native OS file/directory picker to attach files.
    pub fn prompt_attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_subagent() {
            return;
        }
        let focus = self.input_state.focus_handle(cx);
        window.focus(&focus, cx);
        self.input_state.update(cx, |input, cx| {
            input.prompt_for_files(window, cx);
        });
    }

    pub fn with_titlebar(mut self, show: bool) -> Self {
        self.show_titlebar = show;
        self
    }

    pub fn with_working_dir(mut self, cwd: Option<PathBuf>) -> Self {
        self.turn_diff.working_dir = cwd;
        self.turn_diff.refresh_external_watcher_active();
        self
    }

    pub fn with_watched_root(mut self, root: Option<PathBuf>) -> Self {
        self.turn_diff.watched_root = root;
        self.turn_diff.refresh_external_watcher_active();
        self
    }

    pub fn set_watched_root(&mut self, root: Option<PathBuf>, _cx: &mut Context<Self>) {
        self.turn_diff.watched_root = root;
        self.turn_diff.refresh_external_watcher_active();
    }

    pub fn notify_working_tree_changed(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_streaming || !self.turn_diff.external_watcher_active {
            return;
        }
        self.turn_diff.saw_fs_change_in_turn = true;
        self.schedule_live_turn_diff(cx);
    }

    pub fn draft_revision(&self, cx: &App) -> (u64, u64, u64) {
        let (content_rev, zoom_rev) = self.input_state.read(cx).draft_revision();
        let mut queue_rev = self.queue.queue_revision;
        for queued in &self.queue.queued_prompts {
            let (q_content_rev, q_zoom_rev) = queued.input.read(cx).draft_revision();
            queue_rev = queue_rev
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .wrapping_add(queued.id)
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .wrapping_add(q_content_rev)
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .wrapping_add(q_zoom_rev);
        }
        if !self.queue.queued_prompts.is_empty() && queue_rev == 0 {
            queue_rev = 1;
        }
        (content_rev, zoom_rev, queue_rev)
    }

    pub fn has_composer_draft(&self, cx: &App) -> bool {
        self.input_state.read(cx).has_draft_content()
            || self
                .queue
                .queued_prompts
                .iter()
                .any(|q| q.input.read(cx).has_draft_content())
    }

    pub fn to_persisted_session(&self, cx: &App) -> crate::model::PersistedChatSession {
        let mut session = self.to_persisted_session_with_subagents(cx);
        session.composer_draft = self.input_state.read(cx).to_persisted_draft();
        session.queued_prompts = self
            .queue
            .queued_prompts
            .iter()
            .filter_map(|q| q.input.read(cx).to_persisted_draft())
            .collect();
        session
    }

    pub fn with_restored_items(
        mut self,
        session_id: &str,
        items_json: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        self.model.session_id =
            agent_client_protocol::v1::schema::SessionId::new(session_id.to_string());
        let restored = self.model.restore_session(items_json);
        self.apply_restored_parts(restored, cx)
    }

    /// Restores a session directly from a structured [`crate::model::PersistedChatSession`]
    /// (with pre-hydrated `Arc<gpui::Image>` blobs), bypassing base64/JSON round-tripping.
    pub fn with_restored_session(
        mut self,
        session_id: &str,
        session: crate::model::PersistedChatSession,
        cx: &mut Context<Self>,
    ) -> Self {
        self.model.session_id =
            agent_client_protocol::v1::schema::SessionId::new(session_id.to_string());
        let restored = self.model.restore_persisted_session(session);
        self.apply_restored_parts(restored, cx)
    }

    fn apply_restored_parts(
        mut self,
        restored: crate::model::RestoredSessionParts,
        cx: &mut Context<Self>,
    ) -> Self {
        self.apply_ops(vec![restored.list_op]);
        if !self.model.items.is_empty() {
            let total = self.model.items.len() + 1;
            self.list_state = ChatListState::new(total, ListAlignment::Bottom, CHAT_LIST_OVERDRAW)
                .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);
            self.list_state
                .set_smooth_scroll_enabled(self.smooth_scroll_enabled);
            self.scroll.is_top_aligned = false;
        }
        let mut restored_composer = false;
        if let Some(draft) = restored.composer_draft {
            self.input_state.update(cx, |input, cx| {
                input.restore_persisted_draft(&draft, cx);
            });
            restored_composer = true;
        }
        if !restored.queued_prompts.is_empty() {
            self.restore_persisted_queued_prompts(&restored.queued_prompts, cx);
            restored_composer = true;
        }
        if restored_composer {
            self.remeasure_composer_row();
        }
        if !restored.subagents.is_empty() {
            self.restore_persisted_subagents(restored.subagents, cx);
        }
        self
    }

    pub(crate) fn with_preloaded_avatars(
        mut self,
        user_avatar: Option<(Arc<Image>, Arc<Vec<u8>>)>,
        agent_avatar: Option<(Arc<Image>, Arc<Vec<u8>>)>,
    ) -> Self {
        if let Some((img, bytes)) = user_avatar {
            self.avatars.user_avatar = Some(img);
            self.avatars.user_avatar_bytes = Some(bytes);
        }
        if let Some((img, bytes)) = agent_avatar {
            self.avatars.agent_avatar = Some(img);
            self.avatars.agent_avatar_bytes = Some(bytes);
        }
        self
    }

    #[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
    pub fn with_avatar_settings(
        mut self,
        agent_id: String,
        agent_label: String,
        available_agent_profiles: Vec<(String, String)>,
        saved_user_path: Option<PathBuf>,
        saved_agent_avatar_paths: impl Into<Arc<BTreeMap<String, PathBuf>>>,
        avatar_size: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Self {
        let saved_agent_avatar_paths = saved_agent_avatar_paths.into();
        self.avatars.agent_id.clone_from(&agent_id);
        self.avatars.agent_label = agent_label;
        self.avatars.available_profiles = available_agent_profiles;
        self.avatars.saved_agent_paths = Arc::clone(&saved_agent_avatar_paths);
        if let Some(size) = avatar_size {
            self.avatars.size = size.clamp(MIN_AVATAR_SIZE, MAX_AVATAR_SIZE);
        }
        self.sync_composer_top_padding(cx);
        if self.avatars.user_avatar.is_none()
            && let Some(path) = saved_user_path
        {
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move { load_avatar_pair(&path) })
                    .await;
                if let Some((img, bytes)) = loaded {
                    let _ = this.update(cx, |view, cx| {
                        if view.avatars.user_avatar.is_none() {
                            view.avatars.user_avatar = Some(img);
                            view.avatars.user_avatar_bytes = Some(bytes);
                            view.propagate_avatars_to_subagents(cx);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        if self.avatars.agent_avatar.is_none()
            && let Some(path) =
                resolve_agent_avatar_path(&saved_agent_avatar_paths, &agent_id).cloned()
        {
            let expected = path.clone();
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move { load_avatar_pair(&path) })
                    .await;
                if let Some((img, bytes)) = loaded {
                    let _ = this.update(cx, |view, cx| {
                        if view.avatars.agent_avatar.is_none()
                            && resolve_agent_avatar_path(
                                &view.avatars.saved_agent_paths,
                                &view.avatars.agent_id,
                            )
                            .map(PathBuf::as_path)
                                == Some(expected.as_path())
                        {
                            view.avatars.agent_avatar = Some(img);
                            view.avatars.agent_avatar_bytes = Some(bytes);
                            view.propagate_avatars_to_subagents(cx);
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        self
    }

    pub fn with_file_icon_providers(
        mut self,
        renderer: Option<RenderFileIconFn>,
        painter: Option<aera_multibuffer::PaintFileIconFn>,
    ) -> Self {
        self.turn_diff.file_icon_renderer = renderer;
        self.turn_diff.file_icon_painter = painter;
        self
    }

    pub fn set_file_icon_providers(
        &mut self,
        renderer: Option<RenderFileIconFn>,
        painter: Option<aera_multibuffer::PaintFileIconFn>,
        cx: &mut Context<Self>,
    ) {
        for (_, mb_view) in self.render_cache.tool_multibuffers.borrow().values() {
            let p = painter.clone();
            mb_view.update(cx, |view, cx| view.set_file_icon_painter(p, cx));
        }
        self.turn_diff.file_icon_renderer = renderer;
        self.turn_diff.file_icon_painter = painter;
        self.propagate_file_icons_to_subagents(
            self.turn_diff.file_icon_renderer.as_ref(),
            self.turn_diff.file_icon_painter.as_ref(),
            cx,
        );
        self.render_cache.row_cache.bump_style_epoch();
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
        self.propagate_layout_widths_to_subagents(normalized, cx);
        self.render_cache.row_cache.bump_style_epoch();
        self.list_state
            .remeasure_items(0..self.list_state.item_count());
        cx.notify();
    }

    pub fn with_smooth_scroll(mut self, enabled: bool) -> Self {
        self.smooth_scroll_enabled = enabled;
        self.list_state.set_smooth_scroll_enabled(enabled);
        self
    }

    pub fn with_remote_session(mut self, is_remote: bool) -> Self {
        self.is_remote_session = is_remote;
        self
    }

    pub fn set_smooth_scroll(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.smooth_scroll_enabled == enabled
            && self.list_state.smooth_scroll_enabled() == enabled
        {
            return;
        }
        self.smooth_scroll_enabled = enabled;
        self.list_state.set_smooth_scroll_enabled(enabled);
        self.propagate_smooth_scroll_to_subagents(enabled, cx);
        cx.notify();
    }

    pub fn with_external_image_viewer(mut self, external: bool) -> Self {
        self.overlays.external_image_viewer = external;
        self
    }

    pub fn set_external_image_viewer(&mut self, external: bool, cx: &mut Context<Self>) {
        if self.overlays.external_image_viewer == external {
            return;
        }
        self.overlays.external_image_viewer = external;
        self.propagate_external_image_viewer_to_subagents(external, cx);
        if external {
            self.overlays.image_viewer = None;
            self.overlays.image_viewer_sub = None;
            cx.notify();
        }
    }

    pub fn dismiss_popovers(&mut self, cx: &mut Context<Self>) {
        self.dismiss_config_menu(cx);
        let mut changed = false;
        if self.overlays.checkpoint_menu.take().is_some() {
            if self.scroll.pending_focus_handle.as_ref()
                == Some(&self.overlays.checkpoint_menu_focus)
            {
                self.scroll.pending_focus_handle = None;
            }
            changed = true;
        }
        changed |= self.overlays.selection_menu.take().is_some();
        changed |= self.overlays.link_menu.take().is_some();
        changed |= self.avatars.popover.take().is_some();
        if changed {
            cx.notify();
        }
        for child in self.subagents.views.values() {
            child.update(cx, Self::dismiss_popovers);
        }
    }

    pub fn open_image_viewer(
        &mut self,
        req: OpenImageViewerRequested,
        _window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(req.clone());
        self.clear_hover_state();
        if self.overlays.external_image_viewer {
            return;
        }
        let viewer = cx.new(|cx| ImageViewerModal::new(req, self.theme.clone(), cx));
        let sub = cx.subscribe(&viewer, |this, _, _: &ImageViewerClosed, cx| {
            this.overlays.image_viewer = None;
            this.overlays.image_viewer_sub = None;
            cx.notify();
        });
        self.overlays.image_viewer = Some(viewer);
        self.overlays.image_viewer_sub = Some(sub);
        cx.notify();
    }

    pub(crate) fn open_chat_image_viewer(
        &mut self,
        item_id: u64,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let mut items = Vec::new();
        let mut current_index = None;
        for item in &self.model.items {
            let Some(img_blk) = item.as_image() else {
                continue;
            };
            let Some(image) = &img_blk.image else {
                continue;
            };
            if item.id == item_id {
                current_index = Some(items.len());
            }
            let (width, height) = img_blk.size.unwrap_or((0, 0));
            let title = img_blk.display_title(item.author);
            items.push(ImageViewerItem {
                image: image.clone(),
                width,
                height,
                title: Some(title),
                source_path: None,
            });
        }
        if let Some(req) = OpenImageViewerRequested::gallery(items, current_index.unwrap_or(0)) {
            self.open_image_viewer(req, window, cx);
        }
    }

    pub(crate) fn open_prompt_image_viewer(
        &mut self,
        ev: &OpenImageRequested,
        cx: &mut Context<Self>,
    ) {
        let req = OpenImageViewerRequested::gallery(ev.items.clone(), ev.current_index)
            .unwrap_or_else(|| {
                OpenImageViewerRequested::single(
                    ev.image.clone(),
                    ev.width,
                    ev.height,
                    ev.label.clone(),
                )
            });
        self.open_image_viewer(req, None, cx);
    }

    pub fn close_image_viewer(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(viewer) = self.overlays.image_viewer.take() else {
            return;
        };
        self.overlays.image_viewer_sub = None;
        if let Some(win) = window {
            let prev = viewer.update(cx, |v, _| v.previous_focus.take());
            if let Some(prev) = prev {
                win.focus(&prev, cx);
            }
        }
        cx.notify();
    }

    pub fn inline_image_zoom(&self, item_id: u64) -> f32 {
        self.model
            .items
            .iter()
            .rfind(|b| b.id == item_id && b.kind() == BlockKind::Image)
            .and_then(|b| b.as_image())
            .and_then(|img| img.zoom)
            .and_then(crate::inline_image::persisted_inline_zoom)
            .unwrap_or(1.0)
    }

    pub fn inline_image_zoom_pill_visible(&self, item_id: u64) -> bool {
        self.overlays.zoom_pill.is_visible(item_id)
    }

    /// Returns the rendered avatar diameter in logical pixels, scaled by the active UI zoom.
    #[inline]
    pub(crate) fn effective_avatar_size(&self) -> f32 {
        let base = if self.avatars.size.is_finite() {
            self.avatars.size.clamp(
                crate::avatar_settings::MIN_AVATAR_SIZE,
                crate::avatar_settings::MAX_AVATAR_SIZE,
            )
        } else {
            crate::avatar_settings::DEFAULT_AVATAR_SIZE
        };
        (base * self.theme.zoom()).round()
    }

    pub(crate) fn inline_image_avail_width(&self) -> Option<f32> {
        let vp_w: f32 = self.list_state.viewport_bounds().size.width.into();
        let row_avail =
            (vp_w > 1.0).then(|| (vp_w - (self.effective_avatar_size() + 62.0)).max(120.0));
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
        let Some(ix) = self
            .model
            .items
            .iter()
            .rposition(|b| b.id == item_id && b.kind() == BlockKind::Image)
        else {
            return;
        };
        let Some(img) = self.model.items[ix].as_image() else {
            return;
        };
        if img.image.is_none() {
            return;
        }
        let (nat_w, nat_h) = img.size.unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
        let cur = img
            .zoom
            .and_then(crate::inline_image::persisted_inline_zoom)
            .unwrap_or(1.0);
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let avail_w = self.inline_image_avail_width();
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
        if let Some(img_mut) = self.model.items[ix].as_image_mut() {
            img_mut.zoom = crate::inline_image::persisted_inline_zoom(next);
            self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
        }
        self.scroll.suppress_follow_tail_on_overflow = true;
        self.scroll.follow_tail_on_overflow = false;
        self.apply_ops(vec![ListOp::Remeasure(ix..ix + 1)]);
        self.overlays
            .zoom_pill
            .flash(item_id, cx, |v| &mut v.overlays.zoom_pill);
        cx.notify();
    }

    pub fn reset_inline_image_zoom(&mut self, item_id: u64, cx: &mut Context<Self>) {
        let mut removed_zoom = false;
        if let Some(ix) = self
            .model
            .items
            .iter()
            .rposition(|b| b.id == item_id && b.kind() == BlockKind::Image)
            && let Some(img) = self.model.items[ix].as_image_mut()
            && img.zoom.take().is_some()
        {
            removed_zoom = true;
            self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
            self.scroll.suppress_follow_tail_on_overflow = true;
            self.scroll.follow_tail_on_overflow = false;
            self.apply_ops(vec![ListOp::Remeasure(ix..ix + 1)]);
        }
        let removed_timer = self.overlays.zoom_pill.clear_for(item_id);
        if removed_zoom || removed_timer {
            cx.notify();
        }
    }

    pub fn zoom_inline_video_by(
        &mut self,
        item_id: u64,
        file_ix: usize,
        factor: f32,
        snap_threshold: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self
            .model
            .items
            .iter()
            .rposition(|b| b.id == item_id && b.kind() == BlockKind::Files)
        else {
            return;
        };
        let Some(file) = self.model.items[ix]
            .as_files()
            .and_then(|f| f.files.get(file_ix))
        else {
            return;
        };
        let cur = file
            .zoom
            .and_then(crate::inline_image::persisted_inline_zoom)
            .unwrap_or(1.0);
        let key = crate::inline_video::InlineVideoSlotKey::Sent { item_id, file_ix };
        let (nat_w, nat_h) = self
            .render_cache
            .inline_videos
            .borrow()
            .get(&key)
            .map_or(INLINE_IMAGE_FALLBACK_SIZE, |(_, ent, _)| {
                ent.read(cx).natural_size()
            });
        let (base_w, base_h) = fit_inline_image_size(nat_w, nat_h);
        let avail_w = self.inline_image_avail_width();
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
        if let Some(file_mut) = self.model.items[ix]
            .as_files_mut()
            .and_then(|f| f.files.get_mut(file_ix))
        {
            file_mut.zoom = crate::inline_image::persisted_inline_zoom(next);
            self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
        }
        let pill_key = item_id.wrapping_mul(1024).wrapping_add(file_ix as u64);
        self.scroll.suppress_follow_tail_on_overflow = true;
        self.scroll.follow_tail_on_overflow = false;
        self.render_cache.row_cache.remove(item_id);
        self.apply_ops(vec![ListOp::Remeasure(ix..ix + 1)]);
        self.overlays
            .zoom_pill
            .flash(pill_key, cx, |v| &mut v.overlays.zoom_pill);
        cx.notify();
    }

    pub fn reset_inline_video_zoom(
        &mut self,
        item_id: u64,
        file_ix: usize,
        cx: &mut Context<Self>,
    ) {
        let mut removed_zoom = false;
        if let Some(ix) = self
            .model
            .items
            .iter()
            .rposition(|b| b.id == item_id && b.kind() == BlockKind::Files)
            && let Some(file) = self.model.items[ix]
                .as_files_mut()
                .and_then(|f| f.files.get_mut(file_ix))
            && file.zoom.take().is_some()
        {
            removed_zoom = true;
            self.model.metadata_revision = self.model.metadata_revision.wrapping_add(1);
            self.scroll.suppress_follow_tail_on_overflow = true;
            self.scroll.follow_tail_on_overflow = false;
            self.render_cache.row_cache.remove(item_id);
            self.apply_ops(vec![ListOp::Remeasure(ix..ix + 1)]);
        }
        let pill_key = item_id.wrapping_mul(1024).wrapping_add(file_ix as u64);
        let removed_timer = self.overlays.zoom_pill.clear_for(pill_key);
        if removed_zoom || removed_timer {
            cx.notify();
        }
    }

    pub fn acp_last_seq(&self) -> u64 {
        self.acp.last_seq
    }

    pub fn acp_reconnecting_attempt(&self) -> Option<u8> {
        self.acp.reconnecting_attempt
    }

    pub fn has_pending_permission(&self) -> bool {
        self.queue.pending_permission.is_some() || self.queue.pending_elicitation.is_some()
    }

    pub fn with_tool_blob_loader(
        mut self,
        loader: Option<crate::agent_panel::LoadToolBlobFn>,
    ) -> Self {
        self.tool_blobs.loader = loader;
        self
    }

    pub fn set_tool_blob_loader(
        &mut self,
        loader: Option<crate::agent_panel::LoadToolBlobFn>,
        cx: &mut Context<Self>,
    ) {
        self.tool_blobs.loader = loader;
        self.propagate_tool_blob_loader_to_subagents(self.tool_blobs.loader.as_ref(), cx);
        self.rehydrate_expanded_offloaded_tools(cx);
    }

    pub fn rehydrate_expanded_offloaded_tools(&mut self, cx: &mut Context<Self>) {
        if self.tool_blobs.loader.is_none() {
            return;
        }
        for (item_id, hash) in self.model.expanded_offloaded_tool_calls() {
            self.ensure_tool_blob_loaded(item_id, hash, false, cx);
        }
    }

    pub(crate) fn evict_tool_multibuffers(&mut self, item_ids: &[u64]) {
        if item_ids.is_empty() {
            return;
        }
        let mut cache = self.render_cache.tool_multibuffers.borrow_mut();
        let mut subs = self.render_cache.tool_multibuffer_subs.borrow_mut();
        let mut last_used = self.render_cache.tool_multibuffer_last_used.borrow_mut();
        for id in item_ids {
            let had_mb = cache.remove(id).is_some();
            subs.remove(id);
            last_used.remove(id);
            if had_mb {
                self.render_cache.row_cache.remove(*id);
            }
        }
    }

    pub(crate) fn ensure_tool_blob_loaded(
        &mut self,
        item_id: u64,
        hash: String,
        trigger_review: bool,
        cx: &mut Context<Self>,
    ) {
        if trigger_review {
            self.tool_blobs.pending_review.insert(item_id);
        }
        if self.tool_blobs.in_flight.contains_key(&item_id) {
            return;
        }
        let Some(loader) = self.tool_blobs.loader.clone() else {
            self.tool_blobs.pending_review.remove(&item_id);
            if let Some(item) = self.model.items.iter_mut().find(|b| b.id == item_id) {
                item.expanded = false;
            }
            if trigger_review {
                self.show_toast("Diff payload is no longer available", cx);
            }
            return;
        };
        let expected_hash = hash.clone();
        let task = cx.spawn(async move |this, cx| {
            let raw = cx
                .background_executor()
                .spawn(async move { loader(&hash) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.tool_blobs.in_flight.remove(&item_id);
                let want_review = view.tool_blobs.pending_review.remove(&item_id);
                let parsed = raw.as_deref().and_then(|json| {
                    serde_json::from_str::<crate::model::OffloadedToolBody>(json).ok()
                });
                let Some(body) = parsed else {
                    if let Some(item) = view.model.items.iter_mut().find(|b| b.id == item_id) {
                        item.expanded = false;
                    }
                    if want_review {
                        view.show_toast("Diff payload is no longer available", cx);
                    }
                    cx.notify();
                    return;
                };
                let Some((top_level_pos, turn_id, expanded, tool)) =
                    view.model.find_tool_call_mut_by_id(item_id)
                else {
                    return;
                };
                if tool.body_blob.as_deref() != Some(expected_hash.as_str()) {
                    return;
                }
                let keep_in_ram = top_level_pos.is_some() && expanded;
                let review_diffs = if keep_in_ram {
                    tool.apply_offloaded_body(body);
                    want_review.then(|| tool.diffs.clone())
                } else if want_review {
                    let mut diffs = body.diffs;
                    for diff in &mut diffs {
                        diff.backfill_line_counts();
                    }
                    Some(diffs)
                } else {
                    None
                };
                if let Some(pos) = top_level_pos
                    && expanded
                {
                    view.apply_ops(vec![ListOp::Remeasure(pos..pos + 1)]);
                }
                if let Some(diffs) = review_diffs {
                    if diffs.is_empty() {
                        view.show_toast("No diff available to review", cx);
                    } else {
                        let turn_label = view.model.preceding_user_turn_text(turn_id);
                        cx.emit(ReviewDiffsRequested {
                            diffs,
                            raw_patch: None,
                            focus_path: None,
                            turn_label,
                            turn_key: None,
                            is_live_update: false,
                        });
                    }
                }
                cx.notify();
            });
        });
        self.tool_blobs.in_flight.insert(item_id, task);
    }

    pub fn with_theme(mut self, theme: ChatTheme) -> Self {
        self.render_cache.tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));
        let mermaid_theme = crate::blocks_ui::mermaid_theme_from_chat(&theme);
        self.render_cache.mermaid_theme_fingerprint = mermaid_theme.fingerprint();
        self.render_cache.mermaid_theme = Arc::new(mermaid_theme);
        self.theme = theme;
        self
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn set_theme(&mut self, theme: ChatTheme, cx: &mut Context<Self>) {
        if self.theme == theme {
            return;
        }
        let colors_changed = !self.theme.colors_eq(&theme);
        let metrics_changed = !self.theme.metrics_eq(&theme);
        self.theme = theme.clone();
        if let Some(viewer) = &self.overlays.image_viewer {
            viewer.update(cx, |v, cx| v.set_theme(theme.clone(), cx));
        }
        if colors_changed {
            let mermaid_theme = crate::blocks_ui::mermaid_theme_from_chat(&theme);
            self.render_cache.mermaid_theme_fingerprint = mermaid_theme.fingerprint();
            self.render_cache.mermaid_theme = Arc::new(mermaid_theme);
            self.render_cache.pending_mermaid_retain.set(true);
            self.render_cache.text.borrow_mut().clear();
            self.render_cache.code.borrow_mut().clear();
            self.render_cache.table.borrow_mut().clear();
            self.render_cache.session_messages.borrow_mut().clear();
        }
        self.render_cache.tool_headers.borrow_mut().clear();
        self.render_cache.badge_labels.borrow_mut().clear();
        self.render_cache.shaped_texts.borrow_mut().clear();
        if metrics_changed {
            self.render_cache.row_cache.clear();
            self.list_state
                .remeasure_items(0..self.list_state.item_count());
        }
        self.render_cache.row_cache.bump_style_epoch();
        self.input_state.update(cx, |_, cx| cx.notify());
        self.search.input.update(cx, |_, cx| cx.notify());
        self.overlays
            .config_menu_filter
            .update(cx, |_, cx| cx.notify());
        for draft in &self.queue.inline_quote_drafts {
            draft.input.update(cx, |_, cx| cx.notify());
            draft.composer_input.update(cx, |_, cx| cx.notify());
        }
        for item in &self.queue.queued_prompts {
            item.input.update(cx, |_, cx| cx.notify());
        }
        let mb_theme = Arc::new(tool_multibuffer_theme(&theme));
        self.set_tool_mb_theme(mb_theme, cx);
        self.propagate_theme_to_subagents(&theme, cx);
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn set_tool_mb_theme(
        &mut self,
        theme: Arc<aera_multibuffer::MultiBufferTheme>,
        cx: &mut Context<Self>,
    ) {
        let metrics_changed =
            !crate::theme::multibuffer_metrics_eq(&self.render_cache.tool_mb_theme, &theme);
        self.render_cache.tool_mb_theme = theme.clone();
        let views: Vec<Entity<aera_multibuffer::MultiBufferView>> = self
            .render_cache
            .tool_multibuffers
            .borrow()
            .values()
            .map(|(_, view)| view.clone())
            .collect();
        let has_tool_mbs = !views.is_empty();
        for view in views {
            view.update(cx, |v, cx| v.set_theme(theme.clone(), cx));
        }
        self.render_cache.row_cache.bump_style_epoch();
        if metrics_changed && has_tool_mbs {
            self.list_state
                .remeasure_items(0..self.list_state.item_count());
        }
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = ChatSessionModel::new_demo();
        let mut view = Self::init_common(
            ChatViewInit {
                model,
                list_alignment: ListAlignment::Bottom,
                placeholder: "Ask anything…",
                show_titlebar: true,
                working_dir: None,
                acp: AcpRuntimeState::default(),
            },
            cx,
        );
        view.avatars.agent_id = "mock".to_string();
        view.avatars.agent_label = "Mock Agent".to_string();
        view.avatars.available_profiles = vec![("mock".to_string(), "Mock Agent".to_string())];
        view
    }

    pub fn new_empty(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::init_common(
            ChatViewInit {
                model: ChatSessionModel::default(),
                list_alignment: ListAlignment::Top,
                placeholder: "Ask anything…",
                show_titlebar: false,
                working_dir: None,
                acp: AcpRuntimeState::default(),
            },
            cx,
        )
    }

    pub(super) fn init_common(init: ChatViewInit, cx: &mut Context<Self>) -> Self {
        let total_rows = init.model.items.len() + 1;
        let list_state = ChatListState::new(total_rows, init.list_alignment, CHAT_LIST_OVERDRAW)
            .with_uniform_item_height(CHAT_LIST_ESTIMATED_ROW_HEIGHT);

        let placeholder = init.placeholder;
        let input_state = cx.new(|cx| PromptInput::new(placeholder, cx));

        let sub_submit = cx.subscribe(&input_state, |this, _, _: &SubmitPrompt, cx| {
            this.submit_input(cx);
        });
        let sub_img = cx.subscribe(&input_state, |this, _, ev: &OpenImageRequested, cx| {
            this.open_prompt_image_viewer(ev, cx);
        });
        let sub_file_act =
            cx.subscribe(&input_state, |_, _, ev: &PromptFileActionRequested, cx| {
                Self::handle_prompt_file_action(ev, cx);
            });
        let mut last_input_layout_rev = input_state.read(cx).layout_revision();
        let mut last_input_draft_rev = input_state.read(cx).draft_revision();
        let mut last_input_user_rev = input_state.read(cx).user_input_revision();
        let sub_input = cx.observe(&input_state, move |this, ent, cx| {
            let input = ent.read(cx);
            let layout_rev = input.layout_revision();
            let draft_rev = input.draft_revision();
            let user_rev = input.user_input_revision();
            let layout_changed = layout_rev != last_input_layout_rev;
            let draft_changed = draft_rev != last_input_draft_rev;
            let user_input_changed = user_rev != last_input_user_rev;
            if layout_changed || draft_changed || user_input_changed {
                last_input_layout_rev = layout_rev;
                last_input_draft_rev = draft_rev;
                last_input_user_rev = user_rev;
                if layout_changed {
                    this.remeasure_composer_row();
                }
                if user_input_changed && !this.is_composer_visible_in_viewport() {
                    this.scroll_to_end();
                    this.scroll.pending_reveal_composer = true;
                }
                cx.notify();
            }
        });
        let (search, sub_search) = Self::init_search(cx);
        let config_menu_filter = cx.new(|cx| aera_ui::TextInput::new("Filter options…", cx));
        let mut last_config_filter_rev = config_menu_filter.read(cx).content_revision();
        let sub_config_filter = cx.observe(&config_menu_filter, move |this, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev != last_config_filter_rev {
                last_config_filter_rev = rev;
                if let Some(menu) = &mut this.overlays.config_menu
                    && menu.search_open
                {
                    menu.selected_idx = 0;
                    menu.scroll_handle.set_offset(Point::new(px(0.), px(0.)));
                    cx.notify();
                }
            }
        });
        let sub_config_filter_submit = cx.subscribe(
            &config_menu_filter,
            |this, _, _: &aera_ui::SubmitPrompt, cx| {
                this.select_highlighted_config_option(cx);
            },
        );

        cx.on_release(|this: &mut Self, cx| {
            this.render_cache.mermaid.borrow_mut().clear(cx);
            this.render_cache.inline_images.borrow_mut().clear(Some(cx));
        })
        .detach();
        let theme = ChatTheme::global(cx);
        let tool_mb_theme = Arc::new(tool_multibuffer_theme(&theme));
        let mermaid_theme = crate::blocks_ui::mermaid_theme_from_chat(&theme);
        let mermaid_theme_fingerprint = mermaid_theme.fingerprint();

        Self {
            model: init.model,
            list_state,
            focus_handle: cx.focus_handle(),
            input_state,
            search,
            theme,
            layout_widths: ChatLayoutWidths::default(),
            smooth_scroll_enabled: true,
            is_remote_session: false,
            notifications_enabled: false,
            show_titlebar: init.show_titlebar,
            scroll: ChatScrollState {
                autoscroll_active: false,
                last_render_sticky: StickyAvatarState {
                    active_turn_id: None,
                    active_role: AuthorRole::Agent,
                    is_sticking: false,
                    sticky_y: px(8.),
                },
                frame_sticky: Rc::new(RefCell::new(StickyAvatarState {
                    active_turn_id: None,
                    active_role: AuthorRole::Agent,
                    is_sticking: false,
                    sticky_y: px(8.),
                })),
                last_render_scrolled_up: false,
                is_top_aligned: init.list_alignment == ListAlignment::Top,
                follow_tail_on_overflow: false,
                suppress_follow_tail_on_overflow: false,
                pending_restore_focus: false,
                pending_restore_focus_from: Vec::new(),
                pending_focus_handle: None,
                pending_reveal_inline_quote: None,
                pending_reveal_composer: false,
                pending_reveal_caret: None,
                composer_mounted: Rc::new(Cell::new(false)),
                restore_tail_on_inline_quote_dismiss: false,
            },
            selection_state: ChatSelectionState {
                selection: None,
                resolved_index_hint: Cell::new(None),
                mode: SelectionMode::Char,
                is_selecting: false,
                drag_pos: None,
                hovered_link: None,
                goal_x: None,
                caret_visible: true,
                caret_activity_epoch: 0,
                caret_last_blink_epoch: 0,
                caret_blink_task: None,
                caret_blink_window: None,
                caret_blink_subs: Vec::new(),
                caret_in_viewport: Cell::new(false),
                rendered_texts: Rc::new(RefCell::new(Vec::new())),
                rendered_row_bounds: Rc::new(RefCell::new(Vec::new())),
                rendered_inline_quote_bounds: Rc::new(RefCell::new(Vec::new())),
            },
            avatars: ChatAvatarState {
                agent_avatar: None,
                user_avatar: None,
                agent_avatar_bytes: None,
                user_avatar_bytes: None,
                size: DEFAULT_AVATAR_SIZE,
                agent_id: String::new(),
                agent_label: String::new(),
                available_profiles: Vec::new(),
                saved_agent_paths: Arc::new(BTreeMap::new()),
                popover: None,
            },
            overlays: ChatUiOverlays {
                zoom_pill: ZoomPillTimer::default(),
                image_viewer: None,
                external_image_viewer: false,
                image_viewer_sub: None,
                toast: None,
                toast_seq: 0,
                last_escape_at: None,
                fading_aura_turn: None,
                fading_aura_seq: 0,
                config_menu: None,
                config_menu_focus: cx.focus_handle(),
                config_menu_filter,
                checkpoint_menu: None,
                checkpoint_menu_focus: cx.focus_handle(),
                selection_menu: None,
                link_menu: None,
                saved_config_options: BTreeMap::new(),
            },
            render_cache: ChatRenderCache {
                tool_multibuffers: RefCell::new(BTreeMap::new()),
                tool_multibuffer_subs: RefCell::new(BTreeMap::new()),
                tool_multibuffer_last_used: RefCell::new(HashMap::new()),
                tool_multibuffer_clock: Cell::new(0),
                pending_tool_mb_prune: Cell::new(false),
                last_pruned_tool_mb_vis: Cell::new((0, 0, 0, 0)),
                last_pruned_image_state: Cell::new((0, 0, 0, 0)),
                tool_mb_theme,
                inline_images: Rc::new(RefCell::new(BoundedInlineImageCache::new())),
                inline_videos: RefCell::new(HashMap::new()),
                failed_inline_videos: RefCell::new(HashSet::new()),
                markdown_images: RefCell::new(crate::blocks_ui::MarkdownImageCache::default()),
                text: RefCell::new(BoundedBlockCache::new()),
                code: RefCell::new(BoundedBlockCache::new()),
                table: RefCell::new(BoundedBlockCache::new()),
                session_messages: RefCell::new(BoundedBlockCache::new()),
                table_scrolls: RefCell::new(HashMap::new()),
                mermaid: RefCell::new(aera_mermaid::MermaidCache::new()),
                mermaid_states: RefCell::new(HashMap::new()),
                mermaid_theme: Arc::new(mermaid_theme),
                mermaid_theme_fingerprint,
                pending_mermaid_retain: Cell::new(false),
                tool_headers: Rc::new(RefCell::new(BoundedBlockCache::new())),
                badge_labels: Rc::new(RefCell::new(Vec::new())),
                edited_files: RefCell::new(BoundedBlockCache::new()),
                pressed_tool_row: Rc::new(Cell::new(None)),
                hovered_tool_row: Cell::new(None),
                hovered_review_item: Cell::new(None),
                shaped_texts: Rc::new(RefCell::new(ShapedTextCache::new())),
                row_cache: ChatRowCache::default(),
                empty_highlights: Rc::from([]),
                empty_links: Rc::from([]),
            },
            turn_diff: ChatTurnDiffState {
                working_dir: init.working_dir,
                watched_root: None,
                external_watcher_active: false,
                saw_fs_change_in_turn: false,
                backend: None,
                file_icon_renderer: None,
                file_icon_painter: None,
                active_snapshot: None,
                live_in_flight: false,
                live_pending: false,
                finalizing: false,
                generation: 0,
                reverting_item_ids: HashSet::new(),
                restoring_checkpoint_turns: HashSet::new(),
                turn_diff_task: None,
                live_diff_task: None,
            },
            tool_blobs: ToolBlobState::default(),
            acp: init.acp,
            queue: ComposerQueueState {
                pending_permission: None,
                permission_focus_handle: cx.focus_handle(),
                permission_selected_idx: None,
                pending_elicitation: None,
                session_notices: Vec::new(),
                next_notice_id: 1,
                queued_prompts: Vec::new(),
                next_queued_id: 1,
                queue_revision: 0,
                dispatch_on_connect: false,
                inline_quote_drafts: Vec::new(),
                next_inline_quote_id: 1,
            },
            subagent_role: None,
            subagents: subagents::SubagentHostState::default(),
            #[cfg(test)]
            render_count: Cell::new(0),
            _subscriptions: vec![
                sub_submit,
                sub_img,
                sub_file_act,
                sub_input,
                sub_search,
                sub_config_filter,
                sub_config_filter_submit,
            ],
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

    pub fn row_bounds(&self, ix: usize) -> Option<Bounds<Pixels>> {
        self.list_state.bounds_for_item(ix).or_else(|| {
            self.selection_state
                .rendered_row_bounds
                .borrow()
                .iter()
                .find(|(row_ix, _)| *row_ix == ix)
                .map(|(_, bounds)| *bounds)
        })
    }

    pub fn hovered_tool_row(&self) -> Option<u64> {
        self.render_cache.hovered_tool_row.get()
    }

    pub(crate) fn is_composer_visible_in_viewport(&self) -> bool {
        let vp = self.list_state.viewport_bounds();
        if vp.size.height <= px(1.) {
            return true;
        }
        let composer_ix = self.model.items.len();
        self.row_bounds(composer_ix)
            .is_some_and(|r| r.bottom() > vp.top() + px(1.) && r.top() < vp.bottom() - px(1.))
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        self.render_count.set(self.render_count.get() + 1);
        let restore_from_queued = self
            .scroll
            .pending_restore_focus_from
            .drain(..)
            .any(|handle| handle.is_focused(window));
        if self.scroll.pending_restore_focus || restore_from_queued {
            self.scroll.pending_restore_focus = false;
            let focus = self.input_state.focus_handle(cx);
            window.focus(&focus, cx);
        } else if let Some(focus) = self.scroll.pending_focus_handle.take() {
            window.focus(&focus, cx);
        }
        for item in &mut self.queue.queued_prompts {
            if !item.focus_subscribed {
                item.focus_subscribed = true;
                let id = item.id;
                let focus = item.input.focus_handle(cx);
                item.subscriptions
                    .push(cx.on_focus(&focus, window, move |this, _, cx| {
                        if let Some(q) = this.queue.queued_prompts.iter().find(|q| q.id == id)
                            && q.has_quotes(cx)
                        {
                            this.remeasure_composer_row();
                            cx.notify();
                        }
                    }));
                item.subscriptions
                    .push(cx.on_focus_out(&focus, window, move |this, _, _, cx| {
                        if let Some(q) = this.queue.queued_prompts.iter().find(|q| q.id == id)
                            && q.has_quotes(cx)
                        {
                            this.remeasure_composer_row();
                            cx.notify();
                        }
                    }));
            }
        }
        if self.search.open {
            if self.search.last_is_streaming != self.model.is_streaming
                && !self.model.items.is_empty()
            {
                self.search
                    .mark_dirty_from(self.model.items.len().saturating_sub(1));
            }
            if let Some(dirty_from) = self.search.dirty_from_idx.take() {
                self.recompute_search_matches_from(dirty_from, false, cx);
            }
        }
        #[cfg(debug_assertions)]
        let block_count = self.model.items.len();
        #[cfg(debug_assertions)]
        let is_streaming = self.model.is_streaming;
        let has_messages_or_queue =
            !self.model.items.is_empty() || !self.queue.queued_prompts.is_empty();
        if has_messages_or_queue || self.acp.auth.is_none() {
            self.list_state.step_smooth_scroll_for_frame(window);
        }
        let sticky = self.compute_sticky_avatar();
        let scrolled_up = !self.is_at_bottom();
        self.ensure_caret_blink_subscriptions(window, cx);
        self.sync_mermaid_state_on_render();
        if self.input_state.read(cx).is_remote_session != self.is_remote_session {
            let is_remote = self.is_remote_session;
            self.input_state.update(cx, |input, _| {
                input.set_remote_session(is_remote);
            });
        }
        let chat_focused = self.focus_handle.is_focused(window);
        if self.overlays.selection_menu.is_some()
            && (!chat_focused || !self.has_non_empty_selection())
        {
            self.overlays.selection_menu = None;
        }
        if self.overlays.link_menu.is_some() && !chat_focused {
            self.overlays.link_menu = None;
        }
        let resolved_sel = self.selection_state.selection.and_then(|sel| {
            let (resolved, hint) = sel.resolve_with_hint(
                &self.model.items,
                self.selection_state.resolved_index_hint.get(),
            )?;
            self.selection_state.resolved_index_hint.set(Some(hint));
            Some(resolved)
        });
        let active_caret = if chat_focused {
            resolved_sel.map(|sel| ActiveCaret {
                item_idx: sel.caret_ix,
                offset: sel.caret_offset,
            })
        } else {
            None
        };
        let caret_on_interactive = active_caret.is_some_and(|c| {
            self.model
                .items
                .get(c.item_idx)
                .is_some_and(|item| self.is_interactive_block_nav_item(item))
        });
        let interactive_caret = caret_on_interactive.then_some(active_caret).flatten();
        let text_caret_overlay = (!caret_on_interactive && self.selection_state.caret_visible)
            .then(|| {
                active_caret
                    .zip(self.selection_state.selection)
                    .map(|(c, sel)| {
                        ChatCaretOverlay::new(
                            self.selection_state.rendered_texts.clone(),
                            self.selection_state.rendered_row_bounds.clone(),
                            self.list_state.clone(),
                            c.item_idx,
                            sel.focus,
                            self.theme.accent,
                        )
                    })
            })
            .flatten();
        *self.scroll.frame_sticky.borrow_mut() = sticky.clone();
        self.scroll.last_render_sticky = sticky;
        self.scroll.last_render_scrolled_up = scrolled_up;

        let entity = cx.entity().clone();
        let chat_list =
            chat_list_with_metrics(self.list_state.clone(), move |metrics, window, cx| {
                entity.update(cx, |this, cx| {
                    this.render_list_row_with_metrics(
                        metrics,
                        resolved_sel,
                        interactive_caret,
                        window,
                        cx,
                    )
                })
            });

        let sticky_avatar_overlay = StickyAvatarOverlay::new(cx.weak_entity());

        let auth_empty_el = if has_messages_or_queue {
            None
        } else {
            self.acp
                .auth
                .as_ref()
                .map(|auth| self.render_auth_empty_state(auth, cx))
        };
        let top_banner_el = if has_messages_or_queue {
            self.acp
                .auth
                .as_ref()
                .map(|auth| self.render_auth_top_banner(auth, cx))
        } else {
            None
        }
        .or_else(|| {
            (auth_empty_el.is_none() && self.acp.is_disconnected())
                .then(|| self.render_disconnected_top_banner(cx))
        });
        let toast_overlay = self.overlays.toast.clone().map(|msg| {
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
                        .text_xs()
                        .text_color(self.theme.fg)
                        .child(msg),
                )
        });

        let viewport_body = if let Some(auth_empty) = auth_empty_el {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(auth_empty)
                .when_some(toast_overlay, gpui::ParentElement::child)
                .into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child({
                    let weak_move = cx.weak_entity();
                    let weak_up = cx.weak_entity();
                    let weak_exit = cx.weak_entity();
                    PrepaintReset::new(
                        self.selection_state.rendered_texts.clone(),
                        self.selection_state.rendered_row_bounds.clone(),
                        self.selection_state.rendered_inline_quote_bounds.clone(),
                        self.scroll.composer_mounted.clone(),
                        move |ev, window, cx| {
                            let _ = weak_move.update(cx, |this, cx| {
                                this.handle_global_mouse_move(ev, window, cx);
                            });
                        },
                        move |ev, _, cx| {
                            let pos = ev.position;
                            let _ =
                                weak_up.update(cx, |this, cx| this.handle_global_mouse_up(pos, cx));
                        },
                        move |_, _, cx| {
                            let _ = weak_exit.update(cx, |this, cx| {
                                this.handle_global_mouse_exit(cx);
                            });
                        },
                    )
                })
                .child(chat_list)
                .when_some(text_caret_overlay, gpui::ParentElement::child)
                .when(
                    !self.is_subagent() && self.input_state.focus_handle(cx).is_focused(window),
                    |d| {
                        d.child(OffscreenComposerBridge::new(
                            self.scroll.composer_mounted.clone(),
                            self.input_state.clone(),
                        ))
                    },
                )
                .child(sticky_avatar_overlay)
                .child({
                    let weak_sync = cx.weak_entity();
                    let weak_down = cx.weak_entity();
                    let weak_tool_up = cx.weak_entity();
                    PostListSync::new(
                        move |window, cx| {
                            let _ = weak_sync
                                .update(cx, |this, cx| this.sync_after_list_prepaint(window, cx));
                        },
                        move |ev, window, cx| {
                            let _ = weak_down.update(cx, |this, cx| {
                                this.handle_tool_row_mouse_down(ev, window, cx);
                            });
                        },
                        move |ev, window, cx| {
                            let _ = weak_tool_up.update(cx, |this, cx| {
                                this.handle_tool_row_mouse_up(ev, window, cx);
                            });
                        },
                    )
                })
                .child({
                    let list_state = self.list_state.clone();
                    let list_state_for_scroll = self.list_state.clone();
                    aera_ui::OverlayScrollbar::custom(
                        "chat-list-scrollbar",
                        self.theme.scrollbar,
                        move || {
                            let max_y = list_state.max_offset_for_scrollbar().y.max(px(0.));
                            let count = list_state.item_count();
                            let cur_y = if list_state.logical_scroll_top().item_ix >= count {
                                max_y
                            } else {
                                let raw_y = -list_state.scroll_px_offset_for_scrollbar().y;
                                if f32::from(raw_y).is_finite() {
                                    raw_y.clamp(px(0.), max_y)
                                } else {
                                    px(0.)
                                }
                            };
                            (f32::from(max_y), f32::from(cur_y))
                        },
                    )
                    .on_scroll(move |next_y, _window, _cx| {
                        let max_y = list_state_for_scroll
                            .max_offset_for_scrollbar()
                            .y
                            .max(px(0.));
                        let target_y = if next_y >= f32::from(max_y) - 0.5 {
                            px(-1_000_000.)
                        } else {
                            px(-next_y)
                        };
                        list_state_for_scroll
                            .set_offset_from_scrollbar(Point::new(px(0.), target_y));
                    })
                })
                .when(self.search.open, |d| d.child(self.render_search_bar(cx)))
                .when_some(toast_overlay, gpui::ParentElement::child)
                .when(scrolled_up, |d| {
                    d.child(
                        div()
                            .id("scroll-to-bottom")
                            .absolute()
                            .right(px(12.))
                            .bottom(px(12.))
                            .w(px(26.))
                            .h(px(26.))
                            .rounded_full()
                            .bg(self.theme.control)
                            .occlude()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover({
                                let hover_bg = self.theme.hover;
                                move |s| s.bg(hover_bg)
                            })
                            .text_size(aera_ui::rem_px(13.))
                            .text_color(self.theme.fg)
                            .child("↓")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scroll_to_end();
                                cx.notify();
                            })),
                    )
                })
                .when_some(self.overlays.config_menu.as_ref(), |d, menu| {
                    d.child(self.render_config_popover(menu, window, cx))
                })
                .when_some(self.overlays.checkpoint_menu.as_ref(), |d, menu| {
                    d.child(self.render_checkpoint_popover(menu, cx))
                })
                .when_some(self.overlays.selection_menu, |d, anchor| {
                    d.child(self.render_selection_menu(anchor, cx))
                })
                .when_some(self.overlays.link_menu.as_ref(), |d, menu| {
                    d.child(self.render_link_context_menu(menu, cx))
                })
                .when_some(self.avatars.popover.as_ref(), |d, pop| {
                    d.child(self.render_avatar_popover(pop, cx))
                })
                .into_any_element()
        };

        let root = div()
            .id("chat-view-root")
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    if this.overlays.image_viewer.is_some() {
                        this.close_image_viewer(Some(window), cx);
                        cx.stop_propagation();
                    } else if this.handle_avatar_popover_escape(Some(window), cx) {
                        cx.stop_propagation();
                    }
                }
            }))
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    if this.is_subagent() {
                        return;
                    }
                    this.input_state.update(cx, |input, cx| {
                        input.insert_external_paths(paths, window, cx);
                    });
                }),
            )
            .on_drop(
                cx.listener(|this, dragged: &aera_ui::DraggedFileEntry, window, cx| {
                    if this.is_subagent() {
                        return;
                    }
                    this.input_state.update(cx, |input, cx| {
                        input.insert_dragged_file(dragged, window, cx);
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
            .text_color(self.theme.text);
        #[cfg(debug_assertions)]
        let root = root.when(self.show_titlebar, |d| {
            let status_text = SharedString::from(self.model.status_text.clone());
            d.child(self.render_titlebar(block_count, is_streaming, cx))
                .child(self.render_subheader(is_streaming, status_text))
        });
        root.child(
            div()
                .id("chat-viewport")
                .key_context("ChatView")
                .track_focus(&self.focus_handle)
                .on_action(cx.listener(Self::copy_selection))
                .on_action(cx.listener(Self::clear_selection))
                .on_action(cx.listener(Self::select_all))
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
                .on_action(cx.listener(Self::move_to_prev_turn))
                .on_action(cx.listener(Self::move_to_next_turn))
                .on_action(cx.listener(Self::quote_selection))
                .on_action(cx.listener(Self::activate_focused))
                .on_action(cx.listener(Self::activate_focused_secondary))
                .on_action(cx.listener(Self::revert_edited_files_action))
                .on_action(cx.listener(Self::open_config_menu_action))
                .on_action(cx.listener(Self::open_checkpoint_menu_action))
                .on_action(cx.listener(Self::find))
                .on_action(cx.listener(Self::find_next))
                .on_action(cx.listener(Self::find_prev))
                .when(self.overlays.selection_menu.is_some(), |d| {
                    d.capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            this.overlays.last_escape_at = None;
                            this.close_selection_menu(cx);
                            cx.stop_propagation();
                        }
                    }))
                })
                .when(self.overlays.link_menu.is_some(), |d| {
                    d.capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            this.overlays.last_escape_at = None;
                            this.close_link_context_menu(cx);
                            cx.stop_propagation();
                        }
                    }))
                })
                .on_key_down(cx.listener(Self::on_chat_key_down))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_chat_mouse_down))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(Self::on_chat_right_mouse_down),
                )
                .when(
                    !self.selection_state.is_selecting
                        && (self.selection_state.hovered_link.is_some()
                            || (!self.list_state.is_hover_suppressed_on_scroll()
                                && (self.render_cache.hovered_review_item.get().is_some()
                                    || self.render_cache.hovered_tool_row.get().is_some()))),
                    |d| d.cursor(CursorStyle::PointingHand),
                )
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .when_some(top_banner_el, gpui::ParentElement::child)
                .child(viewport_body),
        )
        .when_some(self.overlays.image_viewer.as_ref(), |d, viewer| {
            d.child(viewer.clone())
        })
    }
}

#[cfg(test)]
mod cache_tests {
    use super::BoundedBlockCache;

    #[test]
    fn bounded_block_cache_evicts_coldest_entries_and_preserves_hot_keys() {
        let mut cache = BoundedBlockCache::new();
        for id in 1..=4u64 {
            cache.insert_bounded(id, format!("v{id}"), 4);
        }
        assert_eq!(cache.len(), 4);

        // Touch keys 1 and 2 so 3 and 4 become the coldest entries.
        assert_eq!(cache.get(1).map(String::as_str), Some("v1"));
        assert_eq!(cache.get_mut(2).map(|s| s.as_str()), Some("v2"));

        // Inserting key 5 with limit 4 evicts down to target=2 coldest (keys 3 and 4), plus key 5.
        cache.insert_bounded(5, "v5".to_string(), 4);
        assert!(cache.len() <= 4);
        assert!(cache.contains_key(1), "hot key 1 should remain cached");
        assert!(cache.contains_key(2), "hot key 2 should remain cached");
        assert!(cache.contains_key(5), "newly inserted key 5 must exist");
        assert!(!cache.contains_key(3), "coldest key 3 should be evicted");
        assert!(!cache.contains_key(4), "cold key 4 should be evicted");

        // Updating an existing key at capacity must not evict unrelated entries.
        let before = cache.len();
        cache.insert_bounded(2, "v2_updated".to_string(), before);
        assert_eq!(cache.len(), before);
        assert_eq!(cache.peek(2).map(String::as_str), Some("v2_updated"));
    }
}
