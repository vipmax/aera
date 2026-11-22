use gpui::{Hsla, rgb};

pub const BG: u32 = 0x101010;
pub const SURFACE: u32 = 0x161616;
pub const CONTROL: u32 = 0x1C1C1C;
pub const HOVER: u32 = 0x232323;
pub const BORDER: u32 = 0x282828;
pub const FG: u32 = 0xFFFFFF;
pub const TEXT: u32 = 0xEAEAEA;
pub const MUTED: u32 = 0xA0A0A0;
pub const DIM: u32 = 0x7E7E7E;
pub const PEACH: u32 = 0xFFC799;
pub const MINT: u32 = 0x99FFE4;
pub const RED: u32 = 0xFF8080;

pub const RUN_PILL_BG: u32 = 0x2F1D4A;
pub const RUN_PILL_FG: u32 = 0xC084FC;
pub const READ_PILL_BG: u32 = 0x152622;
pub const SEARCH_PILL_BG: u32 = 0x172336;
pub const SEARCH_PILL_FG: u32 = 0x7DD3FC;
pub const EDIT_PILL_BG: u32 = 0x2B2016;

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}
