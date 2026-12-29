//! Dynamic theme support for [`crate::AgentPanel`], [`crate::ChatView`], and [`crate::text_input::PromptInput`].

use std::sync::Arc;

use aera_multibuffer::MultiBufferTheme;
use gpui::{App, FontWeight, Global, Hsla, Pixels, Rgba, hsla, px, rgb, rgba};

use crate::theme_vesper as v;

pub(crate) const CHEVRON_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6L8 10.5L12.5 6"/></svg>"#;
pub(crate) const CHEVRON_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3.5L10.5 8L6 12.5"/></svg>"#;
pub(crate) const CHEVRON_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M10 3.5L5.5 8L10 12.5"/></svg>"#;
pub(crate) const COPY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="7.5" height="8" rx="1.2"/><path d="M10.5 5.5V3.7a1.2 1.2 0 0 0-1.2-1.2H4.2A1.2 1.2 0 0 0 3 3.7v6.6a1.2 1.2 0 0 0 1.2 1.2h1.3"/></svg>"#;
pub(crate) const SEARCH_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L13.5 13.5"/></svg>"#;
pub(crate) const ARROW_UP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M8 12.2V3.8"/><path d="M4.3 7.5L8 3.8L11.7 7.5"/></svg>"#;
pub(crate) const QUEUED_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 16" fill="none"><defs><clipPath id="q1"><path clip-rule="evenodd" d="M0 0H20V16H0ZM2.05 5.75H11.75A1.70 1.70 0 0 1 13.45 7.45V13.95A1.70 1.70 0 0 1 11.75 15.65H2.05A1.70 1.70 0 0 1 0.35 13.95V7.45A1.70 1.70 0 0 1 2.05 5.75Z"/></clipPath><clipPath id="q2"><path clip-rule="evenodd" d="M0 0H20V16H0ZM5.15 3.15H14.85A1.70 1.70 0 0 1 16.55 4.85V11.35A1.70 1.70 0 0 1 14.85 13.05H5.15A1.70 1.70 0 0 1 3.45 11.35V4.85A1.70 1.70 0 0 1 5.15 3.15Z"/></clipPath></defs><g clip-path="url(#q2)"><path d="M7.00 2.25A1.25 1.25 0 0 1 8.25 1.00H17.95A1.25 1.25 0 0 1 19.20 2.25V2.45L13.89 5.93Q13.10 6.80 12.31 5.93L7.00 2.45Z" fill="currentColor" fill-opacity="0.38"/><path d="M7.00 2.45L12.31 5.93Q13.10 6.80 13.89 5.93L19.20 2.45V8.75A1.25 1.25 0 0 1 17.95 10.00H8.25A1.25 1.25 0 0 1 7.00 8.75Z" fill="currentColor" fill-opacity="0.24"/></g><g clip-path="url(#q1)"><path d="M3.90 4.85A1.25 1.25 0 0 1 5.15 3.60H14.85A1.25 1.25 0 0 1 16.10 4.85V5.05L10.79 8.53Q10.00 9.40 9.21 8.53L3.90 5.05Z" fill="currentColor" fill-opacity="0.64"/><path d="M3.90 5.05L9.21 8.53Q10.00 9.40 10.79 8.53L16.10 5.05V11.35A1.25 1.25 0 0 1 14.85 12.60H5.15A1.25 1.25 0 0 1 3.90 11.35Z" fill="currentColor" fill-opacity="0.44"/></g><path d="M0.80 7.45A1.25 1.25 0 0 1 2.05 6.20H11.75A1.25 1.25 0 0 1 13.00 7.45V13.95A1.25 1.25 0 0 1 11.75 15.20H2.05A1.25 1.25 0 0 1 0.80 13.95Z" fill="currentColor" fill-opacity="0.72"/><path d="M0.80 7.45A1.25 1.25 0 0 1 2.05 6.20H11.75A1.25 1.25 0 0 1 13.00 7.45V7.65L7.69 11.13Q6.90 12.00 6.11 11.13L0.80 7.65Z" fill="currentColor"/></svg>"#;
pub(crate) const CLOSE_SVG: &[u8] = include_bytes!("../assets/icons/close.svg");
pub(crate) const ALERT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M8 5v3.5"/><circle cx="8" cy="11.2" r="0.6" fill="currentColor"/></svg>"#;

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
    pub ui_zoom: f32,
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub icon_scale: f32,
}

