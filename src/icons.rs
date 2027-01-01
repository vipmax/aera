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
    Settings,
    Check,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronsUpDown,
    CollapseAll,
    Close,
    Copy,
    Eye,
    FilePlus,
    Folder,
    FolderFilled,
    FolderOpen,
    FolderPlus,
    GitBranch,
    GitGraph,
    Info,
    Pencil,
    Pin,
    Plus,
    Quote,
    Refresh,
    Reset,
    Search,
    Tag,
    Trash,
    PanelLeftOpen,
    PanelLeftClosed,
    PanelCenterOpen,
    PanelCenterClosed,
    PanelRightOpen,
    PanelRightClosed,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    WindowClose,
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
            Self::Settings => include_bytes!("../assets/icons/settings.svg"),
            Self::Check => include_bytes!("../assets/icons/check.svg"),
            Self::ChevronDown => include_bytes!("../assets/icons/chevron_down.svg"),
            Self::ChevronLeft => include_bytes!("../assets/icons/chevron_left.svg"),
            Self::ChevronRight => include_bytes!("../assets/icons/chevron_right.svg"),
            Self::ChevronUp => include_bytes!("../assets/icons/chevron_up.svg"),
            Self::ChevronsUpDown => include_bytes!("../assets/icons/chevrons_up_down.svg"),
            Self::CollapseAll => include_bytes!("../assets/icons/collapse_all.svg"),
            Self::Close => include_bytes!("../assets/icons/close.svg"),
            Self::Copy => include_bytes!("../assets/icons/copy.svg"),
            Self::Eye => include_bytes!("../assets/icons/eye.svg"),
            Self::FilePlus => include_bytes!("../assets/icons/file_plus.svg"),
            Self::Folder => include_bytes!("../assets/icons/folder.svg"),
            Self::FolderFilled => include_bytes!("../assets/icons/folder_filled.svg"),
            Self::FolderOpen => include_bytes!("../assets/icons/folder_open.svg"),
            Self::FolderPlus => include_bytes!("../assets/icons/folder_plus.svg"),
            Self::GitBranch => include_bytes!("../assets/icons/git_branch.svg"),
            Self::GitGraph => include_bytes!("../assets/icons/git_graph.svg"),
            Self::Info => include_bytes!("../assets/icons/info.svg"),
            Self::Pencil => include_bytes!("../assets/icons/pencil.svg"),
            Self::Pin => include_bytes!("../assets/icons/pin.svg"),
            Self::Plus => include_bytes!("../assets/icons/plus.svg"),
            Self::Quote => include_bytes!("../assets/icons/quote.svg"),
            Self::Refresh => include_bytes!("../assets/icons/refresh.svg"),
            Self::Reset => include_bytes!("../assets/icons/reset.svg"),
            Self::Search => include_bytes!("../assets/icons/search.svg"),
            Self::Tag => include_bytes!("../assets/icons/tag.svg"),
            Self::Trash => include_bytes!("../assets/icons/trash.svg"),
            Self::PanelLeftOpen => include_bytes!("../assets/icons/panel_left_open.svg"),
            Self::PanelLeftClosed => include_bytes!("../assets/icons/panel_left_closed.svg"),
            Self::PanelCenterOpen => include_bytes!("../assets/icons/panel_center_open.svg"),
            Self::PanelCenterClosed => include_bytes!("../assets/icons/panel_center_closed.svg"),
            Self::PanelRightOpen => include_bytes!("../assets/icons/panel_right_open.svg"),
            Self::PanelRightClosed => include_bytes!("../assets/icons/panel_right_closed.svg"),
            Self::WindowMinimize => include_bytes!("../assets/icons/window_minimize.svg"),
            Self::WindowMaximize => include_bytes!("../assets/icons/window_maximize.svg"),
            Self::WindowRestore => include_bytes!("../assets/icons/window_restore.svg"),
            Self::WindowClose => include_bytes!("../assets/icons/window_close.svg"),
        }
    }
}

/// Renders `icon` as a square of `size` logical pixels (at default icon size / 100% zoom),
/// scaling with the active icon size and UI zoom.
pub fn render_icon(icon: Icon, size: f32, color: Rgba) -> Svg {
    svg()
        .data(icon.bytes())
        .size(aera_ui::icon_px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// Renders `icon` at an unscaled fixed pixel size (used for native window chrome buttons).
pub fn render_icon_fixed(icon: Icon, size: f32, color: Rgba) -> Svg {
    svg()
        .data(icon.bytes())
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 44] = [
        Icon::Changes,
        Icon::Files,
        Icon::History,
        Icon::Editor,
        Icon::Agent,
        Icon::Terminal,
        Icon::Settings,
        Icon::Check,
        Icon::ChevronDown,
        Icon::ChevronLeft,
        Icon::ChevronRight,
        Icon::ChevronUp,
        Icon::ChevronsUpDown,
        Icon::CollapseAll,
        Icon::Close,
        Icon::Copy,
        Icon::Eye,
        Icon::FilePlus,
        Icon::Folder,
        Icon::FolderFilled,
        Icon::FolderOpen,
        Icon::FolderPlus,
        Icon::GitBranch,
        Icon::GitGraph,
        Icon::Info,
        Icon::Pencil,
        Icon::Pin,
        Icon::Plus,
        Icon::Quote,
        Icon::Refresh,
        Icon::Reset,
        Icon::Search,
        Icon::Tag,
        Icon::Trash,
        Icon::PanelLeftOpen,
        Icon::PanelLeftClosed,
        Icon::PanelCenterOpen,
        Icon::PanelCenterClosed,
        Icon::PanelRightOpen,
        Icon::PanelRightClosed,
        Icon::WindowMinimize,
        Icon::WindowMaximize,
        Icon::WindowRestore,
        Icon::WindowClose,
    ];

    #[test]
    fn every_icon_embeds_an_svg_document() {
        for icon in ALL {
            let text = std::str::from_utf8(icon.bytes()).expect("icons are UTF-8");
            assert!(text.contains("<svg"), "{icon:?} is not an SVG");
        }
    }
}
