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

/// Bitpacked character cell text attributes set by ANSI SGR escape sequences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellAttributes(u8);

impl CellAttributes {
    pub const EMPTY: Self = Self(0);
    const BOLD: u8 = 1 << 0;
    const DIM: u8 = 1 << 1;
    const ITALIC: u8 = 1 << 2;
    const UNDERLINE: u8 = 1 << 3;
    const INVERSE: u8 = 1 << 4;
    const STRIKETHROUGH: u8 = 1 << 5;
    const ALL_MASK: u8 = 0x3F;

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL_MASK)
    }

    #[inline]
    pub const fn bold(self) -> bool {
        (self.0 & Self::BOLD) != 0
    }

    #[inline]
    pub const fn dim(self) -> bool {
        (self.0 & Self::DIM) != 0
    }

    #[inline]
    pub const fn italic(self) -> bool {
        (self.0 & Self::ITALIC) != 0
    }

    #[inline]
    pub const fn underline(self) -> bool {
        (self.0 & Self::UNDERLINE) != 0
    }

    #[inline]
    pub const fn inverse(self) -> bool {
        (self.0 & Self::INVERSE) != 0
    }

    #[inline]
    pub const fn strikethrough(self) -> bool {
        (self.0 & Self::STRIKETHROUGH) != 0
    }

    #[inline]
    pub const fn has_block_span_style(self) -> bool {
        (self.0 & (Self::BOLD | Self::ITALIC | Self::UNDERLINE)) != 0
    }

    #[inline]
    pub const fn with_block_span_flags(self) -> Self {
        Self(self.0 & (Self::BOLD | Self::ITALIC | Self::UNDERLINE))
    }

    #[inline]
    fn set_flag(&mut self, flag: u8, value: bool) {
        if value {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }

    #[inline]
    pub fn set_bold(&mut self, value: bool) {
        self.set_flag(Self::BOLD, value);
    }

    #[inline]
    pub fn set_dim(&mut self, value: bool) {
        self.set_flag(Self::DIM, value);
    }

    #[inline]
    pub fn set_italic(&mut self, value: bool) {
        self.set_flag(Self::ITALIC, value);
    }

    #[inline]
    pub fn set_underline(&mut self, value: bool) {
        self.set_flag(Self::UNDERLINE, value);
    }

    #[inline]
    pub fn set_inverse(&mut self, value: bool) {
        self.set_flag(Self::INVERSE, value);
    }

    #[inline]
    pub fn set_strikethrough(&mut self, value: bool) {
        self.set_flag(Self::STRIKETHROUGH, value);
    }
}

fn parse_extended_color_subparams(sub: &[u16]) -> Option<TerminalColor> {
    let mode = *sub.get(1)?;
    match mode {
        5 => {
            let idx = *sub.get(2)?;
            Some(TerminalColor::Indexed(
                u8::try_from(idx.min(255)).unwrap_or(0),
            ))
        }
        2 => {
            // ITU T.416 allows either 38:2:cs:r:g:b (len >= 6) or 38:2:r:g:b (len == 5)
            let (r, g, b) = if sub.len() >= 6 {
                (*sub.get(3)?, *sub.get(4)?, *sub.get(5)?)
            } else {
                (*sub.get(2)?, *sub.get(3)?, *sub.get(4)?)
            };
            Some(TerminalColor::Rgb(
                u8::try_from(r.min(255)).unwrap_or(0),
                u8::try_from(g.min(255)).unwrap_or(0),
                u8::try_from(b.min(255)).unwrap_or(0),
            ))
        }
        _ => None,
    }
}

fn parse_extended_color<'a>(iter: &mut impl Iterator<Item = &'a [u16]>) -> Option<TerminalColor> {
    let mode = iter.next()?[0];
    match mode {
        5 => {
            let idx = iter.next()?[0];
            Some(TerminalColor::Indexed(
                u8::try_from(idx.min(255)).unwrap_or(0),
            ))
        }
        2 => {
            let r = iter.next()?[0];
            let g = iter.next()?[0];
            let b = iter.next()?[0];
            Some(TerminalColor::Rgb(
                u8::try_from(r.min(255)).unwrap_or(0),
                u8::try_from(g.min(255)).unwrap_or(0),
                u8::try_from(b.min(255)).unwrap_or(0),
            ))
        }
        _ => None,
    }
}

/// Applies ANSI SGR (`ESC [ ... m`) parameters to foreground, background, and cell attributes.
pub fn apply_sgr_params(
    fg: &mut TerminalColor,
    bg: &mut TerminalColor,
    attrs: &mut CellAttributes,
    params: &vte::Params,
) {
    if params.is_empty() {
        *fg = TerminalColor::Default;
        *bg = TerminalColor::Default;
        *attrs = CellAttributes::default();
        return;
    }
    let mut iter = params.iter();
    while let Some(param) = iter.next() {
        let code = param[0];
        match code {
            0 => {
                *fg = TerminalColor::Default;
                *bg = TerminalColor::Default;
                *attrs = CellAttributes::default();
            }
            1 => attrs.set_bold(true),
            2 => attrs.set_dim(true),
            3 => attrs.set_italic(true),
            4 => attrs.set_underline(!(param.len() > 1 && param[1] == 0)),
            7 => attrs.set_inverse(true),
            9 => attrs.set_strikethrough(true),
            22 => {
                attrs.set_bold(false);
                attrs.set_dim(false);
            }
            23 => attrs.set_italic(false),
            24 => attrs.set_underline(false),
            27 => attrs.set_inverse(false),
            29 => attrs.set_strikethrough(false),
            30..=37 => {
                *fg = TerminalColor::Indexed(u8::try_from(code - 30).unwrap_or(7));
            }
            38 => {
                if let Some(color) = if param.len() > 1 {
                    parse_extended_color_subparams(param)
                } else {
                    parse_extended_color(&mut iter)
                } {
                    *fg = color;
                }
            }
            39 => *fg = TerminalColor::Default,
            40..=47 => {
                *bg = TerminalColor::Indexed(u8::try_from(code - 40).unwrap_or(0));
            }
            48 => {
                if let Some(color) = if param.len() > 1 {
                    parse_extended_color_subparams(param)
                } else {
                    parse_extended_color(&mut iter)
                } {
                    *bg = color;
                }
            }
            49 => *bg = TerminalColor::Default,
            90..=97 => {
                *fg = TerminalColor::Indexed(u8::try_from(code - 90 + 8).unwrap_or(15));
            }
            100..=107 => {
                *bg = TerminalColor::Indexed(u8::try_from(code - 100 + 8).unwrap_or(8));
            }
            _ => {}
        }
    }
}
