use gpui::{FontWeight, Rgba, rgb, rgba};

/// Color palette used to render [`crate::MultiBufferView`].
#[derive(Clone, Debug, PartialEq)]
pub struct MultiBufferTheme {
    pub bg_editor: Rgba,
    pub bg_file_header: Rgba,
    pub bg_hunk_header: Rgba,
    pub bg_line_added: Rgba,
    pub bg_line_deleted: Rgba,
    pub bg_word_added: Rgba,
    pub bg_word_deleted: Rgba,
    pub border: Rgba,
    pub cursor: Rgba,
    pub selection_bg: Rgba,

    pub fg_primary: Rgba,
    pub fg_secondary: Rgba,
    pub fg_muted: Rgba,
    pub fg_added: Rgba,
    pub fg_deleted: Rgba,
    pub fg_hunk: Rgba,

    pub badge_modified_bg: Rgba,
    pub badge_modified_fg: Rgba,
    pub badge_added_bg: Rgba,
    pub badge_added_fg: Rgba,
    pub badge_deleted_bg: Rgba,
    pub badge_deleted_fg: Rgba,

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
    pub gutter_font_size: f32,
    pub line_height: f32,
    pub ui_zoom: f32,
    pub font_weight: FontWeight,
}

impl Default for MultiBufferTheme {
    fn default() -> Self {
        Self::vesper()
    }
}

impl MultiBufferTheme {
    /// Returns the sanitized UI zoom factor for headers and chrome (`1.0` at default zoom).
    #[inline]
    pub fn zoom(&self) -> f32 {
        if self.ui_zoom.is_finite() && self.ui_zoom > 0.0 {
            self.ui_zoom
        } else {
            1.0
        }
    }

    /// Returns the file header row height scaled by [`Self::zoom`].
    #[inline]
    pub fn header_height(&self) -> f32 {
        (crate::element::HEADER_HEIGHT * self.zoom()).round()
    }

    /// Deep pitch-black Vesper dark theme.
    pub fn vesper() -> Self {
        Self {
            bg_editor: rgb(0x101010),
            bg_file_header: rgb(0x141414),
            bg_hunk_header: rgb(0x121212),
            bg_line_added: rgba(0x99ffe426),
            bg_line_deleted: rgba(0xff808026),
            bg_word_added: rgba(0x99ffe459),
            bg_word_deleted: rgba(0xff808059),
            border: rgb(0x282828),
            cursor: rgb(0xffc799),
            selection_bg: rgba(0x273747bf),

            fg_primary: rgb(0xffffff),
            fg_secondary: rgb(0xb2b2b2),
            fg_muted: rgb(0x666666),
            fg_added: rgb(0x99ffe4),
            fg_deleted: rgb(0xff8080),
            fg_hunk: rgb(0xa0a0a0),

            badge_modified_bg: rgb(0x282828),
            badge_modified_fg: rgb(0xffc799),
            badge_added_bg: rgb(0x192e26),
            badge_added_fg: rgb(0x99ffe4),
            badge_deleted_bg: rgb(0x342121),
            badge_deleted_fg: rgb(0xff8080),

            syn_keyword: rgb(0xa0a0a0),
            syn_type: rgb(0xffc799),
            syn_function: rgb(0xffc799),
            syn_string: rgb(0x99ffe4),
            syn_number: rgb(0xffc799),
            syn_comment: rgb(0x666666),
            syn_property: rgb(0xa5fcb6),
            syn_operator: rgb(0xa0a0a0),
            syn_punctuation: rgb(0xa0a0a0),

            font_size: 12.0,
            gutter_font_size: 11.0,
            line_height: 19.0,
            ui_zoom: 1.0,
            font_weight: FontWeight::NORMAL,
        }
    }

    /// Unified warm gray dark theme.
    pub fn unified_dark() -> Self {
        Self {
            bg_editor: rgb(0x2b2928),
            bg_file_header: rgb(0x2b2928),
            bg_hunk_header: rgb(0x262423),
            bg_line_added: rgb(0x233a2a),
            bg_line_deleted: rgb(0x412227),
            bg_word_added: rgba(0x47c77059),
            bg_word_deleted: rgba(0xeb526159),
            border: rgb(0x373534),
            cursor: rgb(0xebedf5),
            selection_bg: rgba(0x3d7ae048),

            fg_primary: rgb(0xebedf5),
            fg_secondary: rgb(0xa0a2aa),
            fg_muted: rgb(0x757a8a),
            fg_added: rgb(0x47c770),
            fg_deleted: rgb(0xeb5261),
            fg_hunk: rgb(0xa0a2aa),

            badge_modified_bg: rgb(0x383534),
            badge_modified_fg: rgb(0xa0a2aa),
            badge_added_bg: rgb(0x283a2e),
            badge_added_fg: rgb(0x47c770),
            badge_deleted_bg: rgb(0x422428),
            badge_deleted_fg: rgb(0xeb5261),

            syn_keyword: rgb(0xf07a94),
            syn_type: rgb(0xebd27a),
            syn_function: rgb(0x6bb8fa),
            syn_string: rgb(0x9ad685),
            syn_number: rgb(0xe6a366),
            syn_comment: rgb(0x808a99),
            syn_property: rgb(0xbcd6f5),
            syn_operator: rgb(0x8ac2e0),
            syn_punctuation: rgb(0xb8c2d6),

            font_size: 12.0,
            gutter_font_size: 11.0,
            line_height: 19.0,
            ui_zoom: 1.0,
            font_weight: FontWeight::NORMAL,
        }
    }
}
