#[allow(clippy::wildcard_imports)]
use super::*;

fn color_chroma(c: gpui::Rgba) -> f32 {
    c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b)
}

fn color_distance(a: gpui::Rgba, b: gpui::Rgba) -> f32 {
    (a.r - b.r)
        .abs()
        .max((a.g - b.g).abs())
        .max((a.b - b.b).abs())
}

pub(super) fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    aera_text::clamp_finite_f32_or(value, min, max, fallback)
}

/// Builds a [`MultiBufferTheme`] synchronized with the active workspace [`Theme`], typography, and zoom.
pub fn multibuffer_theme_from(
    theme: &Theme,
    font_size: f32,
    line_height: f32,
    ui_zoom: f32,
    font_weight: FontWeightSetting,
) -> MultiBufferTheme {
    let zoom = clamp_finite(ui_zoom, MIN_UI_ZOOM, MAX_UI_ZOOM, DEFAULT_UI_ZOOM);
    let base_font_size = clamp_finite(font_size, MIN_FONT_SIZE, MAX_FONT_SIZE, DEFAULT_FONT_SIZE);
    let base_line_height = clamp_finite(
        line_height,
        (base_font_size + 2.0).max(MIN_LINE_HEIGHT),
        MAX_LINE_HEIGHT,
        DEFAULT_LINE_HEIGHT,
    );
    let font_size = (base_font_size * zoom).clamp(6.0, 48.0);
    let gutter_font_size = ((base_font_size - 1.0).max(8.0) * zoom).clamp(5.0, 46.0);
    let line_height = (base_line_height * zoom)
        .round()
        .clamp((font_size + 2.0).max(10.0), 64.0);

    MultiBufferTheme {
        bg_editor: theme.panel_bg(),
        bg_file_header: theme.panel_header_bg(),
        bg_hunk_header: theme.gutter_background,
        bg_line_added: theme.diff_added_background,
        bg_line_deleted: theme.diff_deleted_background,
        bg_word_added: theme.diff_added_gutter.alpha(0.32),
        bg_word_deleted: theme.diff_deleted_gutter.alpha(0.32),
        border: theme.header_border,
        cursor: theme.accent,
        selection_bg: theme.selection_background,

        fg_primary: theme.foreground,
        fg_secondary: theme.foreground.alpha(0.76),
        fg_muted: theme.gutter_foreground,
        fg_added: theme.diff_added_gutter,
        fg_deleted: theme.diff_deleted_gutter,
        fg_hunk: theme.fold_placeholder_foreground,

        badge_modified_bg: theme.button_bg(),
        badge_modified_fg: theme.diff_modified_gutter,
        badge_added_bg: theme.diff_added_background,
        badge_added_fg: theme.diff_added_gutter,
        badge_deleted_bg: theme.diff_deleted_background,
        badge_deleted_fg: theme.diff_deleted_gutter,

        syn_keyword: theme.keyword,
        syn_type: theme.type_color,
        syn_function: theme.function,
        syn_string: theme.string,
        syn_number: theme.number,
        syn_comment: theme.comment,
        syn_property: theme.property,
        syn_operator: theme.operator_color,
        syn_punctuation: theme.punctuation,

        font_size,
        gutter_font_size,
        line_height,
        ui_zoom: zoom,
        font_weight: font_weight.to_gpui(),
    }
}

