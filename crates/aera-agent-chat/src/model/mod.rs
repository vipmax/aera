use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use agent_client_protocol::v1::schema::{
    ContentBlock, PlanEntryStatus, SessionId, SessionNotification, SessionUpdate, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolCallUpdateFields, ToolKind,
};
use serde::{Deserialize, Serialize};

use crate::acp_mock::{
    initial_mock_notifications, stress_mock_notifications, stress_tools_notifications,
};
use crate::markdown::{ParsedBlockKind, split_markdown_blocks};
use crate::text_input::PromptPart;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Text,
    Heading,
    ListItem,
    Quote,
    Code,
    Table,
    ToolGroup,
    ToolCall,
    Thought,
    Plan,
    Image,
    EditedFiles,
    Loading,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthorRole {
    User,
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanLine {
    #[serde(skip)]
    pub mark: &'static str,
    pub done: bool,
    pub in_progress: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigOptionValue {
    pub value: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigOption {
    pub id: String,
    pub name: String,
    pub category: String,
    pub current_value: String,
    pub options: Vec<ConfigOptionValue>,
}

impl SessionConfigOption {
    pub fn current_label(&self) -> &str {
        self.options
            .iter()
            .find(|opt| opt.value == self.current_value)
            .map_or(self.current_value.as_str(), |opt| opt.name.as_str())
    }
}

pub fn default_mock_config_options() -> Vec<SessionConfigOption> {
    vec![
        SessionConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: "model".to_string(),
            current_value: "gemini-4-hydrogen".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "gemini-4-hydrogen".to_string(),
                    name: "Gemini 4 Hydrogen".to_string(),
                },
                ConfigOptionValue {
                    value: "claude-sonnet-5.5".to_string(),
                    name: "Claude Sonnet 5.5".to_string(),
                },
                ConfigOptionValue {
                    value: "mock-pro".to_string(),
                    name: "Mock Model (Pro)".to_string(),
                },
                ConfigOptionValue {
                    value: "mock-fast".to_string(),
                    name: "Mock Model (Fast)".to_string(),
                },
            ],
        },
        SessionConfigOption {
            id: "reasoning_effort".to_string(),
            name: "Thinking Level".to_string(),
            category: "reasoning".to_string(),
            current_value: "high".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "low".to_string(),
                    name: "Low".to_string(),
                },
                ConfigOptionValue {
                    value: "medium".to_string(),
                    name: "Medium".to_string(),
                },
                ConfigOptionValue {
                    value: "high".to_string(),
                    name: "High".to_string(),
                },
            ],
        },
        SessionConfigOption {
            id: "mode".to_string(),
            name: "Session Mode".to_string(),
            category: "mode".to_string(),
            current_value: "yolo".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "ask".to_string(),
                    name: "Ask".to_string(),
                },
                ConfigOptionValue {
                    value: "edit".to_string(),
                    name: "Edit".to_string(),
                },
                ConfigOptionValue {
                    value: "yolo".to_string(),
                    name: "YOLO".to_string(),
                },
            ],
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDiff {
    pub path: String,
    #[serde(default)]
    pub old_text: Option<String>,
    pub new_text: String,
    #[serde(default)]
    pub added_lines: usize,
    #[serde(default)]
    pub deleted_lines: usize,
}

impl ToolDiff {
    pub fn new(
        path: impl Into<String>,
        old_text: Option<String>,
        new_text: impl Into<String>,
    ) -> Self {
        let new_text = new_text.into();
        let (added_lines, deleted_lines) =
            aera_multibuffer::diff_line_counts(old_text.as_deref(), &new_text);
        Self {
            path: path.into(),
            old_text,
            new_text,
            added_lines,
            deleted_lines,
        }
    }

