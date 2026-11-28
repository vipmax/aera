//! Application settings model, SQLite persistence, theme conversion, and search catalog.

use std::path::Path;
use std::sync::Arc;

use aera_agent_chat::{ChatLayoutWidths, ChatTheme, clamp_optional_chat_width};
use aera_markdown_preview::MarkdownPreviewTheme;
use aera_multibuffer::MultiBufferTheme;
use aera_terminal::TerminalDisplayMode;
use serde::{Deserialize, Serialize};

use crate::storage::{Database, default_db_path};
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
        self
    }

    pub fn chat_layout_widths(&self) -> ChatLayoutWidths {
        ChatLayoutWidths {
            text_max_width: self.agent_chat_text_width,
            tool_max_width: self.agent_chat_tool_width,
        }
        .clamped()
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

    pub fn load_or_default() -> Self {
        let Some(path) = default_db_path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(db) = Database::open(path) else {
            return Self::default();
        };
        let Ok(Some(raw)) = db.load_app_settings_json() else {
            return Self::default();
        };
        serde_json::from_str::<Self>(&raw).map_or_default(Self::clamped)
    }

    pub fn save(&self) {
        if let Some(path) = default_db_path() {
            let _ = self.save_to(&path);
        }
    }

    pub fn save_to(&self, path: &Path) -> rusqlite::Result<()> {
        let mut db = Database::open(path)?;
        let json = serde_json::to_string(&self.clone().clamped())
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        db.save_app_settings_json(&json)
    }

    /// Serializes current preferences (and optional chat avatar size) to YAML.
    pub fn to_yaml(&self, agent_avatar_size: Option<f32>) -> String {
        use std::fmt::Write as _;

        let normalized = self.clone().clamped();
        let mode = match normalized.terminal_default_mode {
            TerminalModeSetting::MultiBuffer => "multi_buffer",
            TerminalModeSetting::Interactive => "interactive",
        };
        let mut out = String::from("# aera application settings\n");
        let _ = writeln!(
            out,
            "theme_id: {}",
            format_yaml_scalar(&normalized.theme_id)
        );
        let _ = writeln!(
            out,
            "editor_font_size: {}",
            format_yaml_num(normalized.editor_font_size)
        );
        let _ = writeln!(
            out,
            "editor_line_height: {}",
            format_yaml_num(normalized.editor_line_height)
        );
        let _ = writeln!(
            out,
            "terminal_font_size: {}",
            format_yaml_num(normalized.terminal_font_size)
        );
        let _ = writeln!(out, "terminal_default_mode: {mode}");
        let _ = writeln!(
            out,
            "terminal_shell: {}",
            format_yaml_scalar(&normalized.terminal_shell)
        );
        let _ = writeln!(out, "history_show_graph: {}", normalized.history_show_graph);
        let _ = writeln!(
            out,
            "agent_chat_text_width: {}",
            format_optional_width_yaml(normalized.agent_chat_text_width)
        );
        let _ = writeln!(
            out,
            "agent_chat_tool_width: {}",
            format_optional_width_yaml(normalized.agent_chat_tool_width)
        );
        if let Some(avatar_size) = agent_avatar_size
            && avatar_size.is_finite()
        {
            let clamped = avatar_size.round().clamp(
                aera_agent_chat::avatar_settings::MIN_AVATAR_SIZE,
                aera_agent_chat::avatar_settings::MAX_AVATAR_SIZE,
            );
            let _ = writeln!(out, "agent_avatar_size: {}", format_yaml_num(clamped));
        }
        let _ = writeln!(
            out,
            "restore_last_project: {}",
            normalized.restore_last_project
        );
        let _ = writeln!(
            out,
            "remember_window_bounds: {}",
            normalized.remember_window_bounds
        );
        out
    }

    /// Parses settings (and optional chat avatar size) from a YAML document.
    pub fn from_yaml(yaml: &str) -> Result<YamlSettingsBundle, String> {
        parse_yaml_bundle(yaml)
    }
}

/// Settings imported from or exported to a YAML configuration file.
#[derive(Clone, Debug, PartialEq)]
pub struct YamlSettingsBundle {
    pub settings: AppSettings,
    pub agent_avatar_size: Option<f32>,
}

fn format_optional_width_yaml(value: Option<f32>) -> String {
    value.map_or_else(|| "full".to_string(), format_yaml_num)
}

fn format_yaml_num(value: f32) -> String {
    let rounded = value.round();
    if (value - rounded).abs() < 0.001 {
        format!("{rounded:.0}")
    } else {
        format!("{value}")
    }
}

fn format_yaml_scalar(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value.starts_with(char::is_whitespace)
        || value.ends_with(char::is_whitespace)
        || value.contains(['#', ':', '"', '\'', '\n', '\r', '\t'])
        || value.starts_with([
            '-', '?', '[', ']', '{', '}', '&', '*', '!', '|', '>', '%', '@', '`',
        ])
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "~"
        )
        || value.parse::<f64>().is_ok();

    if !needs_quotes {
        return value.to_string();
    }

    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, PartialEq, Eq)]
enum YamlScalar {
    Null,
    Str(String),
}

fn strip_yaml_inline_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' if i == 0 || bytes[i - 1].is_ascii_whitespace() => {
                    return raw[..i].trim_end();
                }
                _ => {}
            }
        }
        i += 1;
    }
    raw.trim_end()
}