/// Builds a [`MarkdownPreviewTheme`] synchronized with the active workspace [`Theme`], editor font size, and zoom.
pub fn markdown_preview_theme_from(
    theme: &Theme,
    editor_font_size: f32,
    ui_zoom: f32,
) -> MarkdownPreviewTheme {
    let zoom = clamp_finite(ui_zoom, MIN_UI_ZOOM, MAX_UI_ZOOM, DEFAULT_UI_ZOOM);
    let base_code_font_size = clamp_finite(
        editor_font_size,
        MIN_FONT_SIZE,
        MAX_FONT_SIZE,
        DEFAULT_FONT_SIZE,
    );
    let base_body_font_size = (base_code_font_size + 2.0).clamp(12.0, 22.0);
    let code_font_size = (base_code_font_size * zoom).clamp(6.0, 48.0);
    let body_font_size = (base_body_font_size * zoom).clamp(8.0, 48.0);
    let bg = theme.panel_bg();
    let surface = theme.card_bg();
    let surface_elevated =
        surface.blend(
            theme
                .foreground
                .alpha(if theme.is_dark { 0.04 } else { 0.03 }),
        );
    let code_bg =
        theme.background.blend(
            theme
                .foreground
                .alpha(if theme.is_dark { 0.025 } else { 0.03 }),
        );
    let code_header_bg = theme.panel_header_bg();

    MarkdownPreviewTheme {
        is_dark: theme.is_dark,
        bg: bg.into(),
        surface: surface.into(),
        surface_elevated: surface_elevated.into(),
        border: theme.header_border.into(),
        border_subtle: bg.blend(theme.foreground.alpha(0.08)).into(),
        fg: theme.foreground.into(),
        fg_muted: bg.blend(theme.foreground.alpha(0.68)).into(),
        fg_dim: bg.blend(theme.foreground.alpha(0.45)).into(),
        accent: theme.accent.into(),
        selection_bg: theme.selection_background.into(),
        search_match_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.24 } else { 0.22 })
            .into(),
        search_match_active_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.48 } else { 0.42 })
            .into(),
        code_bg: code_bg.into(),
        code_header_bg: code_header_bg.into(),
        inline_code_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.075 } else { 0.065 })
            .into(),
        inline_code_fg: theme.accent.into(),
        blockquote_border: theme
            .foreground
            .alpha(if theme.is_dark { 0.24 } else { 0.22 })
            .into(),
        blockquote_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.03 } else { 0.035 })
            .into(),
        table_header_bg: code_header_bg.into(),
        table_stripe_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.025 } else { 0.03 })
            .into(),
        scrollbar: theme.foreground.alpha(0.30).into(),

        alert_note: theme.diff_modified_gutter.into(),
        alert_tip: theme.diff_added_gutter.into(),
        alert_important: theme.keyword.into(),
        alert_warning: theme.accent.into(),
        alert_caution: theme.diff_deleted_gutter.into(),

        syn_keyword: theme.keyword,
        syn_type: theme.type_color,
        syn_function: theme.function,
        syn_string: theme.string,
        syn_number: theme.number,
        syn_comment: theme.comment,
        syn_property: theme.property,
        syn_operator: theme.operator_color,
        syn_punctuation: theme.punctuation,

        font_size: body_font_size,
        code_font_size,
        max_width: 860.0,
    }
}

