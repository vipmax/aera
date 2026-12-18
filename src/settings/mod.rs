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

pub const MIN_LINE_HEIGHT: f32 = 14.0;
pub const MAX_LINE_HEIGHT: f32 = 32.0;
pub const DEFAULT_LINE_HEIGHT: f32 = 19.0;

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
    pub editor_font_size: f32,
    pub editor_line_height: f32,
    pub terminal_font_size: f32,
    pub terminal_default_mode: TerminalModeSetting,
    pub terminal_shell: String,
    pub history_show_graph: bool,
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
            editor_font_size: DEFAULT_FONT_SIZE,
            editor_line_height: DEFAULT_LINE_HEIGHT,
            terminal_font_size: DEFAULT_FONT_SIZE,
            terminal_default_mode: TerminalModeSetting::MultiBuffer,
            terminal_shell: String::new(),
            history_show_graph: true,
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
        self.terminal_shell = self.terminal_shell.trim().to_string();
        self.agent_chat_text_width = clamp_optional_chat_width(self.agent_chat_text_width);
        self.agent_chat_tool_width = clamp_optional_chat_width(self.agent_chat_tool_width);
        self.agent_system_prompt = self.agent_system_prompt.trim().to_string();
        self.agent_roles = normalize_agent_roles(self.agent_roles);
        self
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