fn split_yaml_key_value(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b':' if i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace() => {
                    return Some((line[..i].trim(), line[i + 1..].trim_start()));
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn parse_yaml_scalar(raw: &str, line_no: usize) -> Result<YamlScalar, String> {
    let cleaned = strip_yaml_inline_comment(raw).trim();
    if cleaned.is_empty() || matches!(cleaned, "null" | "Null" | "NULL" | "~") {
        return Ok(YamlScalar::Null);
    }

    if let Some(after_open) = cleaned.strip_prefix('"') {
        let inner = after_open
            .strip_suffix('"')
            .ok_or_else(|| format!("Line {line_no}: unterminated double-quoted string"))?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                let esc = chars
                    .next()
                    .ok_or_else(|| format!("Line {line_no}: trailing backslash in string"))?;
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => {
                        return Err(format!(
                            "Line {line_no}: unsupported escape sequence `\\{other}`"
                        ));
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(YamlScalar::Str(out));
    }

    if let Some(after_open) = cleaned.strip_prefix('\'') {
        let inner = after_open
            .strip_suffix('\'')
            .ok_or_else(|| format!("Line {line_no}: unterminated single-quoted string"))?;
        return Ok(YamlScalar::Str(inner.replace("''", "'")));
    }

    Ok(YamlScalar::Str(cleaned.to_string()))
}

fn parse_yaml_bool(scalar: YamlScalar, key: &str, line_no: usize) -> Result<bool, String> {
    let YamlScalar::Str(val) = scalar else {
        return Err(format!("Line {line_no}: `{key}` requires a boolean value"));
    };
    match val.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Ok(true),
        "false" | "no" | "off" => Ok(false),
        _ => Err(format!(
            "Line {line_no}: invalid boolean `{val}` for `{key}`"
        )),
    }
}

fn parse_yaml_optional_width(
    scalar: YamlScalar,
    key: &str,
    line_no: usize,
) -> Result<Option<f32>, String> {
    match scalar {
        YamlScalar::Null => Ok(None),
        YamlScalar::Str(ref val) if val.trim().eq_ignore_ascii_case("full") => Ok(None),
        other @ YamlScalar::Str(_) => {
            let parsed = parse_yaml_f32(other, key, line_no)?;
            Ok(clamp_optional_chat_width(Some(parsed)))
        }
    }
}

fn parse_yaml_f32(scalar: YamlScalar, key: &str, line_no: usize) -> Result<f32, String> {
    let YamlScalar::Str(val) = scalar else {
        return Err(format!("Line {line_no}: `{key}` requires a number"));
    };
    let parsed: f32 = val
        .parse()
        .map_err(|_| format!("Line {line_no}: invalid number `{val}` for `{key}`"))?;
    if !parsed.is_finite() {
        return Err(format!("Line {line_no}: non-finite number for `{key}`"));
    }
    Ok(parsed)
}

fn parse_yaml_bundle(yaml: &str) -> Result<YamlSettingsBundle, String> {
    let content = yaml.strip_prefix('\u{feff}').unwrap_or(yaml);
    let mut settings = AppSettings::default();
    let mut agent_avatar_size: Option<f32> = None;
    let mut matched_keys = 0usize;
    let mut skip_indented_block = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed_start = line.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }

        let is_indented = trimmed_start.len() < line.len();
        if is_indented {
            if skip_indented_block {
                continue;
            }
            return Err(format!("Line {line_no}: unexpected indentation"));
        }
        skip_indented_block = false;

        let trimmed = trimmed_start.trim_end();
        if trimmed == "---" || trimmed == "..." {
            continue;
        }

        let Some((raw_key, raw_val)) = split_yaml_key_value(trimmed) else {
            return Err(format!("Line {line_no}: expected `key: value`"));
        };
        let key = match parse_yaml_scalar(raw_key, line_no)? {
            YamlScalar::Str(k) if !k.trim().is_empty() => k.trim().to_string(),
            _ => return Err(format!("Line {line_no}: empty setting key")),
        };
        let scalar = parse_yaml_scalar(raw_val, line_no)?;

        match key.as_str() {
            "theme_id" => {
                let YamlScalar::Str(id) = scalar else {
                    return Err(format!("Line {line_no}: `theme_id` cannot be null"));
                };
                if Theme::by_id(&id).is_none() {
                    return Err(format!("Line {line_no}: unknown theme_id `{id}`"));
                }
                settings.theme_id = id;
                matched_keys += 1;
            }
            "editor_font_size" => {
                settings.editor_font_size = parse_yaml_f32(scalar, "editor_font_size", line_no)?;
                matched_keys += 1;
            }
            "editor_line_height" => {
                settings.editor_line_height =
                    parse_yaml_f32(scalar, "editor_line_height", line_no)?;
                matched_keys += 1;
            }
            "terminal_font_size" => {
                settings.terminal_font_size =
                    parse_yaml_f32(scalar, "terminal_font_size", line_no)?;
                matched_keys += 1;
            }
            "terminal_default_mode" => {
                let YamlScalar::Str(mode_str) = scalar else {
                    return Err(format!(
                        "Line {line_no}: `terminal_default_mode` cannot be null"
                    ));
                };
                settings.terminal_default_mode = match mode_str.to_ascii_lowercase().as_str() {
                    "multi_buffer" | "multibuffer" | "blocks" | "block" => {
                        TerminalModeSetting::MultiBuffer
                    }
                    "interactive" | "pty" => TerminalModeSetting::Interactive,
                    _ => {
                        return Err(format!(
                            "Line {line_no}: invalid `terminal_default_mode` `{mode_str}` (expected `multi_buffer` or `interactive`)"
                        ));
                    }
                };
                matched_keys += 1;
            }
            "terminal_shell" => {
                settings.terminal_shell = match scalar {
                    YamlScalar::Null => String::new(),
                    YamlScalar::Str(shell) => shell.trim().to_string(),
                };
                matched_keys += 1;
            }
            "history_show_graph" => {
                settings.history_show_graph =
                    parse_yaml_bool(scalar, "history_show_graph", line_no)?;
                matched_keys += 1;
            }
            "agent_chat_text_width" => {
                settings.agent_chat_text_width =
                    parse_yaml_optional_width(scalar, "agent_chat_text_width", line_no)?;
                matched_keys += 1;
            }
            "agent_chat_tool_width" => {
                settings.agent_chat_tool_width =
                    parse_yaml_optional_width(scalar, "agent_chat_tool_width", line_no)?;
                matched_keys += 1;
            }
            "agent_avatar_size" => {
                if let YamlScalar::Str(_) = scalar {
                    let parsed = parse_yaml_f32(scalar, "agent_avatar_size", line_no)?;
                    agent_avatar_size = Some(parsed.round().clamp(
                        aera_agent_chat::avatar_settings::MIN_AVATAR_SIZE,
                        aera_agent_chat::avatar_settings::MAX_AVATAR_SIZE,
                    ));
                }
                matched_keys += 1;
            }
            "restore_last_project" => {
                settings.restore_last_project =
                    parse_yaml_bool(scalar, "restore_last_project", line_no)?;
                matched_keys += 1;
            }
            "remember_window_bounds" => {
                settings.remember_window_bounds =
                    parse_yaml_bool(scalar, "remember_window_bounds", line_no)?;
                matched_keys += 1;
            }
            _ => {
                if scalar == YamlScalar::Null {
                    skip_indented_block = true;
                }
            }
        }
    }

    if matched_keys == 0 {
        return Err("No recognized aera settings keys found in YAML".to_string());
    }

    Ok(YamlSettingsBundle {
        settings: settings.clamped(),
        agent_avatar_size,
    })
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback.clamp(min, max)
    }
}

