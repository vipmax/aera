use gpui::{Hsla, Rgba, rgb, rgba};

/// Color palette and typography settings used by [`crate::MarkdownPreviewView`].
#[derive(Clone, Debug, PartialEq)]
pub struct MarkdownPreviewTheme {
    pub is_dark: bool,
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface_elevated: Hsla,
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub fg: Hsla,
    pub fg_muted: Hsla,
    pub fg_dim: Hsla,
    pub accent: Hsla,
    pub selection_bg: Hsla,
    pub search_match_bg: Hsla,
    pub search_match_active_bg: Hsla,
    pub code_bg: Hsla,
    pub code_header_bg: Hsla,
    pub inline_code_bg: Hsla,
    pub inline_code_fg: Hsla,
    pub blockquote_border: Hsla,
    pub blockquote_bg: Hsla,
    pub table_header_bg: Hsla,
    pub table_stripe_bg: Hsla,
    pub scrollbar: Hsla,

    pub alert_note: Hsla,
    pub alert_tip: Hsla,
    pub alert_important: Hsla,
    pub alert_warning: Hsla,
    pub alert_caution: Hsla,

    pub syn_keyword: Rgba,
    pub syn_type: Rgba,
    pub syn_function: Rgba,
    pub syn_string: Rgba,
    pub syn_number: Rgba,
    pub syn_comment: Rgba,
    pub syn_property: Rgba,
    pub syn_operator: Rgba,
    pub syn_punctuation: Rgba,

    pub font_size: f32,
    pub code_font_size: f32,
    pub max_width: f32,
}

impl Default for MarkdownPreviewTheme {
    fn default() -> Self {
        Self::vesper()
    }
}

impl MarkdownPreviewTheme {
    /// Default Vesper dark palette matching Aera's dark defaults.
    pub fn vesper() -> Self {
        Self {
            is_dark: true,
            bg: rgb(0x101010).into(),
            surface: rgb(0x161616).into(),
            surface_elevated: rgb(0x1c1c1c).into(),
            border: rgb(0x282828).into(),
            border_subtle: rgb(0x1f1f1f).into(),
            fg: rgb(0xf2f2f2).into(),
            fg_muted: rgb(0xa0a0a0).into(),
            fg_dim: rgb(0x666666).into(),
            accent: rgb(0xffc799).into(),
            selection_bg: rgba(0x273747bf).into(),
            search_match_bg: rgba(0xffc79938).into(),
            search_match_active_bg: rgba(0xffc79978).into(),
            code_bg: rgb(0x141414).into(),
            code_header_bg: rgb(0x1a1a1a).into(),
            inline_code_bg: rgba(0xffffff12).into(),
            inline_code_fg: rgb(0xffc799).into(),
            blockquote_border: rgb(0x3a3a3a).into(),
            blockquote_bg: rgba(0xffffff06).into(),
            table_header_bg: rgb(0x191919).into(),
            table_stripe_bg: rgba(0xffffff05).into(),
            scrollbar: rgba(0xb2b2b24d).into(),

            alert_note: rgb(0x38bdf8).into(),
            alert_tip: rgb(0x4ade80).into(),
            alert_important: rgb(0xc084fc).into(),
            alert_warning: rgb(0xfbbf24).into(),
            alert_caution: rgb(0xf87171).into(),

            syn_keyword: rgb(0xa0a0a0),
            syn_type: rgb(0xffc799),
            syn_function: rgb(0xffc799),
            syn_string: rgb(0x99ffe4),
            syn_number: rgb(0xffc799),
            syn_comment: rgb(0x666666),
            syn_property: rgb(0xa5fcb6),
            syn_operator: rgb(0xa0a0a0),
            syn_punctuation: rgb(0xa0a0a0),

            font_size: 14.0,
            code_font_size: 12.5,
            max_width: 860.0,
        }
    }
}
