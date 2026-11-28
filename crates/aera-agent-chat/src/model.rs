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
    active_thought_idx: Option<usize>,
    active_thought_buf: String,
    active_plan_idx: Option<usize>,
    loading_placeholder_idx: Option<usize>,

    next_group_id: i32,
    active_group_id: Option<i32>,
    active_group_header_idx: Option<usize>,
    active_group_counts: Vec<(String, usize)>,
    collapsed_groups: HashMap<i32, Vec<ChatBlockItem>>,

    tool_index_by_id: HashMap<String, usize>,
    pending_edit_snapshots: HashMap<String, (std::path::PathBuf, Option<String>)>,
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
            active_thought_idx: None,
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

impl ChatSessionModel {
    pub fn serialize_items(&self) -> String {
        let persistable: Vec<&ChatBlockItem> = self
            .items
            .iter()
            .filter(|item| item.kind != BlockKind::Loading)
            .collect();
        serde_json::to_string(&persistable).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn restore_items(&mut self, json: &str) -> ListOp {
        let Ok(mut items) = serde_json::from_str::<Vec<ChatBlockItem>>(json) else {
            return ListOp::Reset(self.items.len());
        };
        items.retain(|item| item.kind != BlockKind::Loading);
        let mut max_id = 0u64;
        let mut max_turn = 0i32;
        let mut max_group = 0i32;
        for item in &mut items {
            max_id = max_id.max(item.id);
            max_turn = max_turn.max(item.turn_id);
            max_group = max_group.max(item.group_id);
            if item.kind == BlockKind::Image
                && item.image.is_none()
                && let Some(ref persisted) = item.image_data
            {
                let (decoded, measured) =
                    decode_persisted_image(&persisted.data, &persisted.mime_type);
                item.image = decoded;
                if item.image_size.is_none() {
                    item.image_size = measured;
                }
            }
            for line in &mut item.plan_lines {
                line.mark = if line.done {
                    "✓"
                } else if line.in_progress {
                    "●"
                } else {
                    "○"
                };
            }
            for diff in &mut item.tool_diffs {
                diff.backfill_line_counts();
            }
        }
        self.items = items;
        self.next_item_id = max_id + 1;
        self.next_turn_id = max_turn + 1;
        self.next_group_id = max_group + 1;
        self.is_streaming = false;
        self.loading_placeholder_idx = None;
        ListOp::Reset(self.items.len())
    }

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

    pub fn active_streaming_turn_id(&self) -> Option<i32> {
        if !self.is_streaming {
            return None;
        }
        self.items
            .iter()
            .rev()
            .find(|item| item.author == AuthorRole::Agent)
            .map(|item| item.turn_id)
    }

    pub fn is_tool_group_active(&self, group_id: i32) -> bool {
        if !self.is_streaming {
            return false;
        }
        if self.active_group_id == Some(group_id) {
            return true;
        }
        if let Some(children) = self.collapsed_groups.get(&group_id) {
            return children.iter().any(|c| c.tool_status == "in_progress");
        }
        self.items.iter().any(|c| {
            c.kind == BlockKind::ToolCall
                && c.group_id == group_id
                && c.tool_status == "in_progress"
        })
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

    pub fn tool_diffs_snapshot(&self) -> Vec<Vec<ToolDiff>> {
        let mut out = Vec::new();
        for item in &self.items {
            if item.kind == BlockKind::ToolCall && item.code_lang == "Edit" {
                out.push(item.tool_diffs.clone());
            } else if item.kind == BlockKind::ToolGroup
                && let Some(children) = self.collapsed_groups.get(&item.group_id)
            {
                for child in children {
                    if child.kind == BlockKind::ToolCall && child.code_lang == "Edit" {
                        out.push(child.tool_diffs.clone());
                    }
                }
            }
        }
        out
    }

    pub fn restore_tool_diffs(&mut self, saved: &[Vec<ToolDiff>]) {
        if saved.is_empty() {
            return;
        }
        let mut ix = 0usize;
        for item in &mut self.items {
            if item.kind == BlockKind::ToolCall && item.code_lang == "Edit" {
                if let Some(diffs) = saved.get(ix)
                    && item.tool_diffs.is_empty()
                    && !diffs.is_empty()
                {
                    item.tool_diffs = diffs.clone();
                }
                ix += 1;
            } else if item.kind == BlockKind::ToolGroup
                && let Some(children) = self.collapsed_groups.get_mut(&item.group_id)
            {
                for child in children {
                    if child.kind == BlockKind::ToolCall && child.code_lang == "Edit" {
                        if let Some(diffs) = saved.get(ix)
                            && child.tool_diffs.is_empty()
                            && !diffs.is_empty()
                        {
                            child.tool_diffs = diffs.clone();
                        }
                        ix += 1;
                    }
                }
            }
        }
    }

    pub fn user_images_snapshot(&self) -> Vec<SavedUserTurnImages> {
        let mut turns = Vec::new();
        let mut idx = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let mut text_parts = Vec::new();
            let mut images = Vec::new();
            let mut first_image_pos: Option<usize> = None;
            let mut first_text_pos: Option<usize> = None;
            for (pos, item) in slice.iter().enumerate() {
                if item.kind == BlockKind::Image {
                    if item.image.is_some() || item.image_data.is_some() {
                        if first_image_pos.is_none() {
                            first_image_pos = Some(pos);
                        }
                        images.push(item.clone());
                    }
                } else {
                    let trimmed = item.raw_text.trim();
                    if !trimmed.is_empty() {
                        if first_text_pos.is_none() {
                            first_text_pos = Some(pos);
                        }
                        text_parts.push(trimmed.to_string());
                    }
                }
            }
            turns.push(SavedUserTurnImages {
                text_signature: text_parts.join("\n"),
                insert_before_text: match (first_image_pos, first_text_pos) {
                    (Some(i), Some(t)) => i < t,
                    _ => true,
                },
                images,
            });
        }
        turns
    }

    pub fn restore_user_images(&mut self, saved_turns: &[SavedUserTurnImages]) {
        if !saved_turns.iter().any(|t| !t.images.is_empty()) {
            return;
        }

        #[derive(Debug)]
        struct ReplayedUserTurn {
            turn_id: i32,
            start_idx: usize,
            end_idx: usize,
            text_signature: String,
            has_images: bool,
        }

        let mut replayed = Vec::new();
        let mut idx = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_images = slice.iter().any(|b| b.kind == BlockKind::Image);
            let text_signature = slice
                .iter()
                .filter(|b| b.kind != BlockKind::Image)
                .map(|b| b.raw_text.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            replayed.push(ReplayedUserTurn {
                turn_id,
                start_idx: start,
                end_idx: idx,
                text_signature,
                has_images,
            });
        }

        // Map each saved user turn index -> Option<replayed user turn index>.
        let mut saved_to_replayed: Vec<Option<usize>> = vec![None; saved_turns.len()];
        let mut replayed_used = vec![false; replayed.len()];

        // Pass 1: pair replayed turns that already have images so they are never duplicated.
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved.images.is_empty() {
                continue;
            }
            if let Some(r) = replayed.get(s_ix)
                && !replayed_used[s_ix]
                && r.has_images
                && (saved.text_signature == r.text_signature || saved.text_signature.is_empty())
            {
                saved_to_replayed[s_ix] = Some(s_ix);
                replayed_used[s_ix] = true;
                continue;
            }
            if !saved.text_signature.is_empty()
                && let Some(r_ix) = replayed.iter().enumerate().position(|(r_ix, r)| {
                    !replayed_used[r_ix] && r.has_images && r.text_signature == saved.text_signature
                })
            {
                saved_to_replayed[s_ix] = Some(r_ix);
                replayed_used[r_ix] = true;
            }
        }

        // Pass 2: match remaining saved turns monotonically by text signature.
        let mut cursor = 0usize;
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved_to_replayed[s_ix].is_some() || saved.text_signature.is_empty() {
                if let Some(r_ix) = saved_to_replayed[s_ix] {
                    cursor = cursor.max(r_ix + 1);
                }
                continue;
            }
            if let Some(r_ix) = (cursor..replayed.len()).find(|&r_ix| {
                !replayed_used[r_ix] && replayed[r_ix].text_signature == saved.text_signature
            }) {
                saved_to_replayed[s_ix] = Some(r_ix);
                replayed_used[r_ix] = true;
                cursor = r_ix + 1;
            }
        }

        // Pass 3: positional fallback when user turn counts match or an unmatched turn sits between bounds.
        if saved_turns.len() == replayed.len() {
            for s_ix in 0..saved_turns.len() {
                if saved_to_replayed[s_ix].is_none() && !replayed_used[s_ix] {
                    saved_to_replayed[s_ix] = Some(s_ix);
                    replayed_used[s_ix] = true;
                }
            }
        } else {
            for s_ix in 0..saved_turns.len() {
                if saved_to_replayed[s_ix].is_some() || saved_turns[s_ix].images.is_empty() {
                    continue;
                }
                let lower = saved_to_replayed[..s_ix]
                    .iter()
                    .flatten()
                    .copied()
                    .max()
                    .map_or(0, |r| r + 1);
                let upper = saved_to_replayed[s_ix + 1..]
                    .iter()
                    .flatten()
                    .copied()
                    .min()
                    .unwrap_or(replayed.len());
                if let Some(r_ix) =
                    (lower..upper).find(|&r_ix| !replayed_used[r_ix] && !replayed[r_ix].has_images)
                {
                    saved_to_replayed[s_ix] = Some(r_ix);
                    replayed_used[r_ix] = true;
                }
            }
        }