/// Builds a [`MultiBufferTheme`] synchronized with the active workspace [`Theme`] and typography.
pub fn multibuffer_theme_from(theme: &Theme, font_size: f32, line_height: f32) -> MultiBufferTheme {
    let font_size = clamp_finite(font_size, MIN_FONT_SIZE, MAX_FONT_SIZE, DEFAULT_FONT_SIZE);
    let gutter_font_size = (font_size - 1.0).max(8.0);
    let line_height = clamp_finite(
        line_height,
        (font_size + 2.0).max(MIN_LINE_HEIGHT),
        MAX_LINE_HEIGHT,
        DEFAULT_LINE_HEIGHT,
    );

    MultiBufferTheme {
        bg_editor: theme.panel_bg(),
        bg_file_header: theme.panel_header_bg(),
        bg_hunk_header: theme.gutter_background,
        bg_line_added: theme.diff_added_background,
        bg_line_deleted: theme.diff_deleted_background,
        bg_word_added: theme.diff_added_gutter.alpha(0.32),
        bg_word_deleted: theme.diff_deleted_gutter.alpha(0.32),
        border: theme.header_border,
        cursor: theme.accent,
        selection_bg: theme.selection_background,

        fg_primary: theme.foreground,
        fg_secondary: theme.foreground.alpha(0.76),
        fg_muted: theme.gutter_foreground,
        fg_added: theme.diff_added_gutter,
        fg_deleted: theme.diff_deleted_gutter,
        fg_hunk: theme.fold_placeholder_foreground,

        badge_modified_bg: theme.button_bg(),
        badge_modified_fg: theme.diff_modified_gutter,
        badge_added_bg: theme.diff_added_background,
        badge_added_fg: theme.diff_added_gutter,
        badge_deleted_bg: theme.diff_deleted_background,
        badge_deleted_fg: theme.diff_deleted_gutter,

        syn_keyword: theme.keyword,
        syn_type: theme.type_color,
        syn_function: theme.function,
        syn_string: theme.string,
        syn_number: theme.number,
        syn_comment: theme.comment,
        syn_property: theme.property,
        syn_operator: theme.operator_color,
        syn_punctuation: theme.punctuation,

        font_size,
        gutter_font_size,
        line_height,
    }
}

