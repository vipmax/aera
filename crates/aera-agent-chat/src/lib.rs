//! Embeddable GPUI agent chat view.
//!
//! Call [`init`] once during application startup to register the key bindings
//! used by the chat view and its text input, then create a [`ChatView`] entity
//! inside any window.

mod acp_client;
#[cfg(debug_assertions)]
mod acp_mock;
pub mod acp_profiles;
pub mod acp_registry;
mod agent_panel;
mod aura;
pub mod avatar_settings;
mod blocks_ui;
mod chat_list;
mod chat_search;
mod chat_selection;
mod chat_view;
pub mod elicitation;
mod image_viewer;
mod inline_file;
mod inline_image;
mod inline_video;
mod markdown;
pub mod model;
mod quote;
pub mod roles;
mod selection;
pub mod shell_env;
mod text_input;
mod theme;
mod theme_vesper;
pub mod turn_diff;
#[cfg(test)]
mod ui_tests;

use gpui::App;

pub use acp_client::{
    AcpAuthMethod, AcpAuthMethodKind, AcpCommand, AcpEvent, AcpLaunchConfig, AcpTransport,
    AgentSystemPromptConfig, AgentSystemPromptMode, PermissionKind, PermissionOptionChoice,
    RemoteAcpConnector, acp_session_id, parse_config_options_value,
    parse_session_notification_json, serialize_prompt_blocks,
};
pub use acp_registry::{ACPRegistryAgentEntry, InstalledAgent};
pub use agent_panel::{
    AgentPanel, AgentSession, AgentSessionStore, AgentTurnOutcome, LoadToolBlobFn,
    ManageRolesRequested, ProjectOption, ProjectSelectionRequested, RemoteActiveSessionInfo,
    RemoteAgentContext, RemoteSessionKillRequested, RemoteSessionLiveStatus,
    RemoteSessionsRefreshRequested, SavedAgentSession, SessionPersistenceCallbacks,
    SessionSavePayload, SubagentPanelNavigation, WorkInTarget, WorktreeOption,
    format_relative_time, format_relative_time_at,
};
pub use aura::{
    AURA_BREATHE_DURATION_MS, AuraFps, AuraStyle, AuraTransition, aura_padding, current_aura_fps,
    next_synced_pulse_delta, render_agent_aura, render_agent_aura_ember, render_agent_aura_orb,
    render_agent_aura_orb_keyed, render_agent_aura_orb_styled, render_agent_aura_orb_with_state,
    render_agent_aura_with_fade, set_aura_fps,
};
pub use avatar_settings::render_agent_avatar;
pub use blocks_ui::{SUBAGENT_ROBOT_SVG, build_review_display_map};
pub use chat_view::{
    AgentAttentionReason, AgentAttentionRequested, CHAT_CONTENT_WIDTH_STEP, ChatLayoutWidths,
    ChatView, DEFAULT_CUSTOM_CHAT_TEXT_WIDTH, DEFAULT_CUSTOM_CHAT_TOOL_WIDTH, FilePathAction,
    FilePathActionRequested, MAX_CHAT_CONTENT_WIDTH, MIN_CHAT_CONTENT_WIDTH, OpenFileRequested,
    PreviewMarkdownRequested, RenderFileIconFn, ReviewDiffsRequested, SubagentNavigateRequested,
    SubagentRoleState, WorkingTreeChanged, clamp_optional_chat_width,
};
pub use elicitation::{
    ElicitationChoice, ElicitationDecision, ElicitationField, ElicitationFieldGroup,
    ElicitationFieldKind, ElicitationFormDraft, ElicitationRequestData, ElicitationValue,
    elicitation_request_session_id, from_acp_elicitation_request, group_elicitation_fields,
    into_grouped_elicitation_fields, is_elicitation_group_answered, parse_elicitation_request_json,
    parse_elicitation_request_with_session_json, serialize_elicitation_decision_json,
    should_paginate_elicitation_groups, split_recommended_label, to_acp_elicitation_response,
    validate_and_collect_elicitation_form, validate_and_collect_elicitation_groups,
};
pub use image_viewer::{
    ImageViewerClosed, ImageViewerItem, ImageViewerModal, OpenImageViewerRequested, ZoomMode,
};
pub use inline_file::{
    InlineFile, MAX_EMBEDDED_FILE_BYTES, disambiguated_file_labels, display_name_for_path,
    file_to_acp_content_block, file_uri_from_path, path_from_file_uri, read_embedded_file_text,
};
pub use inline_image::{
    MAX_MARKDOWN_IMAGE_BYTES, decode_image_bytes, encode_rgba_to_png,
    image_format_from_mime_and_bytes, is_audio_path, is_native_macos_audio_path,
    is_native_macos_video_path, is_raster_image_path, is_video_path, load_local_image,
};
pub use inline_video::{
    InlineVideoBackend, InlineVideoPlayer, InlineVideoPlayerStatus, InlineVideoProbeResult,
    InlineVideoSnapshot, has_inline_video_backend, pause_active_inline_video,
    set_inline_video_backend,
};
pub use model::{
    AuthorRole, BlockKind, BlockPayload, ChatBlockItem, CodeBlock, ConfigOptionValue,
    FileAttachment, FileAttachmentsBlock, ImageBlock, OffloadedToolBody, PersistedChatSession,
    PersistedComposerDraft, PersistedDraftFile, PersistedDraftImage, PersistedImage,
    PersistedSubagentSession, PlanBlock, PreparedToolBlob, SavedEditedFilesTurn,
    SavedUserCheckpoint, SessionConfigOption, SessionMessageBlock, SessionNoticeEntry,
    SessionNoticeSeverity, SubagentCardBlock, SubagentRecord, SubagentSummary, SubagentTree,
    SubagentWorkState, TextKind, ThoughtBlock, ToolBadge, ToolCallBlock, ToolDiff, ToolDiffHunk,
    ToolStatus, clean_saved_session_title, clean_saved_session_title_str,
    compact_and_extract_tool_blob, decode_base64, encode_base64, extract_search_snippet,
    sha256_hex, snippet_from_text,
};
pub use quote::{
    MarkdownInlineQuoteRequest, MarkdownQuoteCallbacks, OpenedMarkdownInlineQuote,
    OpenedTerminalInlineQuote, TerminalInlineQuoteRequest, TerminalQuoteCallbacks,
};
pub use roles::{
    AgentRole, compose_system_prompt, default_agent_roles, normalize_agent_roles,
    sanitize_role_slug, unique_role_id,
};
pub use shell_env::warm_login_shell_path;
pub use text_input::OpenImageRequested;
pub use theme::ChatTheme;
pub use turn_diff::{
    EditedFileItem, EditedFilesSummary, TurnCheckpoint, TurnDiffBackend, TurnDiffSnapshot,
};

/// Registers the key bindings required by [`ChatView`] and [`TextInputState`].
pub fn init(cx: &mut App) {
    aera_ui::init(cx);
    text_input::bind_keys(cx);
    chat_view::bind_chat_keys(cx);
    agent_panel::bind_agent_panel_keys(cx);
}

#[cfg(test)]
mod tests {
    use gpui::{MouseButton, TestAppContext, px};

    #[gpui::test]
    fn init_binds_chat_view_copy_and_find_keys(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let (view, mut cx) = cx.add_window_view(crate::ChatView::new);
        let cx = &mut cx;
        let target = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let vp = view.read(cx).list_state.viewport_bounds();
            let blocks = view.read(cx).selection_state.rendered_texts.borrow();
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

        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
        cx.update(|_, cx| {
            let clip = cx
                .read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .expect("clipboard should contain text copied via crate::init bindings");
            assert_ne!(clip, "");
        });

        cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f"));
        assert!(view.read_with(cx, |v, _| v.search.open));
    }
}
