//! Typed RPC requests, responses, and error codes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::profile::ProfileFileDigest;

const fn default_context_lines() -> usize {
    2
}

const fn default_max_file_size() -> u64 {
    10 * 1024 * 1024
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteHostId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteOs {
    Linux,
    MacOs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteArch {
    X86_64,
    Aarch64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePlatform {
    pub os: RemoteOs,
    pub arch: RemoteArch,
}

impl RemotePlatform {
    #[must_use]
    pub fn current() -> Self {
        let os = if cfg!(target_os = "macos") {
            RemoteOs::MacOs
        } else {
            RemoteOs::Linux
        };
        let arch = if cfg!(target_arch = "aarch64") {
            RemoteArch::Aarch64
        } else {
            RemoteArch::X86_64
        };
        Self { os, arch }
    }

    #[must_use]
    pub const fn registry_key(self) -> &'static str {
        match (self.os, self.arch) {
            (RemoteOs::MacOs, RemoteArch::Aarch64) => "darwin-aarch64",
            (RemoteOs::MacOs, RemoteArch::X86_64) => "darwin-x86_64",
            (RemoteOs::Linux, RemoteArch::Aarch64) => "linux-aarch64",
            (RemoteOs::Linux, RemoteArch::X86_64) => "linux-x86_64",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteSystemPromptMode {
    #[default]
    Append,
    Override,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSystemPrompt {
    pub text: String,
    pub mode: RemoteSystemPromptMode,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteSessionStatus {
    Connecting = 0,
    Idle = 1,
    Streaming = 2,
    NeedsAttention = 3,
    Exited = 4,
}

impl TryFrom<u8> for RemoteSessionStatus {
    type Error = anyhow::Error;

    fn try_from(v: u8) -> anyhow::Result<Self> {
        match v {
            0 => Ok(Self::Connecting),
            1 => Ok(Self::Idle),
            2 => Ok(Self::Streaming),
            3 => Ok(Self::NeedsAttention),
            4 => Ok(Self::Exited),
            _ => anyhow::bail!("unknown RemoteSessionStatus: {v}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSessionSummary {
    pub session_id: String,
    pub agent_id: String,
    pub agent_name: Option<String>,
    pub remote_cwd: String,
    pub status: RemoteSessionStatus,
    pub head_seq: u64,
    pub pending_permissions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteInstalledAgentStatus {
    pub agent_id: String,
    pub installed: bool,
    pub version: Option<String>,
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePtySummary {
    pub pty_id: String,
    pub cwd: String,
    pub shell: Option<String>,
    pub title: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub last_seq: u64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDirListing {
    pub dir: String,
    pub entries: Vec<RemoteDirEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteWorktree {
    pub path: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub is_main: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteComparisonTarget {
    Head,
    Branch(String),
    Commit(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteGitRefType {
    Head,
    LocalBranch,
    Tag,
    RemoteBranch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteGitRef {
    pub name: String,
    pub short_name: String,
    pub ref_type: RemoteGitRefType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteGitCommit {
    pub hash: String,
    pub short_hash: String,
    pub parent_hashes: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    pub timestamp: i64,
    pub formatted_date: String,
    pub summary: String,
    pub body: String,
    pub refs: Vec<RemoteGitRef>,
    pub files_changed: usize,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCommitFileChange {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
    pub is_binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTurnDiffFile {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTurnFallbackDiff {
    pub path: String,
    pub old_text: Option<String>,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTurnDiffSummary {
    pub files: Vec<RemoteTurnDiffFile>,
    pub raw_diff: Option<String>,
    pub can_revert: bool,
    pub backend_state: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTurnRevertOutcome {
    pub ok: bool,
    pub is_reverted: bool,
    pub backend_state: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RpcRequest {
    // --- Handshake & Health ---
    Hello {
        protocol_version: u16,
        client_id: String,
    },
    ShutdownDaemon,

    // --- ACP Sessions ---
    SessionList,
    SessionStart {
        idempotency_key: u64,
        agent_id: String,
        command: String,
        args: Vec<String>,
        /// Raw env templates (with `~/`), expanded relative to remote `$HOME`.
        env: BTreeMap<String, String>,
        remote_cwd: String,
        resume_session_id: Option<String>,
        system_prompt: Option<RemoteSystemPrompt>,
    },
    SessionAttach {
        session_id: String,
        after_seq: u64,
    },
    SessionDetach {
        stream_id: u64,
    },
    SessionSendPrompt {
        idempotency_key: u64,
        session_id: String,
        /// Raw JSON `Vec<ContentBlock>` (forwarded without re-encoding on daemon).
        blocks_json: String,
    },
    SessionCancel {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_session_id: Option<String>,
    },
    SessionAuthenticate {
        session_id: String,
        method_id: String,
    },
    SessionSetConfig {
        session_id: String,
        config_id: String,
        value: String,
    },
    SessionPermissionReply {
        idempotency_key: u64,
        session_id: String,
        permission_req_id: u64,
        option_id: Option<String>,
    },
    SessionElicitationReply {
        idempotency_key: u64,
        session_id: String,
        elicitation_req_id: u64,
        /// Raw JSON `CreateElicitationResponse` (or `None` to cancel).
        response_json: Option<String>,
    },
    SessionKill {
        session_id: String,
    },

    // --- Profile Sync ---
    ProfileDiffManifest {
        profile_id: String,
        #[serde(default)]
        root_agent_id: Option<String>,
        files: Vec<ProfileFileDigest>,
    },
    ProfileUploadBegin {
        profile_id: String,
        rel_path: String,
        unix_mode: u32,
        total_bytes: u64,
        sha256: [u8; 32],
    },
    ProfileDownloadFile {
        profile_id: String,
        rel_path: String,
    },

    // --- Agent Binary Installer ---
    AgentProbeInstalled {
        agent_ids: Vec<String>,
        #[serde(default)]
        preferred_cmds: BTreeMap<String, String>,
    },
    AgentInstallFromRegistry {
        agent_id: String,
        version: String,
        archive_url: String,
        cmd_rel_path: String,
        expected_sha256: Option<String>,
    },

    // --- Remote Project FS ---
    FsStat {
        path: String,
        #[serde(default = "default_true")]
        include_sha256: bool,
    },
    FsReadDirsBatch {
        paths: Vec<String>,
    },
    FsReadFile {
        path: String,
        max_bytes: u64,
    },
    FsWriteFile {
        path: String,
        /// Optimistic lock to prevent overwriting concurrent agent edits.
        expected_sha256: Option<[u8; 32]>,
        total_bytes: u64,
    },
    FsCreateFile {
        parent_dir: String,
        name: String,
    },
    FsCreateDir {
        parent_dir: String,
        name: String,
    },
    FsRename {
        path: String,
        new_name: String,
    },
    FsMove {
        source: String,
        target_dir: String,
    },
    FsTrash {
        path: String,
    },

    // --- Remote Git & Search ---
    GitFindRoot {
        dir: String,
    },
    GitLoadSnapshot {
        repo_root: String,
        target: RemoteComparisonTarget,
    },
    GitLoadFileDiff {
        repo_root: String,
        rel_path: String,
    },
    GitLoadBranchMetadata {
        repo_root: String,
    },
    GitCreateWorktree {
        repo_root: String,
        branch: String,
        #[serde(default)]
        base_ref: Option<String>,
    },
    GitRemoveWorktree {
        repo_root: String,
        worktree_path: String,
        #[serde(default)]
        force: bool,
    },
    GitReadCommits {
        repo_root: String,
        skip: usize,
        limit: usize,
    },
    GitSingleCommit {
        repo_root: String,
        hash: String,
        #[serde(default)]
        include_shortstat: bool,
    },
    GitSearchCommits {
        repo_root: String,
        query: String,
        limit: usize,
    },
    GitReadCommitFiles {
        repo_root: String,
        hash: String,
    },
    GitTurnSnapshot {
        repo_root: String,
    },
    GitTurnDiff {
        repo_root: String,
        pre_snapshot: serde_json::Value,
    },
    GitTurnRevert {
        repo_root: String,
        backend_state: serde_json::Value,
        #[serde(default)]
        is_reverted: bool,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        fallback_diffs: Vec<RemoteTurnFallbackDiff>,
    },
    GitTurnRestore {
        repo_root: String,
        backend_state: serde_json::Value,
        #[serde(default)]
        is_reverted: bool,
        #[serde(default)]
        raw_diff: Option<String>,
        #[serde(default)]
        fallback_diffs: Vec<RemoteTurnFallbackDiff>,
    },
    GitTurnLoadPatch {
        repo_root: String,
        backend_state: serde_json::Value,
        #[serde(default)]
        files: Vec<String>,
    },
    GitTurnRestoreCheckpoint {
        repo_root: String,
        checkpoint: serde_json::Value,
    },
    ProjectSearch {
        root: String,
        query: String,
        case_sensitive: bool,
        #[serde(default)]
        whole_word: bool,
        #[serde(default)]
        is_regex: bool,
        #[serde(default)]
        include_pattern: String,
        #[serde(default)]
        exclude_pattern: String,
        #[serde(default = "default_context_lines")]
        context_lines: usize,
        #[serde(default = "default_max_file_size")]
        max_file_size: u64,
        max_matches: usize,
        #[serde(default)]
        update_paths: Option<Vec<String>>,
    },

    // --- Remote Watcher ---
    WatchStart {
        root: String,
    },
    WatchStop {
        stream_id: u64,
    },

    // --- Remote Persistent PTY ---
    PtyStart {
        cwd: String,
        cols: u16,
        rows: u16,
        #[serde(default)]
        shell: Option<String>,
        #[serde(default)]
        title: Option<String>,
    },
    PtyAttach {
        pty_id: String,
        after_seq: u64,
        cols: u16,
        rows: u16,
    },
    PtyInput {
        pty_id: String,
        data: Vec<u8>,
    },
    PtyResize {
        pty_id: String,
        cols: u16,
        rows: u16,
    },
    PtyDetach {
        pty_id: String,
        stream_id: u64,
    },
    PtyKill {
        pty_id: String,
    },
    PtyList {
        #[serde(default)]
        cwd: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "res", rename_all = "snake_case")]
pub enum RpcResponse {
    HelloAck {
        daemon_version: String,
        daemon_boot_id: u64,
        remote_home: String,
        platform: RemotePlatform,
        active_sessions: Vec<RemoteSessionSummary>,
    },
    Ack,
    SessionList {
        sessions: Vec<RemoteSessionSummary>,
    },
    SessionStarted {
        session_id: String,
        stream_id: u64,
    },
    SessionAttached {
        stream_id: u64,
        head_seq: u64,
    },
    ProfileMissingFiles {
        missing_paths: Vec<String>,
        newer_on_remote: Vec<ProfileFileDigest>,
    },
    UploadReady {
        upload_stream_id: u64,
    },
    AgentProbeResult {
        installed: Vec<RemoteInstalledAgentStatus>,
    },
    AgentInstalled {
        agent_id: String,
        version: String,
        command: String,
    },
    FsStat {
        exists: bool,
        is_dir: bool,
        size: u64,
        sha256: Option<[u8; 32]>,
    },
    FsDirsBatch {
        dirs: Vec<RemoteDirListing>,
    },
    FsFileReady {
        download_stream_id: u64,
        total_bytes: u64,
        sha256: [u8; 32],
        is_binary: bool,
    },
    FsWritten {
        new_sha256: [u8; 32],
    },
    FsPath {
        path: String,
    },
    GitRoot {
        repo_root: Option<String>,
    },
    GitSnapshot {
        stream_id: u64,
        total_bytes: u64,
    },
    GitBranchMetadata {
        current_branch: String,
        local_branches: Vec<String>,
        worktrees: Vec<RemoteWorktree>,
    },
    GitWorktreeCreated {
        path: String,
    },
    GitCommits {
        commits: Vec<RemoteGitCommit>,
        has_more: bool,
    },
    GitSingleCommit {
        commit: Option<RemoteGitCommit>,
    },
    GitCommitFiles {
        files: Vec<RemoteCommitFileChange>,
    },
    JsonValue(serde_json::Value),
    SearchStarted {
        stream_id: u64,
    },
    WatchStarted {
        stream_id: u64,
    },
    PtyStarted {
        pty_id: String,
        stream_id: u64,
        cwd: String,
        cols: u16,
        rows: u16,
        running: bool,
        exit_code: Option<i32>,
        last_seq: u64,
    },
    PtyAttached {
        pty_id: String,
        stream_id: u64,
        cwd: String,
        cols: u16,
        rows: u16,
        running: bool,
        exit_code: Option<i32>,
        last_seq: u64,
        truncated: bool,
    },
    PtyList {
        sessions: Vec<RemotePtySummary>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteError {
    pub code: RemoteErrorCode,
    pub message: String,
}

impl RemoteError {
    #[must_use]
    pub fn new(code: RemoteErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for RemoteError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteErrorCode {
    ProtocolMismatch,
    NotFound,
    PermissionDenied,
    HashConflict,
    SessionNotFound,
    Disconnected,
    Cancelled,
    Internal,
}
