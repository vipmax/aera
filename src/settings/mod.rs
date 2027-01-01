//! Application settings model, SQLite persistence, theme conversion, and search catalog.

#[cfg(test)]
use std::path::Path;
use std::sync::Arc;

use aera_agent_chat::{
    AgentRole, AgentSystemPromptConfig, AgentSystemPromptMode, AuraFps, AuraStyle, AuraTransition,
    ChatLayoutWidths, ChatTheme, clamp_optional_chat_width, default_agent_roles,
    normalize_agent_roles,
};
use aera_markdown_preview::MarkdownPreviewTheme;
use aera_multibuffer::MultiBufferTheme;
use aera_terminal::TerminalDisplayMode;
use serde::{Deserialize, Serialize};

use crate::storage::AppDatabase;
#[cfg(test)]
use crate::storage::Database;
use crate::theme::{DEFAULT_THEME_ID, Theme};

pub const MIN_FONT_SIZE: f32 = 9.0;
pub const MAX_FONT_SIZE: f32 = 24.0;
pub const DEFAULT_FONT_SIZE: f32 = 12.0;

pub const MIN_UI_FONT_SIZE: f32 = 9.0;
pub const MAX_UI_FONT_SIZE: f32 = 20.0;
pub const DEFAULT_UI_FONT_SIZE: f32 = 12.0;

pub const MIN_ICON_SIZE: f32 = 10.0;
pub const MAX_ICON_SIZE: f32 = 24.0;
pub const DEFAULT_ICON_SIZE: f32 = 14.0;

pub const MIN_PROJECTS_AVATAR_SIZE: f32 = 10.0;
pub const MAX_PROJECTS_AVATAR_SIZE: f32 = 64.0;
pub const DEFAULT_PROJECTS_AVATAR_SIZE: f32 = 26.0;
pub const PROJECTS_AVATAR_SIZE_STEP: f32 = 2.0;

pub const MIN_PROJECTS_ROW_PADDING: f32 = 0.0;
pub const MAX_PROJECTS_ROW_PADDING: f32 = 16.0;
pub const DEFAULT_PROJECTS_ROW_PADDING: f32 = 4.0;
pub const PROJECTS_ROW_PADDING_STEP: f32 = 1.0;

pub const MIN_PROJECTS_ROW_GAP: f32 = 0.0;
pub const MAX_PROJECTS_ROW_GAP: f32 = 16.0;
pub const DEFAULT_PROJECTS_ROW_GAP: f32 = 2.0;
pub const PROJECTS_ROW_GAP_STEP: f32 = 1.0;

pub const MIN_PROJECTS_FONT_SIZE: f32 = 9.0;
pub const MAX_PROJECTS_FONT_SIZE: f32 = 20.0;
pub const DEFAULT_PROJECTS_FONT_SIZE: f32 = 12.0;
pub const PROJECTS_FONT_SIZE_STEP: f32 = 1.0;

pub const MIN_CHAT_FONT_SIZE: f32 = 10.0;
pub const MAX_CHAT_FONT_SIZE: f32 = 24.0;
pub const DEFAULT_CHAT_FONT_SIZE: f32 = 13.5;
pub const CHAT_FONT_SIZE_STEP: f32 = 0.5;

pub const MIN_LINE_HEIGHT: f32 = 14.0;
pub const MAX_LINE_HEIGHT: f32 = 32.0;
pub const DEFAULT_LINE_HEIGHT: f32 = 19.0;

pub const MIN_UI_ZOOM: f32 = 0.7;
pub const MAX_UI_ZOOM: f32 = 2.0;
pub const DEFAULT_UI_ZOOM: f32 = 1.0;
pub const UI_ZOOM_STEP: f32 = 0.1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontWeightSetting {
    Light,
    #[default]
    #[serde(alias = "regular")]
    Normal,
    Medium,
    #[serde(alias = "semi_bold", alias = "semi-bold")]
    Semibold,
    Bold,
}

