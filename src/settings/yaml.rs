use aera_agent_chat::{AgentRole, AgentSystemPromptMode, clamp_optional_chat_width};
use serde::{Deserialize, Deserializer, Serialize};

use super::{AppSettings, DockBounceMode, FontWeightSetting, TerminalModeSetting};
use crate::theme::Theme;

/// Settings imported from or exported to a YAML configuration file.
#[derive(Clone, Debug, PartialEq)]
pub struct YamlSettingsBundle {
    pub settings: AppSettings,
    pub agent_avatar_size: Option<f32>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum YamlTerminalMode {
    #[serde(alias = "multibuffer", alias = "blocks", alias = "block")]
    MultiBuffer,
    #[serde(alias = "pty")]
    Interactive,
}

impl From<TerminalModeSetting> for YamlTerminalMode {
    fn from(mode: TerminalModeSetting) -> Self {
        match mode {
            TerminalModeSetting::MultiBuffer => Self::MultiBuffer,
            TerminalModeSetting::Interactive => Self::Interactive,
        }
    }
}

impl From<YamlTerminalMode> for TerminalModeSetting {
    fn from(mode: YamlTerminalMode) -> Self {
        match mode {
            YamlTerminalMode::MultiBuffer => Self::MultiBuffer,
            YamlTerminalMode::Interactive => Self::Interactive,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum YamlSystemPromptMode {
    #[default]
    Append,
    Override,
}

impl From<AgentSystemPromptMode> for YamlSystemPromptMode {
    fn from(mode: AgentSystemPromptMode) -> Self {
        match mode {
            AgentSystemPromptMode::Append => Self::Append,
            AgentSystemPromptMode::Override => Self::Override,
        }
    }
}

impl From<YamlSystemPromptMode> for AgentSystemPromptMode {
    fn from(mode: YamlSystemPromptMode) -> Self {
        match mode {
            YamlSystemPromptMode::Append => Self::Append,
            YamlSystemPromptMode::Override => Self::Override,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum YamlDockBounceMode {
    #[serde(alias = "none", alias = "disabled")]
    Off,
    #[serde(alias = "informational", alias = "single")]
    Once,
    #[serde(alias = "critical", alias = "repeat", alias = "always")]
    Continuous,
}

impl From<DockBounceMode> for YamlDockBounceMode {
    fn from(mode: DockBounceMode) -> Self {
        match mode {
            DockBounceMode::Off => Self::Off,
            DockBounceMode::Once => Self::Once,
            DockBounceMode::Continuous => Self::Continuous,
        }
    }
}

impl From<YamlDockBounceMode> for DockBounceMode {
    fn from(mode: YamlDockBounceMode) -> Self {
        match mode {
            YamlDockBounceMode::Off => Self::Off,
            YamlDockBounceMode::Once => Self::Once,
            YamlDockBounceMode::Continuous => Self::Continuous,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
enum YamlDockBounceInput {
    Mode(YamlDockBounceMode),
    Bool(bool),
}

impl From<YamlDockBounceInput> for DockBounceMode {
    fn from(input: YamlDockBounceInput) -> Self {
        match input {
            YamlDockBounceInput::Mode(mode) => mode.into(),
            YamlDockBounceInput::Bool(false) => Self::Off,
            YamlDockBounceInput::Bool(true) => Self::Once,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum FullKeyword {
    #[serde(alias = "Full", alias = "FULL")]
    Full,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum YamlChatWidth {
    Px(f32),
    Keyword(FullKeyword),
    #[serde(skip_serializing)]
    Null(()),
}

impl YamlChatWidth {
    fn from_option(width: Option<f32>) -> Self {
        width.map_or(Self::Keyword(FullKeyword::Full), Self::Px)
    }

    fn into_option(self) -> Result<Option<f32>, String> {
        match self {
            Self::Keyword(FullKeyword::Full) | Self::Null(()) => Ok(None),
            Self::Px(px) if px.is_finite() => Ok(clamp_optional_chat_width(Some(px))),
            Self::Px(_) => Err("non-finite chat width".to_string()),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Nullable<T> {
    Value(T),
    Null(()),
}

/// Deserializes a present field as `Some(...)` so missing keys stay `None`
/// while explicit `null` is rejected for non-nullable fields.
fn some<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Serialize)]
struct YamlAgentRoleExport<'a> {
    id: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    description: &'a str,
    system_prompt: &'a str,
    mode: YamlSystemPromptMode,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct YamlAgentRoleImport {
    id: String,
    name: String,
    description: String,
    system_prompt: String,
    mode: YamlSystemPromptMode,
}

#[derive(Serialize)]
struct YamlExport<'a> {
    theme_id: &'a str,
    ui_zoom: f32,
    ui_font_size: f32,
    ui_font_weight: FontWeightSetting,
    ui_icon_size: f32,
    editor_font_size: f32,
    editor_line_height: f32,
    editor_font_weight: FontWeightSetting,
    terminal_font_size: f32,
    terminal_font_weight: FontWeightSetting,
    terminal_default_mode: YamlTerminalMode,
    terminal_shell: &'a str,
    history_show_graph: bool,
    agent_chat_font_size: f32,
    agent_chat_font_weight: FontWeightSetting,
    agent_chat_text_width: YamlChatWidth,
    agent_chat_tool_width: YamlChatWidth,
    agent_chat_smooth_scroll: bool,
    agent_system_prompt: &'a str,
    agent_system_prompt_mode: YamlSystemPromptMode,
    agent_roles: Vec<YamlAgentRoleExport<'a>>,
    agent_dock_bounce: YamlDockBounceMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_avatar_size: Option<f32>,
    restore_last_project: bool,
    remember_window_bounds: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct YamlImport {
    #[serde(deserialize_with = "some")]
    theme_id: Option<String>,
    #[serde(deserialize_with = "some")]
    ui_zoom: Option<f32>,
    #[serde(deserialize_with = "some")]
    ui_font_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    ui_font_weight: Option<FontWeightSetting>,
    #[serde(deserialize_with = "some")]
    ui_icon_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    editor_font_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    editor_line_height: Option<f32>,
    #[serde(deserialize_with = "some")]
    editor_font_weight: Option<FontWeightSetting>,
    #[serde(deserialize_with = "some")]
    terminal_font_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    terminal_font_weight: Option<FontWeightSetting>,
    #[serde(deserialize_with = "some")]
    terminal_default_mode: Option<YamlTerminalMode>,
    #[serde(deserialize_with = "some")]
    terminal_shell: Option<Nullable<String>>,
    #[serde(deserialize_with = "some")]
    history_show_graph: Option<bool>,
    #[serde(deserialize_with = "some")]
    agent_chat_font_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    agent_chat_font_weight: Option<FontWeightSetting>,
    #[serde(deserialize_with = "some")]
    agent_chat_text_width: Option<YamlChatWidth>,
    #[serde(deserialize_with = "some")]
    agent_chat_tool_width: Option<YamlChatWidth>,
    #[serde(deserialize_with = "some")]
    agent_chat_smooth_scroll: Option<bool>,
    #[serde(deserialize_with = "some")]
    agent_system_prompt: Option<Nullable<String>>,
    #[serde(deserialize_with = "some")]
    agent_system_prompt_mode: Option<YamlSystemPromptMode>,
    #[serde(deserialize_with = "some")]
    agent_roles: Option<Vec<YamlAgentRoleImport>>,
    #[serde(deserialize_with = "some")]
    agent_dock_bounce: Option<YamlDockBounceInput>,
    #[serde(deserialize_with = "some")]
    agent_avatar_size: Option<Nullable<f32>>,
    #[serde(deserialize_with = "some")]
    restore_last_project: Option<bool>,
    #[serde(deserialize_with = "some")]
    remember_window_bounds: Option<bool>,
}

fn require_finite(value: f32, key: &str) -> Result<f32, String> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!("non-finite number for `{key}`"))
    }
}

pub(super) fn format_yaml_bundle(settings: &AppSettings, agent_avatar_size: Option<f32>) -> String {
    let normalized = settings.clone().clamped();
    let clamped_avatar = agent_avatar_size
        .filter(|size| size.is_finite())
        .map(|size| {
            size.round().clamp(
                aera_agent_chat::avatar_settings::MIN_AVATAR_SIZE,
                aera_agent_chat::avatar_settings::MAX_AVATAR_SIZE,
            )
        });

    let export = YamlExport {
        theme_id: &normalized.theme_id,
        ui_zoom: normalized.ui_zoom,
        ui_font_size: normalized.ui_font_size,
        ui_font_weight: normalized.ui_font_weight,
        ui_icon_size: normalized.ui_icon_size,
        editor_font_size: normalized.editor_font_size,
        editor_line_height: normalized.editor_line_height,
        editor_font_weight: normalized.editor_font_weight,
        terminal_font_size: normalized.terminal_font_size,
        terminal_font_weight: normalized.terminal_font_weight,
        terminal_default_mode: normalized.terminal_default_mode.into(),
        terminal_shell: &normalized.terminal_shell,
        history_show_graph: normalized.history_show_graph,
        agent_chat_font_size: normalized.agent_chat_font_size,
        agent_chat_font_weight: normalized.agent_chat_font_weight,
        agent_chat_text_width: YamlChatWidth::from_option(normalized.agent_chat_text_width),
        agent_chat_tool_width: YamlChatWidth::from_option(normalized.agent_chat_tool_width),
        agent_chat_smooth_scroll: normalized.agent_chat_smooth_scroll,
        agent_system_prompt: &normalized.agent_system_prompt,
        agent_system_prompt_mode: normalized.agent_system_prompt_mode.into(),
        agent_roles: normalized
            .agent_roles
            .iter()
            .map(|r| YamlAgentRoleExport {
                id: &r.id,
                name: &r.name,
                description: &r.description,
                system_prompt: &r.system_prompt,
                mode: r.mode.into(),
            })
            .collect(),
        agent_dock_bounce: normalized.agent_dock_bounce.into(),
        agent_avatar_size: clamped_avatar,
        restore_last_project: normalized.restore_last_project,
        remember_window_bounds: normalized.remember_window_bounds,
    };

    let mut out = String::from("# aera application settings\n");
    if let Ok(body) = serde_saphyr::to_string(&export) {
        out.push_str(&body);
    }
    out
}

pub(super) fn parse_yaml_bundle(yaml: &str) -> Result<YamlSettingsBundle, String> {
    let content = yaml.strip_prefix('\u{feff}').unwrap_or(yaml);
    let doc: YamlImport = serde_saphyr::from_str(content).map_err(|err| err.to_string())?;

    let mut settings = AppSettings::default();
    let mut agent_avatar_size = None;
    let mut matched = false;

    if let Some(id) = doc.theme_id {
        if Theme::by_id(&id).is_none() {
            return Err(format!("unknown theme_id `{id}`"));
        }
        settings.theme_id = id;
        matched = true;
    }
    if let Some(zoom) = doc.ui_zoom {
        settings.ui_zoom = require_finite(zoom, "ui_zoom")?;
        matched = true;
    }
    if let Some(size) = doc.ui_font_size {
        settings.ui_font_size = require_finite(size, "ui_font_size")?;
        matched = true;
    }
    if let Some(weight) = doc.ui_font_weight {
        settings.ui_font_weight = weight;
        matched = true;
    }
    if let Some(size) = doc.ui_icon_size {
        settings.ui_icon_size = require_finite(size, "ui_icon_size")?;
        matched = true;
    }
    if let Some(size) = doc.editor_font_size {
        settings.editor_font_size = require_finite(size, "editor_font_size")?;
        matched = true;
    }
    if let Some(lh) = doc.editor_line_height {
        settings.editor_line_height = require_finite(lh, "editor_line_height")?;
        matched = true;
    }
    if let Some(weight) = doc.editor_font_weight {
        settings.editor_font_weight = weight;
        matched = true;
    }
    if let Some(size) = doc.terminal_font_size {
        settings.terminal_font_size = require_finite(size, "terminal_font_size")?;
        matched = true;
    }
    if let Some(weight) = doc.terminal_font_weight {
        settings.terminal_font_weight = weight;
        matched = true;
    }
    if let Some(mode) = doc.terminal_default_mode {
        settings.terminal_default_mode = mode.into();
        matched = true;
    }
    if let Some(shell) = doc.terminal_shell {
        settings.terminal_shell = match shell {
            Nullable::Value(s) => s.trim().to_string(),
            Nullable::Null(()) => String::new(),
        };
        matched = true;
    }
    if let Some(show) = doc.history_show_graph {
        settings.history_show_graph = show;
        matched = true;
    }
    if let Some(size) = doc.agent_chat_font_size {
        settings.agent_chat_font_size = require_finite(size, "agent_chat_font_size")?;
        matched = true;
    }
    if let Some(weight) = doc.agent_chat_font_weight {
        settings.agent_chat_font_weight = weight;
        matched = true;
    }
    if let Some(width) = doc.agent_chat_text_width {
        settings.agent_chat_text_width = width.into_option()?;
        matched = true;
    }
    if let Some(width) = doc.agent_chat_tool_width {
        settings.agent_chat_tool_width = width.into_option()?;
        matched = true;
    }
    if let Some(smooth) = doc.agent_chat_smooth_scroll {
        settings.agent_chat_smooth_scroll = smooth;
        matched = true;
    }
    if let Some(prompt) = doc.agent_system_prompt {
        settings.agent_system_prompt = match prompt {
            Nullable::Value(s) => s.trim().to_string(),
            Nullable::Null(()) => String::new(),
        };
        matched = true;
    }
    if let Some(mode) = doc.agent_system_prompt_mode {
        settings.agent_system_prompt_mode = mode.into();
        matched = true;
    }
    if let Some(roles) = doc.agent_roles {
        settings.agent_roles = roles
            .into_iter()
            .map(|r| AgentRole {
                id: r.id,
                name: r.name,
                description: r.description,
                system_prompt: r.system_prompt,
                mode: r.mode.into(),
            })
            .collect();
        matched = true;
    }
    if let Some(bounce) = doc.agent_dock_bounce {
        settings.agent_dock_bounce = bounce.into();
        matched = true;
    }
    if let Some(avatar) = doc.agent_avatar_size {
        if let Nullable::Value(size) = avatar {
            let finite = require_finite(size, "agent_avatar_size")?;
            agent_avatar_size = Some(finite.round().clamp(
                aera_agent_chat::avatar_settings::MIN_AVATAR_SIZE,
                aera_agent_chat::avatar_settings::MAX_AVATAR_SIZE,
            ));
        }
        matched = true;
    }
    if let Some(restore) = doc.restore_last_project {
        settings.restore_last_project = restore;
        matched = true;
    }
    if let Some(remember) = doc.remember_window_bounds {
        settings.remember_window_bounds = remember;
        matched = true;
    }

    if !matched {
        return Err("No recognized aera settings keys found in YAML".to_string());
    }

    Ok(YamlSettingsBundle {
        settings: settings.clamped(),
        agent_avatar_size,
    })
}
