//! What a panel can display.

use gpui::{Rgba, rgb};

use crate::icons::Icon;

/// The kinds of content that can be assigned to a panel slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelContent {
    Projects,
    Changes,
    Files,
    History,
    Editor,
    Agent,
    Terminal,
    Settings,
}

impl PanelContent {
    /// Every kind of content, in display order.
    pub const ALL: [Self; 8] = [
        Self::Projects,
        Self::Changes,
        Self::Files,
        Self::History,
        Self::Editor,
        Self::Agent,
        Self::Terminal,
        Self::Settings,
    ];

    /// Number of content kinds.
    pub const COUNT: usize = Self::ALL.len();

    /// Position in [`Self::ALL`], usable as an array index.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Stable string key used when persisting panel state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Projects => "projects",
            Self::Changes => "changes",
            Self::Files => "files",
            Self::History => "history",
            Self::Editor => "editor",
            Self::Agent => "agent",
            Self::Terminal => "terminal",
            Self::Settings => "settings",
        }
    }

    /// Parses a key produced by [`Self::as_str`].
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "projects" => Some(Self::Projects),
            "changes" => Some(Self::Changes),
            "files" => Some(Self::Files),
            "history" => Some(Self::History),
            "editor" => Some(Self::Editor),
            "agent" => Some(Self::Agent),
            "terminal" => Some(Self::Terminal),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Changes => "Changes",
            Self::Files => "Files",
            Self::History => "History",
            Self::Editor => "Editor",
            Self::Agent => "Agent",
            Self::Terminal => "Terminal",
            Self::Settings => "Settings",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Projects => "Projects & active or recent agent sessions",
            Self::Changes => "Git modified files & diff status",
            Self::Files => "Project file tree & workspace explorer",
            Self::History => "Git commit history & visual graph",
            Self::Editor => "Multi-buffer unified & split diff viewer",
            Self::Agent => "AI coding sessions & chat",
            Self::Terminal => "Integrated interactive shell terminal",
            Self::Settings => "Themes, editor, terminal & workspace settings",
        }
    }

    pub const fn icon(self) -> Icon {
        match self {
            Self::Projects => Icon::FolderOpen,
            Self::Changes => Icon::Changes,
            Self::Files => Icon::Files,
            Self::History => Icon::History,
            Self::Editor => Icon::Editor,
            Self::Agent => Icon::Agent,
            Self::Terminal => Icon::Terminal,
            Self::Settings => Icon::Settings,
        }
    }

    pub fn accent_color(self) -> Rgba {
        rgb(match self {
            Self::Projects => 0xEAB308,
            Self::Changes => 0xF97316,
            Self::Files => 0x14B8A6,
            Self::History => 0x6366F1,
            Self::Editor => 0x3B82F6,
            Self::Agent => 0xA855F7,
            Self::Terminal => 0x22C55E,
            Self::Settings => 0x38BDF8,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn indices_match_display_order() {
        for (position, content) in PanelContent::ALL.iter().enumerate() {
            assert_eq!(content.index(), position);
        }
    }

    #[test]
    fn titles_are_unique_and_non_empty() {
        let titles: HashSet<_> = PanelContent::ALL.iter().map(|c| c.title()).collect();
        assert_eq!(titles.len(), PanelContent::COUNT);
        assert!(titles.iter().all(|title| !title.is_empty()));
    }

    #[test]
    fn every_content_has_a_description() {
        assert!(
            PanelContent::ALL
                .iter()
                .all(|c| !c.description().is_empty())
        );
    }
}