/// Builds a [`ChatTheme`] synchronized with the active workspace [`Theme`], [`MultiBufferTheme`], zoom, and chat typography.
pub fn chat_theme_from(
    theme: &Theme,
    mb_theme: Arc<MultiBufferTheme>,
    ui_zoom: f32,
    font_size: f32,
    font_weight: FontWeightSetting,
    icon_scale: f32,
) -> ChatTheme {
    let accent_lum = 0.2126 * theme.accent.r + 0.7152 * theme.accent.g + 0.0722 * theme.accent.b;
    let accent_fg = if accent_lum > 0.55 {
        gpui::rgb(0x0B0D12)
    } else {
        gpui::rgb(0xFFFFFF)
    };
    let accent_hover = if theme.is_dark {
        theme.accent.blend(gpui::rgba(0xFFFFFF24))
    } else {
        theme.accent.blend(theme.foreground.alpha(0.14))
    };
    let info_color = if color_distance(theme.diff_modified_gutter, theme.accent) < 0.05
        && theme.diff_modified_gutter.r > theme.diff_modified_gutter.b
    {
        if theme.is_dark {
            gpui::rgb(0x7DD3FC)
        } else {
            gpui::rgb(0x0284C7)
        }
    } else {
        theme.diff_modified_gutter
    };
    let purple_color = if color_chroma(theme.keyword) < 0.08 {
        if theme.is_dark {
            gpui::rgb(0xC084FC)
        } else {
            gpui::rgb(0x7C3AED)
        }
    } else {
        theme.keyword
    };

    ChatTheme {
        is_dark: theme.is_dark,
        bg: theme.background.into(),
        surface: theme.card_bg().into(),
        surface_elevated: theme.card_bg().blend(theme.foreground.alpha(0.035)).into(),
        control: theme.button_bg().into(),
        hover: theme.button_hover_bg().into(),
        hover_strong: theme.background.blend(theme.foreground.alpha(0.18)).into(),
        border: theme.header_border.into(),
        border_strong: theme
            .header_border
            .blend(theme.foreground.alpha(0.14))
            .into(),
        border_subtle: theme.background.blend(theme.foreground.alpha(0.07)).into(),
        fg: theme.foreground.into(),
        text: theme.foreground.alpha(0.92).into(),
        muted: theme.background.blend(theme.foreground.alpha(0.66)).into(),
        dim: theme.background.blend(theme.foreground.alpha(0.45)).into(),
        accent: theme.accent.into(),
        accent_fg: accent_fg.into(),
        accent_hover: accent_hover.into(),
        accent_tint_bg: theme
            .background
            .blend(theme.accent.alpha(if theme.is_dark { 0.14 } else { 0.11 }))
            .into(),
        accent_tint_hover_bg: theme
            .background
            .blend(theme.accent.alpha(if theme.is_dark { 0.22 } else { 0.18 }))
            .into(),
        accent_tint_border: theme
            .background
            .blend(theme.accent.alpha(if theme.is_dark { 0.34 } else { 0.28 }))
            .into(),
        selection_bg: theme.selection_background.into(),
        success: theme.diff_added_gutter.into(),
        success_bg: theme
            .background
            .blend(
                theme
                    .diff_added_gutter
                    .alpha(if theme.is_dark { 0.16 } else { 0.13 }),
            )
            .into(),
        success_border: theme
            .background
            .blend(
                theme
                    .diff_added_gutter
                    .alpha(if theme.is_dark { 0.32 } else { 0.26 }),
            )
            .into(),
        danger: theme.diff_deleted_gutter.into(),
        danger_bg: theme
            .background
            .blend(
                theme
                    .diff_deleted_gutter
                    .alpha(if theme.is_dark { 0.16 } else { 0.12 }),
            )
            .into(),
        danger_hover_bg: theme
            .background
            .blend(
                theme
                    .diff_deleted_gutter
                    .alpha(if theme.is_dark { 0.26 } else { 0.20 }),
            )
            .into(),
        danger_border: theme
            .background
            .blend(
                theme
                    .diff_deleted_gutter
                    .alpha(if theme.is_dark { 0.36 } else { 0.30 }),
            )
            .into(),
        info: info_color.into(),
        info_bg: theme
            .background
            .blend(info_color.alpha(if theme.is_dark { 0.16 } else { 0.12 }))
            .into(),
        purple: purple_color.into(),
        purple_bg: theme
            .background
            .blend(purple_color.alpha(if theme.is_dark { 0.16 } else { 0.12 }))
            .into(),
        search_match_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.25 } else { 0.22 })
            .into(),
        search_match_active_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.45 } else { 0.40 })
            .into(),
        user_bubble_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.035 } else { 0.045 })
            .into(),
        user_bubble_hover_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.06 } else { 0.075 })
            .into(),
        active_row_bg: theme.row_selected_bg().into(),
        scrollbar: theme.foreground.alpha(0.30).into(),
        overlay_scrim: theme
            .background
            .alpha(if theme.is_dark { 0.80 } else { 0.72 })
            .into(),
        syntax: mb_theme,
        ui_zoom: clamp_finite(ui_zoom, MIN_UI_ZOOM, MAX_UI_ZOOM, DEFAULT_UI_ZOOM),
        font_size: clamp_finite(
            font_size,
            MIN_CHAT_FONT_SIZE,
            MAX_CHAT_FONT_SIZE,
            DEFAULT_CHAT_FONT_SIZE,
        ),
        font_weight: font_weight.to_gpui(),
        icon_scale: clamp_finite(icon_scale, 0.4, 4.0, 1.0),
    }
}