impl Global for ChatTheme {}

impl Default for ChatTheme {
    fn default() -> Self {
        Self::vesper()
    }
}

impl ChatTheme {
    /// Returns the sanitized UI zoom multiplier (`1.0` at default zoom).
    #[inline]
    pub fn zoom(&self) -> f32 {
        if self.ui_zoom.is_finite() && self.ui_zoom > 0.0 {
            self.ui_zoom
        } else {
            1.0
        }
    }

    /// Returns the sanitized base chat body font size at 100% zoom (`13.5` by default).
    #[inline]
    pub fn base_font_size(&self) -> f32 {
        if self.font_size.is_finite() && self.font_size > 0.0 {
            self.font_size.clamp(9.0, 32.0)
        } else {
            13.5
        }
    }

    /// Returns the combined text scale factor (`(font_size / 13.5) * zoom`).
    #[inline]
    pub fn text_scale(&self) -> f32 {
        (self.base_font_size() / 13.5) * self.zoom()
    }

    /// Scales a chat-relative pixel dimension (at default 13.5px body / 100% zoom).
    #[inline]
    pub fn scaled_px(&self, base_px: f32) -> Pixels {
        px(base_px * self.text_scale())
    }

    /// Returns an emphasized font weight heavier than [`Self::font_weight`].
    #[inline]
    pub fn bold_weight(&self) -> FontWeight {
        if self.font_weight.0 >= FontWeight::BOLD.0 {
            FontWeight::EXTRA_BOLD
        } else if self.font_weight.0 >= FontWeight::SEMIBOLD.0 {
            FontWeight::BOLD
        } else {
            FontWeight::SEMIBOLD
        }
    }

    /// Returns `true` when all color tokens (including syntax palette colors) match `other`,
    /// ignoring zoom and font/line-height metric fields.
    pub(crate) fn colors_eq(&self, other: &Self) -> bool {
        let Self {
            is_dark,
            bg,
            surface,
            surface_elevated,
            control,
            hover,
            hover_strong,
            border,
            border_strong,
            border_subtle,
            fg,
            text,
            muted,
            dim,
            accent,
            accent_fg,
            accent_hover,
            accent_tint_bg,
            accent_tint_hover_bg,
            accent_tint_border,
            selection_bg,
            success,
            success_bg,
            success_border,
            danger,
            danger_bg,
            danger_hover_bg,
            danger_border,
            info,
            info_bg,
            purple,
            purple_bg,
            search_match_bg,
            search_match_active_bg,
            user_bubble_bg,
            user_bubble_hover_bg,
            active_row_bg,
            scrollbar,
            overlay_scrim,
            syntax: _,
            ui_zoom: _,
            font_size: _,
            font_weight: _,
            icon_scale: _,
        } = self;

        *is_dark == other.is_dark
            && *bg == other.bg
            && *surface == other.surface
            && *surface_elevated == other.surface_elevated
            && *control == other.control
            && *hover == other.hover
            && *hover_strong == other.hover_strong
            && *border == other.border
            && *border_strong == other.border_strong
            && *border_subtle == other.border_subtle
            && *fg == other.fg
            && *text == other.text
            && *muted == other.muted
            && *dim == other.dim
            && *accent == other.accent
            && *accent_fg == other.accent_fg
            && *accent_hover == other.accent_hover
            && *accent_tint_bg == other.accent_tint_bg
            && *accent_tint_hover_bg == other.accent_tint_hover_bg
            && *accent_tint_border == other.accent_tint_border
            && *selection_bg == other.selection_bg
            && *success == other.success
            && *success_bg == other.success_bg
            && *success_border == other.success_border
            && *danger == other.danger
            && *danger_bg == other.danger_bg
            && *danger_hover_bg == other.danger_hover_bg
            && *danger_border == other.danger_border
            && *info == other.info
            && *info_bg == other.info_bg
            && *purple == other.purple
            && *purple_bg == other.purple_bg
            && *search_match_bg == other.search_match_bg
            && *search_match_active_bg == other.search_match_active_bg
            && *user_bubble_bg == other.user_bubble_bg
            && *user_bubble_hover_bg == other.user_bubble_hover_bg
            && *active_row_bg == other.active_row_bg
            && *scrollbar == other.scrollbar
            && *overlay_scrim == other.overlay_scrim
            && multibuffer_colors_eq(&self.syntax, &other.syntax)
    }