impl FontWeightSetting {
    pub const ALL: [Self; 5] = [
        Self::Light,
        Self::Normal,
        Self::Medium,
        Self::Semibold,
        Self::Bold,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Normal => "Regular",
            Self::Medium => "Medium",
            Self::Semibold => "Semibold",
            Self::Bold => "Bold",
        }
    }

    #[must_use]
    pub const fn to_gpui(self) -> gpui::FontWeight {
        match self {
            Self::Light => gpui::FontWeight::LIGHT,
            Self::Normal => gpui::FontWeight::NORMAL,
            Self::Medium => gpui::FontWeight::MEDIUM,
            Self::Semibold => gpui::FontWeight::SEMIBOLD,
            Self::Bold => gpui::FontWeight::BOLD,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalModeSetting {
    #[default]
    MultiBuffer,
    Interactive,
}

impl From<TerminalModeSetting> for TerminalDisplayMode {
    fn from(value: TerminalModeSetting) -> Self {
        match value {
            TerminalModeSetting::MultiBuffer => Self::MultiBuffer,
            TerminalModeSetting::Interactive => Self::Interactive,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockBounceMode {
    Off,
    #[default]
    Once,
    Continuous,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectsIndicatorStyle {
    Dot,
    #[default]
    Spinner,
    Aura,
    Avatar,
}

impl ProjectsIndicatorStyle {
    pub const ALL: [Self; 4] = [Self::Dot, Self::Spinner, Self::Aura, Self::Avatar];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dot => "Dot",
            Self::Spinner => "Spinner",
            Self::Aura => "Aura",
            Self::Avatar => "Avatar",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectsIdleIndicator {
    #[default]
    Hidden,
    MutedDot,
    GreenDot,
}

impl ProjectsIdleIndicator {
    pub const ALL: [Self; 3] = [Self::Hidden, Self::MutedDot, Self::GreenDot];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::MutedDot => "Muted Dot",
            Self::GreenDot => "Green Dot",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectsAvatarPosition {
    #[default]
    Left,
    Right,
}

impl ProjectsAvatarPosition {
    pub const ALL: [Self; 2] = [Self::Left, Self::Right];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectsFolderIconStyle {
    #[default]
    Folder,
    Chevron,
    Hidden,
}

impl ProjectsFolderIconStyle {
    pub const ALL: [Self; 3] = [Self::Folder, Self::Chevron, Self::Hidden];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Folder => "Folder",
            Self::Chevron => "Chevron",
            Self::Hidden => "Hidden",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectsRowLines {
    #[serde(alias = "1", alias = "single")]
    One,
    #[default]
    #[serde(alias = "2", alias = "double")]
    Two,
    #[serde(alias = "3", alias = "triple")]
    Three,
}

impl ProjectsRowLines {
    pub const ALL: [Self; 3] = [Self::One, Self::Two, Self::Three];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::One => "1 Row",
            Self::Two => "2 Rows",
            Self::Three => "3 Rows",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectsPanelPreset {
    Default,
    Minimal,
    Pro,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectsPresetConfig {
    pub indicator_style: ProjectsIndicatorStyle,
    pub aura_style: AuraStyle,
    pub aura_transition: AuraTransition,
    pub aura_fps: AuraFps,
    pub indicator_size: f32,
    pub indicator_position: ProjectsAvatarPosition,
    pub folder_icon: ProjectsFolderIconStyle,
    pub folder_icon_position: ProjectsAvatarPosition,
    pub show_project_path: bool,
    pub show_project_count: bool,
    pub idle_indicator: ProjectsIdleIndicator,
    pub row_lines: ProjectsRowLines,
    pub row_padding: f32,
    pub row_gap: f32,
    pub font_size: f32,
    pub show_status_text: bool,
    pub show_working_label: bool,
    pub show_time: bool,
    pub show_turn_diff: bool,
    pub sort_active_first: bool,
}

impl ProjectsPanelPreset {
    pub const ALL: [Self; 3] = [Self::Default, Self::Minimal, Self::Pro];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Minimal => "Minimal",
            Self::Pro => "Pro",
        }
    }

    #[must_use]
    pub const fn config(self) -> ProjectsPresetConfig {
        match self {
            Self::Default => ProjectsPresetConfig {
                indicator_style: ProjectsIndicatorStyle::Spinner,
                aura_style: AuraStyle::Plasma,
                aura_transition: AuraTransition::Disperse,
                aura_fps: AuraFps::Fps15,
                indicator_size: 16.0,
                indicator_position: ProjectsAvatarPosition::Left,
                folder_icon: ProjectsFolderIconStyle::Folder,
                folder_icon_position: ProjectsAvatarPosition::Left,
                show_project_path: true,
                show_project_count: true,
                idle_indicator: ProjectsIdleIndicator::Hidden,
                row_lines: ProjectsRowLines::Two,
                row_padding: DEFAULT_PROJECTS_ROW_PADDING,
                row_gap: DEFAULT_PROJECTS_ROW_GAP,
                font_size: DEFAULT_PROJECTS_FONT_SIZE,
                show_status_text: true,
                show_working_label: true,
                show_time: true,
                show_turn_diff: false,
                sort_active_first: false,
            },
            Self::Minimal => ProjectsPresetConfig {
                indicator_style: ProjectsIndicatorStyle::Aura,
                aura_style: AuraStyle::Pulse,
                aura_transition: AuraTransition::Fade,
                aura_fps: AuraFps::Fps15,
                indicator_size: 26.0,
                indicator_position: ProjectsAvatarPosition::Left,
                folder_icon: ProjectsFolderIconStyle::Chevron,
                folder_icon_position: ProjectsAvatarPosition::Left,
                show_project_path: false,
                show_project_count: false,
                idle_indicator: ProjectsIdleIndicator::Hidden,
                row_lines: ProjectsRowLines::One,
                row_padding: 4.0,
                row_gap: 2.0,
                font_size: 12.0,
                show_status_text: false,
                show_working_label: false,
                show_time: true,
                show_turn_diff: false,
                sort_active_first: false,
            },
            Self::Pro => ProjectsPresetConfig {
                indicator_style: ProjectsIndicatorStyle::Avatar,
                aura_style: AuraStyle::Plasma,
                aura_transition: AuraTransition::Disperse,
                aura_fps: AuraFps::Fps15,
                indicator_size: 26.0,
                indicator_position: ProjectsAvatarPosition::Left,
                folder_icon: ProjectsFolderIconStyle::Folder,
                folder_icon_position: ProjectsAvatarPosition::Left,
                show_project_path: true,
                show_project_count: true,
                idle_indicator: ProjectsIdleIndicator::MutedDot,
                row_lines: ProjectsRowLines::Three,
                row_padding: 6.0,
                row_gap: 3.0,
                font_size: 13.0,
                show_status_text: true,
                show_working_label: true,
                show_time: true,
                show_turn_diff: true,
                sort_active_first: true,
            },
        }
    }

    #[must_use]
    pub fn matching(settings: &AppSettings) -> Option<Self> {
        Self::ALL.into_iter().find(|p| {
            let cfg = p.config();
            settings.projects_indicator_style == cfg.indicator_style
                && settings.projects_aura_style == cfg.aura_style
                && settings.projects_aura_transition == cfg.aura_transition
                && settings.projects_aura_fps == cfg.aura_fps
                && (settings.projects_avatar_size - cfg.indicator_size).abs() < 0.01
                && settings.projects_avatar_position == cfg.indicator_position
                && settings.projects_folder_icon == cfg.folder_icon
                && settings.projects_folder_icon_position == cfg.folder_icon_position
                && settings.projects_show_project_path == cfg.show_project_path
                && settings.projects_show_project_count == cfg.show_project_count
                && settings.projects_idle_indicator == cfg.idle_indicator
                && settings.projects_row_lines == cfg.row_lines
                && (settings.projects_row_padding - cfg.row_padding).abs() < 0.01
                && (settings.projects_row_gap - cfg.row_gap).abs() < 0.01
                && (settings.projects_font_size - cfg.font_size).abs() < 0.01
                && settings.projects_show_status_text == cfg.show_status_text
                && settings.projects_show_working_label == cfg.show_working_label
                && settings.projects_show_time == cfg.show_time
                && settings.projects_show_turn_diff == cfg.show_turn_diff
                && settings.projects_sort_active_first == cfg.sort_active_first
        })
    }

    pub fn apply(self, settings: &mut AppSettings) {
        let cfg = self.config();
        settings.projects_indicator_style = cfg.indicator_style;
        settings.projects_aura_style = cfg.aura_style;
        settings.projects_aura_transition = cfg.aura_transition;
        settings.projects_aura_fps = cfg.aura_fps;
        settings.projects_avatar_size = cfg.indicator_size;
        settings.projects_avatar_position = cfg.indicator_position;
        settings.projects_folder_icon = cfg.folder_icon;
        settings.projects_folder_icon_position = cfg.folder_icon_position;
        settings.projects_show_project_path = cfg.show_project_path;
        settings.projects_show_project_count = cfg.show_project_count;
        settings.projects_idle_indicator = cfg.idle_indicator;
        settings.projects_row_lines = cfg.row_lines;
        settings.projects_row_padding = cfg.row_padding;
        settings.projects_row_gap = cfg.row_gap;
        settings.projects_font_size = cfg.font_size;
        settings.projects_show_status_text = cfg.show_status_text;
        settings.projects_show_working_label = cfg.show_working_label;
        settings.projects_show_time = cfg.show_time;
        settings.projects_show_turn_diff = cfg.show_turn_diff;
        settings.projects_sort_active_first = cfg.sort_active_first;
    }
}

/// Persisted user-facing preferences for `aera`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme_id: String,
    pub ui_zoom: f32,
    pub ui_font_size: f32,
    pub ui_font_weight: FontWeightSetting,
    pub ui_icon_size: f32,
    pub editor_font_size: f32,
    pub editor_line_height: f32,
    pub editor_font_weight: FontWeightSetting,
    pub terminal_font_size: f32,
    pub terminal_font_weight: FontWeightSetting,
    pub terminal_default_mode: TerminalModeSetting,
    pub terminal_shell: String,
    pub history_show_graph: bool,
    pub agent_chat_font_size: f32,
    pub agent_chat_font_weight: FontWeightSetting,
    pub agent_chat_text_width: Option<f32>,
    pub agent_chat_tool_width: Option<f32>,
    pub agent_chat_smooth_scroll: bool,
    pub agent_system_prompt: String,
    pub agent_system_prompt_mode: AgentSystemPromptMode,
    #[serde(default = "default_agent_roles")]
    pub agent_roles: Vec<AgentRole>,
    pub agent_dock_bounce: DockBounceMode,
    pub projects_indicator_style: ProjectsIndicatorStyle,
    pub projects_aura_style: AuraStyle,
    pub projects_aura_transition: AuraTransition,
    pub projects_aura_fps: AuraFps,
    pub projects_idle_indicator: ProjectsIdleIndicator,
    pub projects_avatar_size: f32,
    pub projects_avatar_position: ProjectsAvatarPosition,
    pub projects_folder_icon: ProjectsFolderIconStyle,
    pub projects_folder_icon_position: ProjectsAvatarPosition,
    pub projects_show_project_path: bool,
    pub projects_show_project_count: bool,
    pub projects_row_lines: ProjectsRowLines,
    pub projects_row_padding: f32,
    pub projects_row_gap: f32,
    pub projects_font_size: f32,
    pub projects_show_status_text: bool,
    pub projects_show_working_label: bool,
    pub projects_show_time: bool,
    pub projects_show_turn_diff: bool,
    pub projects_sort_active_first: bool,
    pub restore_last_project: bool,
    pub remember_window_bounds: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        let mut settings = Self {
            theme_id: DEFAULT_THEME_ID.to_string(),
            ui_zoom: DEFAULT_UI_ZOOM,
            ui_font_size: DEFAULT_UI_FONT_SIZE,
            ui_font_weight: FontWeightSetting::default(),
            ui_icon_size: DEFAULT_ICON_SIZE,
            editor_font_size: DEFAULT_FONT_SIZE,
            editor_line_height: DEFAULT_LINE_HEIGHT,
            editor_font_weight: FontWeightSetting::default(),
            terminal_font_size: DEFAULT_FONT_SIZE,
            terminal_font_weight: FontWeightSetting::default(),
            terminal_default_mode: TerminalModeSetting::MultiBuffer,
            terminal_shell: String::new(),
            history_show_graph: true,
            agent_chat_font_size: DEFAULT_CHAT_FONT_SIZE,
            agent_chat_font_weight: FontWeightSetting::default(),
            agent_chat_text_width: None,
            agent_chat_tool_width: None,
            agent_chat_smooth_scroll: true,
            agent_system_prompt: String::new(),
            agent_system_prompt_mode: AgentSystemPromptMode::Append,
            agent_roles: default_agent_roles(),
            agent_dock_bounce: DockBounceMode::Once,
            projects_indicator_style: ProjectsIndicatorStyle::default(),
            projects_aura_style: AuraStyle::default(),
            projects_aura_transition: AuraTransition::default(),
            projects_aura_fps: AuraFps::default(),
            projects_idle_indicator: ProjectsIdleIndicator::default(),
            projects_avatar_size: DEFAULT_PROJECTS_AVATAR_SIZE,
            projects_avatar_position: ProjectsAvatarPosition::default(),
            projects_folder_icon: ProjectsFolderIconStyle::default(),
            projects_folder_icon_position: ProjectsAvatarPosition::default(),
            projects_show_project_path: true,
            projects_show_project_count: true,
            projects_row_lines: ProjectsRowLines::default(),
            projects_row_padding: DEFAULT_PROJECTS_ROW_PADDING,
            projects_row_gap: DEFAULT_PROJECTS_ROW_GAP,
            projects_font_size: DEFAULT_PROJECTS_FONT_SIZE,
            projects_show_status_text: true,
            projects_show_working_label: true,
            projects_show_time: true,
            projects_show_turn_diff: false,
            projects_sort_active_first: false,
            restore_last_project: true,
            remember_window_bounds: true,
        };
        ProjectsPanelPreset::Minimal.apply(&mut settings);
        settings
    }
}

impl AppSettings {
    /// Clamps numeric fields to valid ranges and normalizes unknown theme ids.
    pub fn clamped(mut self) -> Self {
        if Theme::by_id(&self.theme_id).is_none() {
            self.theme_id = DEFAULT_THEME_ID.to_string();
        }
        self.ui_zoom =
            (clamp_finite(self.ui_zoom, MIN_UI_ZOOM, MAX_UI_ZOOM, DEFAULT_UI_ZOOM) * 100.0).round()
                / 100.0;
        self.ui_font_size = clamp_finite(
            self.ui_font_size,
            MIN_UI_FONT_SIZE,
            MAX_UI_FONT_SIZE,
            DEFAULT_UI_FONT_SIZE,
        )
        .round();
        self.ui_icon_size = clamp_finite(
            self.ui_icon_size,
            MIN_ICON_SIZE,
            MAX_ICON_SIZE,
            DEFAULT_ICON_SIZE,
        )
        .round();
        self.editor_font_size = clamp_finite(
            self.editor_font_size,
            MIN_FONT_SIZE,
            MAX_FONT_SIZE,
            DEFAULT_FONT_SIZE,
        )
        .round();
        let min_lh = (self.editor_font_size + 2.0).max(MIN_LINE_HEIGHT);
        self.editor_line_height = clamp_finite(
            self.editor_line_height,
            min_lh,
            MAX_LINE_HEIGHT,
            DEFAULT_LINE_HEIGHT,
        )
        .round();
        self.terminal_font_size = clamp_finite(
            self.terminal_font_size,
            MIN_FONT_SIZE,
            MAX_FONT_SIZE,
            DEFAULT_FONT_SIZE,
        )
        .round();
        self.agent_chat_font_size = (clamp_finite(
            self.agent_chat_font_size,
            MIN_CHAT_FONT_SIZE,
            MAX_CHAT_FONT_SIZE,
            DEFAULT_CHAT_FONT_SIZE,
        ) * 2.0)
            .round()
            / 2.0;
        self.terminal_shell = self.terminal_shell.trim().to_string();
        self.projects_avatar_size = clamp_finite(
            self.projects_avatar_size,
            MIN_PROJECTS_AVATAR_SIZE,
            MAX_PROJECTS_AVATAR_SIZE,
            DEFAULT_PROJECTS_AVATAR_SIZE,
        )
        .round()
            + 0.0;
        self.projects_row_padding = clamp_finite(
            self.projects_row_padding,
            MIN_PROJECTS_ROW_PADDING,
            MAX_PROJECTS_ROW_PADDING,
            DEFAULT_PROJECTS_ROW_PADDING,
        )
        .round()
            + 0.0;
        self.projects_row_gap = clamp_finite(
            self.projects_row_gap,
            MIN_PROJECTS_ROW_GAP,
            MAX_PROJECTS_ROW_GAP,
            DEFAULT_PROJECTS_ROW_GAP,
        )
        .round()
            + 0.0;
        self.projects_font_size = clamp_finite(
            self.projects_font_size,
            MIN_PROJECTS_FONT_SIZE,
            MAX_PROJECTS_FONT_SIZE,
            DEFAULT_PROJECTS_FONT_SIZE,
        )
        .round()
            + 0.0;
        self.agent_chat_text_width = clamp_optional_chat_width(self.agent_chat_text_width);
        self.agent_chat_tool_width = clamp_optional_chat_width(self.agent_chat_tool_width);
        self.agent_system_prompt = self.agent_system_prompt.trim().to_string();
        self.agent_roles = normalize_agent_roles(self.agent_roles);
        self
    }

    /// Returns the window root `rem` size in logical pixels combining `ui_font_size` and `ui_zoom`.
    #[must_use]
    pub fn effective_rem_size(&self) -> f32 {
        let zoom = clamp_finite(self.ui_zoom, MIN_UI_ZOOM, MAX_UI_ZOOM, DEFAULT_UI_ZOOM);
        let ui_fs = clamp_finite(
            self.ui_font_size,
            MIN_UI_FONT_SIZE,
            MAX_UI_FONT_SIZE,
            DEFAULT_UI_FONT_SIZE,
        );
        aera_ui::DEFAULT_REM_SIZE * (ui_fs / DEFAULT_UI_FONT_SIZE) * zoom
    }

    /// Returns the global icon scale factor combining `ui_icon_size` and `ui_zoom`.
    #[must_use]
    pub fn effective_icon_scale(&self) -> f32 {
        let zoom = clamp_finite(self.ui_zoom, MIN_UI_ZOOM, MAX_UI_ZOOM, DEFAULT_UI_ZOOM);
        let icon_sz = clamp_finite(
            self.ui_icon_size,
            MIN_ICON_SIZE,
            MAX_ICON_SIZE,
            DEFAULT_ICON_SIZE,
        );
        (icon_sz / DEFAULT_ICON_SIZE) * zoom
    }

    pub fn chat_layout_widths(&self) -> ChatLayoutWidths {
        ChatLayoutWidths {
            text_max_width: self.agent_chat_text_width,
            tool_max_width: self.agent_chat_tool_width,
        }
        .clamped()
    }

    pub fn agent_system_prompt_config(&self) -> Option<AgentSystemPromptConfig> {
        let trimmed = self.agent_system_prompt.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(AgentSystemPromptConfig {
                text: trimmed.to_string(),
                mode: self.agent_system_prompt_mode,
            })
        }
    }

    pub fn resolved_theme(&self) -> &'static Theme {
        Theme::by_id(&self.theme_id).unwrap_or_else(Theme::default_theme)
    }

    pub fn terminal_shell_override(&self) -> Option<String> {
        let trimmed = self.terminal_shell.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    /// Parses serialized application settings JSON, falling back to [`Self::default`].
    pub fn from_json_str(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self::default();
        };
        serde_json::from_str::<Self>(raw).map_or_default(Self::clamped)
    }

    /// Persists clamped application settings asynchronously through `db`.
    pub fn save_to_db(&self, db: &AppDatabase) {
        if let Ok(json) = serde_json::to_string(&self.clone().clamped()) {
            db.save_app_settings_json(json);
        }
    }

    #[cfg(test)]
    pub(super) fn load_from(path: &Path) -> Self {
        let Ok(db) = Database::open(path) else {
            return Self::default();
        };
        let Ok(Some(raw)) = db.load_app_settings_json() else {
            return Self::default();
        };
        Self::from_json_str(Some(&raw))
    }

    #[cfg(test)]
    pub(super) fn save_to(&self, path: &Path) -> rusqlite::Result<()> {
        let mut db = Database::open(path)?;
        let json = serde_json::to_string(&self.clone().clamped())
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        db.save_app_settings_json(&json)
    }

    /// Serializes current preferences (and optional chat avatar size) to YAML.
    pub fn to_yaml(&self, agent_avatar_size: Option<f32>) -> String {
        format_yaml_bundle(self, agent_avatar_size)
    }

    /// Parses settings (and optional chat avatar size) from a YAML document.
    pub fn from_yaml(yaml: &str) -> Result<YamlSettingsBundle, String> {
        parse_yaml_bundle(yaml)
    }
}

mod registry;
#[cfg(test)]
mod tests;
mod theme_adapters;
mod yaml;

#[cfg(test)]
pub use registry::SETTINGS_CATALOG;
pub use registry::{
    SettingCategory, SettingDescriptor, SettingId, filter_settings, filter_shortcuts, filter_themes,
};
use theme_adapters::clamp_finite;
pub use theme_adapters::{chat_theme_from, markdown_preview_theme_from, multibuffer_theme_from};
pub use yaml::YamlSettingsBundle;
use yaml::{format_yaml_bundle, parse_yaml_bundle};
