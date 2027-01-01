use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::schema::{
    ContentBlock, PlanEntryStatus, SessionId, SessionMessage, SessionMessageChunk,
    SessionNotification, SessionUpdate, ToolCallContent, ToolCallLocation, ToolCallStatus,
    ToolCallUpdateFields, ToolKind,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::markdown::{ParsedBlockKind, split_markdown_blocks, split_user_markdown_blocks};
use crate::text_input::PromptPart;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    Files,
    EditedFiles,
    ThematicBreak,
    Loading,
    SubagentCard,
    SessionMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextKind {
    Paragraph,
    Heading,
    ListItem,
    Quote,
    Table,
}

impl TextKind {
    pub const fn block_kind(self) -> BlockKind {
        match self {
            Self::Paragraph => BlockKind::Text,
            Self::Heading => BlockKind::Heading,
            Self::ListItem => BlockKind::ListItem,
            Self::Quote => BlockKind::Quote,
            Self::Table => BlockKind::Table,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthorRole {
    User,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ToolBadge {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Run,
    Think,
    Compact,
    Fetch,
    Mode,
    #[default]
    Tool,
}

impl ToolBadge {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Edit => "Edit",
            Self::Delete => "Delete",
            Self::Move => "Move",
            Self::Search => "Search",
            Self::Run => "Run",
            Self::Think => "Think",
            Self::Compact => "Compact",
            Self::Fetch => "Fetch",
            Self::Mode => "Mode",
            Self::Tool => "Tool",
        }
    }

    pub const fn from_tool_kind(kind: ToolKind) -> Self {
        match kind {
            ToolKind::Read => Self::Read,
            ToolKind::Edit => Self::Edit,
            ToolKind::Delete => Self::Delete,
            ToolKind::Move => Self::Move,
            ToolKind::Search => Self::Search,
            ToolKind::Execute => Self::Run,
            ToolKind::Think => Self::Think,
            ToolKind::Fetch => Self::Fetch,
            ToolKind::SwitchMode => Self::Mode,
            _ => Self::Tool,
        }
    }

    /// Returns `true` when tools of this badge can legitimately modify workspace files.
    pub const fn may_modify_files(self) -> bool {
        matches!(
            self,
            Self::Edit | Self::Delete | Self::Move | Self::Run | Self::Tool
        )
    }

    pub const fn group_label(self) -> &'static str {
        match self {
            Self::Run => "shell",
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Search => "search",
            Self::Think => "think",
            Self::Compact => "compact",
            Self::Fetch => "fetch",
            Self::Delete | Self::Move | Self::Mode | Self::Tool => "tool",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl ToolStatus {
    pub const fn from_acp(status: ToolCallStatus) -> Self {
        match status {
            ToolCallStatus::InProgress => Self::InProgress,
            ToolCallStatus::Completed => Self::Completed,
            ToolCallStatus::Failed => Self::Failed,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Compact unified hunk representation for a [`ToolDiff`] (only changed regions ±3 context lines).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDiffHunk {
    pub old_start: usize,
    pub new_start: usize,
    /// Lines prefixed with `' '`, `'-'`, or `'+'`, separated by `'\n'`.
    pub patch: String,
}

impl ToolDiffHunk {
    #[must_use]
    pub fn from_diff_hunk(hunk: &aera_multibuffer::DiffHunk) -> Self {
        let mut patch = String::with_capacity(hunk.line_count().saturating_mul(48));
        for (i, line) in hunk.lines().enumerate() {
            if i > 0 {
                patch.push('\n');
            }
            let prefix = match line.kind {
                aera_multibuffer::DiffLineKind::Added => '+',
                aera_multibuffer::DiffLineKind::Deleted => '-',
                aera_multibuffer::DiffLineKind::Unchanged
                | aera_multibuffer::DiffLineKind::Header => ' ',
            };
            patch.push(prefix);
            patch.push_str(line.text);
        }
        Self {
            old_start: hunk.old_range.start.max(1),
            new_start: hunk.new_range.start.max(1),
            patch,
        }
    }

    #[must_use]
    pub fn to_diff_hunk(&self) -> (aera_multibuffer::DiffHunk, usize, usize) {
        use aera_multibuffer::{DiffHunk, DiffLineKind, DiffLineMeta, process_word_diffs_flat};

        let old_start = self.old_start.max(1);
        let new_start = self.new_start.max(1);
        let mut cur_old = old_start;
        let mut cur_new = new_start;
        let mut added = 0usize;
        let mut deleted = 0usize;
        let mut flat_text = String::with_capacity(self.patch.len());
        let mut metas = Vec::new();

        if !self.patch.is_empty() {
            for raw in self.patch.split('\n') {
                let (kind, line_text) = match raw.as_bytes().first().copied() {
                    Some(b'+') => (DiffLineKind::Added, &raw[1..]),
                    Some(b'-') => (DiffLineKind::Deleted, &raw[1..]),
                    Some(b' ') => (DiffLineKind::Unchanged, &raw[1..]),
                    _ => continue,
                };
                let (old_lineno, new_lineno) = match kind {
                    DiffLineKind::Added => {
                        let n = cur_new;
                        cur_new += 1;
                        added += 1;
                        (None, Some(n))
                    }
                    DiffLineKind::Deleted => {
                        let o = cur_old;
                        cur_old += 1;
                        deleted += 1;
                        (Some(o), None)
                    }
                    DiffLineKind::Unchanged | DiffLineKind::Header => {
                        let o = cur_old;
                        let n = cur_new;
                        cur_old += 1;
                        cur_new += 1;
                        (Some(o), Some(n))
                    }
                };
                let start = flat_text.len();
                flat_text.push_str(line_text);
                let end = flat_text.len();
                metas.push(DiffLineMeta::new(
                    kind,
                    start..end,
                    old_lineno,
                    new_lineno,
                    None,
                ));
            }
        }

        process_word_diffs_flat(&flat_text, &mut metas);
        let hunk = DiffHunk::from_flat(
            old_start..cur_old,
            new_start..cur_new,
            Arc::from(flat_text),
            metas,
        );
        (hunk, added, deleted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDiff {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub new_text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<ToolDiffHunk>,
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
            hunks: Vec::new(),
            added_lines,
            deleted_lines,
        }
    }

    #[must_use]
    pub fn has_content(&self) -> bool {
        self.old_text.is_some() || !self.new_text.is_empty() || !self.hunks.is_empty()
    }

    #[must_use]
    pub fn content_byte_len(&self) -> usize {
        self.path.len()
            + self.old_text.as_deref().map_or(0, str::len)
            + self.new_text.len()
            + self.hunks.iter().map(|h| h.patch.len() + 16).sum::<usize>()
    }

    /// Compacts full `old_text`/`new_text` into `-U3` diff hunks, dropping full-file text.
    pub fn compact_hunks(&mut self) {
        if !self.hunks.is_empty() {
            self.old_text = None;
            if !self.new_text.is_empty() {
                self.new_text = String::new();
            }
            return;
        }
        if self.old_text.is_none() && self.new_text.is_empty() {
            return;
        }
        let (computed, added, deleted) =
            aera_multibuffer::compute_diff_hunks_plain(self.old_text.as_deref(), &self.new_text);
        self.hunks = computed
            .iter()
            .filter(|h| h.line_count() > 0)
            .map(ToolDiffHunk::from_diff_hunk)
            .collect();
        self.added_lines = added;
        self.deleted_lines = deleted;
        self.old_text = None;
        self.new_text = String::new();
    }

    /// Strips diff payload from RAM while keeping header metadata (`path`, `added_lines`, `deleted_lines`).
    pub fn strip_body(&mut self) {
        self.old_text = None;
        self.new_text = String::new();
        self.hunks = Vec::new();
    }

    pub(crate) fn backfill_line_counts(&mut self) {
        if self.added_lines == 0
            && self.deleted_lines == 0
            && self.has_content()
            && self.old_text.as_deref() != Some(self.new_text.as_str())
        {
            if self.hunks.is_empty() {
                let (added, deleted) =
                    aera_multibuffer::diff_line_counts(self.old_text.as_deref(), &self.new_text);
                self.added_lines = added;
                self.deleted_lines = deleted;
            } else {
                let mut added = 0usize;
                let mut deleted = 0usize;
                for hunk in &self.hunks {
                    for line in hunk.patch.split('\n') {
                        if line.starts_with('+') {
                            added += 1;
                        } else if line.starts_with('-') {
                            deleted += 1;
                        }
                    }
                }
                self.added_lines = added;
                self.deleted_lines = deleted;
            }
        }
    }
}

const fn default_fence_closed() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeBlock {
    pub code: String,
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub lang: Box<str>,
    #[serde(default = "default_fence_closed")]
    pub fence_closed: bool,
}

/// Offloaded body payload of a completed/failed [`ToolCallBlock`] persisted in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffloadedToolBody {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<ToolDiff>,
}

/// Deterministic content-addressed blob generated by [`compact_and_extract_tool_blob`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedToolBlob {
    pub hash: String,
    pub json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallBlock {
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub tool_id: Box<str>,
    pub badge: ToolBadge,
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub title: Box<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<ToolDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_blob: Option<String>,
    #[serde(skip)]
    pub content_revision: u64,
}

impl ToolCallBlock {
    #[inline]
    pub fn bump_revision(&mut self) {
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Returns the target path when this is a `Read` tool call targeting a binary image file.
    fn read_candidate_path(&self) -> Option<&str> {
        if self.badge != ToolBadge::Read {
            return None;
        }
        self.file_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .or_else(|| {
                let raw = self.title.trim();
                let stripped = if raw
                    .get(..5)
                    .is_some_and(|head| head.eq_ignore_ascii_case("read "))
                {
                    raw[5..].trim()
                } else {
                    raw
                };
                let cleaned = stripped.trim_matches(|c| matches!(c, '`' | '\'' | '"'));
                (!cleaned.is_empty()).then_some(cleaned)
            })
    }

    #[must_use]
    pub fn readable_image_path(&self) -> Option<&str> {
        let candidate = self.read_candidate_path()?;
        crate::inline_image::is_binary_image_path(std::path::Path::new(candidate))
            .then_some(candidate)
    }

    /// Returns the target path when clicking this tool call should open an image file directly
    /// (excludes failed reads so users can still inspect the error output inline).
    #[must_use]
    pub fn openable_image_path(&self) -> Option<&str> {
        if self.status == ToolStatus::Failed {
            return None;
        }
        self.readable_image_path()
    }

    /// Returns the target path when this `Read` tool call points to a binary image, video, or audio file.
    #[must_use]
    pub fn readable_media_path(&self) -> Option<&str> {
        let candidate = self.read_candidate_path()?;
        let path = std::path::Path::new(candidate);
        (crate::inline_image::is_binary_image_path(path)
            || crate::inline_image::is_video_path(path)
            || crate::inline_image::is_audio_path(path))
        .then_some(candidate)
    }

    /// Returns the target path when clicking this tool call should open an image or video directly
    /// (excludes failed reads so users can still inspect the error output inline).
    #[must_use]
    pub fn openable_media_path(&self) -> Option<&str> {
        if self.status == ToolStatus::Failed {
            return None;
        }
        self.readable_media_path()
    }

    #[must_use]
    pub fn has_body(&self) -> bool {
        self.body_blob.is_some() || !self.detail.is_empty() || !self.diffs.is_empty()
    }

    #[must_use]
    pub fn has_loaded_body(&self) -> bool {
        !self.detail.is_empty() || self.diffs.iter().any(ToolDiff::has_content)
    }

    #[must_use]
    pub fn is_body_offloaded(&self) -> bool {
        self.body_blob.is_some() && !self.has_loaded_body()
    }

    pub fn evict_body(&mut self) {
        self.detail = String::new();
        for diff in &mut self.diffs {
            diff.strip_body();
        }
        self.bump_revision();
    }

    pub fn apply_offloaded_body(&mut self, body: OffloadedToolBody) {
        self.detail = body.detail;
        if !body.diffs.is_empty() {
            self.diffs = body.diffs;
            for diff in &mut self.diffs {
                diff.backfill_line_counts();
            }
        }
        self.bump_revision();
    }
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[derive(Serialize)]
pub(crate) struct OffloadedToolBodyRef<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    pub(crate) detail: &'a str,
    #[serde(skip_serializing_if = "<[ToolDiff]>::is_empty")]
    pub(crate) diffs: &'a [ToolDiff],
}

/// Compacts `tool.diffs` to `-U3` hunks and builds a deterministic content-addressed
/// [`PreparedToolBlob`] when the tool is completed/failed and has loaded body content.
pub fn compact_and_extract_tool_blob(tool: &mut ToolCallBlock) -> Option<PreparedToolBlob> {
    if !matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed) {
        return None;
    }
    for diff in &mut tool.diffs {
        diff.compact_hunks();
    }
    if !tool.has_loaded_body() {
        return None;
    }
    let body = OffloadedToolBodyRef {
        detail: &tool.detail,
        diffs: &tool.diffs,
    };
    let json = serde_json::to_string(&body).ok()?;
    let hash = sha256_hex(json.as_bytes());
    tool.body_blob = Some(hash.clone());
    Some(PreparedToolBlob { hash, json })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThoughtBlock {
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub title: Box<str>,
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub detail: Box<str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanBlock {
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<PlanLine>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ImageBlock {
    #[serde(skip)]
    pub image: Option<Arc<gpui::Image>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<PersistedImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_uri: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

impl ImageBlock {
    #[must_use]
    pub fn from_uri(uri: impl Into<Box<str>>, alt: Option<&str>) -> Self {
        let alt = alt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Box::<str>::from);
        Self {
            image: None,
            size: None,
            data: None,
            source_uri: Some(uri.into()),
            alt,
            zoom: None,
        }
    }

    #[must_use]
    pub fn display_title(&self, author: AuthorRole) -> gpui::SharedString {
        if let Some(alt) = self.alt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return alt.to_string().into();
        }
        if let Some(uri) = self.source_uri.as_deref()
            && let Some(crate::chat_selection::ChatLinkTarget::File { path, .. }) =
                crate::chat_selection::classify_chat_link(uri)
            && let Some(name) = std::path::Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
        {
            return name.to_string().into();
        }
        match author {
            AuthorRole::User => gpui::SharedString::new_static("User image"),
            AuthorRole::Agent => gpui::SharedString::new_static("Agent image"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileAttachment {
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileAttachmentsBlock {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileAttachment>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct CompactionDetailState {
    pub summary: String,
    pub error: Option<String>,
}

impl CompactionDetailState {
    pub fn format_detail(&self) -> String {
        let summary = self.summary.trim();
        let error = self.error.as_deref().map_or("", str::trim);
        match (!summary.is_empty(), !error.is_empty()) {
            (true, true) => format!("{summary}\n\nError: {error}"),
            (true, false) => summary.to_string(),
            (false, true) => error.to_string(),
            (false, false) => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionNoticeSeverity {
    Info,
    Warning,
    Error,
    Other(String),
}

impl SessionNoticeSeverity {
    #[must_use]
    pub fn from_acp(severity: &agent_client_protocol::v1::schema::NoticeSeverity) -> Self {
        use agent_client_protocol::v1::schema::NoticeSeverity;
        match severity {
            NoticeSeverity::Warning => Self::Warning,
            NoticeSeverity::Error => Self::Error,
            NoticeSeverity::Other(other) => Self::Other(other.clone()),
            _ => Self::Info,
        }
    }
}

/// Live ACP session notice rendered above the composer.
///
/// Per the ACP Session Notices specification, notices are ephemeral live events
/// and are never persisted into conversation history or exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionNoticeEntry {
    pub id: u64,
    pub severity: SessionNoticeSeverity,
    pub title: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentCardBlock {
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub state: subagents::SubagentWorkState,
    #[serde(default)]
    pub can_cancel: bool,
    #[serde(default)]
    pub has_pending_approval: bool,
    #[serde(default)]
    pub tool_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_activity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessageBlock {
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_label: Option<String>,
    #[serde(default)]
    pub is_outgoing: bool,
    #[serde(default)]
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BlockPayload {
    Text {
        kind: TextKind,
        markdown: Box<str>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_override: Option<Box<str>>,
    },
    Code(Box<CodeBlock>),
    ToolGroup {
        title: Box<str>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_secs: Option<u32>,
    },
    ToolCall(Box<ToolCallBlock>),
    Thought(Box<ThoughtBlock>),
    Plan(Box<PlanBlock>),
    Image(Box<ImageBlock>),
    Files(Box<FileAttachmentsBlock>),
    EditedFiles(Box<crate::turn_diff::EditedFilesSummary>),
    ThematicBreak,
    Loading,
    SubagentCard(Box<SubagentCardBlock>),
    SessionMessage(Box<SessionMessageBlock>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatBlockItem {
    pub id: u64,
    pub turn_id: i32,
    pub group_id: i32,
    pub author: AuthorRole,
    pub is_first_in_turn: bool,
    pub is_last_in_turn: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expanded: bool,
    #[serde(skip)]
    pub content_revision: u32,
    pub payload: BlockPayload,
}

const _: () = assert!(std::mem::size_of::<ChatBlockItem>() <= 64);

impl ChatBlockItem {
    #[must_use]
    pub fn new(id: u64, turn_id: i32, author: AuthorRole, payload: BlockPayload) -> Self {
        Self {
            id,
            turn_id,
            group_id: 0,
            author,
            is_first_in_turn: false,
            is_last_in_turn: true,
            expanded: false,
            content_revision: 0,
            payload,
        }
    }

    #[inline]
    pub fn bump_content_revision(&mut self) {
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    #[must_use]
    pub fn text(
        id: u64,
        turn_id: i32,
        author: AuthorRole,
        kind: TextKind,
        markdown: impl Into<Box<str>>,
        raw_text: Option<&str>,
    ) -> Self {
        let markdown: Box<str> = markdown.into();
        let raw_override = raw_text
            .filter(|&raw| raw != markdown.as_ref())
            .map(Box::<str>::from);
        Self::new(
            id,
            turn_id,
            author,
            BlockPayload::Text {
                kind,
                markdown,
                raw_override,
            },
        )
    }

    #[must_use]
    pub fn code(
        id: u64,
        turn_id: i32,
        author: AuthorRole,
        lang: impl Into<Box<str>>,
        code: impl Into<Box<str>>,
    ) -> Self {
        Self::new(
            id,
            turn_id,
            author,
            BlockPayload::Code(Box::new(CodeBlock {
                code: code.into().into_string(),
                lang: lang.into(),
                fence_closed: true,
            })),
        )
    }

    #[must_use]
    pub fn tool_group(id: u64, turn_id: i32, group_id: i32, title: impl Into<Box<str>>) -> Self {
        Self::new(
            id,
            turn_id,
            AuthorRole::Agent,
            BlockPayload::ToolGroup {
                title: title.into(),
                elapsed_secs: None,
            },
        )
        .with_group_id(group_id)
    }

    #[must_use]
    pub fn with_elapsed_secs(mut self, elapsed_secs: Option<u32>) -> Self {
        let _ = self.set_tool_group_elapsed_secs(elapsed_secs);
        self
    }

    #[must_use]
    pub fn tool_call(id: u64, turn_id: i32, tool: ToolCallBlock) -> Self {
        Self::new(
            id,
            turn_id,
            AuthorRole::Agent,
            BlockPayload::ToolCall(Box::new(tool)),
        )
    }

    #[must_use]
    pub fn plan(id: u64, turn_id: i32, status: ToolStatus, lines: Vec<PlanLine>) -> Self {
        Self::new(
            id,
            turn_id,
            AuthorRole::Agent,
            BlockPayload::Plan(Box::new(PlanBlock { status, lines })),
        )
        .with_expanded(true)
    }

    #[must_use]
    pub fn image(id: u64, turn_id: i32, author: AuthorRole, block: ImageBlock) -> Self {
        Self::new(id, turn_id, author, BlockPayload::Image(Box::new(block)))
    }

    #[must_use]
    pub fn files(id: u64, turn_id: i32, author: AuthorRole, files: Vec<FileAttachment>) -> Self {
        Self::new(
            id,
            turn_id,
            author,
            BlockPayload::Files(Box::new(FileAttachmentsBlock { files })),
        )
    }

    #[must_use]
    pub fn edited_files(
        id: u64,
        turn_id: i32,
        summary: crate::turn_diff::EditedFilesSummary,
    ) -> Self {
        Self::new(
            id,
            turn_id,
            AuthorRole::Agent,
            BlockPayload::EditedFiles(Box::new(summary)),
        )
    }

    #[must_use]
    pub fn thematic_break(id: u64, turn_id: i32, author: AuthorRole) -> Self {
        Self::new(id, turn_id, author, BlockPayload::ThematicBreak)
    }

    #[must_use]
    pub fn loading(id: u64, turn_id: i32) -> Self {
        Self::new(id, turn_id, AuthorRole::Agent, BlockPayload::Loading)
    }

    #[must_use]
    pub fn subagent_card(id: u64, turn_id: i32, card: SubagentCardBlock) -> Self {
        Self::new(
            id,
            turn_id,
            AuthorRole::Agent,
            BlockPayload::SubagentCard(Box::new(card)),
        )
    }

    #[must_use]
    pub fn session_message(id: u64, turn_id: i32, msg: SessionMessageBlock) -> Self {
        Self::new(
            id,
            turn_id,
            AuthorRole::Agent,
            BlockPayload::SessionMessage(Box::new(msg)),
        )
    }

    #[must_use]
    pub const fn with_turn_bounds(mut self, first: bool, last: bool) -> Self {
        self.is_first_in_turn = first;
        self.is_last_in_turn = last;
        self
    }

    #[must_use]
    pub const fn with_group_id(mut self, group_id: i32) -> Self {
        self.group_id = group_id;
        self
    }

    #[must_use]
    pub const fn with_expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    #[must_use]
    pub fn with_fence_closed(mut self, closed: bool) -> Self {
        if let BlockPayload::Code(code) = &mut self.payload {
            code.fence_closed = closed;
            self.content_revision = self.content_revision.wrapping_add(1);
        }
        self
    }

    #[must_use]
    pub const fn kind(&self) -> BlockKind {
        match &self.payload {
            BlockPayload::Text { kind, .. } => kind.block_kind(),
            BlockPayload::Code(_) => BlockKind::Code,
            BlockPayload::ToolGroup { .. } => BlockKind::ToolGroup,
            BlockPayload::ToolCall(_) => BlockKind::ToolCall,
            BlockPayload::Thought(_) => BlockKind::Thought,
            BlockPayload::Plan(_) => BlockKind::Plan,
            BlockPayload::Image(_) => BlockKind::Image,
            BlockPayload::Files(_) => BlockKind::Files,
            BlockPayload::EditedFiles(_) => BlockKind::EditedFiles,
            BlockPayload::ThematicBreak => BlockKind::ThematicBreak,
            BlockPayload::Loading => BlockKind::Loading,
            BlockPayload::SubagentCard(_) => BlockKind::SubagentCard,
            BlockPayload::SessionMessage(_) => BlockKind::SessionMessage,
        }
    }

    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self.payload, BlockPayload::Loading)
    }

    #[must_use]
    pub fn markdown(&self) -> &str {
        match &self.payload {
            BlockPayload::Text { markdown, .. } => markdown,
            BlockPayload::SessionMessage(msg) => &msg.markdown,
            _ => "",
        }
    }

    #[must_use]
    pub fn raw_text(&self) -> &str {
        match &self.payload {
            BlockPayload::Text {
                markdown,
                raw_override,
                ..
            } => raw_override.as_deref().unwrap_or(markdown),
            BlockPayload::Code(code) => &code.code,
            BlockPayload::ToolGroup { title, .. } => title,
            BlockPayload::ToolCall(tool) => &tool.title,
            BlockPayload::Thought(thought) => &thought.title,
            BlockPayload::Image(_) => "[image]",
            BlockPayload::Files(_) => "[files]",
            BlockPayload::Loading => "Thinking...",
            BlockPayload::SubagentCard(card) => &card.title,
            BlockPayload::SessionMessage(msg) => &msg.markdown,
            BlockPayload::Plan(_) | BlockPayload::EditedFiles(_) | BlockPayload::ThematicBreak => {
                ""
            }
        }
    }

    #[must_use]
    pub fn tool_id(&self) -> &str {
        match &self.payload {
            BlockPayload::ToolCall(tool) => &tool.tool_id,
            _ => "",
        }
    }

    #[must_use]
    pub fn tool_title(&self) -> &str {
        match &self.payload {
            BlockPayload::ToolGroup { title, .. } => title,
            BlockPayload::ToolCall(tool) => &tool.title,
            BlockPayload::Thought(thought) => &thought.title,
            BlockPayload::Plan(_) => "Execution Plan",
            _ => "",
        }
    }

    #[must_use]
    pub fn as_code(&self) -> Option<&CodeBlock> {
        match &self.payload {
            BlockPayload::Code(code) => Some(code),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_code_mut(&mut self) -> Option<&mut CodeBlock> {
        match &mut self.payload {
            BlockPayload::Code(code) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(code)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_tool_group_title_mut(&mut self) -> Option<&mut Box<str>> {
        match &mut self.payload {
            BlockPayload::ToolGroup { title, .. } => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(title)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn tool_group_elapsed_secs(&self) -> Option<u32> {
        match &self.payload {
            BlockPayload::ToolGroup { elapsed_secs, .. } => (*elapsed_secs).filter(|&s| s > 0),
            _ => None,
        }
    }

    pub fn set_tool_group_elapsed_secs(&mut self, next: Option<u32>) -> bool {
        let normalized = next.filter(|&s| s > 0);
        if let BlockPayload::ToolGroup { elapsed_secs, .. } = &mut self.payload
            && *elapsed_secs != normalized
        {
            *elapsed_secs = normalized;
            self.content_revision = self.content_revision.wrapping_add(1);
            return true;
        }
        false
    }

    #[must_use]
    pub fn as_tool_call(&self) -> Option<&ToolCallBlock> {
        match &self.payload {
            BlockPayload::ToolCall(tool) => Some(tool),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_tool_call_mut(&mut self) -> Option<&mut ToolCallBlock> {
        match &mut self.payload {
            BlockPayload::ToolCall(tool) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(tool)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_thought(&self) -> Option<&ThoughtBlock> {
        match &self.payload {
            BlockPayload::Thought(thought) => Some(thought),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_plan(&self) -> Option<&PlanBlock> {
        match &self.payload {
            BlockPayload::Plan(plan) => Some(plan),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_plan_mut(&mut self) -> Option<&mut PlanBlock> {
        match &mut self.payload {
            BlockPayload::Plan(plan) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(plan)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_subagent_card(&self) -> Option<&SubagentCardBlock> {
        match &self.payload {
            BlockPayload::SubagentCard(card) => Some(card),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_subagent_card_mut(&mut self) -> Option<&mut SubagentCardBlock> {
        match &mut self.payload {
            BlockPayload::SubagentCard(card) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(card)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_session_message(&self) -> Option<&SessionMessageBlock> {
        match &self.payload {
            BlockPayload::SessionMessage(msg) => Some(msg),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_session_message_mut(&mut self) -> Option<&mut SessionMessageBlock> {
        match &mut self.payload {
            BlockPayload::SessionMessage(msg) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(msg)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_image(&self) -> Option<&ImageBlock> {
        match &self.payload {
            BlockPayload::Image(img) => Some(img),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_image_mut(&mut self) -> Option<&mut ImageBlock> {
        match &mut self.payload {
            BlockPayload::Image(img) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(img)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_files(&self) -> Option<&FileAttachmentsBlock> {
        match &self.payload {
            BlockPayload::Files(files) => Some(files),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_files_mut(&mut self) -> Option<&mut FileAttachmentsBlock> {
        match &mut self.payload {
            BlockPayload::Files(files) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(files)
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn as_edited_files(&self) -> Option<&crate::turn_diff::EditedFilesSummary> {
        match &self.payload {
            BlockPayload::EditedFiles(summary) => Some(summary),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_edited_files_mut(&mut self) -> Option<&mut crate::turn_diff::EditedFilesSummary> {
        match &mut self.payload {
            BlockPayload::EditedFiles(summary) => {
                self.content_revision = self.content_revision.wrapping_add(1);
                Some(summary)
            }
            _ => None,
        }
    }

    pub fn append_search_text(&self, out: &mut String) {
        let mut push_part = |part: &str| {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(trimmed);
            }
        };
        match &self.payload {
            BlockPayload::Text {
                markdown,
                raw_override,
                ..
            } => {
                push_part(markdown);
                if let Some(raw) = raw_override {
                    push_part(raw);
                }
            }
            BlockPayload::Code(code) => push_part(&code.code),
            BlockPayload::Plan(plan) => {
                for line in &plan.lines {
                    push_part(&line.text);
                }
            }
            BlockPayload::SubagentCard(card) => {
                push_part(&card.title);
                if let Some(desc) = &card.description {
                    push_part(desc);
                }
            }
            BlockPayload::SessionMessage(msg) => {
                push_part(&msg.markdown);
            }
            BlockPayload::Files(files) => {
                for f in &files.files {
                    push_part(&f.name);
                }
            }
            BlockPayload::ToolGroup { .. }
            | BlockPayload::ToolCall(_)
            | BlockPayload::Thought(_)
            | BlockPayload::Image(_)
            | BlockPayload::EditedFiles(_)
            | BlockPayload::ThematicBreak
            | BlockPayload::Loading => {}
        }
    }

    pub fn append_signature_text(&self, out: &mut String) {
        let mut push_part = |part: &str| {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(trimmed);
            }
        };
        match &self.payload {
            BlockPayload::Text {
                markdown,
                raw_override,
                ..
            } => push_part(raw_override.as_deref().unwrap_or(markdown)),
            BlockPayload::Code(code) => push_part(&code.code),
            BlockPayload::ToolGroup { title, .. } => push_part(title),
            BlockPayload::ToolCall(tool) => {
                let title = tool.title.trim();
                let detail = tool.detail.trim();
                if !title.is_empty() || !detail.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(tool.badge.as_str());
                    out.push_str(" — ");
                    out.push_str(title);
                    if !detail.is_empty() {
                        out.push('\n');
                        out.push_str(detail);
                    }
                }
            }
            BlockPayload::Thought(thought) => {
                push_part(&thought.title);
                push_part(&thought.detail);
            }
            BlockPayload::Plan(plan) => {
                for line in &plan.lines {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(line.mark);
                    out.push(' ');
                    out.push_str(&line.text);
                }
            }
            BlockPayload::SubagentCard(card) => push_part(&card.title),
            BlockPayload::SessionMessage(msg) => push_part(&msg.markdown),
            BlockPayload::Files(files) => {
                for f in &files.files {
                    push_part(&f.name);
                }
            }
            BlockPayload::Image(_)
            | BlockPayload::EditedFiles(_)
            | BlockPayload::ThematicBreak
            | BlockPayload::Loading => {}
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedComposerDraft {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<PersistedDraftImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PersistedDraftFile>,
}

impl PersistedComposerDraft {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty() && self.files.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedDraftImage {
    #[serde(skip)]
    pub image: Option<Arc<gpui::Image>>,
    pub data: PersistedImage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedDraftFile {
    pub path: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_dir: bool,
    /// Zero-based index among all `\u{FFFC}` attachment markers in `PersistedComposerDraft::text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

/// Persisted child subagent session stored inside the parent's [`PersistedChatSession`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedSubagentSession {
    pub session_id: String,
    pub parent_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_info_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub state: subagents::SubagentWorkState,
    #[serde(default)]
    pub order: usize,
    #[serde(default)]
    pub session: PersistedChatSession,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedChatSession {
    #[serde(default)]
    pub items: Vec<ChatBlockItem>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub checkpoints: HashMap<i32, crate::turn_diff::TurnCheckpoint>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub turn_timestamps: HashMap<i32, i64>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub collapsed_groups: HashMap<i32, Vec<ChatBlockItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_msg_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_draft: Option<PersistedComposerDraft>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_prompts: Vec<PersistedComposerDraft>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<PersistedSubagentSession>,
}

impl PersistedChatSession {
    pub fn from_json(json: &str) -> Option<Self> {
        if let Ok(session) = serde_json::from_str::<Self>(json) {
            return Some(session);
        }
        serde_json::from_str::<Vec<ChatBlockItem>>(json)
            .ok()
            .map(|items| Self {
                items,
                ..Default::default()
            })
    }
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
pub struct SavedTurnTimestamp {
    pub author: AuthorRole,
    pub author_turn_index: usize,
    pub text_signature: String,
    pub timestamp: i64,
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

#[derive(Clone, Debug)]
pub struct StreamingCursorSnapshot {
    pub(super) active_msg_key: Option<String>,
    pub(super) active_msg_start_idx: Option<usize>,
    pub(super) active_msg_len: usize,
    pub(super) active_markdown_buf: String,
    pub(super) active_tail_is_open_code: bool,
    pub(super) active_code_had_trailing_nl: bool,
    pub(super) active_thought_id: Option<String>,
    pub(super) active_thought_msg_key: Option<String>,
    pub(super) active_thought_buf: String,
    pub(super) active_thought_title_locked: bool,
    pub(super) active_thought_group_id: Option<i32>,
    pub(super) active_plan_idx: Option<usize>,
    pub(super) active_group_id: Option<i32>,
    pub(super) active_group_header_idx: Option<usize>,
    pub(super) active_group_started_at: Option<std::time::Instant>,
    pub(super) active_group_counts: Vec<(String, usize)>,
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
    active_tail_is_open_code: bool,
    active_code_had_trailing_nl: bool,
    next_thought_seq: u64,
    active_thought_id: Option<String>,
    active_thought_msg_key: Option<String>,
    active_thought_buf: String,
    active_thought_title_locked: bool,
    active_thought_group_id: Option<i32>,
    active_plan_idx: Option<usize>,
    loading_placeholder_idx: Option<usize>,

    next_group_id: i32,
    active_group_id: Option<i32>,
    active_group_header_idx: Option<usize>,
    active_group_started_at: Option<std::time::Instant>,
    active_group_counts: Vec<(String, usize)>,
    collapsed_groups: HashMap<i32, Vec<ChatBlockItem>>,

    checkpoints: HashMap<i32, crate::turn_diff::TurnCheckpoint>,
    turn_timestamps: HashMap<i32, i64>,
    is_replaying: bool,

    tool_index_by_id: HashMap<String, usize>,
    session_message_index_by_id: HashMap<String, usize>,
    subagent_card_index_by_id: HashMap<String, usize>,
    pending_session_messages: HashMap<String, SessionMessageBlock>,
    pending_edit_snapshots: HashMap<String, EditSnapshotSlot>,
    compaction_details: HashMap<String, CompactionDetailState>,
    pending_snapshot_ops: Vec<PendingSnapshotOp>,
    pending_fs_writes: Vec<(String, Option<String>, String)>,
    #[cfg(debug_assertions)]
    pub stress_batch: usize,
    pub stream_seq: u32,
    pub config_options: Vec<SessionConfigOption>,
    pub context_usage: Option<ContextUsage>,
    pub session_info_title: Option<String>,
    pub metadata_revision: u64,
}

impl Default for ChatSessionModel {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            is_streaming: false,
            status_text: String::new(),
            session_id: SessionId::new(""),
            next_item_id: 1,
            next_turn_id: 1,
            current_turn_id: 0,
            current_turn_role: None,
            active_msg_key: None,
            active_msg_start_idx: None,
            active_msg_len: 0,
            active_markdown_buf: String::new(),
            active_tail_is_open_code: false,
            active_code_had_trailing_nl: false,
            next_thought_seq: 0,
            active_thought_id: None,
            active_thought_msg_key: None,
            active_thought_buf: String::new(),
            active_thought_title_locked: false,
            active_thought_group_id: None,
            active_plan_idx: None,
            loading_placeholder_idx: None,
            next_group_id: 1,
            active_group_id: None,
            active_group_header_idx: None,
            active_group_started_at: None,
            active_group_counts: Vec::new(),
            collapsed_groups: HashMap::new(),
            checkpoints: HashMap::new(),
            turn_timestamps: HashMap::new(),
            is_replaying: false,
            tool_index_by_id: HashMap::new(),
            session_message_index_by_id: HashMap::new(),
            subagent_card_index_by_id: HashMap::new(),
            pending_session_messages: HashMap::new(),
            pending_edit_snapshots: HashMap::new(),
            compaction_details: HashMap::new(),
            pending_snapshot_ops: Vec::new(),
            pending_fs_writes: Vec::new(),
            #[cfg(debug_assertions)]
            stress_batch: 0,
            stream_seq: 1,
            config_options: Vec::new(),
            context_usage: None,
            session_info_title: None,
            metadata_revision: 0,
        }
    }
}

mod acp_reducer;
mod snapshots;
pub mod subagents;
#[cfg(test)]
mod tests;
mod tool_extract;

pub use acp_reducer::extract_referenced_sessions;
pub(crate) use snapshots::{RestoredSessionParts, compact_persisted_session_tool_blobs};
pub use subagents::{
    SubagentRecord, SubagentSummary, SubagentTree, SubagentUpdateOutcome, SubagentUpdateRejected,
    SubagentWorkState,
};

use tool_extract::{
    apply_snapshot_diff, apply_tool_update_fields, extract_full_path, extract_text_from_block,
    extract_tool_diffs, extract_tool_file_path, format_tool_detail, is_image_mime,
    is_raster_image_uri, merge_tool_file_path, pluralize_group_category, push_text_from_block,
    resolve_tool_title, short_file_label, tool_kind_group_label,
};

impl ChatSessionModel {
    pub fn counts(&self) -> (usize, usize) {
        let mut msgs = 0usize;
        let mut last_turn_id = None;
        let mut tools = 0usize;
        for item in &self.items {
            if item.is_loading() {
                continue;
            }
            if last_turn_id != Some(item.turn_id) {
                msgs += 1;
                last_turn_id = Some(item.turn_id);
            }
            if matches!(item.payload, BlockPayload::ToolCall(_)) {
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

    /// Returns the observed model label when `config_options` carries a non-empty model selection.
    #[must_use]
    pub fn observed_model_label(&self) -> Option<String> {
        Self::observed_model_label_from_options(&self.config_options)
    }

    #[must_use]
    pub fn observed_model_label_from_options(options: &[SessionConfigOption]) -> Option<String> {
        let opt = options
            .iter()
            .find(|opt| opt.id == "model" || opt.category == "model")
            .or_else(|| options.first())?;
        let label = opt.current_label().trim();
        (!label.is_empty()).then(|| label.to_string())
    }

    #[must_use]
    pub fn has_session_messages(&self) -> bool {
        !self.session_message_index_by_id.is_empty() || !self.pending_session_messages.is_empty()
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

    /// O(log N) slice range of items belonging to `turn_id` (since `items` are monotonic by `turn_id`).
    #[must_use]
    pub fn turn_slice_range(&self, turn_id: i32) -> std::ops::Range<usize> {
        let start = self.items.partition_point(|b| b.turn_id < turn_id);
        let end = self.items[start..].partition_point(|b| b.turn_id == turn_id) + start;
        start..end
    }

    /// O(1) count of non-loading items in `self.items`.
    #[must_use]
    pub fn non_loading_item_count(&self) -> usize {
        let has_loading = self
            .loading_placeholder_idx
            .and_then(|idx| self.items.get(idx))
            .is_some_and(ChatBlockItem::is_loading);
        self.items.len().saturating_sub(usize::from(has_loading))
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
        self.checkpoints.clear();
        self.turn_timestamps.clear();
        self.tool_index_by_id.clear();
        self.session_message_index_by_id.clear();
        self.subagent_card_index_by_id.clear();
        self.pending_session_messages.clear();
        self.pending_edit_snapshots.clear();
        self.compaction_details.clear();
        self.pending_snapshot_ops.clear();
        self.is_streaming = false;
        self.loading_placeholder_idx = None;
        ListOp::Reset(0)
    }

    /// Creates a fresh empty model for background ACP replay while preserving the same
    /// session-level fields that [`Self::clear_for_replay`] retains.
    #[must_use]
    pub fn fresh_for_async_replay(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            config_options: self.config_options.clone(),
            status_text: self.status_text.clone(),
            context_usage: self.context_usage,
            session_info_title: self.session_info_title.clone(),
            stream_seq: self.stream_seq,
            pending_fs_writes: self.pending_fs_writes.clone(),
            metadata_revision: self.metadata_revision,
            #[cfg(debug_assertions)]
            stress_batch: self.stress_batch,
            ..Self::default()
        }
    }

    pub fn set_replaying(&mut self, replaying: bool) {
        self.is_replaying = replaying;
    }

    #[must_use]
    pub fn turn_timestamp(&self, turn_id: i32) -> Option<i64> {
        self.turn_timestamps
            .get(&turn_id)
            .copied()
            .filter(|&ts| ts > 0)
    }

    pub fn set_turn_timestamp(&mut self, turn_id: i32, timestamp: i64) {
        if timestamp > 0 {
            self.turn_timestamps.insert(turn_id, timestamp);
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_item_id;
        self.next_item_id += 1;
        id
    }

    pub fn push_system_error(&mut self, message: &str) -> Vec<ListOp> {
        let mut ops = Vec::new();
        self.finish_active_thought(&mut ops);
        self.remove_loading_placeholders(&mut ops);
        self.begin_turn(AuthorRole::Agent, &mut ops);
        self.clear_active_tool_group(Some(&mut ops));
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
        self.session_message_index_by_id.clear();
        self.subagent_card_index_by_id.clear();
        self.loading_placeholder_idx = None;
        let active_gid = self.active_group_id;
        if active_gid.is_some() {
            self.active_group_header_idx = None;
        }
        for (idx, item) in self.items.iter().enumerate() {
            match &item.payload {
                BlockPayload::Loading => self.loading_placeholder_idx = Some(idx),
                BlockPayload::ToolCall(tool) if !tool.tool_id.is_empty() => {
                    self.tool_index_by_id.insert(tool.tool_id.to_string(), idx);
                }
                BlockPayload::ToolGroup { .. } if Some(item.group_id) == active_gid => {
                    self.active_group_header_idx = Some(idx);
                }
                BlockPayload::SessionMessage(msg) if !msg.message_id.is_empty() => {
                    self.session_message_index_by_id
                        .insert(msg.message_id.clone(), idx);
                }
                BlockPayload::SubagentCard(card) if !card.session_id.is_empty() => {
                    self.subagent_card_index_by_id
                        .insert(card.session_id.clone(), idx);
                }
                _ => {}
            }
        }
    }

    pub(super) fn shift_cached_indices_after_splice(
        &mut self,
        start: usize,
        removed: usize,
        inserted: usize,
    ) {
        if let Some(ix) = self.active_msg_start_idx {
            if ix >= start + removed {
                self.active_msg_start_idx = Some(ix - removed + inserted);
            } else if ix >= start {
                self.reset_active_message_state();
            }
        }
        if let Some(ix) = self.active_plan_idx {
            if ix >= start + removed {
                self.active_plan_idx = Some(ix - removed + inserted);
            } else if ix >= start {
                self.active_plan_idx = None;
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
        use std::fmt::Write as _;
        let mut out = String::with_capacity(16 + self.active_group_counts.len() * 12);
        out.push_str("Worked (");
        for (ix, (cat, count)) in self.active_group_counts.iter().enumerate() {
            if ix > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{count} {}", pluralize_group_category(cat, *count));
        }
        out.push(')');
        out
    }

    fn make_image_block(&mut self, role: AuthorRole, data: &str, mime_type: &str) -> ChatBlockItem {
        let id = self.alloc_id();
        let (image, image_size) = decode_persisted_image(data, mime_type);
        let hash = image.as_ref().map(|im| sha256_hex(im.bytes()));
        ChatBlockItem::image(
            id,
            self.current_turn_id,
            role,
            ImageBlock {
                image,
                size: image_size,
                data: Some(PersistedImage {
                    data: data.to_string(),
                    mime_type: mime_type.to_string(),
                    hash,
                }),
                source_uri: None,
                alt: None,
                zoom: None,
            },
        )
    }

    fn make_uri_image_block(
        &mut self,
        role: AuthorRole,
        uri: &str,
        alt: Option<&str>,
    ) -> ChatBlockItem {
        let id = self.alloc_id();
        ChatBlockItem::image(
            id,
            self.current_turn_id,
            role,
            ImageBlock::from_uri(uri.trim(), alt),
        )
    }

    fn make_text_block(
        &mut self,
        role: AuthorRole,
        block: crate::markdown::ParsedBlock,
    ) -> ChatBlockItem {
        let id = self.alloc_id();
        let turn_id = self.current_turn_id;
        match block.kind {
            ParsedBlockKind::Code => {
                ChatBlockItem::code(id, turn_id, role, block.code_lang, block.raw_text)
                    .with_fence_closed(block.fence_closed)
            }
            ParsedBlockKind::Heading => ChatBlockItem::text(
                id,
                turn_id,
                role,
                TextKind::Heading,
                block.markdown,
                Some(&block.raw_text),
            ),
            ParsedBlockKind::Paragraph => ChatBlockItem::text(
                id,
                turn_id,
                role,
                TextKind::Paragraph,
                block.markdown,
                Some(&block.raw_text),
            ),
            ParsedBlockKind::ListItem => ChatBlockItem::text(
                id,
                turn_id,
                role,
                TextKind::ListItem,
                block.markdown,
                Some(&block.raw_text),
            ),
            ParsedBlockKind::Quote => ChatBlockItem::text(
                id,
                turn_id,
                role,
                TextKind::Quote,
                block.markdown,
                Some(&block.raw_text),
            ),
            ParsedBlockKind::Table => ChatBlockItem::text(
                id,
                turn_id,
                role,
                TextKind::Table,
                block.markdown,
                Some(&block.raw_text),
            ),
            ParsedBlockKind::ThematicBreak => ChatBlockItem::thematic_break(id, turn_id, role),
            ParsedBlockKind::Image { alt, url } => ChatBlockItem::image(
                id,
                turn_id,
                role,
                ImageBlock::from_uri(url, Some(alt.as_str())),
            ),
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

fn session_search_snippet(session: &PersistedChatSession, query_lower: &str) -> Option<String> {
    for item in session
        .items
        .iter()
        .chain(session.collapsed_groups.values().flatten())
    {
        if item.is_loading() {
            continue;
        }
        if let Some(snippet) = item_search_snippet(item, query_lower) {
            return Some(snippet);
        }
    }
    for sub in &session.subagents {
        if let Some(snippet) = session_search_snippet(&sub.session, query_lower) {
            return Some(snippet);
        }
    }
    None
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
    let session = PersistedChatSession::from_json(items_json)?;
    session_search_snippet(&session, query_lower)
}

fn item_search_snippet(item: &ChatBlockItem, query_lower: &str) -> Option<String> {
    match &item.payload {
        BlockPayload::Text {
            markdown,
            raw_override,
            ..
        } => {
            if let Some(snippet) = snippet_from_text(markdown, query_lower) {
                return Some(snippet);
            }
            if let Some(raw) = raw_override
                && let Some(snippet) = snippet_from_text(raw, query_lower)
            {
                return Some(snippet);
            }
        }
        BlockPayload::Code(code) => {
            if let Some(snippet) = snippet_from_text(&code.code, query_lower) {
                return Some(snippet);
            }
        }
        BlockPayload::Plan(plan) => {
            for line in &plan.lines {
                if let Some(snippet) = snippet_from_text(&line.text, query_lower) {
                    return Some(snippet);
                }
            }
        }
        BlockPayload::SubagentCard(card) => {
            if let Some(snippet) = snippet_from_text(&card.title, query_lower) {
                return Some(snippet);
            }
            if let Some(desc) = &card.description
                && let Some(snippet) = snippet_from_text(desc, query_lower)
            {
                return Some(snippet);
            }
        }
        BlockPayload::SessionMessage(msg) => {
            if let Some(snippet) = snippet_from_text(&msg.markdown, query_lower) {
                return Some(snippet);
            }
        }
        BlockPayload::Files(files) => {
            for f in &files.files {
                if let Some(snippet) = snippet_from_text(&f.name, query_lower) {
                    return Some(snippet);
                }
                if let Some(snippet) = snippet_from_text(&f.path, query_lower) {
                    return Some(snippet);
                }
            }
        }
        BlockPayload::ToolGroup { .. }
        | BlockPayload::ToolCall(_)
        | BlockPayload::Thought(_)
        | BlockPayload::Image(_)
        | BlockPayload::EditedFiles(_)
        | BlockPayload::ThematicBreak
        | BlockPayload::Loading => {}
    }
    None
}

#[must_use]
pub fn snippet_from_text(text: &str, query_lower: &str) -> Option<String> {
    if query_lower.is_empty() || text.trim().is_empty() {
        return None;
    }

    let (start_byte, has_leading, tail_chars_limit) = if query_lower.is_ascii() {
        let q = query_lower.as_bytes();
        let byte_pos = text
            .as_bytes()
            .windows(q.len())
            .position(|w| w.eq_ignore_ascii_case(q))?;
        let mut before = text[..byte_pos].char_indices().rev();
        let mut start_byte = byte_pos;
        let mut count = 0usize;
        while count < 24 {
            let Some((ix, _)) = before.next() else {
                break;
            };
            start_byte = ix;
            count += 1;
        }
        let has_leading = before.next().is_some();
        (start_byte, has_leading, count + q.len() + 44)
    } else {
        if text.is_ascii() {
            return None;
        }
        let lower = text.to_lowercase();
        let byte_pos = lower.find(query_lower)?;
        let match_char_idx = lower[..byte_pos].chars().count();
        let query_char_len = query_lower.chars().count();
        let start_char = match_char_idx.saturating_sub(24);
        let mut iter = text.char_indices();
        let start_byte = if start_char == 0 {
            0
        } else {
            iter.nth(start_char)?.0
        };
        let end_char = match_char_idx + query_char_len + 44;
        (start_byte, start_char > 0, end_char - start_char)
    };

    let mut chars = text[start_byte..].chars();
    let mut window = String::with_capacity(tail_chars_limit.min(256));
    let mut taken = 0usize;
    while taken < tail_chars_limit {
        let Some(c) = chars.next() else {
            break;
        };
        window.push(if c == '\n' || c == '\r' || c == '\t' {
            ' '
        } else {
            c
        });
        taken += 1;
    }
    if taken == 0 {
        return None;
    }
    let has_trailing = chars.next().is_some();

    let mut out = String::with_capacity(window.len() + 6);
    if has_leading {
        out.push('…');
    }
    let mut first_word = true;
    for word in window.split_whitespace() {
        if !first_word {
            out.push(' ');
        }
        first_word = false;
        out.push_str(word);
    }
    if has_trailing {
        out.push('…');
    }
    Some(out)
}

pub use aera_text::{decode_base64, encode_base64};

const SYSTEM_INSTRUCTIONS_OPEN: &str = "<system-instructions>";
const SYSTEM_INSTRUCTIONS_CLOSE: &str = "</system-instructions>";

/// Zero-allocation slice version of [`strip_injected_system_instructions`].
pub(crate) fn strip_injected_system_instructions_str(text: &str) -> &str {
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
        rest.trim_start()
    } else {
        text
    }
}

/// Strips leading `<system-instructions>...</system-instructions>` blocks injected
/// as an ACP fallback when an agent does not support native system prompts.
pub(crate) fn strip_injected_system_instructions(text: &str) -> String {
    strip_injected_system_instructions_str(text).to_string()
}

/// Zero-allocation variant of [`clean_saved_session_title`].
#[must_use]
pub fn clean_saved_session_title_str(raw_title: &str) -> Option<&str> {
    let trimmed = strip_injected_system_instructions_str(raw_title).trim();
    if trimmed.is_empty() || trimmed.starts_with(SYSTEM_INSTRUCTIONS_OPEN) {
        None
    } else {
        Some(trimmed)
    }
}

/// Sanitizes a persisted session title, dropping leading `<system-instructions>`
/// blocks (including truncated unclosed tags from legacy DB entries).
pub fn clean_saved_session_title(raw_title: &str) -> Option<String> {
    clean_saved_session_title_str(raw_title).map(str::to_string)
}

pub(crate) fn probe_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.is_empty() {
        return None;
    }
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .map(|(w, h)| (w.max(1), h.max(1)))
        .or_else(|| {
            image::load_from_memory(bytes)
                .ok()
                .map(|d| (d.width().max(1), d.height().max(1)))
        })
}

pub(crate) fn decode_persisted_image(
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
    let fmt = crate::inline_image::image_format_from_mime_and_bytes(resolved_mime, &bytes);
    let size = probe_image_dimensions(&bytes);
    let img = Arc::new(gpui::Image::from_bytes(fmt, bytes));
    (Some(img), size)
}

pub(crate) fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Formats a message Unix timestamp (in seconds) into `(absolute_local_time, relative_age)`.
///
/// - Same local calendar day: `("02:54", "3m ago")`
/// - Same local year: `("Dec 18, 21:10", "5h ago")`
/// - Different year: `("Dec 18, 2025, 21:10", "365d ago")`
#[must_use]
pub fn format_message_timestamp_parts(timestamp: i64, now_ts: i64) -> (String, String) {
    format_message_timestamp_parts_in_tz(timestamp, now_ts, &chrono::Local)
}

pub(crate) fn format_message_timestamp_parts_in_tz<Tz: chrono::TimeZone>(
    timestamp: i64,
    now_ts: i64,
    tz: &Tz,
) -> (String, String)
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike as _;

    let relative = crate::agent_panel::format_relative_time_at(timestamp, now_ts).into_owned();
    let Some(msg_utc) = chrono::DateTime::from_timestamp(timestamp, 0) else {
        return (String::new(), relative);
    };
    let msg_local = msg_utc.with_timezone(tz);
    let now_local = chrono::DateTime::from_timestamp(now_ts, 0).map(|dt| dt.with_timezone(tz));

    let absolute = match now_local {
        Some(now_dt) if msg_local.date_naive() == now_dt.date_naive() => {
            msg_local.format("%H:%M").to_string()
        }
        Some(now_dt) if msg_local.year() == now_dt.year() => {
            msg_local.format("%b %-d, %H:%M").to_string()
        }
        _ => msg_local.format("%b %-d, %Y, %H:%M").to_string(),
    };
    (absolute, relative)
}