    /// Returns `true` when zoom and typography metric fields match `other`.
    pub(crate) fn metrics_eq(&self, other: &Self) -> bool {
        (self.zoom() - other.zoom()).abs() <= 0.001
            && (self.base_font_size() - other.base_font_size()).abs() <= 0.001
            && self.font_weight == other.font_weight
            && (self.icon_scale - other.icon_scale).abs() <= 0.001
            && multibuffer_metrics_eq(&self.syntax, &other.syntax)
    }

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
            ui_zoom: 1.0,
            font_size: 13.5,
            font_weight: FontWeight::NORMAL,
            icon_scale: 1.0,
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

pub(crate) fn multibuffer_colors_eq(a: &MultiBufferTheme, b: &MultiBufferTheme) -> bool {
    let MultiBufferTheme {
        bg_editor,
        bg_file_header,
        bg_hunk_header,
        bg_line_added,
        bg_line_deleted,
        bg_word_added,
        bg_word_deleted,
        border,
        cursor,
        selection_bg,
        fg_primary,
        fg_secondary,
        fg_muted,
        fg_added,
        fg_deleted,
        fg_hunk,
        badge_modified_bg,
        badge_modified_fg,
        badge_added_bg,
        badge_added_fg,
        badge_deleted_bg,
        badge_deleted_fg,
        syn_keyword,
        syn_type,
        syn_function,
        syn_string,
        syn_number,
        syn_comment,
        syn_property,
        syn_operator,
        syn_punctuation,
        font_size: _,
        gutter_font_size: _,
        line_height: _,
        ui_zoom: _,
        font_weight: _,
    } = a;

    *bg_editor == b.bg_editor
        && *bg_file_header == b.bg_file_header
        && *bg_hunk_header == b.bg_hunk_header
        && *bg_line_added == b.bg_line_added
        && *bg_line_deleted == b.bg_line_deleted
        && *bg_word_added == b.bg_word_added
        && *bg_word_deleted == b.bg_word_deleted
        && *border == b.border
        && *cursor == b.cursor
        && *selection_bg == b.selection_bg
        && *fg_primary == b.fg_primary
        && *fg_secondary == b.fg_secondary
        && *fg_muted == b.fg_muted
        && *fg_added == b.fg_added
        && *fg_deleted == b.fg_deleted
        && *fg_hunk == b.fg_hunk
        && *badge_modified_bg == b.badge_modified_bg
        && *badge_modified_fg == b.badge_modified_fg
        && *badge_added_bg == b.badge_added_bg
        && *badge_added_fg == b.badge_added_fg
        && *badge_deleted_bg == b.badge_deleted_bg
        && *badge_deleted_fg == b.badge_deleted_fg
        && *syn_keyword == b.syn_keyword
        && *syn_type == b.syn_type
        && *syn_function == b.syn_function
        && *syn_string == b.syn_string
        && *syn_number == b.syn_number
        && *syn_comment == b.syn_comment
        && *syn_property == b.syn_property
        && *syn_operator == b.syn_operator
        && *syn_punctuation == b.syn_punctuation
}

pub(crate) fn multibuffer_metrics_eq(a: &MultiBufferTheme, b: &MultiBufferTheme) -> bool {
    (a.font_size - b.font_size).abs() <= 0.001
        && (a.gutter_font_size - b.gutter_font_size).abs() <= 0.001
        && (a.line_height - b.line_height).abs() <= 0.001
        && (a.ui_zoom - b.ui_zoom).abs() <= 0.001
        && a.font_weight == b.font_weight
}