/// Builds a [`MarkdownPreviewTheme`] synchronized with the active workspace [`Theme`] and editor font size.
pub fn markdown_preview_theme_from(theme: &Theme, editor_font_size: f32) -> MarkdownPreviewTheme {
    let code_font_size = clamp_finite(
        editor_font_size,
        MIN_FONT_SIZE,
        MAX_FONT_SIZE,
        DEFAULT_FONT_SIZE,
    );
    let body_font_size = (code_font_size + 2.0).clamp(12.0, 22.0);
    let bg = theme.panel_bg();
    let surface = theme.card_bg();
    let surface_elevated =
        surface.blend(
            theme
                .foreground
                .alpha(if theme.is_dark { 0.04 } else { 0.03 }),
        );
    let code_bg =
        theme.background.blend(
            theme
                .foreground
                .alpha(if theme.is_dark { 0.025 } else { 0.03 }),
        );
    let code_header_bg = theme.panel_header_bg();

    MarkdownPreviewTheme {
        is_dark: theme.is_dark,
        bg: bg.into(),
        surface: surface.into(),
        surface_elevated: surface_elevated.into(),
        border: theme.header_border.into(),
        border_subtle: bg.blend(theme.foreground.alpha(0.08)).into(),
        fg: theme.foreground.into(),
        fg_muted: bg.blend(theme.foreground.alpha(0.68)).into(),
        fg_dim: bg.blend(theme.foreground.alpha(0.45)).into(),
        accent: theme.accent.into(),
        selection_bg: theme.selection_background.into(),
        search_match_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.24 } else { 0.22 })
            .into(),
        search_match_active_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.48 } else { 0.42 })
            .into(),
        code_bg: code_bg.into(),
        code_header_bg: code_header_bg.into(),
        inline_code_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.075 } else { 0.065 })
            .into(),
        inline_code_fg: theme.accent.into(),
        blockquote_border: theme
            .foreground
            .alpha(if theme.is_dark { 0.24 } else { 0.22 })
            .into(),
        blockquote_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.03 } else { 0.035 })
            .into(),
        table_header_bg: code_header_bg.into(),
        table_stripe_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.025 } else { 0.03 })
            .into(),
        scrollbar: theme.foreground.alpha(0.30).into(),

        alert_note: theme.diff_modified_gutter.into(),
        alert_tip: theme.diff_added_gutter.into(),
        alert_important: theme.keyword.into(),
        alert_warning: theme.accent.into(),
        alert_caution: theme.diff_deleted_gutter.into(),

        syn_keyword: theme.keyword,
        syn_type: theme.type_color,
        syn_function: theme.function,
        syn_string: theme.string,
        syn_number: theme.number,
        syn_comment: theme.comment,
        syn_property: theme.property,
        syn_operator: theme.operator_color,
        syn_punctuation: theme.punctuation,

        font_size: body_font_size,
        code_font_size,
        max_width: 860.0,
    }
}

/// Builds a [`ChatTheme`] synchronized with the active workspace [`Theme`] and [`MultiBufferTheme`].
pub fn chat_theme_from(theme: &Theme, mb_theme: Arc<MultiBufferTheme>) -> ChatTheme {
    let accent_lum = 0.2126 * theme.accent.r + 0.7152 * theme.accent.g + 0.0722 * theme.accent.b;
    let accent_fg = if accent_lum > 0.55 {
        gpui::rgb(0x0B0D12)
    } else {
        gpui::rgb(0xFFFFFF)
    };
    let accent_hover = if theme.is_dark {
        theme.accent.blend(gpui::rgba(0xFFFFFF24))
    } else {
        theme.accent.blend(theme.foreground.alpha(0.14))
    };

    ChatTheme {
        is_dark: theme.is_dark,
        bg: theme.background.into(),
        surface: theme.card_bg().into(),
        surface_elevated: theme.card_bg().blend(theme.foreground.alpha(0.035)).into(),
        control: theme.button_bg().into(),
        hover: theme.button_hover_bg().into(),
        hover_strong: theme.background.blend(theme.foreground.alpha(0.18)).into(),
        border: theme.header_border.into(),
        border_strong: theme
            .header_border
            .blend(theme.foreground.alpha(0.14))
            .into(),
        border_subtle: theme.background.blend(theme.foreground.alpha(0.07)).into(),
        fg: theme.foreground.into(),
        text: theme.foreground.alpha(0.92).into(),
        muted: theme.background.blend(theme.foreground.alpha(0.66)).into(),
        dim: theme.background.blend(theme.foreground.alpha(0.45)).into(),
        accent: theme.accent.into(),
        accent_fg: accent_fg.into(),
        accent_hover: accent_hover.into(),
        accent_tint_bg: theme
            .background
            .blend(theme.accent.alpha(if theme.is_dark { 0.14 } else { 0.11 }))
            .into(),
        accent_tint_hover_bg: theme
            .background
            .blend(theme.accent.alpha(if theme.is_dark { 0.22 } else { 0.18 }))
            .into(),
        accent_tint_border: theme
            .background
            .blend(theme.accent.alpha(if theme.is_dark { 0.34 } else { 0.28 }))
            .into(),
        selection_bg: theme.selection_background.into(),
        success: theme.diff_added_gutter.into(),
        success_bg: theme
            .background
            .blend(
                theme
                    .diff_added_gutter
                    .alpha(if theme.is_dark { 0.16 } else { 0.13 }),
            )
            .into(),
        success_border: theme
            .background
            .blend(
                theme
                    .diff_added_gutter
                    .alpha(if theme.is_dark { 0.32 } else { 0.26 }),
            )
            .into(),
        danger: theme.diff_deleted_gutter.into(),
        danger_bg: theme
            .background
            .blend(
                theme
                    .diff_deleted_gutter
                    .alpha(if theme.is_dark { 0.16 } else { 0.12 }),
            )
            .into(),
        danger_hover_bg: theme
            .background
            .blend(
                theme
                    .diff_deleted_gutter
                    .alpha(if theme.is_dark { 0.26 } else { 0.20 }),
            )
            .into(),
        danger_border: theme
            .background
            .blend(
                theme
                    .diff_deleted_gutter
                    .alpha(if theme.is_dark { 0.36 } else { 0.30 }),
            )
            .into(),
        info: theme.diff_modified_gutter.into(),
        info_bg: theme
            .background
            .blend(
                theme
                    .diff_modified_gutter
                    .alpha(if theme.is_dark { 0.16 } else { 0.12 }),
            )
            .into(),
        purple: theme.keyword.into(),
        purple_bg: theme
            .background
            .blend(theme.keyword.alpha(if theme.is_dark { 0.16 } else { 0.12 }))
            .into(),
        search_match_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.25 } else { 0.22 })
            .into(),
        search_match_active_bg: theme
            .accent
            .alpha(if theme.is_dark { 0.45 } else { 0.40 })
            .into(),
        user_bubble_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.035 } else { 0.045 })
            .into(),
        user_bubble_hover_bg: theme
            .foreground
            .alpha(if theme.is_dark { 0.06 } else { 0.075 })
            .into(),
        active_row_bg: theme.row_selected_bg().into(),
        scrollbar: theme.foreground.alpha(0.30).into(),
        overlay_scrim: theme
            .background
            .alpha(if theme.is_dark { 0.80 } else { 0.72 })
            .into(),
        syntax: mb_theme,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingCategory {
    Appearance,
    Editor,
    Terminal,
    History,
    Agent,
    Workspace,
    Shortcuts,
}

