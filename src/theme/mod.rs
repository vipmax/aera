//! Colour themes.

mod palettes;

use gpui::Rgba;

/// Id of the theme used on startup.
pub const DEFAULT_THEME_ID: &str = "vesper";

/// Converts `0xRRGGBB` into an opaque colour.
const fn hex(value: u32) -> Rgba {
    hexa(value, 1.0)
}

/// Converts `0xRRGGBB` plus an alpha in `0.0..=1.0` into a colour.
#[expect(
    clippy::cast_precision_loss,
    reason = "every channel is masked to 8 bits, which f32 represents exactly"
)]
const fn hexa(value: u32, alpha: f32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xFF) as f32 / 255.0,
        g: ((value >> 8) & 0xFF) as f32 / 255.0,
        b: (value & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

/// A complete colour palette.
///
/// The syntax and diff colours are not consumed yet; they are part of the
/// palette so the editor and diff views can adopt the themes without
/// touching the palette data.
#[expect(
    dead_code,
    reason = "palette is complete ahead of the editor and diff views"
)]
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub is_dark: bool,
    pub accent: Rgba,
    pub background: Rgba,
    pub gutter_background: Rgba,
    pub current_line_background: Rgba,
    pub selection_background: Rgba,
    pub header_background: Rgba,
    pub header_border: Rgba,
    pub panel_divider: Option<Rgba>,
    pub foreground: Rgba,
    pub gutter_foreground: Rgba,
    pub gutter_active_foreground: Rgba,
    pub fold_placeholder_foreground: Rgba,
    pub keyword: Rgba,
    pub type_color: Rgba,
    pub function: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub comment: Rgba,
    pub property: Rgba,
    pub operator_color: Rgba,
    pub punctuation: Rgba,
    pub diff_added_gutter: Rgba,
    pub diff_added_background: Rgba,
    pub diff_deleted_gutter: Rgba,
    pub diff_deleted_background: Rgba,
    pub diff_modified_gutter: Rgba,
}

impl Theme {
    /// Every built-in theme.
    pub const ALL: &'static [Self] = palettes::ALL;

    /// Looks a built-in theme up by its id.
    pub fn by_id(id: &str) -> Option<&'static Self> {
        Self::ALL.iter().find(|theme| theme.id == id)
    }

    /// The theme used on startup.
    pub fn default_theme() -> &'static Self {
        Self::by_id(DEFAULT_THEME_ID).unwrap_or(&Self::ALL[0])
    }

    pub fn toolbar_bg(&self) -> Rgba {
        self.background
    }

    pub fn panel_bg(&self) -> Rgba {
        self.background
    }

    pub fn panel_header_bg(&self) -> Rgba {
        self.background
    }

    pub fn row_alt_bg(&self) -> Rgba {
        self.background.blend(self.foreground.alpha(0.025))
    }

    pub fn row_hover_bg(&self) -> Rgba {
        self.current_line_background
    }

    pub fn row_selected_bg(&self) -> Rgba {
        self.background.blend(self.selection_background)
    }

    pub fn button_bg(&self) -> Rgba {
        self.background.blend(self.foreground.alpha(0.06))
    }

    pub fn button_hover_bg(&self) -> Rgba {
        self.background.blend(self.foreground.alpha(0.12))
    }

    pub fn card_bg(&self) -> Rgba {
        self.gutter_background.blend(self.foreground.alpha(0.025))
    }

    pub fn card_hover_bg(&self) -> Rgba {
        self.gutter_background.blend(self.foreground.alpha(0.06))
    }

    pub fn card_border(&self) -> Rgba {
        self.gutter_foreground.alpha(0.18)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn all_30_themes_have_unique_ids() {
        assert_eq!(Theme::ALL.len(), 30);
        let ids: HashSet<_> = Theme::ALL.iter().map(|theme| theme.id).collect();
        assert_eq!(ids.len(), 30);
    }

    #[test]
    fn default_theme_exists() {
        assert_eq!(Theme::default_theme().id, DEFAULT_THEME_ID);
    }

    #[test]
    fn lookup_by_id_round_trips() {
        for theme in Theme::ALL {
            assert_eq!(Theme::by_id(theme.id).map(|t| t.name), Some(theme.name));
        }
        assert!(Theme::by_id("no-such-theme").is_none());
    }

    #[test]
    fn hex_decodes_channels() {
        let colour = hexa(0xFF8000, 0.5);
        assert!((colour.r - 1.0).abs() < 1e-6);
        assert!((colour.g - 128.0 / 255.0).abs() < 1e-6);
        assert!(colour.b.abs() < 1e-6);
        assert!((colour.a - 0.5).abs() < 1e-6);
        assert!((hex(0x000000).a - 1.0).abs() < 1e-6);
    }

    #[test]
    fn palettes_have_valid_channels() {
        for theme in Theme::ALL {
            for colour in [theme.background, theme.foreground, theme.accent] {
                for channel in [colour.r, colour.g, colour.b, colour.a] {
                    assert!((0.0..=1.0).contains(&channel), "{}", theme.id);
                }
            }
        }
    }

    #[test]
    fn dark_flag_matches_background_luminance() {
        for theme in Theme::ALL {
            let bg = theme.background;
            let luminance = 0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b;
            assert_eq!(theme.is_dark, luminance < 0.5, "{}", theme.id);
        }
    }
}
