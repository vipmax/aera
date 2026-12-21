//! Application settings model, SQLite persistence, theme conversion, and search catalog.

#[cfg(test)]
use std::path::Path;
use std::sync::Arc;

use aera_agent_chat::{
    AgentRole, AgentSystemPromptConfig, AgentSystemPromptMode, ChatLayoutWidths, ChatTheme,
    clamp_optional_chat_width, default_agent_roles, normalize_agent_roles,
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
    pub restore_last_project: bool,
    pub remember_window_bounds: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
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
            restore_last_project: true,
            remember_window_bounds: true,
        }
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