impl SettingCategory {
    pub const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Editor,
        Self::Terminal,
        Self::History,
        Self::Agent,
        Self::Workspace,
        Self::Shortcuts,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Editor => "Editor & Diff",
            Self::Terminal => "Terminal",
            Self::History => "History",
            Self::Agent => "Agent Chat",
            Self::Workspace => "Workspace",
            Self::Shortcuts => "Keyboard Shortcuts",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingId {
    Theme,
    EditorFontSize,
    EditorLineHeight,
    TerminalFontSize,
    TerminalDefaultMode,
    TerminalShell,
    HistoryShowGraph,
    AgentAvatarSize,
    AgentChatTextWidth,
    AgentChatToolWidth,
    RestoreLastProject,
    RememberWindowBounds,
    YamlConfig,
    KeyboardShortcuts,
}

#[derive(Clone, Copy, Debug)]
pub struct SettingDescriptor {
    pub id: SettingId,
    pub category: SettingCategory,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
}

pub const SETTINGS_CATALOG: &[SettingDescriptor] = &[
    SettingDescriptor {
        id: SettingId::Theme,
        category: SettingCategory::Appearance,
        title: "Color Theme",
        description: "Choose one of 30 built-in dark and light palettes for workspace, editor, and terminal",
        keywords: &[
            "color",
            "palette",
            "skin",
            "vesper",
            "dark",
            "light",
            "appearance",
        ],
    },
    SettingDescriptor {
        id: SettingId::EditorFontSize,
        category: SettingCategory::Editor,
        title: "Editor Font Size",
        description: "Font size in pixels for the multi-buffer diff viewer, file viewer, and global search",
        keywords: &[
            "font",
            "size",
            "px",
            "text",
            "diff",
            "multibuffer",
            "zoom",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::EditorLineHeight,
        category: SettingCategory::Editor,
        title: "Editor Line Height",
        description: "Vertical row height in pixels for lines in the multi-buffer editor",
        keywords: &["line", "height", "spacing", "row", "diff", "multibuffer"],
    },
    SettingDescriptor {
        id: SettingId::TerminalFontSize,
        category: SettingCategory::Terminal,
        title: "Terminal Font Size",
        description: "Font size in pixels for interactive PTY terminal sessions",
        keywords: &[
            "terminal",
            "font",
            "size",
            "px",
            "pty",
            "console",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::TerminalDefaultMode,
        category: SettingCategory::Terminal,
        title: "Default Terminal Mode",
        description: "Choose whether new terminal tabs start in Block mode or Interactive PTY mode",
        keywords: &[
            "terminal",
            "block",
            "multibuffer",
            "interactive",
            "pty",
            "mode",
            "tab",
        ],
    },
    SettingDescriptor {
        id: SettingId::TerminalShell,
        category: SettingCategory::Terminal,
        title: "Interactive Shell Path",
        description: "Custom shell executable for new Interactive PTY tabs (leave empty to use $SHELL)",
        keywords: &[
            "shell",
            "zsh",
            "bash",
            "fish",
            "nu",
            "pty",
            "executable",
            "path",
            "env",
        ],
    },
    SettingDescriptor {
        id: SettingId::HistoryShowGraph,
        category: SettingCategory::History,
        title: "Show Commit Graph",
        description: "Display multi-lane branch and merge topology rails in the History panel",
        keywords: &[
            "history", "git", "graph", "rails", "branch", "commits", "topology",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentAvatarSize,
        category: SettingCategory::Agent,
        title: "Chat Avatar Size",
        description: "Avatar diameter in pixels inside Agent Chat conversations (synced with chat popover)",
        keywords: &["agent", "chat", "avatar", "size", "px", "icon", "profile"],
    },
    SettingDescriptor {
        id: SettingId::AgentChatTextWidth,
        category: SettingCategory::Agent,
        title: "Chat Message Width",
        description: "Maximum width in pixels for prose messages, quotes, and composer (or Full)",
        keywords: &[
            "agent", "chat", "text", "message", "width", "max", "column", "prose", "composer",
            "full", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentChatToolWidth,
        category: SettingCategory::Agent,
        title: "Tool Call Width",
        description: "Maximum width in pixels for tool calls, code blocks, thoughts, and edited files (or Full)",
        keywords: &[
            "agent", "chat", "tool", "call", "code", "diff", "edited", "width", "max", "full", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::RestoreLastProject,
        category: SettingCategory::Workspace,
        title: "Restore Last Project on Startup",
        description: "Automatically reopen the last active repository or folder when launching aera",
        keywords: &[
            "startup", "launch", "project", "recent", "restore", "reopen", "folder",
        ],
    },
    SettingDescriptor {
        id: SettingId::RememberWindowBounds,
        category: SettingCategory::Workspace,
        title: "Remember Window Bounds",
        description: "Save and restore window position and dimensions across restarts",
        keywords: &[
            "window", "size", "position", "bounds", "geometry", "startup", "restart",
        ],
    },
    SettingDescriptor {
        id: SettingId::YamlConfig,
        category: SettingCategory::Workspace,
        title: "YAML Configuration",
        description: "Export current settings to a YAML file or import preferences from YAML",
        keywords: &[
            "yaml", "yml", "export", "import", "backup", "restore", "config", "file",
        ],
    },
    SettingDescriptor {
        id: SettingId::KeyboardShortcuts,
        category: SettingCategory::Shortcuts,
        title: "Keyboard Shortcuts",
        description: "Built-in global shortcuts for panels, project switcher, search, and settings",
        keywords: &[
            "shortcut",
            "hotkey",
            "keybinding",
            "cmd",
            "key",
            "panel",
            "search",
        ],
    },
];

#[derive(Clone, Copy, Debug)]
pub struct ShortcutEntry {
    pub keys: &'static str,
    pub label: &'static str,
    pub keywords: &'static [&'static str],
}

pub const SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        keys: "⌘1 / ⌘2 / ⌘3",
        label: "Toggle Left / Center / Right panel",
        keywords: &[
            "cmd-1", "cmd-2", "cmd-3", "panel", "toggle", "left", "center", "right",
        ],
    },
    ShortcutEntry {
        keys: "⌘0",
        label: "Show all panels & reset widths",
        keywords: &["cmd-0", "reset", "panels", "show"],
    },
    ShortcutEntry {
        keys: "⌘O",
        label: "Open project switcher",
        keywords: &["cmd-o", "open", "project", "folder"],
    },
    ShortcutEntry {
        keys: "⌘E",
        label: "Toggle Markdown Preview",
        keywords: &["cmd-e", "markdown", "preview", "source", "md"],
    },
    ShortcutEntry {
        keys: "⌘S",
        label: "Save modified files",
        keywords: &["cmd-s", "save", "write", "disk", "file"],
    },
    ShortcutEntry {
        keys: "⌘Z / ⇧⌘Z",
        label: "Undo / Redo in editor",
        keywords: &["cmd-z", "undo", "redo", "edit", "history"],
    },
    ShortcutEntry {
        keys: "⇧⌘L",
        label: "Toggle editor read-only lock",
        keywords: &["cmd-shift-l", "lock", "readonly", "edit"],
    },
    ShortcutEntry {
        keys: "⌘⇧F",
        label: "Global search across project",
        keywords: &["cmd-shift-f", "search", "find", "global"],
    },
    ShortcutEntry {
        keys: "⌘,",
        label: "Toggle Settings panel",
        keywords: &["cmd-,", "settings", "preferences", "config"],
    },
    ShortcutEntry {
        keys: "⌘Q",
        label: "Quit aera",
        keywords: &["cmd-q", "quit", "exit"],
    },
];

fn tokenize(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect()
}

fn theme_matches_tokens(theme: &Theme, tokens: &[String]) -> bool {
    let kind = if theme.is_dark { "dark" } else { "light" };
    let id_lower = theme.id.to_lowercase();
    let name_lower = theme.name.to_lowercase();
    tokens.iter().all(|tok| {
        id_lower.contains(tok)
            || name_lower.contains(tok)
            || kind.contains(tok)
            || "theme".contains(tok)
            || "color".contains(tok)
            || "palette".contains(tok)
    })
}

fn descriptor_haystack(desc: &SettingDescriptor) -> String {
    let mut out = String::new();
    out.push_str(&desc.category.label().to_lowercase());
    out.push(' ');
    out.push_str(&desc.title.to_lowercase());
    out.push(' ');
    out.push_str(&desc.description.to_lowercase());
    for kw in desc.keywords {
        out.push(' ');
        out.push_str(&kw.to_lowercase());
    }
    if desc.id == SettingId::KeyboardShortcuts {
        for sc in SHORTCUTS {
            out.push(' ');
            out.push_str(&sc.keys.to_lowercase());
            out.push(' ');
            out.push_str(&sc.label.to_lowercase());
            for kw in sc.keywords {
                out.push(' ');
                out.push_str(&kw.to_lowercase());
            }
        }
    }
    out
}

/// Filters settings descriptors by multi-term case-insensitive substring query.
pub fn filter_settings(query: &str) -> Vec<&'static SettingDescriptor> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return SETTINGS_CATALOG.iter().collect();
    }

    SETTINGS_CATALOG
        .iter()
        .filter(|desc| {
            let haystack = descriptor_haystack(desc);
            if tokens.iter().all(|tok| haystack.contains(tok)) {
                return true;
            }
            if desc.id == SettingId::Theme {
                return Theme::ALL.iter().any(|t| theme_matches_tokens(t, &tokens));
            }
            false
        })
        .collect()
}

/// Filters built-in themes when the query targets theme names or dark/light kinds.
/// Falls back to all themes if the query only matches general theme setting words.
pub fn filter_themes(query: &str) -> Vec<&'static Theme> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return Theme::ALL.iter().collect();
    }
    let filtered: Vec<&'static Theme> = Theme::ALL
        .iter()
        .filter(|t| {
            let kind = if t.is_dark { "dark" } else { "light" };
            let id_lower = t.id.to_lowercase();
            let name_lower = t.name.to_lowercase();
            tokens.iter().all(|tok| {
                id_lower.contains(tok) || name_lower.contains(tok) || kind == tok.as_str()
            })
        })
        .collect();
    if filtered.is_empty() {
        Theme::ALL.iter().collect()
    } else {
        filtered
    }
}