    fn backfill_line_counts(&mut self) {
        if self.added_lines == 0
            && self.deleted_lines == 0
            && self.old_text.as_deref() != Some(self.new_text.as_str())
        {
            let (added, deleted) =
                aera_multibuffer::diff_line_counts(self.old_text.as_deref(), &self.new_text);
            self.added_lines = added;
            self.deleted_lines = deleted;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatBlockItem {
    pub id: u64,
    pub kind: BlockKind,
    pub turn_id: i32,
    pub group_id: i32,
    pub author: AuthorRole,
    pub is_first_in_turn: bool,
    pub is_last_in_turn: bool,
    pub markdown: String,
    pub raw_text: String,
    pub code_lang: String,
    pub tool_id: String,
    pub tool_title: String,
    pub tool_status: String,
    pub tool_detail: String,
    #[serde(default)]
    pub tool_diffs: Vec<ToolDiff>,
    pub plan_lines: Vec<PlanLine>,
    #[serde(skip)]
    pub image: Option<Arc<gpui::Image>>,
    pub image_size: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_data: Option<PersistedImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_files: Option<crate::turn_diff::EditedFilesSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<crate::turn_diff::TurnCheckpoint>,
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedImage {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub data: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SavedEditedFilesTurn {
    pub assistant_index: usize,
    pub text_signature: String,
    pub summary: crate::turn_diff::EditedFilesSummary,
}

#[derive(Debug, Clone)]
pub struct SavedUserCheckpoint {
    pub user_index: usize,
    pub text_signature: String,
    pub checkpoint: crate::turn_diff::TurnCheckpoint,
}

#[derive(Debug, Clone)]
pub struct SavedUserTurnImages {
    pub text_signature: String,
    pub insert_before_text: bool,
    pub images: Vec<ChatBlockItem>,
}

#[derive(Debug, Clone)]
pub enum ListOp {
    Splice { range: Range<usize>, count: usize },
    Remeasure(Range<usize>),
    Reset(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUsage {
    pub used: u64,
    pub total: u64,
}

impl ContextUsage {
    pub fn percentage(&self) -> u8 {
        if self.total == 0 {
            return 0;
        }
        ((self.used as f64 / self.total as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    }

    pub fn format_tokens(value: u64) -> String {
        if value >= 1_000_000 {
            format!("{:.1}M", value as f64 / 1_000_000.0)
        } else if value >= 1_000 {
            format!("{:.1}k", value as f64 / 1_000.0)
        } else {
            value.to_string()
        }
    }

    pub fn tooltip_text(&self) -> String {
        format!(
            "Context usage: {}% ({} / {} tokens)",
            self.percentage(),
            Self::format_tokens(self.used),
            Self::format_tokens(self.total)
        )
    }
}

/// Deferred filesystem snapshot read requested by [`ChatSessionModel`].
#[derive(Clone, Debug)]
pub enum PendingSnapshotOp {
    CaptureBefore {
        tool_id: String,
        path: std::path::PathBuf,
    },
    CaptureAfter {
        tool_id: String,
        path: std::path::PathBuf,
    },
}

#[derive(Clone, Debug)]
enum EditSnapshotSlot {
    LoadingBefore {
        path: std::path::PathBuf,
        pending_after: Option<String>,
    },
    ReadyBefore {
        path: std::path::PathBuf,
        before: Option<String>,
    },
}

impl EditSnapshotSlot {
    fn path(&self) -> &std::path::Path {
        match self {
            Self::LoadingBefore { path, .. } | Self::ReadyBefore { path, .. } => path,
        }
    }
}

#[derive(Debug)]
pub struct ChatSessionModel {
    pub items: Vec<ChatBlockItem>,
    pub is_streaming: bool,
    pub status_text: String,

    pub session_id: SessionId,
    next_item_id: u64,
    next_turn_id: i32,
    current_turn_id: i32,
    current_turn_role: Option<AuthorRole>,
    active_msg_key: Option<String>,
    active_msg_start_idx: Option<usize>,
    active_msg_len: usize,
    active_markdown_buf: String,
    next_thought_seq: u64,
    active_thought_id: Option<String>,
    active_thought_msg_key: Option<String>,
    active_thought_buf: String,
    active_plan_idx: Option<usize>,
    loading_placeholder_idx: Option<usize>,

    next_group_id: i32,
    active_group_id: Option<i32>,
    active_group_header_idx: Option<usize>,
    active_group_counts: Vec<(String, usize)>,
    collapsed_groups: HashMap<i32, Vec<ChatBlockItem>>,

    tool_index_by_id: HashMap<String, usize>,
    pending_edit_snapshots: HashMap<String, EditSnapshotSlot>,
    pending_snapshot_ops: Vec<PendingSnapshotOp>,
    pending_fs_writes: Vec<(String, Option<String>, String)>,
    pub stress_batch: usize,
    pub stream_seq: u32,
    pub config_options: Vec<SessionConfigOption>,
    pub context_usage: Option<ContextUsage>,
    pub metadata_revision: u64,
}

impl Default for ChatSessionModel {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            is_streaming: false,
            status_text: "Mock ACP v1 · Ready".to_string(),
            session_id: SessionId::new("acp-mock-session-1"),
            next_item_id: 1,
            next_turn_id: 1,
            current_turn_id: 0,
            current_turn_role: None,
            active_msg_key: None,
            active_msg_start_idx: None,
            active_msg_len: 0,
            active_markdown_buf: String::new(),
            next_thought_seq: 0,
            active_thought_id: None,
            active_thought_msg_key: None,
            active_thought_buf: String::new(),
            active_plan_idx: None,
            loading_placeholder_idx: None,
            next_group_id: 1,
            active_group_id: None,
            active_group_header_idx: None,
            active_group_counts: Vec::new(),
            collapsed_groups: HashMap::new(),
            tool_index_by_id: HashMap::new(),
            pending_edit_snapshots: HashMap::new(),
            pending_snapshot_ops: Vec::new(),
            pending_fs_writes: Vec::new(),
            stress_batch: 3,
            stream_seq: 1,
            config_options: default_mock_config_options(),
            context_usage: Some(ContextUsage {
                used: 147_456,
                total: 204_800,
            }),
            metadata_revision: 0,
        }
    }
}

mod acp_reducer;
mod snapshots;
#[cfg(test)]
mod tests;
mod tool_extract;

use tool_extract::{
    apply_snapshot_diff, apply_tool_update_fields, extract_full_path, extract_text_from_block,
    extract_tool_diffs, format_tool_detail, pluralize_group_category, resolve_tool_title,
    short_file_label, tool_kind_badge, tool_kind_group_label, tool_status_str,
};

impl ChatSessionModel {
    pub fn counts(&self) -> (usize, usize) {
        let mut msgs = 0usize;
        let mut last_turn_id = None;
        let mut tools = 0usize;
        for item in &self.items {
            if item.kind == BlockKind::Loading {
                continue;
            }
            if last_turn_id != Some(item.turn_id) {
                msgs += 1;
                last_turn_id = Some(item.turn_id);
            }
            if item.kind == BlockKind::ToolCall {
                tools += 1;
            }
        }
        for children in self.collapsed_groups.values() {
            tools += children.len();
        }
        (msgs, tools)
    }

    pub fn selected_model_label(&self) -> &str {
        self.config_options
            .iter()
            .find(|opt| opt.id == "model" || opt.category == "model")
            .or_else(|| self.config_options.first())
            .map_or("Model", SessionConfigOption::current_label)
    }

    pub fn set_config_option(&mut self, id: &str, value: String) -> bool {
        let Some(opt) = self.config_options.iter_mut().find(|opt| opt.id == id) else {
            return false;
        };
        if opt.current_value == value {
            return false;
        }
        opt.current_value = value;
        true
    }

    pub fn load_initial_demo(&mut self) -> ListOp {
        let notifs = initial_mock_notifications(&self.session_id);
        for notif in notifs {
            let _ = self.apply_acp_notification(notif);
        }
        self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
        ListOp::Reset(self.items.len())
    }

    pub fn clear_for_replay(&mut self) -> ListOp {
        self.items.clear();
        self.next_item_id = 1;
        self.next_turn_id = 1;
        self.next_thought_seq = 0;
        self.current_turn_id = 0;
        self.current_turn_role = None;
        self.reset_turn_streaming_state();
        self.next_group_id = 1;
        self.collapsed_groups.clear();
        self.tool_index_by_id.clear();
        self.pending_edit_snapshots.clear();
        self.pending_snapshot_ops.clear();
        self.is_streaming = false;
        self.loading_placeholder_idx = None;
        ListOp::Reset(0)
    }

    pub fn reset_demo(&mut self) -> ListOp {
        self.items.clear();
        self.next_turn_id = 1;
        self.next_thought_seq = 0;
        self.current_turn_id = 0;
        self.current_turn_role = None;
        self.reset_turn_streaming_state();
        self.next_group_id = 1;
        self.collapsed_groups.clear();
        self.tool_index_by_id.clear();
        self.stress_batch = 3;
        self.load_initial_demo()
    }

    pub fn append_stress_history(&mut self) -> Vec<ListOp> {
        self.stress_batch += 1;
        let batch = stress_mock_notifications(&self.session_id, self.stress_batch);
        let mut ops = Vec::new();
        for notif in batch {
            ops.extend(self.apply_acp_notification(notif));
        }
        self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
        ops
    }

    pub fn append_stress_tools(&mut self, tool_count: usize) -> Vec<ListOp> {
        self.stress_batch += 1;
        let batch = stress_tools_notifications(&self.session_id, self.stress_batch, tool_count);
        let mut ops = Vec::new();
        for notif in batch {
            ops.extend(self.apply_acp_notification(notif));
        }
        self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
        ops
    }

    pub fn bump_mock_context_usage(&mut self) {
        let total = self.context_usage.map_or(204_800, |u| u.total.max(1));
        let prev_pct = self.context_usage.map_or(68, |u| u.percentage());
        let next_pct = prev_pct.saturating_add(4).min(95);
        self.context_usage = Some(ContextUsage {
            used: total * u64::from(next_pct) / 100,
            total,
        });
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_item_id;
        self.next_item_id += 1;
        id
    }

    pub fn push_system_error(&mut self, message: &str) -> Vec<ListOp> {
        let mut ops = Vec::new();
        self.finish_active_thought(&mut ops);
        self.begin_turn(AuthorRole::Agent);
        self.clear_active_tool_group();
        for block in split_markdown_blocks(&format!("**Error:** {message}")) {
            let item = self.make_text_block(AuthorRole::Agent, block);
            self.push_block(item, &mut ops);
        }
        self.is_streaming = false;
        self.status_text = format!("Error: {message}");
        self.reset_turn_streaming_state();
        ops
    }

    fn rebuild_tool_and_group_indices(&mut self) {
        self.tool_index_by_id.clear();
        self.loading_placeholder_idx = None;
        let active_gid = self.active_group_id;
        if active_gid.is_some() {
            self.active_group_header_idx = None;
        }
        for (idx, item) in self.items.iter().enumerate() {
            if item.kind == BlockKind::Loading {
                self.loading_placeholder_idx = Some(idx);
            } else if item.kind == BlockKind::ToolCall && !item.tool_id.is_empty() {
                self.tool_index_by_id.insert(item.tool_id.clone(), idx);
            } else if item.kind == BlockKind::ToolGroup && Some(item.group_id) == active_gid {
                self.active_group_header_idx = Some(idx);
            }
        }
    }

    fn bump_group_count(&mut self, category: &str) {
        if let Some((_, count)) = self
            .active_group_counts
            .iter_mut()
            .find(|(cat, _)| cat == category)
        {
            *count += 1;
        } else {
            self.active_group_counts.push((category.to_string(), 1));
        }
    }

    fn format_group_title(&self) -> String {
        let parts: Vec<String> = self
            .active_group_counts
            .iter()
            .map(|(cat, count)| format!("{count} {}", pluralize_group_category(cat, *count)))
            .collect();
        format!("worked ({})", parts.join(", "))
    }

    fn make_image_block(&mut self, role: AuthorRole, data: &str, mime_type: &str) -> ChatBlockItem {
        let id = self.alloc_id();
        let (image, image_size) = decode_persisted_image(data, mime_type);
        ChatBlockItem {
            id,
            kind: BlockKind::Image,
            turn_id: self.current_turn_id,
            group_id: 0,
            author: role,
            is_first_in_turn: false,
            is_last_in_turn: true,
            markdown: String::new(),
            raw_text: "[image]".to_string(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image,
            image_size,
            image_data: Some(PersistedImage {
                data: data.to_string(),
                mime_type: mime_type.to_string(),
                hash: None,
            }),
            edited_files: None,
            checkpoint: None,
            expanded: false,
        }
    }

    fn make_text_block(
        &mut self,
        role: AuthorRole,
        block: crate::markdown::ParsedBlock,
    ) -> ChatBlockItem {
        let kind = match block.kind {
            ParsedBlockKind::Heading => BlockKind::Heading,
            ParsedBlockKind::Paragraph => BlockKind::Text,
            ParsedBlockKind::ListItem => BlockKind::ListItem,
            ParsedBlockKind::Quote => BlockKind::Quote,
            ParsedBlockKind::Code => BlockKind::Code,
            ParsedBlockKind::Table => BlockKind::Table,
        };
        let id = self.alloc_id();
        ChatBlockItem {
            id,
            kind,
            turn_id: self.current_turn_id,
            group_id: 0,
            author: role,
            is_first_in_turn: false,
            is_last_in_turn: true,
            markdown: block.markdown,
            raw_text: block.raw_text,
            code_lang: block.code_lang,
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        }
    }
}

fn paths_match_loose(title_or_path: &str, full_path: &str) -> bool {
    if title_or_path == full_path {
        return true;
    }
    let a = short_file_label(title_or_path.split(':').next().unwrap_or(title_or_path));
    let b = short_file_label(full_path);
    !a.is_empty() && a == b
}

/// Searches serialized session `items_json` for `query_lower` (already lowercased)
/// across user/agent message text and tool titles, returning a single-line snippet.
pub fn extract_search_snippet(items_json: &str, query_lower: &str) -> Option<String> {
    if query_lower.is_empty() || items_json.is_empty() {
        return None;
    }
    if !items_json.to_lowercase().contains(query_lower) {
        return None;
    }
    let items: Vec<ChatBlockItem> = serde_json::from_str(items_json).ok()?;
    for item in &items {
        if item.kind == BlockKind::Loading {
            continue;
        }
        let candidates = [
            item.markdown.as_str(),
            item.raw_text.as_str(),
            item.tool_title.as_str(),
        ];
        for text in candidates {
            if let Some(snippet) = snippet_from_text(text, query_lower) {
                return Some(snippet);
            }
        }
        for plan in &item.plan_lines {
            if let Some(snippet) = snippet_from_text(&plan.text, query_lower) {
                return Some(snippet);
            }
        }
    }
    None
}

fn snippet_from_text(text: &str, query_lower: &str) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    let byte_pos = lower.find(query_lower)?;
    let match_char_idx = lower[..byte_pos].chars().count();
    let query_char_len = query_lower.chars().count();

    let chars: Vec<char> = text.chars().collect();
    if match_char_idx >= chars.len() {
        return None;
    }
    let start_char = match_char_idx.saturating_sub(24);
    let end_char = (match_char_idx + query_char_len + 44).min(chars.len());

    let mut slice: String = chars[start_char..end_char]
        .iter()
        .map(|&c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    slice = slice.split_whitespace().collect::<Vec<_>>().join(" ");

    let mut out = String::new();
    if start_char > 0 {
        out.push('…');
    }
    out.push_str(&slice);
    if end_char < chars.len() {
        out.push('…');
    }
    Some(out)
}

pub use aera_text::{decode_base64, encode_base64};

const SYSTEM_INSTRUCTIONS_OPEN: &str = "<system-instructions>";
const SYSTEM_INSTRUCTIONS_CLOSE: &str = "</system-instructions>";

/// Strips leading `<system-instructions>...</system-instructions>` blocks injected
/// as an ACP fallback when an agent does not support native system prompts.
pub(crate) fn strip_injected_system_instructions(text: &str) -> String {
    let mut rest = text;
    let mut stripped_any = false;
    loop {
        let trimmed = rest.trim_start();
        if let Some(after_open) = trimmed.strip_prefix(SYSTEM_INSTRUCTIONS_OPEN)
            && let Some(close_idx) = after_open.find(SYSTEM_INSTRUCTIONS_CLOSE)
        {
            rest = &after_open[close_idx + SYSTEM_INSTRUCTIONS_CLOSE.len()..];
            stripped_any = true;
            continue;
        }
        break;
    }
    if stripped_any {
        rest.trim_start().to_string()
    } else {
        text.to_string()
    }
}

/// Sanitizes a persisted session title, dropping leading `<system-instructions>`
/// blocks (including truncated unclosed tags from legacy DB entries).
pub(crate) fn clean_saved_session_title(raw_title: &str) -> Option<String> {
    let stripped = strip_injected_system_instructions(raw_title);
    let trimmed = stripped.trim();
    if trimmed.is_empty() || trimmed.starts_with(SYSTEM_INSTRUCTIONS_OPEN) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn image_format_from_mime_and_bytes(mime_type: &str, bytes: &[u8]) -> gpui::ImageFormat {
    let mime_base = mime_type
        .split(';')
        .next()
        .unwrap_or(mime_type)
        .trim()
        .to_ascii_lowercase();
    match mime_base.as_str() {
        "image/png" => gpui::ImageFormat::Png,
        "image/jpeg" | "image/jpg" => gpui::ImageFormat::Jpeg,
        "image/webp" => gpui::ImageFormat::Webp,
        "image/gif" => gpui::ImageFormat::Gif,
        "image/svg+xml" => gpui::ImageFormat::Svg,
        _ => match image::guess_format(bytes) {
            Ok(image::ImageFormat::Jpeg) => gpui::ImageFormat::Jpeg,
            Ok(image::ImageFormat::WebP) => gpui::ImageFormat::Webp,
            Ok(image::ImageFormat::Gif) => gpui::ImageFormat::Gif,
            _ => gpui::ImageFormat::Png,
        },
    }
}

fn decode_persisted_image(
    data: &str,
    mime_type: &str,
) -> (Option<Arc<gpui::Image>>, Option<(u32, u32)>) {
    let Some(bytes) = decode_base64(data) else {
        return (None, None);
    };
    if bytes.is_empty() {
        return (None, None);
    }
    let resolved_mime = if mime_type.trim().is_empty() {
        data.strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,").map(|(m, _)| m))
            .unwrap_or("")
    } else {
        mime_type
    };
    let fmt = image_format_from_mime_and_bytes(resolved_mime, &bytes);
    let size = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .map(|(w, h)| (w.max(1), h.max(1)))
        .or_else(|| {
            image::load_from_memory(&bytes)
                .ok()
                .map(|d| (d.width().max(1), d.height().max(1)))
        });
    let img = Arc::new(gpui::Image::from_bytes(fmt, bytes));
    (Some(img), size)
}
