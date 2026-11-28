//! Embeddable GPUI agent chat view.
//!
//! Call [`init`] once during application startup to register the key bindings
//! used by the chat view and its text input, then create a [`ChatView`] entity
//! inside any window.

pub mod acp_client;
pub mod acp_mock;
pub mod acp_profiles;
pub mod acp_registry;
pub mod agent_panel;
pub mod aura;
pub mod avatar_settings;
pub mod blocks_ui;
pub mod chat_list;
pub mod chat_search;
pub mod chat_selection;
pub mod chat_view;
pub mod image_viewer;
pub mod markdown;
pub mod model;
pub mod quote;
pub mod selection;
pub mod text_input;
pub mod theme;
pub mod theme_vesper;
pub mod turn_diff;
#[cfg(test)]
mod ui_tests;

use gpui::App;

pub use agent_panel::{
    AgentPanel, AgentSessionStore, SavedAgentSession, SessionPersistenceCallbacks,
};
pub use blocks_ui::build_review_display_map;
pub use chat_view::{
    CHAT_CONTENT_WIDTH_STEP, ChatLayoutWidths, ChatView, DEFAULT_CUSTOM_CHAT_TEXT_WIDTH,
    DEFAULT_CUSTOM_CHAT_TOOL_WIDTH, MAX_CHAT_CONTENT_WIDTH, MIN_CHAT_CONTENT_WIDTH,
    RenderFileIconFn, ReviewDiffsRequested, WorkingTreeChanged, clamp_optional_chat_width,
};
pub use image_viewer::{
    ImageViewerClosed, ImageViewerModal, OpenImageViewerRequested, ZoomMode,
};
pub use model::{
    BlockKind, ChatBlockItem, PersistedImage, SavedEditedFilesTurn, SavedUserCheckpoint, ToolDiff,
    decode_base64, encode_base64, extract_search_snippet,
};
pub use quote::{
    OpenedTerminalInlineQuote, TerminalInlineQuoteRequest, TerminalQuoteCallbacks,
};
pub use text_input::OpenImageRequested;
pub use theme::ChatTheme;
pub use turn_diff::{
    EditedFileItem, EditedFilesSummary, TurnCheckpoint, TurnDiffBackend, TurnDiffSnapshot,
};

/// Registers the key bindings required by [`ChatView`] and [`TextInputState`].
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    chat_view::bind_chat_keys(cx);
}
