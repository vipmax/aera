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
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Icon::Changes => include_bytes!("../assets/icons/changes.svg"),
            Icon::Files => include_bytes!("../assets/icons/files.svg"),
            Icon::History => include_bytes!("../assets/icons/history.svg"),
            Icon::Editor => include_bytes!("../assets/icons/editor.svg"),
            Icon::Agent => include_bytes!("../assets/icons/agent.svg"),
            Icon::Terminal => include_bytes!("../assets/icons/terminal.svg"),
            Icon::ChevronRight => include_bytes!("../assets/icons/chevron_right.svg"),
            Icon::Close => include_bytes!("../assets/icons/close.svg"),
            Icon::PanelLeftOpen => include_bytes!("../assets/icons/panel_left_open.svg"),
            Icon::PanelLeftClosed => include_bytes!("../assets/icons/panel_left_closed.svg"),
            Icon::PanelCenterOpen => include_bytes!("../assets/icons/panel_center_open.svg"),
            Icon::PanelCenterClosed => include_bytes!("../assets/icons/panel_center_closed.svg"),
            Icon::PanelRightOpen => include_bytes!("../assets/icons/panel_right_open.svg"),
            Icon::PanelRightClosed => include_bytes!("../assets/icons/panel_right_closed.svg"),
        }
    }
}

pub fn render_icon(icon: Icon, size_px: f32, color: Rgba) -> Svg {
    svg()
        .data(icon.bytes())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}
