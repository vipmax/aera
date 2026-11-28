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
    PreviewMarkdownRequested, RenderFileIconFn, ReviewDiffsRequested, WorkingTreeChanged,
    clamp_optional_chat_width,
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

#[cfg(test)]
mod tests {
    use gpui::{MouseButton, TestAppContext, px};

    #[gpui::test]
    fn init_binds_chat_view_copy_and_find_keys(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let (view, cx) = cx.add_window_view(crate::ChatView::new);
        let target = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let vp = view.read(cx).list_state.viewport_bounds();
            let blocks = view.read(cx).rendered_texts.borrow();
            let first = blocks
                .iter()
                .find(|b| {
                    let y = b.bounds.center().y;
                    y > vp.top() + px(2.0)
                        && y < vp.bottom() - px(2.0)
                        && b.bounds.size.width > px(60.0)
                })
                .expect("visible text block");
            (
                gpui::point(first.bounds.left() + px(4.0), first.bounds.center().y),
                gpui::point(first.bounds.left() + px(48.0), first.bounds.center().y),
            )
        });

        cx.simulate_mouse_down(target.0, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(target.1, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(target.1, MouseButton::Left, gpui::Modifiers::default());

        cx.simulate_keystrokes("cmd-c");
        cx.update(|_, cx| {
            let clip = cx
                .read_from_clipboard()
                .and_then(|c| c.text())
                .expect("clipboard should contain text copied via crate::init bindings");
            assert!(!clip.is_empty());
        });

        cx.simulate_keystrokes("cmd-f");
        assert!(view.read_with(cx, |v, _| v.search.open));
    }
}
