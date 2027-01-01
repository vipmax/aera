use aera_agent_chat::{
    AgentRole, AgentSystemPromptMode, AuraFps, AuraStyle, AuraTransition, clamp_optional_chat_width,
};
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    AppSettings, DockBounceMode, FontWeightSetting, ProjectsAvatarPosition,
    ProjectsFolderIconStyle, ProjectsIdleIndicator, ProjectsIndicatorStyle, ProjectsRowLines,
    TerminalModeSetting,
};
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

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
enum YamlProjectsRowLinesInput {
    Named(ProjectsRowLines),
    Number(u8),
}

impl TryFrom<YamlProjectsRowLinesInput> for ProjectsRowLines {
    type Error = String;

    fn try_from(input: YamlProjectsRowLinesInput) -> Result<Self, Self::Error> {
        match input {
            YamlProjectsRowLinesInput::Named(lines) => Ok(lines),
            YamlProjectsRowLinesInput::Number(1) => Ok(Self::One),
            YamlProjectsRowLinesInput::Number(2) => Ok(Self::Two),
            YamlProjectsRowLinesInput::Number(3) => Ok(Self::Three),
            YamlProjectsRowLinesInput::Number(n) => Err(format!(
                "invalid `projects_row_lines` value `{n}` (expected 1, 2, or 3)"
            )),
        }
    }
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
    projects_indicator_style: ProjectsIndicatorStyle,
    projects_aura_style: AuraStyle,
    projects_aura_transition: AuraTransition,
    projects_aura_fps: AuraFps,
    projects_idle_indicator: ProjectsIdleIndicator,
    projects_avatar_size: f32,
    projects_avatar_position: ProjectsAvatarPosition,
    projects_folder_icon: ProjectsFolderIconStyle,
    projects_folder_icon_position: ProjectsAvatarPosition,
    projects_show_project_path: bool,
    projects_show_project_count: bool,
    projects_row_lines: ProjectsRowLines,
    projects_row_padding: f32,
    projects_row_gap: f32,
    projects_font_size: f32,
    projects_show_status_text: bool,
    projects_show_working_label: bool,
    projects_show_time: bool,
    projects_show_turn_diff: bool,
    projects_sort_active_first: bool,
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
    projects_indicator_style: Option<ProjectsIndicatorStyle>,
    #[serde(deserialize_with = "some")]
    projects_aura_style: Option<AuraStyle>,
    #[serde(deserialize_with = "some")]
    projects_aura_transition: Option<AuraTransition>,
    #[serde(deserialize_with = "some")]
    projects_aura_fps: Option<AuraFps>,
    #[serde(deserialize_with = "some")]
    projects_idle_indicator: Option<ProjectsIdleIndicator>,
    #[serde(deserialize_with = "some")]
    projects_avatar_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    projects_avatar_position: Option<ProjectsAvatarPosition>,
    #[serde(deserialize_with = "some")]
    projects_folder_icon: Option<ProjectsFolderIconStyle>,
    #[serde(deserialize_with = "some")]
    projects_folder_icon_position: Option<ProjectsAvatarPosition>,
    #[serde(deserialize_with = "some")]
    projects_show_project_path: Option<bool>,
    #[serde(deserialize_with = "some")]
    projects_show_project_count: Option<bool>,
    #[serde(deserialize_with = "some")]
    projects_row_lines: Option<YamlProjectsRowLinesInput>,
    #[serde(deserialize_with = "some")]
    projects_row_padding: Option<f32>,
    #[serde(deserialize_with = "some")]
    projects_row_gap: Option<f32>,
    #[serde(deserialize_with = "some")]
    projects_font_size: Option<f32>,
    #[serde(deserialize_with = "some")]
    projects_show_status_text: Option<bool>,
    #[serde(deserialize_with = "some")]
    projects_show_working_label: Option<bool>,
    #[serde(deserialize_with = "some")]
    projects_show_time: Option<bool>,
    #[serde(deserialize_with = "some")]
    projects_show_turn_diff: Option<bool>,
    #[serde(deserialize_with = "some")]
    projects_sort_active_first: Option<bool>,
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
        projects_indicator_style: normalized.projects_indicator_style,
        projects_aura_style: normalized.projects_aura_style,
        projects_aura_transition: normalized.projects_aura_transition,
        projects_aura_fps: normalized.projects_aura_fps,
        projects_idle_indicator: normalized.projects_idle_indicator,
        projects_avatar_size: normalized.projects_avatar_size,
        projects_avatar_position: normalized.projects_avatar_position,
        projects_folder_icon: normalized.projects_folder_icon,
        projects_folder_icon_position: normalized.projects_folder_icon_position,
        projects_show_project_path: normalized.projects_show_project_path,
        projects_show_project_count: normalized.projects_show_project_count,
        projects_row_lines: normalized.projects_row_lines,
        projects_row_padding: normalized.projects_row_padding,
        projects_row_gap: normalized.projects_row_gap,
        projects_font_size: normalized.projects_font_size,
        projects_show_status_text: normalized.projects_show_status_text,
        projects_show_working_label: normalized.projects_show_working_label,
        projects_show_time: normalized.projects_show_time,
        projects_show_turn_diff: normalized.projects_show_turn_diff,
        projects_sort_active_first: normalized.projects_sort_active_first,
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
    if let Some(style) = doc.projects_indicator_style {
        settings.projects_indicator_style = style;
        matched = true;
    }
    if let Some(aura_style) = doc.projects_aura_style {
        settings.projects_aura_style = aura_style;
        matched = true;
    }
    if let Some(aura_transition) = doc.projects_aura_transition {
        settings.projects_aura_transition = aura_transition;
        matched = true;
    }
    if let Some(aura_fps) = doc.projects_aura_fps {
        settings.projects_aura_fps = aura_fps;
        matched = true;
    }
    if let Some(idle) = doc.projects_idle_indicator {
        settings.projects_idle_indicator = idle;
        matched = true;
    }
    if let Some(avatar_size) = doc.projects_avatar_size {
        settings.projects_avatar_size = require_finite(avatar_size, "projects_avatar_size")?;
        matched = true;
    }
    if let Some(avatar_pos) = doc.projects_avatar_position {
        settings.projects_avatar_position = avatar_pos;
        matched = true;
    }
    if let Some(folder_icon) = doc.projects_folder_icon {
        settings.projects_folder_icon = folder_icon;
        matched = true;
    }
    if let Some(folder_pos) = doc.projects_folder_icon_position {
        settings.projects_folder_icon_position = folder_pos;
        matched = true;
    }
    if let Some(show_path) = doc.projects_show_project_path {
        settings.projects_show_project_path = show_path;
        matched = true;
    }
    if let Some(show_count) = doc.projects_show_project_count {
        settings.projects_show_project_count = show_count;
        matched = true;
    }
    if let Some(lines) = doc.projects_row_lines {
        settings.projects_row_lines = lines.try_into()?;
        matched = true;
    }
    if let Some(row_padding) = doc.projects_row_padding {
        settings.projects_row_padding = require_finite(row_padding, "projects_row_padding")?;
        matched = true;
    }
    if let Some(row_gap) = doc.projects_row_gap {
        settings.projects_row_gap = require_finite(row_gap, "projects_row_gap")?;
        matched = true;
    }
    if let Some(font_size) = doc.projects_font_size {
        settings.projects_font_size = require_finite(font_size, "projects_font_size")?;
        matched = true;
    }
    if let Some(show_status) = doc.projects_show_status_text {
        settings.projects_show_status_text = show_status;
        matched = true;
    }
    if let Some(show_working) = doc.projects_show_working_label {
        settings.projects_show_working_label = show_working;
        matched = true;
    }
    if let Some(show_time) = doc.projects_show_time {
        settings.projects_show_time = show_time;
        matched = true;
    }
    if let Some(show_diff) = doc.projects_show_turn_diff {
        settings.projects_show_turn_diff = show_diff;
        matched = true;
    }
    if let Some(sort_active) = doc.projects_sort_active_first {
        settings.projects_sort_active_first = sort_active;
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
