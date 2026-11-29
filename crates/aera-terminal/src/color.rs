//! Terminal color model and theme palette resolution.

use gpui::{Rgba, rgb, rgba};

/// A terminal foreground or background color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TerminalColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Colors used to render both `MultiBuffer` and Interactive terminal views.
#[derive(Clone, Copy, Debug)]
pub struct TerminalTheme {
    pub is_dark: bool,
    pub background: Rgba,
    pub foreground: Rgba,
    pub gutter_foreground: Rgba,
    pub accent: Rgba,
    pub input_background: Rgba,
    pub header_background: Rgba,
    pub header_border: Rgba,
    pub selection_background: Rgba,
    pub cursor_color: Rgba,
    pub success: Rgba,
    pub failure: Rgba,
    pub warning: Rgba,
}

impl Default for TerminalTheme {
    fn default() -> Self {
        Self {
            is_dark: true,
            background: rgb(0x101010),
            foreground: rgb(0xFFFFFF),
            gutter_foreground: rgb(0x505050),
            accent: rgb(0xFFC799),
            input_background: rgb(0x161616),
            header_background: rgb(0x161616),
            header_border: rgba(0xFFFFFF18),
            selection_background: rgba(0xFFC79938),
            cursor_color: rgb(0xFFC799),
            success: rgb(0x22C55E),
            failure: rgb(0xEF4444),
            warning: rgb(0xF59E0B),
        }
    }
}

impl TerminalTheme {
    /// Resolves a [`TerminalColor`] into a concrete [`Rgba`] color.
    pub fn resolve(&self, color: TerminalColor, is_foreground: bool) -> Rgba {
        match color {
            TerminalColor::Default => {
                if is_foreground {
                    self.foreground
                } else {
                    self.background
                }
            }
            TerminalColor::Rgb(r, g, b) => Rgba {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: 1.0,
            },
            TerminalColor::Indexed(idx) => self.resolve_indexed(idx),
        }
    }

    fn resolve_indexed(&self, idx: u8) -> Rgba {
        const DARK_16: [u32; 16] = [
            0x1E1E1E, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xABB2BF,
            0x5C6370, 0xF07178, 0xB5E890, 0xFFD68A, 0x7BC6FF, 0xDC8EF2, 0x6FD5E2, 0xFFFFFF,
        ];
        const LIGHT_16: [u32; 16] = [
            0x000000, 0xCD3131, 0x00BC00, 0x949800, 0x0451A5, 0xBC05BC, 0x0598BC, 0x555555,
            0x666666, 0xCD3131, 0x14CE14, 0xB5BA00, 0x0451A5, 0xBC05BC, 0x0598BC, 0xA5A5A5,
        ];

        if idx < 16 {
            let palette = if self.is_dark { &DARK_16 } else { &LIGHT_16 };
            return rgb(palette[idx as usize]);
        }
        if idx < 232 {
            let c = idx - 16;
            let r = c / 36;
            let g = (c % 36) / 6;
            let b = c % 6;
            let to_u8 = |v: u8| {
                if v == 0 {
                    0.0
                } else {
                    f32::from(55 + v * 40) / 255.0
                }
            };
            return Rgba {
                r: to_u8(r),
                g: to_u8(g),
                b: to_u8(b),
                a: 1.0,
            };
        }
        let gray = f32::from(8 + (idx - 232) * 10) / 255.0;
        Rgba {
            r: gray,
            g: gray,
            b: gray,
            a: 1.0,
        }
    }
}