/// Filters shortcut entries by query; returns all entries if none match specifically.
pub fn filter_shortcuts(query: &str) -> Vec<&'static ShortcutEntry> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return SHORTCUTS.iter().collect();
    }
    let filtered: Vec<&'static ShortcutEntry> = SHORTCUTS
        .iter()
        .filter(|sc| {
            let mut text = format!("{} {}", sc.keys.to_lowercase(), sc.label.to_lowercase());
            for kw in sc.keywords {
                text.push(' ');
                text.push_str(&kw.to_lowercase());
            }
            tokens.iter().all(|tok| text.contains(tok))
        })
        .collect();
    if filtered.is_empty() {
        SHORTCUTS.iter().collect()
    } else {
        filtered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_clamping_handle_invalid_inputs() {
        let bad = AppSettings {
            theme_id: "nonexistent".to_string(),
            editor_font_size: f32::NAN,
            editor_line_height: 2.0,
            terminal_font_size: 999.0,
            terminal_default_mode: TerminalModeSetting::Interactive,
            terminal_shell: "  /bin/zsh  ".to_string(),
            history_show_graph: false,
            agent_chat_text_width: Some(120.0),
            agent_chat_tool_width: Some(f32::NAN),
            restore_last_project: false,
            remember_window_bounds: true,
        }
        .clamped();

        assert_eq!(bad.theme_id, DEFAULT_THEME_ID);
        assert_eq!(bad.editor_font_size, DEFAULT_FONT_SIZE);
        assert_eq!(bad.editor_line_height, MIN_LINE_HEIGHT);
        assert_eq!(bad.terminal_font_size, MAX_FONT_SIZE);
        assert_eq!(bad.terminal_shell, "/bin/zsh");
        assert_eq!(
            bad.agent_chat_text_width,
            Some(aera_agent_chat::MIN_CHAT_CONTENT_WIDTH)
        );
        assert_eq!(bad.agent_chat_tool_width, None);
    }

    #[test]
    fn partial_json_deserializes_with_defaults() {
        let parsed: AppSettings = serde_json::from_str::<AppSettings>(r#"{"theme_id":"dracula"}"#)
            .expect("partial JSON parses")
            .clamped();
        assert_eq!(parsed.theme_id, "dracula");
        assert_eq!(parsed.editor_font_size, DEFAULT_FONT_SIZE);
        assert!(parsed.restore_last_project);
    }

    #[test]
    fn saves_and_loads_from_sqlite() {
        let dir = std::env::temp_dir().join(format!("aera-settings-test-{}", std::process::id()));
        let path = dir.join("aera.db");
        let _ = std::fs::remove_dir_all(&dir);

        let settings = AppSettings {
            theme_id: "catppuccin-latte".to_string(),
            editor_font_size: 14.0,
            editor_line_height: 22.0,
            terminal_font_size: 13.0,
            terminal_default_mode: TerminalModeSetting::Interactive,
            terminal_shell: "/bin/bash".to_string(),
            history_show_graph: false,
            agent_chat_text_width: Some(680.0),
            agent_chat_tool_width: Some(960.0),
            restore_last_project: false,
            remember_window_bounds: false,
        };
        settings.save_to(&path).expect("save settings");
        let loaded = AppSettings::load_from(&path);
        assert_eq!(loaded, settings);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_filters_by_keywords_and_theme_names() {
        assert_eq!(filter_settings("").len(), SETTINGS_CATALOG.len());
        assert_eq!(filter_settings("   ").len(), SETTINGS_CATALOG.len());

        let dracula = filter_settings("dracula");
        assert_eq!(dracula.len(), 1);
        assert_eq!(dracula[0].id, SettingId::Theme);

        let font = filter_settings("font size");
        assert!(font.iter().any(|s| s.id == SettingId::EditorFontSize));
        assert!(font.iter().any(|s| s.id == SettingId::TerminalFontSize));
        assert!(!font.iter().any(|s| s.id == SettingId::HistoryShowGraph));

        let shell = filter_settings("zsh");
        assert_eq!(shell.len(), 1);
        assert_eq!(shell[0].id, SettingId::TerminalShell);

        assert!(filter_settings("zzzz_no_such_setting_xyz").is_empty());
    }

    #[test]
    fn theme_filter_narrows_when_specific_and_falls_back_when_general() {
        let latte = filter_themes("latte");
        assert!(!latte.is_empty());
        assert!(latte.iter().all(|t| t.id.contains("latte")));

        let light = filter_themes("light");
        assert!(!light.is_empty());
        assert!(light.iter().all(|t| !t.is_dark));

        let general = filter_themes("palette");
        assert_eq!(general.len(), Theme::ALL.len());
    }

    #[test]
    fn yaml_round_trip_preserves_all_settings() {
        let original = AppSettings {
            theme_id: "tokyo-night".to_string(),
            editor_font_size: 15.0,
            editor_line_height: 23.0,
            terminal_font_size: 14.0,
            terminal_default_mode: TerminalModeSetting::Interactive,
            terminal_shell: "/opt/homebrew/bin/fish".to_string(),
            history_show_graph: false,
            agent_chat_text_width: Some(740.0),
            agent_chat_tool_width: None,
            restore_last_project: false,
            remember_window_bounds: true,
        };
        let yaml = original.to_yaml(Some(36.0));
        let parsed = AppSettings::from_yaml(&yaml).expect("valid exported YAML");
        assert_eq!(parsed.settings, original);
        assert_eq!(parsed.agent_avatar_size, Some(36.0));
    }

    #[test]
    fn yaml_import_supports_comments_quotes_partial_fields_and_unknown_keys() {
        let yaml = r#"---
# User edited config
theme_id: "dracula" # comment after quoted value
editor_font_size: 14
terminal_default_mode: blocks
terminal_shell: '/bin/zsh'
history_show_graph: no
future_nested:
  ignored_child: 123
...
"#;
        let parsed = AppSettings::from_yaml(yaml).expect("parse hand-edited YAML");
        assert_eq!(parsed.settings.theme_id, "dracula");
        assert_eq!(parsed.settings.editor_font_size, 14.0);
        assert_eq!(
            parsed.settings.terminal_default_mode,
            TerminalModeSetting::MultiBuffer
        );
        assert_eq!(parsed.settings.terminal_shell, "/bin/zsh");
        assert!(!parsed.settings.history_show_graph);
        assert!(parsed.settings.restore_last_project);
        assert_eq!(parsed.agent_avatar_size, None);
    }

    #[test]
    fn yaml_import_rejects_invalid_syntax_unknown_theme_and_empty_input() {
        assert!(AppSettings::from_yaml("").is_err());
        assert!(AppSettings::from_yaml("# just a comment\n").is_err());
        assert!(AppSettings::from_yaml("not_a_mapping").is_err());
        assert!(AppSettings::from_yaml("theme_id: unknown-palette\n").is_err());
        assert!(AppSettings::from_yaml("editor_font_size: abc\n").is_err());
        assert!(AppSettings::from_yaml("history_show_graph: maybe\n").is_err());
        assert!(AppSettings::from_yaml("terminal_default_mode: weird\n").is_err());
    }

    #[test]
    fn search_finds_yaml_export_import_setting() {
        let by_yaml = filter_settings("yaml");
        assert!(by_yaml.iter().any(|s| s.id == SettingId::YamlConfig));
        let by_export = filter_settings("export");
        assert!(by_export.iter().any(|s| s.id == SettingId::YamlConfig));
        let by_import = filter_settings("import");
        assert!(by_import.iter().any(|s| s.id == SettingId::YamlConfig));
    }

    #[test]
    fn yaml_import_parses_chat_widths_as_full_null_or_clamped_px() {
        let yaml = "agent_chat_text_width: full\nagent_chat_tool_width: 2400\n";
        let parsed = AppSettings::from_yaml(yaml).expect("parse chat widths");
        assert_eq!(parsed.settings.agent_chat_text_width, None);
        assert_eq!(
            parsed.settings.agent_chat_tool_width,
            Some(aera_agent_chat::MAX_CHAT_CONTENT_WIDTH)
        );

        let yaml_null = "agent_chat_text_width: null
agent_chat_tool_width: 880
";
        let parsed_null = AppSettings::from_yaml(yaml_null).expect("parse null width");
        assert_eq!(parsed_null.settings.agent_chat_text_width, None);
        assert_eq!(parsed_null.settings.agent_chat_tool_width, Some(880.0));

        assert!(
            AppSettings::from_yaml(
                "agent_chat_text_width: wide
"
            )
            .is_err()
        );
    }

    #[test]
    fn search_finds_chat_width_settings() {
        let by_width = filter_settings("width");
        assert!(
            by_width
                .iter()
                .any(|s| s.id == SettingId::AgentChatTextWidth)
        );
        assert!(
            by_width
                .iter()
                .any(|s| s.id == SettingId::AgentChatToolWidth)
        );

        let by_tool = filter_settings("tool call width");
        assert!(
            by_tool
                .iter()
                .any(|s| s.id == SettingId::AgentChatToolWidth)
        );
    }

    #[test]
    fn chat_theme_from_builds_valid_themes_for_all_palettes() {
        for theme in Theme::ALL {
            let mb = Arc::new(multibuffer_theme_from(
                theme,
                DEFAULT_FONT_SIZE,
                DEFAULT_LINE_HEIGHT,
            ));
            let chat = chat_theme_from(theme, mb.clone());
            assert_eq!(chat.is_dark, theme.is_dark, "{}", theme.id);
            assert_ne!(chat.bg, chat.fg, "{}", theme.id);
            assert_ne!(chat.accent, chat.accent_fg, "{}", theme.id);
            assert!(chat.scrollbar.a > 0.1, "{}", theme.id);
            assert_eq!(chat.syntax.bg_editor, mb.bg_editor, "{}", theme.id);
        }
    }

    #[test]
    fn markdown_preview_theme_from_builds_valid_themes_for_all_palettes() {
        for theme in Theme::ALL {
            let md = markdown_preview_theme_from(theme, DEFAULT_FONT_SIZE);
            assert_eq!(md.is_dark, theme.is_dark, "{}", theme.id);
            assert_ne!(md.bg, md.fg, "{}", theme.id);
            assert!(md.font_size >= md.code_font_size, "{}", theme.id);
            assert!(md.scrollbar.a > 0.1, "{}", theme.id);
        }
    }
}
