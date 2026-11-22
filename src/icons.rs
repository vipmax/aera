//! Embedded SVG icons.

use gpui::{Rgba, Styled, Svg, px, svg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Changes,
    Files,
    History,
    Editor,
    Agent,
    Terminal,
    ChevronRight,
    Close,
    PanelLeftOpen,
    PanelLeftClosed,
    PanelCenterOpen,
    PanelCenterClosed,
    PanelRightOpen,
    PanelRightClosed,
}

impl Icon {
    /// The SVG source, embedded into the binary at compile time.
    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Changes => include_bytes!("../assets/icons/changes.svg"),
            Self::Files => include_bytes!("../assets/icons/files.svg"),
            Self::History => include_bytes!("../assets/icons/history.svg"),
            Self::Editor => include_bytes!("../assets/icons/editor.svg"),
            Self::Agent => include_bytes!("../assets/icons/agent.svg"),
            Self::Terminal => include_bytes!("../assets/icons/terminal.svg"),
            Self::ChevronRight => include_bytes!("../assets/icons/chevron_right.svg"),
            Self::Close => include_bytes!("../assets/icons/close.svg"),
            Self::PanelLeftOpen => include_bytes!("../assets/icons/panel_left_open.svg"),
            Self::PanelLeftClosed => include_bytes!("../assets/icons/panel_left_closed.svg"),
            Self::PanelCenterOpen => include_bytes!("../assets/icons/panel_center_open.svg"),
            Self::PanelCenterClosed => include_bytes!("../assets/icons/panel_center_closed.svg"),
            Self::PanelRightOpen => include_bytes!("../assets/icons/panel_right_open.svg"),
            Self::PanelRightClosed => include_bytes!("../assets/icons/panel_right_closed.svg"),
        }
    }
}

/// Renders `icon` as a square of `size` pixels tinted with `color`.
pub fn render_icon(icon: Icon, size: f32, color: Rgba) -> Svg {
    svg()
        .data(icon.bytes())
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 14] = [
        Icon::Changes,
        Icon::Files,
        Icon::History,
        Icon::Editor,
        Icon::Agent,
        Icon::Terminal,
        Icon::ChevronRight,
        Icon::Close,
        Icon::PanelLeftOpen,
        Icon::PanelLeftClosed,
        Icon::PanelCenterOpen,
        Icon::PanelCenterClosed,
        Icon::PanelRightOpen,
        Icon::PanelRightClosed,
    ];

    #[test]
    fn every_icon_embeds_an_svg_document() {
        for icon in ALL {
            let text = std::str::from_utf8(icon.bytes()).expect("icons are UTF-8");
            assert!(text.contains("<svg"), "{icon:?} is not an SVG");
        }
    }

    #[test]
    fn icons_are_tinted_by_the_text_color_only() {
        for icon in ALL {
            let text = std::str::from_utf8(icon.bytes()).expect("icons are UTF-8");
            assert!(
                !text.contains('#'),
                "{icon:?} hard-codes a colour; use currentColor so the theme tint applies"
            );
            assert!(
                text.contains("currentColor"),
                "{icon:?} never uses currentColor"
            );
        }
    }
}