        // Build list of insertions `(insert_idx, turn_id, images)` and apply from back to front.
        let mut insertions: Vec<(usize, i32, Vec<ChatBlockItem>)> = Vec::new();
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved.images.is_empty() {
                continue;
            }
            if let Some(r_ix) = saved_to_replayed[s_ix] {
                let target = &replayed[r_ix];
                if target.has_images {
                    continue;
                }
                let insert_idx = if saved.insert_before_text {
                    target.start_idx
                } else {
                    target.end_idx
                };
                insertions.push((insert_idx, target.turn_id, saved.images.clone()));
            } else {
                // Image-only turn omitted by ACP replay: insert right before the next matched user turn,
                // or at index 0 if before all turns, or after the previous matched user turn's reply.
                let next_r = saved_to_replayed[s_ix + 1..]
                    .iter()
                    .flatten()
                    .copied()
                    .min();
                let insert_idx = if let Some(r_ix) = next_r {
                    replayed[r_ix].start_idx
                } else if saved_to_replayed[..s_ix].iter().flatten().next().is_none() {
                    0
                } else {
                    self.items.len()
                };
                let turn_id = self.next_turn_id;
                self.next_turn_id += 1;
                insertions.push((insert_idx, turn_id, saved.images.clone()));
            }
        }

        if insertions.is_empty() {
            return;
        }

        // Stable sort descending by `insert_idx` so splicing back-to-front preserves indices.
        insertions.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (insert_idx, turn_id, mut imgs) in insertions {
            for img_item in &mut imgs {
                img_item.id = self.alloc_id();
                img_item.turn_id = turn_id;
                if img_item.image.is_none()
                    && let Some(ref persisted) = img_item.image_data
                {
                    let (decoded, measured) =
                        decode_persisted_image(&persisted.data, &persisted.mime_type);
                    img_item.image = decoded;
                    if img_item.image_size.is_none() {
                        img_item.image_size = measured;
                    }
                }
            }
            self.items.splice(insert_idx..insert_idx, imgs);
        }

        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
    }

    pub fn turn_has_tool_calls(&self, turn_id: i32) -> bool {
        self.items.iter().any(|b| {
            b.turn_id == turn_id && matches!(b.kind, BlockKind::ToolCall | BlockKind::ToolGroup)
        })
    }

    pub fn turn_tool_diffs(&self, turn_id: i32) -> Vec<ToolDiff> {
        let mut diffs = Vec::new();
        for item in &self.items {
            if item.turn_id != turn_id {
                continue;
            }
            if item.kind == BlockKind::ToolCall {
                diffs.extend(item.tool_diffs.iter().cloned());
            } else if item.kind == BlockKind::ToolGroup
                && let Some(children) = self.collapsed_groups.get(&item.group_id)
            {
                for child in children {
                    diffs.extend(child.tool_diffs.iter().cloned());
                }
            }
        }
        diffs
    }

    pub fn upsert_edited_files_for_turn(
        &mut self,
        turn_id: i32,
        summary: crate::turn_diff::EditedFilesSummary,
    ) -> Vec<ListOp> {
        if summary.files.is_empty() {
            return self.remove_edited_files_for_turn(turn_id);
        }
        if let Some(existing_idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == turn_id && b.kind == BlockKind::EditedFiles)
        {
            if self.items[existing_idx]
                .edited_files
                .as_ref()
                .is_some_and(|s| s.is_reverted || s == &summary)
            {
                return Vec::new();
            }
            self.items[existing_idx].edited_files = Some(summary);
            self.metadata_revision = self.metadata_revision.wrapping_add(1);
            return vec![ListOp::Remeasure(existing_idx..existing_idx + 1)];
        }

        let Some(first_ix) = self.items.iter().position(|b| b.turn_id == turn_id) else {
            return Vec::new();
        };
        let mut end_ix = first_ix + 1;
        while end_ix < self.items.len() && self.items[end_ix].turn_id == turn_id {
            end_ix += 1;
        }
        let insert_idx = if self.items[end_ix - 1].kind == BlockKind::Loading {
            end_ix - 1
        } else {
            end_ix
        };

        let id = self.alloc_id();
        let item = ChatBlockItem {
            id,
            kind: BlockKind::EditedFiles,
            turn_id,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: false,
            markdown: String::new(),
            raw_text: String::new(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: Some(summary),
            checkpoint: None,
            expanded: false,
        };
        self.items.insert(insert_idx, item);
        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
        self.loading_placeholder_idx = self
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Loading);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);

        let mut ops = Vec::new();
        if insert_idx > 0 && self.items[insert_idx - 1].turn_id == turn_id {
            ops.push(ListOp::Remeasure((insert_idx - 1)..insert_idx));
        }
        ops.push(ListOp::Splice {
            range: insert_idx..insert_idx,
            count: 1,
        });
        ops
    }

    pub fn remove_edited_files_for_turn(&mut self, turn_id: i32) -> Vec<ListOp> {
        let Some(idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == turn_id && b.kind == BlockKind::EditedFiles)
        else {
            return Vec::new();
        };
        if self.items[idx]
            .edited_files
            .as_ref()
            .is_some_and(|s| s.is_reverted)
        {
            return Vec::new();
        }
        self.items.remove(idx);
        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
        self.loading_placeholder_idx = self
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Loading);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);

        let mut ops = vec![ListOp::Splice {
            range: idx..idx + 1,
            count: 0,
        }];
        if idx > 0 && idx <= self.items.len() && self.items[idx - 1].turn_id == turn_id {
            ops.push(ListOp::Remeasure((idx - 1)..idx));
        }
        ops
    }

    pub fn set_edited_files_for_item(
        &mut self,
        item_id: u64,
        summary: crate::turn_diff::EditedFilesSummary,
    ) -> Vec<ListOp> {
        let Some(idx) = self
            .items
            .iter()
            .position(|b| b.id == item_id && b.kind == BlockKind::EditedFiles)
        else {
            return Vec::new();
        };
        self.items[idx].edited_files = Some(summary);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn edited_files_snapshot(&self) -> Vec<SavedEditedFilesTurn> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut assistant_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::Agent {
                continue;
            }
            let slice = &self.items[start..idx];
            if let Some(summary) = slice
                .iter()
                .find(|b| b.kind == BlockKind::EditedFiles)
                .and_then(|b| b.edited_files.clone())
            {
                let text_signature = slice
                    .iter()
                    .filter(|b| !matches!(b.kind, BlockKind::EditedFiles | BlockKind::Loading))
                    .map(|b| b.raw_text.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                out.push(SavedEditedFilesTurn {
                    assistant_index,
                    text_signature,
                    summary,
                });
            }
            assistant_index += 1;
        }
        out
    }

    pub fn restore_edited_files(&mut self, saved: &[SavedEditedFilesTurn]) {
        if saved.is_empty() {
            return;
        }
        let mut replayed: Vec<(i32, usize, String, bool)> = Vec::new();
        let mut idx = 0usize;
        let mut assistant_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::Agent {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_card = slice.iter().any(|b| b.kind == BlockKind::EditedFiles);
            let text_signature = slice
                .iter()
                .filter(|b| !matches!(b.kind, BlockKind::EditedFiles | BlockKind::Loading))
                .map(|b| b.raw_text.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            replayed.push((turn_id, assistant_index, text_signature, has_card));
            assistant_index += 1;
        }
        if replayed.is_empty() {
            return;
        }

        let mut used = vec![false; replayed.len()];
        let mut to_apply: Vec<(i32, crate::turn_diff::EditedFilesSummary)> = Vec::new();
        let mut matched_saved = vec![false; saved.len()];

        // Pass 1: exact (assistant_index, text_signature)
        for (s_ix, entry) in saved.iter().enumerate() {
            if let Some((r_ix, (turn_id, _, _, has_card))) =
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a_ix, sig, _))| {
                        !used[*r_ix]
                            && *a_ix == entry.assistant_index
                            && *sig == entry.text_signature
                    })
            {
                used[r_ix] = true;
                matched_saved[s_ix] = true;
                if !*has_card {
                    to_apply.push((*turn_id, entry.summary.clone()));
                }
            }
        }

        // Pass 2: fallback by non-empty text_signature or assistant_index
        for (s_ix, entry) in saved.iter().enumerate() {
            if matched_saved[s_ix] {
                continue;
            }
            let found = if !entry.text_signature.is_empty() {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, _, sig, _))| !used[*r_ix] && *sig == entry.text_signature)
            } else {
                None
            }
            .or_else(|| {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a_ix, _, _))| !used[*r_ix] && *a_ix == entry.assistant_index)
            });
            if let Some((r_ix, (turn_id, _, _, has_card))) = found {
                used[r_ix] = true;
                if !*has_card {
                    to_apply.push((*turn_id, entry.summary.clone()));
                }
            }
        }

        for (turn_id, summary) in to_apply {
            let _ = self.upsert_edited_files_for_turn(turn_id, summary);
        }
    }

    pub fn last_user_turn_id(&self) -> Option<i32> {
        self.items
            .iter()
            .rev()
            .find(|b| b.author == AuthorRole::User)
            .map(|b| b.turn_id)
    }

    pub fn checkpoint_for_turn(&self, turn_id: i32) -> Option<&crate::turn_diff::TurnCheckpoint> {
        self.items
            .iter()
            .find(|b| {
                b.turn_id == turn_id && b.author == AuthorRole::User && b.checkpoint.is_some()
            })
            .and_then(|b| b.checkpoint.as_ref())
    }

    pub fn set_checkpoint_for_turn(
        &mut self,
        turn_id: i32,
        checkpoint: crate::turn_diff::TurnCheckpoint,
    ) -> Vec<ListOp> {
        let Some(idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == turn_id && b.author == AuthorRole::User)
        else {
            return Vec::new();
        };
        self.items[idx].checkpoint = Some(checkpoint);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn set_checkpoint_reverted_after_turn(
        &mut self,
        user_turn_id: i32,
        reverted: bool,
    ) -> Vec<ListOp> {
        let Some(user_idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == user_turn_id && b.author == AuthorRole::User)
        else {
            return Vec::new();
        };
        let mut ops = Vec::new();
        let mut changed = false;
        for (idx, item) in self.items.iter_mut().enumerate().skip(user_idx + 1) {
            if item.kind == BlockKind::EditedFiles
                && let Some(summary) = item.edited_files.as_mut()
                && summary.checkpoint_reverted != reverted
            {
                summary.checkpoint_reverted = reverted;
                ops.push(ListOp::Remeasure(idx..idx + 1));
                changed = true;
            }
        }
        if changed {
            self.metadata_revision = self.metadata_revision.wrapping_add(1);
        }
        ops
    }

    pub fn user_turn_text(&self, turn_id: i32) -> String {
        self.items
            .iter()
            .filter(|b| {
                b.turn_id == turn_id && b.author == AuthorRole::User && b.kind != BlockKind::Image
            })
            .map(|b| b.raw_text.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn preceding_user_turn_text(&self, turn_id: i32) -> Option<String> {
        let pos = self.items.iter().position(|b| b.turn_id == turn_id)?;
        let user_turn_id = if self.items[pos].author == AuthorRole::User {
            turn_id
        } else {
            self.items[..pos]
                .iter()
                .rev()
                .find(|b| b.author == AuthorRole::User)
                .map(|b| b.turn_id)?
        };
        let raw = self.user_turn_text(user_turn_id);
        let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        (!collapsed.is_empty()).then_some(collapsed)
    }

    pub fn user_checkpoints_snapshot(&self) -> Vec<SavedUserCheckpoint> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut user_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            if let Some(cp) = slice.iter().find_map(|b| b.checkpoint.clone()) {
                let text_signature = slice
                    .iter()
                    .filter(|b| b.kind != BlockKind::Image)
                    .map(|b| b.raw_text.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                out.push(SavedUserCheckpoint {
                    user_index,
                    text_signature,
                    checkpoint: cp,
                });
            }
            user_index += 1;
        }
        out
    }

    pub fn restore_user_checkpoints(&mut self, saved: &[SavedUserCheckpoint]) {
        if saved.is_empty() {
            return;
        }
        let mut replayed: Vec<(i32, usize, String, bool)> = Vec::new();
        let mut idx = 0usize;
        let mut user_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_cp = slice.iter().any(|b| b.checkpoint.is_some());
            let text_signature = slice
                .iter()
                .filter(|b| b.kind != BlockKind::Image)
                .map(|b| b.raw_text.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            replayed.push((turn_id, user_index, text_signature, has_cp));
            user_index += 1;
        }
        if replayed.is_empty() {
            return;
        }

        let mut used = vec![false; replayed.len()];
        let mut to_apply: Vec<(i32, crate::turn_diff::TurnCheckpoint)> = Vec::new();
        let mut matched_saved = vec![false; saved.len()];

        // Pass 1: exact (user_index, text_signature)
        for (s_ix, entry) in saved.iter().enumerate() {
            if let Some((r_ix, (turn_id, _, _, has_cp))) =
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, u_ix, sig, _))| {
                        !used[*r_ix] && *u_ix == entry.user_index && *sig == entry.text_signature
                    })
            {
                used[r_ix] = true;
                matched_saved[s_ix] = true;
                if !*has_cp {
                    to_apply.push((*turn_id, entry.checkpoint.clone()));
                }
            }
        }

        // Pass 2: fallback by non-empty text_signature or user_index
        for (s_ix, entry) in saved.iter().enumerate() {
            if matched_saved[s_ix] {
                continue;
            }
            let found = if !entry.text_signature.is_empty() {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, _, sig, _))| !used[*r_ix] && *sig == entry.text_signature)
            } else {
                None
            }
            .or_else(|| {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, u_ix, _, _))| !used[*r_ix] && *u_ix == entry.user_index)
            });
            if let Some((r_ix, (turn_id, _, _, has_cp))) = found {
                used[r_ix] = true;
                if !*has_cp {
                    to_apply.push((*turn_id, entry.checkpoint.clone()));
                }
            }
        }

        for (turn_id, cp) in to_apply {
            let _ = self.set_checkpoint_for_turn(turn_id, cp);
        }
    }

    fn recompute_turn_boundaries(&mut self) {
        let len = self.items.len();
        for i in 0..len {
            let turn_id = self.items[i].turn_id;
            let first = i == 0 || self.items[i - 1].turn_id != turn_id;
            let last = i + 1 == len || self.items[i + 1].turn_id != turn_id;
            self.items[i].is_first_in_turn = first;
            self.items[i].is_last_in_turn = last;
        }
    }

    pub fn expanded_state_snapshot(&self) -> (Vec<i32>, Vec<String>) {
        let mut groups = Vec::new();
        let mut tools = Vec::new();
        for item in &self.items {
            if item.kind == BlockKind::ToolGroup && item.expanded {
                groups.push(item.group_id);
            } else if item.kind == BlockKind::ToolCall && item.expanded && !item.tool_id.is_empty()
            {
                tools.push(item.tool_id.clone());
            }
        }
        for children in self.collapsed_groups.values() {
            for item in children {
                if item.expanded && !item.tool_id.is_empty() {
                    tools.push(item.tool_id.clone());
                }
            }
        }
        (groups, tools)
    }

    pub fn restore_expanded_state(&mut self, groups: &[i32], tools: &[String]) -> Vec<ListOp> {
        let mut ops = Vec::new();
        if !groups.is_empty() {
            let mut idx = 0;
            while idx < self.items.len() {
                if self.items[idx].kind == BlockKind::ToolGroup
                    && !self.items[idx].expanded
                    && groups.contains(&self.items[idx].group_id)
                {
                    ops.extend(self.toggle_expanded(idx));
                }
                idx += 1;
            }
        }
        if !tools.is_empty() {
            for (idx, item) in self.items.iter_mut().enumerate() {
                if item.kind == BlockKind::ToolCall
                    && !item.expanded
                    && tools.iter().any(|id| id == &item.tool_id)
                {
                    item.expanded = true;
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                }
            }
            for children in self.collapsed_groups.values_mut() {
                for item in children.iter_mut() {
                    if tools.iter().any(|id| id == &item.tool_id) {
                        item.expanded = true;
                    }
                }
            }
        }
        ops
    }

    pub fn clear_for_replay(&mut self) -> ListOp {
        self.items.clear();
        self.next_item_id = 1;
        self.next_turn_id = 1;
        self.current_turn_id = 0;
        self.current_turn_role = None;
        self.reset_turn_streaming_state();
        self.next_group_id = 1;
        self.collapsed_groups.clear();
        self.tool_index_by_id.clear();
        self.is_streaming = false;
        self.loading_placeholder_idx = None;
        ListOp::Reset(0)
    }

    pub fn reset_demo(&mut self) -> ListOp {
        self.items.clear();
        self.next_turn_id = 1;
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

    pub fn begin_user_and_agent_turn(&mut self, text: &str) -> (u32, Vec<ListOp>) {
        self.begin_user_parts_and_agent_turn(&[PromptPart::Text(text.to_string())])
    }

    pub fn begin_user_parts_and_agent_turn(&mut self, parts: &[PromptPart]) -> (u32, Vec<ListOp>) {
        self.stream_seq += 1;
        let seq = self.stream_seq;
        let mut ops = Vec::new();
        self.begin_turn(AuthorRole::User);

        for part in parts {
            match part {
                PromptPart::Text(text) => {
                    if text.lines().any(|l| l.trim_start().starts_with('>')) {
                        for block in split_markdown_blocks(text) {
                            let item = self.make_text_block(AuthorRole::User, block);
                            self.push_block(item, &mut ops);
                        }
                    } else {
                        let id = self.alloc_id();
                        let item = ChatBlockItem {
                            id,
                            kind: BlockKind::Text,
                            turn_id: self.current_turn_id,
                            group_id: 0,
                            author: AuthorRole::User,
                            is_first_in_turn: false,
                            is_last_in_turn: true,
                            markdown: text.clone(),
                            raw_text: text.clone(),
                            code_lang: String::new(),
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
                        };
                        self.push_block(item, &mut ops);
                    }
                }
                PromptPart::Image(img) => {
                    let id = self.alloc_id();
                    let item = ChatBlockItem {
                        id,
                        kind: BlockKind::Image,
                        turn_id: self.current_turn_id,
                        group_id: 0,
                        author: AuthorRole::User,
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
                        image: Some(img.gpui_image.clone()),
                        image_size: Some((img.width, img.height)),
                        image_data: Some(PersistedImage {
                            data: encode_base64(&img.bytes),
                            mime_type: img.mime_type.clone(),
                            hash: None,
                        }),
                        edited_files: None,
                        checkpoint: None,
                        expanded: false,
                    };
                    self.push_block(item, &mut ops);
                }
            }
        }

        self.begin_turn(AuthorRole::Agent);
        self.is_streaming = true;
        self.status_text = "Streaming mock ACP v1…".to_string();

        let id = self.alloc_id();
        let loading_item = ChatBlockItem {
            id,
            kind: BlockKind::Loading,
            turn_id: self.current_turn_id,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: true,
            markdown: String::new(),
            raw_text: "Thinking...".to_string(),
            code_lang: String::new(),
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
        };
        let loading_idx = self.push_block(loading_item, &mut ops);
        self.loading_placeholder_idx = Some(loading_idx);
        (seq, ops)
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

    pub fn toggle_expanded(&mut self, idx: usize) -> Vec<ListOp> {
        let Some(mut item) = self.items.get(idx).cloned() else {
            return Vec::new();
        };

        if item.kind == BlockKind::ToolGroup {
            let gid = item.group_id;
            if item.expanded {
                let mut children = Vec::new();
                let mut remove_end = idx + 1;
                while let Some(next) = self.items.get(remove_end) {
                    if next.kind == BlockKind::ToolCall && next.group_id == gid {
                        remove_end += 1;
                    } else {
                        break;
                    }
                }
                let removed_count = remove_end - (idx + 1);
                let mut last_was_last_in_turn = false;
                if removed_count > 0 {
                    children.extend(self.items.drain((idx + 1)..remove_end));
                    if let Some(last) = children.last() {
                        last_was_last_in_turn = last.is_last_in_turn;
                    }
                }
                item.expanded = false;
                if last_was_last_in_turn {
                    item.is_last_in_turn = true;
                }
                self.items[idx] = item;
                self.collapsed_groups.insert(gid, children);
                self.rebuild_tool_and_group_indices();
                self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
                return vec![
                    ListOp::Splice {
                        range: (idx + 1)..remove_end,
                        count: 0,
                    },
                    ListOp::Remeasure(idx..idx + 1),
                ];
            } else {
                item.expanded = true;
                let header_was_last = item.is_last_in_turn;
                if header_was_last {
                    item.is_last_in_turn = false;
                }
                self.items[idx] = item;
                let mut inserted_count = 0;
                if let Some(mut children) = self.collapsed_groups.remove(&gid) {
                    let len = children.len();
                    for (offset, child) in children.iter_mut().enumerate() {
                        child.is_first_in_turn = false;
                        child.is_last_in_turn = header_was_last && (offset + 1 == len);
                    }
                    inserted_count = len;
                    self.items.splice((idx + 1)..(idx + 1), children);
                }
                self.rebuild_tool_and_group_indices();
                self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
                return vec![
                    ListOp::Splice {
                        range: (idx + 1)..(idx + 1),
                        count: inserted_count,
                    },
                    ListOp::Remeasure(idx..idx + 1),
                ];
            }
        }

        item.expanded = !item.expanded;
        self.items[idx] = item;
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn next_turn_start_index(&self, turn_id: i32) -> Option<usize> {
        // `items` are appended monotonically by `turn_id`, so binary search is O(log N).
        let idx = self.items.partition_point(|b| b.turn_id <= turn_id);
        self.items
            .get(idx)
            .filter(|b| b.is_first_in_turn)
            .map(|_| idx)
    }

    pub fn turn_first_index(&self, turn_id: i32) -> Option<usize> {
        let idx = self.items.partition_point(|b| b.turn_id < turn_id);
        self.items
            .get(idx)
            .filter(|b| b.turn_id == turn_id && b.is_first_in_turn)
            .map(|_| idx)
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_item_id;
        self.next_item_id += 1;
        id
    }

    fn clear_active_tool_group(&mut self) {
        self.active_group_id = None;
        self.active_group_header_idx = None;
        self.active_group_counts.clear();
    }

    pub fn finish_acp_turn(&mut self, status_text: impl Into<String>) -> Vec<ListOp> {
        let mut ops = Vec::new();
        self.loading_placeholder_idx = None;
        while let Some(loading_idx) = self
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Loading)
        {
            let removed_turn = self.items[loading_idx].turn_id;
            self.items.remove(loading_idx);
            ops.push(ListOp::Splice {
                range: loading_idx..loading_idx + 1,
                count: 0,
            });
            if loading_idx > 0
                && loading_idx <= self.items.len()
                && self.items[loading_idx - 1].turn_id == removed_turn
            {
                self.items[loading_idx - 1].is_last_in_turn = true;
                ops.push(ListOp::Remeasure((loading_idx - 1)..loading_idx));
            }
        }
        self.rebuild_tool_and_group_indices();
        self.is_streaming = false;
        self.status_text = status_text.into();
        self.reset_turn_streaming_state();
        ops
    }

    pub fn push_system_error(&mut self, message: &str) -> Vec<ListOp> {
        let mut ops = Vec::new();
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

    fn reset_turn_streaming_state(&mut self) {
        self.active_msg_key = None;
        self.active_msg_start_idx = None;
        self.active_msg_len = 0;
        self.active_markdown_buf.clear();
        self.active_thought_idx = None;
        self.active_thought_buf.clear();
        self.active_plan_idx = None;
        self.loading_placeholder_idx = None;
        self.clear_active_tool_group();
    }

    fn begin_turn(&mut self, role: AuthorRole) {
        if self.current_turn_id == 0 || self.current_turn_role.as_ref() != Some(&role) {
            self.current_turn_id = self.next_turn_id;
            self.next_turn_id += 1;
            self.current_turn_role = Some(role);
            self.reset_turn_streaming_state();
        }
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

    fn push_block(&mut self, mut item: ChatBlockItem, ops: &mut Vec<ListOp>) -> usize {
        if item.kind != BlockKind::Loading {
            let loading_idx = self
                .loading_placeholder_idx
                .take()
                .filter(|&idx| {
                    self.items
                        .get(idx)
                        .is_some_and(|b| b.kind == BlockKind::Loading && b.turn_id == item.turn_id)
                })
                .or_else(|| {
                    self.items
                        .iter()
                        .rposition(|b| b.kind == BlockKind::Loading && b.turn_id == item.turn_id)
                });
            if let Some(loading_idx) = loading_idx {
                let is_edited_files = item.kind == BlockKind::EditedFiles;
                item.is_first_in_turn = true;
                item.is_last_in_turn = true;
                self.items[loading_idx] = item;
                if !is_edited_files
                    && loading_idx > 0
                    && self.items[loading_idx - 1].turn_id == self.items[loading_idx].turn_id
                    && self.items[loading_idx - 1].kind == BlockKind::EditedFiles
                {
                    let card_idx = loading_idx - 1;
                    self.items.swap(card_idx, loading_idx);
                    self.recompute_turn_boundaries();
                    self.rebuild_tool_and_group_indices();
                    ops.push(ListOp::Remeasure(card_idx..loading_idx + 1));
                    return card_idx;
                }
                self.recompute_turn_boundaries();
                ops.push(ListOp::Remeasure(loading_idx..loading_idx + 1));
                return loading_idx;
            }
        }

        let turn_id = item.turn_id;
        let has_turn_items = self
            .items
            .last()
            .is_some_and(|prev| prev.turn_id == turn_id);

        // Keep an EditedFiles card pinned at the tail of its turn if more blocks stream in.
        if item.kind != BlockKind::EditedFiles
            && has_turn_items
            && self
                .items
                .last()
                .is_some_and(|prev| prev.turn_id == turn_id && prev.kind == BlockKind::EditedFiles)
        {
            let card_idx = self.items.len() - 1;
            item.is_first_in_turn = false;
            item.is_last_in_turn = false;
            self.items.insert(card_idx, item);
            self.recompute_turn_boundaries();
            self.rebuild_tool_and_group_indices();
            ops.push(ListOp::Splice {
                range: card_idx..card_idx,
                count: 1,
            });
            return card_idx;
        }

        item.is_first_in_turn = !has_turn_items;
        item.is_last_in_turn = true;

        if has_turn_items {
            let prev_idx = self.items.len() - 1;
            if let Some(prev) = self.items.get_mut(prev_idx)
                && prev.is_last_in_turn
            {
                prev.is_last_in_turn = false;
                ops.push(ListOp::Remeasure(prev_idx..prev_idx + 1));
            }
        }

        let idx = self.items.len();
        self.items.push(item);
        ops.push(ListOp::Splice {
            range: idx..idx,
            count: 1,
        });
        idx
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

    pub fn apply_fs_write(
        &mut self,
        path: &str,
        old_text: Option<String>,
        new_text: String,
    ) -> Vec<ListOp> {
        let mut ops = Vec::new();
        let diff = ToolDiff::new(path, old_text.clone(), new_text.clone());

        for (idx, item) in self.items.iter_mut().enumerate().rev() {
            if item.kind == BlockKind::ToolCall
                && item.code_lang == "Edit"
                && item.tool_diffs.is_empty()
                && paths_match_loose(&item.tool_title, path)
            {
                self.pending_edit_snapshots.remove(&item.tool_id);
                item.tool_diffs = vec![diff];
                ops.push(ListOp::Remeasure(idx..idx + 1));
                return ops;
            }
        }
        for children in self.collapsed_groups.values_mut() {
            for item in children.iter_mut().rev() {
                if item.code_lang == "Edit"
                    && item.tool_diffs.is_empty()
                    && paths_match_loose(&item.tool_title, path)
                {
                    self.pending_edit_snapshots.remove(&item.tool_id);
                    item.tool_diffs = vec![diff];
                    return ops;
                }
            }
        }

        self.pending_fs_writes
            .push((path.to_string(), old_text, new_text));
        ops
    }

    pub fn apply_acp_notification(&mut self, notif: SessionNotification) -> Vec<ListOp> {
        let mut ops = Vec::new();
        match notif.update {
            SessionUpdate::UserMessageChunk(chunk) => {
                self.begin_turn(AuthorRole::User);
                self.clear_active_tool_group();
                match &chunk.content {
                    ContentBlock::Image(img) => {
                        let item =
                            self.make_image_block(AuthorRole::User, &img.data, &img.mime_type);
                        self.push_block(item, &mut ops);
                    }
                    _ => {
                        let text = extract_text_from_block(&chunk.content);
                        for block in split_markdown_blocks(&text) {
                            let item = self.make_text_block(AuthorRole::User, block);
                            self.push_block(item, &mut ops);
                        }
                    }
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.begin_turn(AuthorRole::Agent);
                self.clear_active_tool_group();
                let text = extract_text_from_block(&chunk.content);
                self.active_thought_buf.push_str(&text);
                if let Some(idx) = self.active_thought_idx {
                    if let Some(item) = self.items.get_mut(idx) {
                        item.tool_detail = self.active_thought_buf.clone();
                        item.raw_text = self.active_thought_buf.clone();
                        ops.push(ListOp::Remeasure(idx..idx + 1));
                    }
                } else {
                    let id = self.alloc_id();
                    let item = ChatBlockItem {
                        id,
                        kind: BlockKind::Thought,
                        turn_id: self.current_turn_id,
                        group_id: 0,
                        author: AuthorRole::Agent,
                        is_first_in_turn: false,
                        is_last_in_turn: true,
                        markdown: String::new(),
                        raw_text: self.active_thought_buf.clone(),
                        code_lang: "Thought".to_string(),
                        tool_id: String::new(),
                        tool_title: "Thought Process".to_string(),
                        tool_status: "completed".to_string(),
                        tool_detail: self.active_thought_buf.clone(),
                        tool_diffs: Vec::new(),
                        plan_lines: Vec::new(),
                        image: None,
                        image_size: None,
                        image_data: None,
                        edited_files: None,
                        checkpoint: None,
                        expanded: false,
                    };
                    let idx = self.push_block(item, &mut ops);
                    self.active_thought_idx = Some(idx);
                }
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                self.begin_turn(AuthorRole::Agent);
                self.clear_active_tool_group();
                if let ContentBlock::Image(img) = &chunk.content {
                    self.active_msg_key = None;
                    self.active_msg_start_idx = None;
                    self.active_msg_len = 0;
                    self.active_markdown_buf.clear();
                    let item = self.make_image_block(AuthorRole::Agent, &img.data, &img.mime_type);
                    self.push_block(item, &mut ops);
                    return ops;
                }
                let text = extract_text_from_block(&chunk.content);
                let msg_key = chunk
                    .message_id
                    .as_ref()
                    .map(|id| id.0.to_string())
                    .unwrap_or_else(|| format!("turn-{}", self.current_turn_id));

                if self.active_msg_key.as_deref() != Some(msg_key.as_str()) {
                    self.active_msg_key = Some(msg_key);
                    self.active_msg_start_idx = None;
                    self.active_msg_len = 0;
                    self.active_markdown_buf.clear();
                }

                self.active_markdown_buf.push_str(&text);
                let parsed = split_markdown_blocks(&self.active_markdown_buf);
                if parsed.is_empty() {
                    return ops;
                }

                let mut start_idx = self.active_msg_start_idx;
                let overlap = if start_idx.is_some() {
                    self.active_msg_len.min(parsed.len())
                } else {
                    0
                };

                if let Some(base_idx) = start_idx {
                    for (offset, block) in parsed.iter().enumerate().take(overlap) {
                        let idx = base_idx + offset;
                        let mut item = self.make_text_block(AuthorRole::Agent, block.clone());
                        if let Some(existing) = self.items.get(idx) {
                            item.id = existing.id;
                            item.is_first_in_turn = existing.is_first_in_turn;
                            item.is_last_in_turn =
                                offset + 1 == parsed.len() && idx + 1 == self.items.len();
                        }
                        if idx < self.items.len() {
                            self.items[idx] = item;
                            ops.push(ListOp::Remeasure(idx..idx + 1));
                        }
                    }
                }

                for block in parsed.iter().skip(overlap) {
                    let item = self.make_text_block(AuthorRole::Agent, block.clone());
                    let pushed_idx = self.push_block(item, &mut ops);
                    if start_idx.is_none() {
                        start_idx = Some(pushed_idx);
                    }
                }
                self.active_msg_start_idx = start_idx;
                self.active_msg_len = parsed.len();
            }
            SessionUpdate::ToolCall(tc) => {
                self.begin_turn(AuthorRole::Agent);
                self.active_msg_key = None;
                self.active_msg_start_idx = None;
                self.active_msg_len = 0;
                self.active_markdown_buf.clear();

                let tool_id = tc.tool_call_id.0.to_string();
                let badge = tool_kind_badge(tc.kind).to_string();
                let cat = tool_kind_group_label(tc.kind).to_string();
                let status = tool_status_str(tc.status).to_string();
                let detail = format_tool_detail(
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let mut tool_diffs = extract_tool_diffs(
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let resolved_title = resolve_tool_title(
                    &badge,
                    &tc.title,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                if badge == "Edit" && tool_diffs.is_empty() {
                    if let Some(pos) = self
                        .pending_fs_writes
                        .iter()
                        .rposition(|(p, _, _)| paths_match_loose(&resolved_title, p))
                    {
                        let (path, old_text, new_text) = self.pending_fs_writes.remove(pos);
                        tool_diffs.push(ToolDiff::new(path, old_text, new_text));
                    } else if status != "completed"
                        && let Some(full_path) =
                            extract_full_path(&tc.locations, tc.raw_input.as_ref())
                    {
                        let before = std::fs::read_to_string(&full_path).ok();
                        self.pending_edit_snapshots
                            .insert(tool_id.clone(), (full_path, before));
                    }
                }
                let id = self.alloc_id();

                let mut new_item = ChatBlockItem {
                    id,
                    kind: BlockKind::ToolCall,
                    turn_id: self.current_turn_id,
                    group_id: 0,
                    author: AuthorRole::Agent,
                    is_first_in_turn: false,
                    is_last_in_turn: true,
                    markdown: String::new(),
                    raw_text: format!("{} — {}\n{}", badge, resolved_title, detail),
                    code_lang: badge,
                    tool_id: tool_id.clone(),
                    tool_title: resolved_title,
                    tool_status: status,
                    tool_detail: detail,
                    tool_diffs,
                    plan_lines: Vec::new(),
                    image: None,
                    image_size: None,
                    image_data: None,
                    edited_files: None,
                    checkpoint: None,
                    expanded: false,
                };

                if let Some(gid) = self.active_group_id {
                    new_item.group_id = gid;
                    self.bump_group_count(&cat);
                    let updated_title = self.format_group_title();

                    if let Some(header_idx) = self.active_group_header_idx
                        && let Some(header) = self.items.get_mut(header_idx)
                    {
                        header.tool_title = updated_title;
                        ops.push(ListOp::Remeasure(header_idx..header_idx + 1));
                    }

                    if let Some(collapsed) = self.collapsed_groups.get_mut(&gid) {
                        collapsed.push(new_item);
                    } else {
                        let idx = self.push_block(new_item, &mut ops);
                        self.tool_index_by_id.insert(tool_id, idx);
                    }
                } else {
                    let gid = self.next_group_id;
                    self.next_group_id += 1;
                    self.active_group_id = Some(gid);
                    self.active_group_counts.clear();
                    self.bump_group_count(&cat);
                    let group_title = self.format_group_title();

                    let header_id = self.alloc_id();
                    let header = ChatBlockItem {
                        id: header_id,
                        kind: BlockKind::ToolGroup,
                        turn_id: self.current_turn_id,
                        group_id: gid,
                        author: AuthorRole::Agent,
                        is_first_in_turn: false,
                        is_last_in_turn: false,
                        markdown: String::new(),
                        raw_text: group_title.clone(),
                        code_lang: String::new(),
                        tool_id: String::new(),
                        tool_title: group_title,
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
                    };
                    let header_idx = self.push_block(header, &mut ops);
                    self.active_group_header_idx = Some(header_idx);

                    new_item.group_id = gid;
                    self.collapsed_groups.insert(gid, vec![new_item]);
                }
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let tool_id = update.tool_call_id.0.to_string();
                let snapshot = if matches!(update.fields.status, Some(ToolCallStatus::Completed)) {
                    self.pending_edit_snapshots.remove(&tool_id)
                } else {
                    None
                };
                if let Some(&idx) = self.tool_index_by_id.get(&tool_id)
                    && let Some(item) = self.items.get_mut(idx)
                {
                    apply_tool_update_fields(item, update.fields);
                    maybe_apply_snapshot_diff(item, snapshot);
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                    return ops;
                }
                for children in self.collapsed_groups.values_mut() {
                    if let Some(item) = children.iter_mut().find(|c| c.tool_id == tool_id) {
                        apply_tool_update_fields(item, update.fields);
                        maybe_apply_snapshot_diff(item, snapshot);
                        break;
                    }
                }
            }
            SessionUpdate::Plan(plan) => {
                self.begin_turn(AuthorRole::Agent);
                self.clear_active_tool_group();
                self.active_msg_key = None;
                self.active_msg_start_idx = None;
                self.active_msg_len = 0;
                self.active_markdown_buf.clear();

                let all_done = !plan.entries.is_empty()
                    && plan
                        .entries
                        .iter()
                        .all(|e| matches!(e.status, PlanEntryStatus::Completed));

                let mut plan_lines = Vec::with_capacity(plan.entries.len());
                let mut raw_lines = Vec::with_capacity(plan.entries.len());
                for entry in &plan.entries {
                    let (mark, done, in_progress) = match entry.status {
                        PlanEntryStatus::Completed => ("✓", true, false),
                        PlanEntryStatus::InProgress => ("◐", false, true),
                        PlanEntryStatus::Pending => ("○", false, false),
                        _ => ("○", false, false),
                    };
                    plan_lines.push(PlanLine {
                        mark,
                        done,
                        in_progress,
                        text: entry.content.clone(),
                    });
                    raw_lines.push(format!("{mark} {}", entry.content));
                }

                let raw = raw_lines.join("\n");
                let status = if all_done { "completed" } else { "in_progress" };

                if let Some(idx) = self.active_plan_idx {
                    if let Some(item) = self.items.get_mut(idx) {
                        item.plan_lines = plan_lines;
                        item.raw_text = raw;
                        item.tool_status = status.to_string();
                        ops.push(ListOp::Remeasure(idx..idx + 1));
                    }
                } else {
                    let id = self.alloc_id();
                    let item = ChatBlockItem {
                        id,
                        kind: BlockKind::Plan,
                        turn_id: self.current_turn_id,
                        group_id: 0,
                        author: AuthorRole::Agent,
                        is_first_in_turn: false,
                        is_last_in_turn: true,
                        markdown: String::new(),
                        raw_text: raw,
                        code_lang: "Plan".to_string(),
                        tool_id: String::new(),
                        tool_title: "Execution Plan".to_string(),
                        tool_status: status.to_string(),
                        tool_detail: String::new(),
                        tool_diffs: Vec::new(),
                        plan_lines,
                        image: None,
                        image_size: None,
                        image_data: None,
                        edited_files: None,
                        checkpoint: None,
                        expanded: true,
                    };
                    let idx = self.push_block(item, &mut ops);
                    self.active_plan_idx = Some(idx);
                }

                if all_done && self.is_streaming {
                    self.is_streaming = false;
                    self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
                }
            }
            SessionUpdate::UsageUpdate(usage) if usage.size > 0 => {
                self.context_usage = Some(ContextUsage {
                    used: usage.used,
                    total: usage.size,
                });
            }
            _ => {}
        }
        ops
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

fn extract_full_path(
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
) -> Option<std::path::PathBuf> {
    if let Some(loc) = locations.first()
        && !loc.path.as_os_str().is_empty()
    {
        return Some(loc.path.clone());
    }
    if let Some(serde_json::Value::Object(map)) = raw_input
        && let Some(p) = first_json_str(
            map,
            &[
                "path",
                "file_path",
                "filePath",
                "TargetFile",
                "target_file",
                "target_path",
                "file",
                "AbsolutePath",
                "absolute_path",
            ],
        )
    {
        return Some(std::path::PathBuf::from(p));
    }
    None
}

fn maybe_apply_snapshot_diff(
    item: &mut ChatBlockItem,
    snapshot: Option<(std::path::PathBuf, Option<String>)>,
) {
    if !item.tool_diffs.is_empty() {
        return;
    }
    let Some((path, old_text)) = snapshot else {
        return;
    };
    let Ok(new_text) = std::fs::read_to_string(&path) else {
        return;
    };
    if old_text.as_deref() == Some(new_text.as_str()) {
        return;
    }
    item.tool_diffs = vec![ToolDiff::new(
        path.to_string_lossy().to_string(),
        old_text,
        new_text,
    )];
}

fn apply_tool_update_fields(item: &mut ChatBlockItem, fields: ToolCallUpdateFields) {
    if let Some(kind) = fields.kind {
        item.code_lang = tool_kind_badge(kind).to_string();
    }
    if let Some(status) = fields.status {
        item.tool_status = tool_status_str(status).to_string();
    }
    let content_slice = fields.content.as_deref().unwrap_or(&[]);
    let loc_slice = fields.locations.as_deref().unwrap_or(&[]);
    let next_title = fields.title.as_deref().unwrap_or(&item.tool_title);
    item.tool_title = resolve_tool_title(
        &item.code_lang,
        next_title,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    let updated_detail = format_tool_detail(
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    let updated_diffs = extract_tool_diffs(
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    if !updated_diffs.is_empty() {
        item.tool_diffs = updated_diffs;
    }
    if !updated_detail.is_empty() {
        item.tool_detail = updated_detail;
        item.raw_text = format!(
            "{} — {}\n{}",
            item.code_lang, item.tool_title, item.tool_detail
        );
    }
}

fn sanitize_server_title(raw: &str) -> Option<&str> {
    let title = raw.trim();
    if title.is_empty() {
        return None;
    }
    let lower = title.to_ascii_lowercase();
    if lower.starts_with("running ") || lower.starts_with("executing ") {
        return None;
    }
    Some(title)
}

fn short_file_label(path: &str) -> String {
    let p = std::path::Path::new(path);
    p.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string())
}

fn extract_path_and_lines(
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    let mut name = locations
        .first()
        .map(|l| short_file_label(&l.path.to_string_lossy()))
        .filter(|s| !s.is_empty());
    let mut start: Option<u64> = locations.first().and_then(|l| l.line.map(u64::from));
    let mut end: Option<u64> = None;

    for payload in [raw_input, raw_output].into_iter().flatten() {
        if let serde_json::Value::Object(map) = payload {
            if name.is_none()
                && let Some(path) = first_json_str(
                    map,
                    &[
                        "path",
                        "file_path",
                        "filePath",
                        "TargetFile",
                        "target_file",
                        "target_path",
                        "file",
                        "AbsolutePath",
                        "absolute_path",
                        "filename",
                        "fileName",
                        "uri",
                        "directory_path",
                        "directoryPath",
                        "directory",
                        "dir",
                        "cwd",
                        "SearchDirectory",
                        "search_directory",
                        "searchDirectory",
                    ],
                )
            {
                let label = short_file_label(&path);
                if !label.is_empty() {
                    name = Some(label);
                }
            }
            if start.is_none() {
                start = map
                    .get("StartLine")
                    .or_else(|| map.get("start_line"))
                    .or_else(|| map.get("startLine"))
                    .or_else(|| map.get("line"))
                    .or_else(|| map.get("offset"))
                    .and_then(serde_json::Value::as_u64);
            }
            if end.is_none() {
                end = map
                    .get("EndLine")
                    .or_else(|| map.get("end_line"))
                    .or_else(|| map.get("endLine"))
                    .and_then(serde_json::Value::as_u64)
                    .or_else(|| {
                        let limit = map.get("limit").and_then(serde_json::Value::as_u64)?;
                        start.map(|s| s.saturating_add(limit.saturating_sub(1)))
                    });
            }
        }
    }

    let name = name?;
    Some(match (start, end) {
        (Some(s), Some(e)) if e > s => format!("{name}:{s}-{e}"),
        (Some(s), _) => format!("{name}:{s}"),
        _ => name,
    })
}

fn extract_tool_desc(
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    for payload in [raw_input, raw_output].into_iter().flatten() {
        if let serde_json::Value::Object(map) = payload
            && let Some(desc) = first_json_str(
                map,
                &[
                    "description",
                    "Description",
                    "Instruction",
                    "instruction",
                    "toolSummary",
                    "summary",
                    "title",
                    "label",
                    "prompt",
                    "query",
                    "Query",
                    "pattern",
                    "Pattern",
                    "searchTerm",
                    "search_term",
                ],
            )
        {
            return Some(desc);
        }
    }
    None
}

fn resolve_tool_title(
    badge: &str,
    raw_title: &str,
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> String {
    if matches!(badge, "Read" | "Edit" | "Delete" | "Move" | "Search")
        && let Some(path_label) = extract_path_and_lines(locations, raw_input, raw_output)
    {
        return path_label;
    }

    if let Some(cleaned) = sanitize_server_title(raw_title) {
        return cleaned.to_string();
    }

    extract_tool_desc(raw_input, raw_output).unwrap_or_else(|| raw_title.to_string())
}

fn first_json_str(
    map: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<String> {
    keys.iter()
        .find_map(|k| map.get(*k).and_then(|v| v.as_str()))
        .map(str::to_string)
}

fn extract_tool_diffs(
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Vec<ToolDiff> {
    let mut diffs: Vec<ToolDiff> = contents
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Diff(diff) => Some(ToolDiff::new(
                diff.path.to_string_lossy().to_string(),
                diff.old_text.clone(),
                diff.new_text.clone(),
            )),
            _ => None,
        })
        .collect();
    if !diffs.is_empty() {
        return diffs;
    }

    let loc_path = locations
        .first()
        .map(|l| l.path.to_string_lossy().to_string())
        .unwrap_or_default();

    for payload in [raw_input, raw_output].into_iter().flatten() {
        extract_diffs_from_json(payload, &loc_path, &mut diffs, 0);
        if !diffs.is_empty() {
            return diffs;
        }
    }

    for c in contents {
        if let ToolCallContent::Content(inner) = c {
            let text = extract_text_from_block(&inner.content);
            if let Some(parsed) = parse_unified_diff(&text, &loc_path) {
                diffs.extend(parsed);
            }
        }
    }
    diffs
}

fn extract_diffs_from_json(
    val: &serde_json::Value,
    fallback_path: &str,
    diffs: &mut Vec<ToolDiff>,
    depth: u8,
) {
    if depth > 3 {
        return;
    }
    let serde_json::Value::Object(map) = val else {
        if let serde_json::Value::String(s) = val {
            let trimmed = s.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && let Ok(parsed_json) = serde_json::from_str::<serde_json::Value>(trimmed)
            {
                extract_diffs_from_json(&parsed_json, fallback_path, diffs, depth + 1);
                if !diffs.is_empty() {
                    return;
                }
            }
            if let Some(parsed) = parse_unified_diff(s, fallback_path) {
                diffs.extend(parsed);
            }
        } else if let serde_json::Value::Array(arr) = val {
            for item in arr {
                extract_diffs_from_json(item, fallback_path, diffs, depth + 1);
            }
        }
        return;
    };

    let path = first_json_str(
        map,
        &[
            "TargetFile",
            "file_path",
            "path",
            "file",
            "filename",
            "AbsolutePath",
        ],
    )
    .unwrap_or_else(|| fallback_path.to_string());

    for array_key in ["ReplacementChunks", "edits", "changes"] {
        if let Some(chunks) = map.get(array_key).and_then(|v| v.as_array()) {
            for chunk in chunks {
                if let Some(cmap) = chunk.as_object() {
                    let chunk_path = first_json_str(cmap, &["path", "file_path", "file"])
                        .unwrap_or_else(|| path.clone());
                    let old_text = first_json_str(
                        cmap,
                        &[
                            "TargetContent",
                            "target_content",
                            "old_string",
                            "oldText",
                            "old_text",
                            "old_content",
                        ],
                    );
                    if let Some(new_text) = first_json_str(
                        cmap,
                        &[
                            "ReplacementContent",
                            "replacement_content",
                            "new_string",
                            "newText",
                            "new_text",
                            "new_content",
                        ],
                    ) {
                        diffs.push(ToolDiff::new(chunk_path, old_text, new_text));
                    }
                }
            }
            if !diffs.is_empty() {
                return;
            }
        }
    }

    for diff_key in ["diff", "patch", "fileDiff", "unified_diff"] {
        if let Some(diff_str) = map.get(diff_key).and_then(|v| v.as_str())
            && let Some(parsed) = parse_unified_diff(diff_str, &path)
        {
            diffs.extend(parsed);
            return;
        }
    }

    let old_text = first_json_str(
        map,
        &[
            "old_content",
            "oldContent",
            "oldText",
            "old_text",
            "TargetContent",
            "target_content",
            "old_string",
            "old_str",
            "original_text",
            "original",
            "before",
        ],
    );
    let new_text = first_json_str(
        map,
        &[
            "new_content",
            "newContent",
            "newText",
            "new_text",
            "ReplacementContent",
            "replacement_content",
            "CodeContent",
            "new_string",
            "new_str",
            "replacement",
            "content",
            "text",
        ],
    );

    if let Some(new_text) = new_text
        && (old_text.is_some() || !path.is_empty())
    {
        diffs.push(ToolDiff::new(path, old_text, new_text));
        return;
    }

    for nested_key in [
        "result", "data", "output", "metadata", "payload", "response",
    ] {
        if let Some(nested) = map.get(nested_key) {
            extract_diffs_from_json(nested, &path, diffs, depth + 1);
            if !diffs.is_empty() {
                return;
            }
        }
    }
}

fn parse_unified_diff(text: &str, fallback_path: &str) -> Option<Vec<ToolDiff>> {
    if !text.contains("@@")
        && !(text.contains("\n- ")
            || text.contains("\n+ ")
            || text.contains("\n-") && text.contains("\n+"))
    {
        return None;
    }
    let mut has_diff_markers = false;
    let mut path = fallback_path.to_string();
    let mut old_lines = Vec::new();
    let mut new_lines = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            let cleaned = rest.strip_prefix("b/").unwrap_or(rest).trim();
            if !cleaned.is_empty() && cleaned != "/dev/null" {
                path = cleaned.to_string();
            }
            has_diff_markers = true;
        } else if line.starts_with("--- ") || line.starts_with("@@") {
            has_diff_markers = true;
        } else if let Some(rest) = line.strip_prefix('-') {
            old_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix('+') {
            new_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix(' ') {
            old_lines.push(rest);
            new_lines.push(rest);
        }
    }
    if !has_diff_markers || (old_lines.is_empty() && new_lines.is_empty()) {
        return None;
    }
    let old_text = (!old_lines.is_empty()).then(|| old_lines.join("\n"));
    Some(vec![ToolDiff::new(path, old_text, new_lines.join("\n"))])
}

fn extract_text_from_block(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(t) => t.text.clone(),
        ContentBlock::ResourceLink(r) => format!("[{}]({})", r.name, r.uri),
        _ => String::new(),
    }
}

fn tool_kind_badge(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "Read",
        ToolKind::Edit => "Edit",
        ToolKind::Delete => "Delete",
        ToolKind::Move => "Move",
        ToolKind::Search => "Search",
        ToolKind::Execute => "Run",
        ToolKind::Think => "Think",
        ToolKind::Fetch => "Fetch",
        ToolKind::SwitchMode => "Mode",
        ToolKind::Other => "Tool",
        _ => "Tool",
    }
}

fn tool_kind_group_label(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Execute => "shell",
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Search => "search",
        ToolKind::Fetch => "fetch",
        _ => "tool",
    }
}

fn pluralize_group_category(category: &str, count: usize) -> String {
    if count == 1 {
        return match category {
            "tools" => "tool".to_string(),
            _ => category.to_string(),
        };
    }
    match category {
        "shell" => "shells".to_string(),
        "read" => "reads".to_string(),
        "edit" => "edits".to_string(),
        "search" => "searches".to_string(),
        "fetch" => "fetches".to_string(),
        "tool" | "tools" => "tools".to_string(),
        other if other.ends_with('s') => other.to_string(),
        other => format!("{other}s"),
    }
}

fn tool_status_str(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "pending",
    }
}

fn format_tool_contents(contents: &[ToolCallContent]) -> String {
    let mut parts = Vec::new();
    for c in contents {
        match c {
            ToolCallContent::Content(inner) => {
                let text = extract_text_from_block(&inner.content);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            ToolCallContent::Diff(diff) => {
                let mut block = format!("File: {}", diff.path.display());
                if let Some(old) = &diff.old_text {
                    for line in old.lines() {
                        block.push_str("\n- ");
                        block.push_str(line);
                    }
                }
                for line in diff.new_text.lines() {
                    block.push_str("\n+ ");
                    block.push_str(line);
                }
                parts.push(block);
            }
            ToolCallContent::Terminal(term) => {
                parts.push(format!("Terminal: {}", term.terminal_id));
            }
            ToolCallContent::Session(s) => {
                parts.push(format!("Session: {}", s.session_id));
            }
            _ => {}
        }
    }
    parts.join("\n\n")
}

fn format_json_value(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return String::new();
            }
            for key in [
                "combinedOutput",
                "output",
                "stdout",
                "stderr",
                "formatted_output",
                "content",
                "text",
                "result",
                "error",
                "message",
                "commandLine",
                "command",
                "path",
                "file_path",
            ] {
                if let Some(serde_json::Value::String(s)) = map.get(key)
                    && !s.trim().is_empty()
                {
                    return s.trim().to_string();
                }
            }
            serde_json::to_string_pretty(val).unwrap_or_default()
        }
        _ => serde_json::to_string_pretty(val).unwrap_or_default(),
    }
}

fn format_tool_detail(
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> String {
    let from_contents = format_tool_contents(contents);
    if !from_contents.is_empty() {
        return from_contents;
    }

    let mut sections = Vec::new();
    if let Some(out) = raw_output.map(format_json_value).filter(|s| !s.is_empty()) {
        sections.push(out);
    }
    if sections.is_empty()
        && let Some(inp) = raw_input.map(format_json_value).filter(|s| !s.is_empty())
    {
        sections.push(inp);
    }
    if sections.is_empty() && !locations.is_empty() {
        let locs: Vec<String> = locations
            .iter()
            .map(|l| match l.line {
                Some(line) => format!("{}:{line}", l.path.display()),
                None => l.path.display().to_string(),
            })
            .collect();
        sections.push(locs.join("\n"));
    }
    sections.join("\n\n")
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

pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let payload = input
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,").map(|(_, b)| b))
        .unwrap_or(input);
    let mut out = Vec::with_capacity(payload.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in payload.as_bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_nine_shell_calls_and_collapses_cleanly() {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();
        let group_idx = model
            .items
            .iter()
            .position(|b| b.kind == BlockKind::ToolGroup && b.tool_title == "worked (9 shells)")
            .expect("worked (9 shells) group should exist");
        assert!(model.items[group_idx].is_first_in_turn);
        assert!(!model.items[group_idx].expanded);

        let before = model.items.len();
        let ops = model.toggle_expanded(group_idx);
        assert_eq!(model.items.len(), before + 9);
        assert!(model.items[group_idx].expanded);
        assert!(matches!(ops.first(), Some(ListOp::Splice { count: 9, .. })));

        let ops = model.toggle_expanded(group_idx);
        assert_eq!(model.items.len(), before);
        assert!(!model.items[group_idx].expanded);
        assert!(matches!(ops.first(), Some(ListOp::Splice { count: 0, .. })));
    }

    #[test]
    fn handles_1000_tool_calls_and_binary_search_turn_bounds() {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();
        let before = model.items.len();
        model.append_stress_tools(1000);
        // 1 user block + 1 collapsed ToolGroup header + 1 summary block
        assert_eq!(model.items.len(), before + 3);

        let big_group_ix = model
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::ToolGroup)
            .expect("expected 1000-tool group");
        let tid = model.items[big_group_ix].turn_id;
        assert_eq!(model.turn_first_index(tid), Some(big_group_ix));
        assert!(model.next_turn_start_index(tid).is_none());

        model.toggle_expanded(big_group_ix);
        assert_eq!(model.items.len(), before + 1003);
        assert_eq!(model.turn_first_index(tid), Some(big_group_ix));

        model.toggle_expanded(big_group_ix);
        assert_eq!(model.items.len(), before + 3);
    }

    #[test]
    fn dynamic_config_options_update_model_and_modes() {
        let mut model = ChatSessionModel::default();
        assert_eq!(model.selected_model_label(), "Gemini 4 Hydrogen");
        assert!(model.set_config_option("model", "claude-sonnet-5.5".to_string()));
        assert_eq!(model.selected_model_label(), "Claude Sonnet 5.5");
        assert!(!model.set_config_option("model", "claude-sonnet-5.5".to_string()));
        assert!(model.set_config_option("reasoning_effort", "medium".to_string()));
        assert_eq!(
            model
                .config_options
                .iter()
                .find(|o| o.id == "reasoning_effort")
                .map(SessionConfigOption::current_label),
            Some("Medium")
        );
    }

    #[test]
    fn streaming_chunks_replace_loading_placeholder_without_duplicating() {
        use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, TextContent};

        let mut model = ChatSessionModel::default();
        model.begin_user_and_agent_turn("тестовый запрос");

        let make_chunk = |text: &str| {
            SessionNotification::new(
                agent_client_protocol::v1::schema::SessionId::new("s1"),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(text),
                ))),
            )
        };

        model.apply_acp_notification(make_chunk("Привет: проверка «стриминга» — расска"));
        model.apply_acp_notification(make_chunk("жи подробнее:\n"));
        model.apply_acp_notification(make_chunk("- Вариант 1\n- Вариант 2"));
        model.finish_acp_turn("end_turn");

        let agent_texts: Vec<&str> = model
            .items
            .iter()
            .filter(|b| b.author == AuthorRole::Agent)
            .map(|b| b.raw_text.as_str())
            .collect();

        assert_eq!(
            agent_texts,
            vec![
                "Привет: проверка «стриминга» — расскажи подробнее:",
                "• Вариант 1",
                "• Вариант 2",
            ]
        );
    }

    #[test]
    fn extract_search_snippet_matches_content_not_json_keys() {
        use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, TextContent};

        let mut model = ChatSessionModel::default();
        model.begin_user_and_agent_turn("первый вопрос");
        let notif = SessionNotification::new(
            agent_client_protocol::v1::schema::SessionId::new("s1"),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(
                    "Здесь подробный ответ про синхронизацию мультибуффера и выделение текста.",
                ),
            ))),
        );
        model.apply_acp_notification(notif);
        model.finish_acp_turn("end_turn");
        let json = model.serialize_items();

        assert_eq!(extract_search_snippet(&json, "markdown"), None);
        let snip = extract_search_snippet(&json, "мультибуффера").expect("should match cyrillic");
        assert!(snip.contains("мультибуффера"));
    }

    #[test]
    fn tool_group_active_tracks_streaming_and_completion() {
        use agent_client_protocol::v1::schema::{
            ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus,
            ToolCallUpdate, ToolCallUpdateFields, ToolKind,
        };

        let mut model = ChatSessionModel::default();
        let sid = SessionId::new("s1");
        model.begin_user_and_agent_turn("check tools");

        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new("t1", "ls")
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::InProgress),
            ),
        ));
        let gid = model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::ToolGroup)
            .expect("tool group exists")
            .group_id;
        assert!(model.is_tool_group_active(gid));

        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "t1",
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            )),
        ));
        assert!(model.is_tool_group_active(gid));

        model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("Done."),
            ))),
        ));
        assert!(!model.is_tool_group_active(gid));

        model.finish_acp_turn("end_turn");
        assert!(!model.is_tool_group_active(gid));
    }

    #[test]
    fn tool_group_title_pluralizes_categories_by_count() {
        use agent_client_protocol::v1::schema::{SessionId, ToolCall, ToolCallStatus, ToolKind};

        let mut model = ChatSessionModel::default();
        let sid = SessionId::new("s1");
        model.begin_user_and_agent_turn("check pluralization");

        let push_tool = |model: &mut ChatSessionModel, id: &str, kind: ToolKind| {
            model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(id.to_string(), id.to_string())
                        .kind(kind)
                        .status(ToolCallStatus::Completed),
                ),
            ));
        };

        push_tool(&mut model, "r1", ToolKind::Read);
        push_tool(&mut model, "s1", ToolKind::Execute);
        push_tool(&mut model, "e1", ToolKind::Edit);
        push_tool(&mut model, "q1", ToolKind::Search);
        push_tool(&mut model, "f1", ToolKind::Fetch);
        push_tool(&mut model, "o1", ToolKind::Other);

        let group_title = model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::ToolGroup)
            .expect("singular group")
            .tool_title
            .clone();
        assert_eq!(
            group_title,
            "worked (1 read, 1 shell, 1 edit, 1 search, 1 fetch, 1 tool)"
        );

        push_tool(&mut model, "r2", ToolKind::Read);
        push_tool(&mut model, "s2", ToolKind::Execute);
        push_tool(&mut model, "e2", ToolKind::Edit);
        push_tool(&mut model, "q2", ToolKind::Search);
        push_tool(&mut model, "f2", ToolKind::Fetch);
        push_tool(&mut model, "o2", ToolKind::Other);

        let group_title = model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::ToolGroup)
            .expect("plural group")
            .tool_title
            .clone();
        assert_eq!(
            group_title,
            "worked (2 reads, 2 shells, 2 edits, 2 searches, 2 fetches, 2 tools)"
        );
    }

    fn tiny_png_bytes() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 199, 153, 255]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode tiny png");
        out
    }

    #[test]
    fn serialize_and_restore_preserves_image_blocks() {
        use crate::text_input::InlineImage;

        let png = tiny_png_bytes();
        let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.clone()));
        let mut model = ChatSessionModel::default();
        model.begin_user_parts_and_agent_turn(&[
            PromptPart::Text("Look at screenshot".to_string()),
            PromptPart::Image(InlineImage {
                id: 1,
                bytes: png.clone(),
                mime_type: "image/png".to_string(),
                width: 4,
                height: 2,
                gpui_image: gpui_img,
            }),
        ]);
        model.finish_acp_turn("end_turn");

        let json = model.serialize_items();
        let mut restored = ChatSessionModel::default();
        let _ = restored.restore_items(&json);

        let img_block = restored
            .items
            .iter()
            .find(|b| b.kind == BlockKind::Image)
            .expect("restored image block");
        assert!(
            img_block.image.is_some(),
            "gpui image should be decoded on restore"
        );
        assert_eq!(img_block.image_size, Some((4, 2)));
        assert_eq!(
            img_block.image_data.as_ref().map(|d| d.mime_type.as_str()),
            Some("image/png")
        );
    }

    #[test]
    fn replay_preserves_user_images_when_omitted_and_avoids_duplicates_when_replayed() {
        use crate::text_input::InlineImage;
        use agent_client_protocol::v1::schema::{
            ContentBlock, ContentChunk, ImageContent, SessionId, TextContent,
        };

        let png = tiny_png_bytes();
        let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.clone()));
        let sid = SessionId::new("s-img");

        // Build model with two user turns containing images: turn 1 (text+image) and turn 2 (image-only)
        let mut model = ChatSessionModel::default();
        model.begin_user_parts_and_agent_turn(&[
            PromptPart::Text("first prompt".to_string()),
            PromptPart::Image(InlineImage {
                id: 1,
                bytes: png.clone(),
                mime_type: "image/png".to_string(),
                width: 4,
                height: 2,
                gpui_image: gpui_img.clone(),
            }),
        ]);
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("first reply"),
            ))),
        ));
        model.finish_acp_turn("end_turn");

        model.begin_user_parts_and_agent_turn(&[PromptPart::Image(InlineImage {
            id: 2,
            bytes: png.clone(),
            mime_type: "image/png".to_string(),
            width: 4,
            height: 2,
            gpui_image: gpui_img,
        })]);
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("second reply"),
            ))),
        ));
        model.finish_acp_turn("end_turn");

        // Case A: ACP replay drops images (only sends text for turn 1, skips turn 2 user chunk completely)
        let snapshot = model.user_images_snapshot();
        let _ = model.clear_for_replay();
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("first prompt"),
            ))),
        ));
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("first reply"),
            ))),
        ));
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("second reply"),
            ))),
        ));
        model.restore_user_images(&snapshot);

        let img_count = model
            .items
            .iter()
            .filter(|b| b.kind == BlockKind::Image && b.image.is_some())
            .count();
        assert_eq!(img_count, 2, "both omitted user images should be restored");

        // Case B: ACP replay includes ContentBlock::Image for turn 1 -> no duplicates!
        let _ = model.clear_for_replay();
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("first prompt"),
            ))),
        ));
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Image(
                ImageContent::new(encode_base64(&png), "image/png"),
            ))),
        ));
        model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("first reply"),
            ))),
        ));
        model.restore_user_images(&snapshot);

        let img_count_after_replayed = model
            .items
            .iter()
            .filter(|b| b.kind == BlockKind::Image && b.image.is_some())
            .count();
        assert_eq!(img_count_after_replayed, 2);
    }

    #[test]
    fn edited_files_stays_pinned_at_end_of_turn_and_roundtrips_json_and_replay() {
        use crate::turn_diff::{EditedFileItem, EditedFilesSummary};
        use agent_client_protocol::v1::schema::{
            ContentBlock, ContentChunk, SessionId, TextContent,
        };

        let sid = SessionId::new("s-ef");
        let mut model = ChatSessionModel::default();
        model.begin_user_parts_and_agent_turn(&[PromptPart::Text("edit files".to_string())]);
        let agent_turn_id = model.active_streaming_turn_id().expect("streaming turn");

        let summary = EditedFilesSummary {
            files: vec![EditedFileItem {
                path: "src/lib.rs".to_string(),
                additions: 12,
                deletions: 3,
            }],
            can_revert: true,
            ..Default::default()
        };

        // Upsert while Loading is present: Loading stays last, EditedFiles sits before Loading.
        let _ = model.upsert_edited_files_for_turn(agent_turn_id, summary.clone());
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("Updated lib.rs cleanly."),
            ))),
        ));
        model.finish_acp_turn("end_turn");

        let turn_blocks: Vec<&ChatBlockItem> = model
            .items
            .iter()
            .filter(|b| b.turn_id == agent_turn_id)
            .collect();
        assert_eq!(turn_blocks.len(), 2);
        assert_eq!(turn_blocks[0].kind, BlockKind::Text);
        assert!(!turn_blocks[0].is_last_in_turn);
        assert_eq!(turn_blocks[1].kind, BlockKind::EditedFiles);
        assert!(turn_blocks[1].is_last_in_turn);
        assert_eq!(turn_blocks[1].edited_files.as_ref(), Some(&summary));

        // JSON serialize / restore roundtrip preserves edited_files summary.
        let json = model.serialize_items();
        let mut restored = ChatSessionModel::default();
        let _ = restored.restore_items(&json);
        let restored_card = restored
            .items
            .iter()
            .find(|b| b.kind == BlockKind::EditedFiles)
            .expect("restored card");
        assert_eq!(restored_card.edited_files.as_ref(), Some(&summary));

        // ACP replay snapshot / restore preserves card at end of matching assistant turn.
        let snap = model.edited_files_snapshot();
        assert_eq!(snap.len(), 1);
        let _ = model.clear_for_replay();
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("edit files"),
            ))),
        ));
        model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("Updated lib.rs cleanly."),
            ))),
        ));
        model.restore_edited_files(&snap);
        let replayed_card = model
            .items
            .iter()
            .find(|b| b.kind == BlockKind::EditedFiles)
            .expect("replayed card");
        assert_eq!(replayed_card.edited_files.as_ref(), Some(&summary));
        assert!(replayed_card.is_last_in_turn);
    }

    #[test]
    fn user_checkpoints_roundtrip_json_and_acp_replay() {
        use crate::turn_diff::TurnCheckpoint;
        use agent_client_protocol::v1::schema::{
            ContentBlock, ContentChunk, SessionId, TextContent,
        };

        let sid = SessionId::new("s-cp");
        let mut model = ChatSessionModel::default();
        model.begin_user_parts_and_agent_turn(&[PromptPart::Text("first prompt".to_string())]);
        let user_turn = model.last_user_turn_id().expect("user turn");
        let cp = TurnCheckpoint {
            snapshot: serde_json::json!({ "base_commit_hash": "abc123", "is_git_repository": true }),
            undo_restore_snapshot: Some(
                serde_json::json!({ "base_commit_hash": "def456", "is_git_repository": true }),
            ),
        };
        let rev_before = model.metadata_revision;
        let ops = model.set_checkpoint_for_turn(user_turn, cp.clone());
        assert!(!ops.is_empty());
        assert!(model.metadata_revision > rev_before);
        assert_eq!(model.checkpoint_for_turn(user_turn), Some(&cp));

        let json = model.serialize_items();
        let mut restored = ChatSessionModel::default();
        restored.restore_items(&json);
        let r_turn = restored.last_user_turn_id().expect("restored user turn");
        assert_eq!(restored.checkpoint_for_turn(r_turn), Some(&cp));

        let snap = restored.user_checkpoints_snapshot();
        assert_eq!(snap.len(), 1);
        let _ = restored.clear_for_replay();
        restored.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("first prompt"),
            ))),
        ));
        restored.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("reply"),
            ))),
        ));
        restored.restore_user_checkpoints(&snap);
        let replayed_turn = restored.last_user_turn_id().expect("replayed user turn");
        assert_eq!(restored.checkpoint_for_turn(replayed_turn), Some(&cp));
    }

    #[test]
    fn streaming_agent_chunks_transition_cleanly_to_table_block() {
        use agent_client_protocol::v1::schema::{
            ContentBlock, ContentChunk, SessionId, TextContent,
        };

        let sid = SessionId::new("s-table");
        let mut model = ChatSessionModel::default();
        model.items.clear();

        let chunks = [
            "Summary:\n| Name | Value |\n",
            "| :--- | ---: |\n",
            "| alpha | 1 |\n| beta | 2 |",
        ];
        for c in chunks {
            model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(c),
                ))),
            ));
        }

        assert_eq!(model.items.len(), 2);
        assert_eq!(model.items[0].kind, BlockKind::Text);
        assert_eq!(model.items[0].raw_text, "Summary:");
        assert_eq!(model.items[1].kind, BlockKind::Table);
        assert_eq!(model.items[1].raw_text, "Name\tValue\nalpha\t1\nbeta\t2");

        let json = model.serialize_items();
        let mut restored = ChatSessionModel::default();
        let _ = restored.restore_items(&json);
        assert_eq!(restored.items.len(), 2);
        assert_eq!(restored.items[1].kind, BlockKind::Table);
        assert_eq!(restored.items[1].markdown, model.items[1].markdown);
    }
}
