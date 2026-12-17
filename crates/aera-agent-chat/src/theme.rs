//! Dynamic theme support for [`crate::AgentPanel`], [`crate::ChatView`], and [`crate::text_input::PromptInput`].

use std::sync::Arc;

use aera_multibuffer::MultiBufferTheme;
use gpui::{App, Global, Hsla, Rgba, hsla, rgb, rgba};

use crate::theme_vesper as v;

pub(crate) const CHEVRON_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6L8 10.5L12.5 6"/></svg>"#;
pub(crate) const CHEVRON_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5L10.5 8L6 12.5"/></svg>"#;
pub(crate) const CHEVRON_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M10 3.5L5.5 8L10 12.5"/></svg>"#;
pub(crate) const COPY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="7.5" height="8" rx="1.2"/><path d="M10.5 5.5V3.7a1.2 1.2 0 0 0-1.2-1.2H4.2A1.2 1.2 0 0 0 3 3.7v6.6a1.2 1.2 0 0 0 1.2 1.2h1.3"/></svg>"#;
pub(crate) const SEARCH_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L13.5 13.5"/></svg>"#;

/// Color tokens used across the agent chat panel, markdown blocks, menus, and inputs.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatTheme {
    pub is_dark: bool,
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface_elevated: Hsla,
    pub control: Hsla,
    pub hover: Hsla,
    pub hover_strong: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub border_subtle: Hsla,
    pub fg: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    pub accent_fg: Hsla,
    pub accent_hover: Hsla,
    pub accent_tint_bg: Hsla,
    pub accent_tint_hover_bg: Hsla,
    pub accent_tint_border: Hsla,
    pub selection_bg: Hsla,
    pub success: Hsla,
    pub success_bg: Hsla,
    pub success_border: Hsla,
    pub danger: Hsla,
    pub danger_bg: Hsla,
    pub danger_hover_bg: Hsla,
    pub danger_border: Hsla,
    pub info: Hsla,
    pub info_bg: Hsla,
    pub purple: Hsla,
    pub purple_bg: Hsla,
    pub search_match_bg: Hsla,
    pub search_match_active_bg: Hsla,
    pub user_bubble_bg: Hsla,
    pub user_bubble_hover_bg: Hsla,
    pub active_row_bg: Hsla,
    pub scrollbar: Hsla,
    pub overlay_scrim: Hsla,
    pub syntax: Arc<MultiBufferTheme>,
}

impl Global for ChatTheme {}

impl Default for ChatTheme {
    fn default() -> Self {
        Self::vesper()
    }
}

impl ChatTheme {
    /// Returns the built-in Vesper dark theme.
    pub fn vesper() -> Self {
        Self {
            is_dark: true,
            bg: v::c(v::BG),
            surface: v::c(v::SURFACE),
            surface_elevated: v::c(0x181818),
            control: v::c(v::CONTROL),
            hover: v::c(v::HOVER),
            hover_strong: v::c(0x2A2A2A),
            border: v::c(v::BORDER),
            border_strong: v::c(0x303030),
            border_subtle: v::c(0x1B1B1B),
            fg: v::c(v::FG),
            text: v::c(v::TEXT),
            muted: v::c(v::MUTED),
            dim: v::c(v::DIM),
            accent: v::c(v::PEACH),
            accent_fg: v::c(v::BG),
            accent_hover: rgb(0xFFD7B5).into(),
            accent_tint_bg: v::c(v::EDIT_PILL_BG),
            accent_tint_hover_bg: v::c(0x3A2A1C),
            accent_tint_border: v::c(0x4A3625),
            selection_bg: rgba(0xFFC79940).into(),
            success: v::c(v::MINT),
            success_bg: v::c(v::READ_PILL_BG),
            success_border: v::c(0x263B34),
            danger: v::c(v::RED),
            danger_bg: v::c(0x281A1A),
            danger_hover_bg: v::c(0x382022),
            danger_border: v::c(0x5A2327),
            info: v::c(v::SEARCH_PILL_FG),
            info_bg: v::c(v::SEARCH_PILL_BG),
            purple: v::c(v::RUN_PILL_FG),
            purple_bg: v::c(v::RUN_PILL_BG),
            search_match_bg: rgba(0xF59E0B40).into(),
            search_match_active_bg: rgba(0xF59E0B73).into(),
            user_bubble_bg: rgba(0xFFFFFF08).into(),
            user_bubble_hover_bg: rgba(0xFFFFFF0D).into(),
            active_row_bg: v::c(0x1C2229),
            scrollbar: hsla(0.0, 0.0, 0.75, 0.30),
            overlay_scrim: rgba(0x141414CC).into(),
            syntax: Arc::new(MultiBufferTheme::vesper()),
        }
    }

    /// Reads the active global [`ChatTheme`], falling back to [`ChatTheme::vesper`] in tests.
    pub fn global(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    /// Sets the global [`ChatTheme`] and synchronizes `aera_ui::TextInputTheme`.
    pub fn set_global(theme: Self, cx: &mut App) {
        aera_ui::TextInputTheme::set_global(
            aera_ui::TextInputTheme {
                text: theme.text,
                placeholder: theme.dim,
                cursor: theme.accent,
                selection_bg: theme.selection_bg,
            },
            cx,
        );
        cx.set_global(theme);
    }

    /// Primary rotating aura colors derived from this theme's palette.
    pub fn aura_primary_colors(&self) -> [[f32; 3]; 4] {
        [
            hsla_to_rgb_array(self.accent),
            hsla_to_rgb_array(self.success),
            hsla_to_rgb_array(self.purple),
            hsla_to_rgb_array(self.info),
        ]
    }

    /// Secondary rotating aura colors derived from this theme's palette.
    pub fn aura_secondary_colors(&self) -> [[f32; 3]; 4] {
        [
            hsla_to_rgb_array(self.purple),
            hsla_to_rgb_array(self.accent),
            hsla_to_rgb_array(self.info),
            hsla_to_rgb_array(self.success),
        ]
    }
}

fn hsla_to_rgb_array(color: Hsla) -> [f32; 3] {
    let rgba: Rgba = color.into();
    [rgba.r, rgba.g, rgba.b]
}
