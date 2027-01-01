use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Image, SharedString, Subscription, Window,
};

use crate::acp_client::{
    AcpLaunchConfig, AcpTransport, AgentSystemPromptConfig, RemoteAcpConnector,
};
use crate::acp_profiles::base_profiles_dir;
use crate::acp_registry::{
    ACPRegistryAgentEntry, DEFAULT_REGISTRY_URL, InstalledAgent, cached_registry_icon_paths,
    default_bin_dir, default_registry_icons_dir, download_registry_icons, fetch_registry,
    install_agent, is_cache_fresh, remove_agent_bin, run_on_tokio,
};
use crate::chat_view::{
    AgentAttentionReason, AgentAttentionRequested, AvatarSettingsChanged, ChatLayoutWidths,
    ChatView, ConfigMenuOpened, ConfigOptionSelected, FilePathActionRequested, OpenFileRequested,
    PreviewMarkdownRequested, RenderFileIconFn, ReviewDiffsRequested, SubagentNavigateRequested,
    WorkingTreeChanged,
};
use crate::image_viewer::OpenImageViewerRequested;
use crate::model::{AuthorRole, SubagentSummary};
use crate::roles::{AgentRole, compose_system_prompt, default_agent_roles};
use crate::theme::ChatTheme;
use crate::turn_diff::TurnDiffBackend;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedAgentSession {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub profile: String,
    pub cwd: String,
    pub title: String,
    pub message_count: usize,
    pub prompt_count: usize,
    pub items_json: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub remote_host_id: Option<String>,
    pub last_seq: u64,
    pub role_id: Option<String>,
    pub role_name: Option<String>,
    pub custom_title: Option<String>,
    pub subagents: Vec<SubagentSummary>,
}

pub type LoadSavedSessionsFn = Arc<dyn Fn(&[String]) -> Vec<SavedAgentSession> + Send + Sync>;
pub type LoadSavedSessionItemsFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type LoadSavedSessionByIdFn = Arc<dyn Fn(&str) -> Option<SavedAgentSession> + Send + Sync>;
pub type LoadSavedSessionPayloadFn =
    Arc<dyn Fn(&str) -> Option<crate::model::PersistedChatSession> + Send + Sync>;
pub type LoadToolBlobFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type SearchSavedSessionSnippetsFn =
    Arc<dyn Fn(&[String], &str) -> Vec<(String, String)> + Send + Sync>;
pub type SaveSettingFn = Arc<dyn Fn(&str, &str) + Send + Sync>;
pub type CreateWorktreeFn = Arc<dyn Fn(&Path) -> Result<WorktreeOption, String> + Send + Sync>;

/// Structured session persistence payload handed from `AgentSessionStore` to the host DB.
///
/// Carrying `PersistedChatSession` directly avoids serializing multi-megabyte JSON on the UI
/// thread only to immediately parse it back in `aera-db`.
#[derive(Clone, Debug)]
pub struct SessionSavePayload {
    pub meta: SavedAgentSession,
    pub session: crate::model::PersistedChatSession,
    pub tool_blobs: Vec<crate::model::PreparedToolBlob>,
}

impl SessionSavePayload {
    fn materialize_session_images(session: &mut crate::model::PersistedChatSession) {
        for item in session
            .items
            .iter_mut()
            .chain(session.collapsed_groups.values_mut().flatten())
        {
            if let Some(img) = item.as_image_mut()
                && let Some(ref gpui_img) = img.image
                && let Some(ref mut persisted) = img.data
                && persisted.data.is_empty()
                && !gpui_img.bytes().is_empty()
            {
                persisted.data = crate::model::encode_base64(gpui_img.bytes());
            }
        }
        for draft in session
            .composer_draft
            .iter_mut()
            .chain(session.queued_prompts.iter_mut())
        {
            for draft_img in &mut draft.images {
                if let Some(ref gpui_img) = draft_img.image
                    && draft_img.data.data.is_empty()
                    && !gpui_img.bytes().is_empty()
                {
                    draft_img.data.data = crate::model::encode_base64(gpui_img.bytes());
                }
            }
        }
        for sub in &mut session.subagents {
            Self::materialize_session_images(&mut sub.session);
        }
    }

    /// Materializes `meta.items_json` by serializing `session` (used by in-memory test stubs).
    pub fn into_saved_session(mut self) -> SavedAgentSession {
        Self::materialize_session_images(&mut self.session);
        self.meta.items_json =
            serde_json::to_string(&self.session).unwrap_or_else(|_| "[]".to_string());
        self.meta
    }
}

#[derive(Clone)]
pub struct SessionPersistenceCallbacks {
    pub load: LoadSavedSessionsFn,
    pub load_items: LoadSavedSessionItemsFn,
    pub load_tool_blob: LoadToolBlobFn,
    pub search_snippets: SearchSavedSessionSnippetsFn,
    pub save: Arc<dyn Fn(SessionSavePayload) + Send + Sync>,
    pub rename: Arc<dyn Fn(&str, &str) + Send + Sync>,
    pub delete: Arc<dyn Fn(&str) + Send + Sync>,
}

impl std::fmt::Debug for SessionPersistenceCallbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPersistenceCallbacks")
            .finish_non_exhaustive()
    }
}

pub(super) fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

pub fn format_relative_time_at(updated_at: i64, now: i64) -> std::borrow::Cow<'static, str> {
    let elapsed = (now - updated_at).max(0);
    if elapsed < 60 {
        std::borrow::Cow::Borrowed("just now")
    } else if elapsed < 3600 {
        std::borrow::Cow::Owned(format!("{}m ago", elapsed / 60))
    } else if elapsed < 86_400 {
        std::borrow::Cow::Owned(format!("{}h ago", elapsed / 3600))
    } else {
        std::borrow::Cow::Owned(format!("{}d ago", elapsed / 86_400))
    }
}

pub fn format_relative_time(updated_at: i64) -> String {
    format_relative_time_at(updated_at, unix_now_secs()).into_owned()
}

/// Outcome of the most recent completed turn for an [`AgentSession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentTurnOutcome {
    Finished,
    Failed,
}

#[derive(Clone, Debug)]
pub(super) struct CachedTurnDiffStats {
    len: usize,
    last_id: u64,
    last_rev: u32,
    last_turn_id: i32,
    metadata_revision: u64,
    stats: Option<(usize, usize)>,
    labels: Option<(Option<SharedString>, Option<SharedString>)>,
}

/// A running agent session shared across panels.
pub struct AgentSession {
    pub id: usize,
    pub short_id: SharedString,
    pub persistent_id: Option<String>,
    pub agent_name: SharedString,
    pub profile: SharedString,
    pub role_id: Option<String>,
    pub role_name: Option<SharedString>,
    pub custom_title: Option<String>,
    pub agent: Option<InstalledAgent>,
    pub cwd: PathBuf,
    pub remote_host_id: Option<String>,
    pub remote_host_label: Option<SharedString>,
    pub last_seq: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub(super) activity_seq: u64,
    pub(super) last_seen_msg_count: usize,
    pub(super) last_seen_prompt_count: usize,
    pub(super) last_turn_outcome: Option<AgentTurnOutcome>,
    pub(super) has_unread_turn: bool,
    pub(super) streaming_started_at: Option<i64>,
    pub(super) last_turn_diff_cache: std::cell::RefCell<Option<CachedTurnDiffStats>>,
    pub last_persisted_count: usize,
    pub last_persisted_tool_count: usize,
    pub last_persisted_revision: u64,
    pub last_persisted_seq: u64,
    pub last_persisted_draft_revision: (u64, u64, u64),
    pub last_persisted_has_draft: bool,
    pub chat: Entity<ChatView>,
}

impl std::fmt::Debug for AgentSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentSession")
            .field("id", &self.id)
            .field("short_id", &self.short_id)
            .field("persistent_id", &self.persistent_id)
            .field("agent_name", &self.agent_name)
            .field("profile", &self.profile)
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

impl AgentSession {
    pub fn title(&self, cx: &App) -> SharedString {
        if let Some(custom) = self
            .custom_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return SharedString::from(custom.to_string());
        }
        let model = &self.chat.read(cx).model;
        for item in model
            .items
            .iter()
            .filter(|item| item.author == AuthorRole::User)
        {
            let stripped = crate::model::strip_injected_system_instructions_str(item.markdown());
            if let Some(line) = stripped.lines().map(str::trim).find(|l| !l.is_empty()) {
                return SharedString::from(line.to_string());
            }
        }
        let draft_text = self.chat.read(cx).input_state.read(cx).value();
        if let Some(line) = draft_text
            .lines()
            .map(|l| l.replace(crate::inline_image::INLINE_IMAGE_MARKER, ""))
            .map(|l| l.trim().to_string())
            .find(|l| !l.is_empty())
        {
            return SharedString::from(line);
        }
        for queued in &self.chat.read(cx).queue.queued_prompts {
            let queued_text = queued.input.read(cx).value();
            if let Some(line) = queued_text
                .lines()
                .map(|l| l.replace(crate::inline_image::INLINE_IMAGE_MARKER, ""))
                .map(|l| l.trim().to_string())
                .find(|l| !l.is_empty())
            {
                return SharedString::from(line);
            }
        }
        SharedString::from(format!("{} #{}", self.agent_name, self.id))
    }

    pub(super) fn msg_and_tool_counts(&self, cx: &App) -> (usize, usize) {
        self.chat.read(cx).model.counts()
    }

    pub fn is_streaming(&self, cx: &App) -> bool {
        self.chat.read(cx).model.is_streaming
    }

    pub fn connecting_tick(&self, cx: &App) -> Option<u8> {
        let chat = self.chat.read(cx);
        chat.acp.is_connecting.then_some(chat.acp.connecting_tick)
    }

    fn has_mismatched_acp_session_id(&self, view: &ChatView) -> bool {
        let Some(persistent_id) = self.persistent_id.as_deref() else {
            return false;
        };
        let chat_sid = view.model.session_id.0.as_ref();
        (self.agent.is_some() || self.remote_host_id.is_some())
            && !view.acp.is_connecting
            && !view.acp.is_auth_required()
            && !chat_sid.is_empty()
            && chat_sid != persistent_id
    }

    pub fn reconnecting_attempt(&self, cx: &App) -> Option<u8> {
        self.chat.read(cx).acp_reconnecting_attempt()
    }

    pub fn needs_attention(&self, cx: &App) -> bool {
        let chat = self.chat.read(cx);
        chat.has_pending_permission() || chat.has_any_subagent_needs_approval()
    }

    pub fn has_running_subagents(&self, cx: &App) -> bool {
        self.chat.read(cx).has_any_running_subagent()
    }

    pub fn subagent_summaries(&self, cx: &App) -> Vec<SubagentSummary> {
        self.chat.read(cx).subagent_summaries()
    }

    pub fn subagent_chat(&self, subagent_id: &str, cx: &App) -> Option<Entity<ChatView>> {
        self.chat.read(cx).subagent_chat(subagent_id)
    }

    pub fn subagents_revision(&self, cx: &App) -> u64 {
        self.chat.read(cx).subagents_revision()
    }

    #[must_use]
    pub const fn activity_seq(&self) -> u64 {
        self.activity_seq
    }

    #[must_use]
    pub const fn last_turn_outcome(&self) -> Option<AgentTurnOutcome> {
        self.last_turn_outcome
    }

    #[must_use]
    pub const fn has_unread_turn(&self) -> bool {
        self.has_unread_turn
    }

    #[must_use]
    pub const fn streaming_started_at(&self) -> Option<i64> {
        self.streaming_started_at
    }

    /// Returns the active custom agent avatar image for this session, if any.
    #[must_use]
    pub fn agent_avatar(&self, cx: &App) -> Option<Arc<Image>> {
        self.chat.read(cx).avatars.agent_avatar.clone()
    }

    /// Returns `(additions, deletions)` for the most recent turn if it edited files.
    fn refresh_last_turn_diff_cache(&self, cx: &App) {
        let model = &self.chat.read(cx).model;
        let items = &model.items;
        let len = items.len();
        let metadata_revision = model.metadata_revision;
        let (last_id, last_rev, last_turn_id) = items.last().map_or((0, 0, -1), |item| {
            (item.id, item.content_revision, item.turn_id)
        });
        if let Some(cached) = self.last_turn_diff_cache.borrow().as_ref()
            && cached.len == len
            && cached.last_id == last_id
            && cached.last_rev == last_rev
            && cached.last_turn_id == last_turn_id
            && cached.metadata_revision == metadata_revision
        {
            return;
        }
        let mut stats = None;
        let mut labels = None;
        if last_turn_id >= 0 {
            for item in items.iter().rev() {
                if item.turn_id != last_turn_id {
                    break;
                }
                if let Some(summary) = item.as_edited_files() {
                    let add = summary.total_additions();
                    let del = summary.total_deletions();
                    if add > 0 || del > 0 {
                        stats = Some((add, del));
                        labels = Some((
                            (add > 0).then(|| SharedString::from(format!("+{add}"))),
                            (del > 0).then(|| SharedString::from(format!("-{del}"))),
                        ));
                    }
                    break;
                }
            }
        }
        *self.last_turn_diff_cache.borrow_mut() = Some(CachedTurnDiffStats {
            len,
            last_id,
            last_rev,
            last_turn_id,
            metadata_revision,
            stats,
            labels,
        });
    }

    #[must_use]
    pub fn last_turn_diff_stats(&self, cx: &App) -> Option<(usize, usize)> {
        self.refresh_last_turn_diff_cache(cx);
        self.last_turn_diff_cache
            .borrow()
            .as_ref()
            .and_then(|c| c.stats)
    }

    #[must_use]
    pub fn last_turn_diff_labels(
        &self,
        cx: &App,
    ) -> Option<(Option<SharedString>, Option<SharedString>)> {
        self.refresh_last_turn_diff_cache(cx);
        self.last_turn_diff_cache
            .borrow()
            .as_ref()
            .and_then(|c| c.labels.clone())
    }

    pub(super) fn display_short_id(&self, cx: &App) -> SharedString {
        let chat = self.chat.read(cx);
        if self.agent.is_some() && !chat.acp.is_connecting {
            let sid = chat.model.session_id.0.as_ref();
            if !sid.is_empty() {
                let prefix: String = sid.chars().take(8).collect();
                return SharedString::from(prefix);
            }
        }
        self.short_id.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeOption {
    pub path: PathBuf,
    pub branch: String,
    pub is_main: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkInTarget {
    Existing(PathBuf),
    NewWorktree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectOption {
    /// Unique identifier (`path` for local, `remote://<host_id><remote_path>` for remote).
    pub key: String,
    /// Display name (e.g., `"aera"`).
    pub name: String,
    /// Subtitle path/location (e.g., `"~/dev/aera"` or `"/home/user/aera"`).
    pub subtitle: String,
    /// Optional remote host label for remote projects (`None` for local).
    pub remote_host_label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManageRolesRequested;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectSelectionRequested {
    /// Switch the agent launch target to an existing recent project identified by [`ProjectOption::key`].
    Select(String),
    /// Open the OS folder picker to choose a local project directory for launching an agent.
    BrowseLocal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LaunchProjectState {
    key: String,
    repo_name: String,
    default_cwd: Option<PathBuf>,
    worktrees: Vec<WorktreeOption>,
    work_in: Option<WorkInTarget>,
    remote_context: Option<RemoteAgentContext>,
}

type TurnDiffBackendResolverFn =
    Arc<dyn Fn(Option<&RemoteAgentContext>) -> Option<Arc<dyn TurnDiffBackend>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteAgentContext {
    pub host_id: String,
    pub host_label: String,
    pub remote_cwd: String,
    pub storage_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteSessionLiveStatus {
    Connecting,
    Idle,
    Streaming,
    NeedsAttention,
}

impl RemoteSessionLiveStatus {
    #[must_use]
    pub const fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Streaming | Self::NeedsAttention
        )
    }

    pub const fn has_aura(self) -> bool {
        matches!(self, Self::Streaming | Self::NeedsAttention)
    }

    const fn sort_rank(self) -> u8 {
        match self {
            Self::NeedsAttention => 0,
            Self::Streaming => 1,
            Self::Connecting => 2,
            Self::Idle => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteActiveSessionInfo {
    pub session_id: String,
    pub host_id: String,
    pub host_label: String,
    pub agent_id: String,
    pub agent_name: Option<String>,
    pub remote_cwd: String,
    pub storage_key: String,
    pub status: RemoteSessionLiveStatus,
    pub head_seq: u64,
    pub pending_permissions: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteSessionsRefreshRequested;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSessionKillRequested {
    pub host_id: String,
    pub session_id: String,
}

#[derive(Clone, Debug)]
pub struct AgentGroup {
    pub root_id: String,
    pub base: InstalledAgent,
    pub profiles: Vec<InstalledAgent>,
    pub selected: InstalledAgent,
}

const ACP_INSTALLED_AGENTS_KEY: &str = "acp_installed_agents";
const ACP_REGISTRY_CACHE_KEY: &str = "acp_registry_cache";
const METADATA_PERSIST_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(serde::Serialize, serde::Deserialize)]
struct RegistryCache {
    fetched_at: u64,
    agents: Vec<ACPRegistryAgentEntry>,
}

/// Owns all running agent sessions, installed ACP agents, and registry state.
struct PreparedSessionSave {
    chat_entity: Entity<ChatView>,
    record: SavedAgentSession,
    session: Option<crate::model::PersistedChatSession>,
    prepared_tool_blobs: Vec<crate::model::PreparedToolBlob>,
    prepared_blobs_gen: u64,
    skip_turn_id: Option<i32>,
    sub_skip_turns: HashMap<String, i32>,
}

pub struct AgentSessionStore {
    sessions: Vec<AgentSession>,
    saved_sessions: Vec<SavedAgentSession>,
    saved_sessions_revision: u64,
    show_all_projects_sessions: bool,
    session_persistence: Option<SessionPersistenceCallbacks>,
    next_id: usize,
    next_activity_seq: u64,
    installed_agents: Vec<InstalledAgent>,
    selected_profiles: BTreeMap<String, String>,
    settings: BTreeMap<String, String>,
    saved_agent_paths: Arc<BTreeMap<String, PathBuf>>,
    user_avatar: Option<(Arc<Image>, Arc<Vec<u8>>)>,
    agent_avatars: HashMap<String, (Arc<Image>, Arc<Vec<u8>>)>,
    on_save_setting: Option<SaveSettingFn>,
    repo_name: String,
    pub(super) default_cwd: Option<PathBuf>,
    worktrees: Vec<WorktreeOption>,
    pub(super) work_in: Option<WorkInTarget>,
    project_picker_enabled: bool,
    active_project_key: Option<String>,
    recent_projects: Vec<ProjectOption>,
    launch_project: Option<LaunchProjectState>,
    on_create_worktree: Option<CreateWorktreeFn>,
    turn_diff_backend: Option<Arc<dyn TurnDiffBackend>>,
    turn_diff_backend_resolver: Option<TurnDiffBackendResolverFn>,
    watched_root: Option<PathBuf>,
    file_icon_renderer: Option<RenderFileIconFn>,
    file_icon_painter: Option<aera_multibuffer::PaintFileIconFn>,
    registry_agents: Vec<ACPRegistryAgentEntry>,
    registry_icon_paths: BTreeMap<String, SharedString>,
    registry_fetched_at: u64,
    pub(super) registry_loading: bool,
    pub(super) registry_error: Option<String>,
    pub(super) registry_install_error: Option<(String, String)>,
    pub(super) installing_agent_id: Option<String>,
    pub(super) install_progress: f32,
    pub(super) updating_agent_ids: BTreeSet<String>,
    install_tasks: Vec<gpui::Task<()>>,
    auto_update_task: Option<gpui::Task<()>>,
    load_saved_session_by_id: Option<LoadSavedSessionByIdFn>,
    load_saved_session_payload: Option<LoadSavedSessionPayloadFn>,
    remote_connector: Option<Arc<dyn RemoteAcpConnector>>,
    remote_context: Option<RemoteAgentContext>,
    remote_host_labels: BTreeMap<String, String>,
    remote_active_sessions: BTreeMap<String, Vec<RemoteActiveSessionInfo>>,
    remote_saved_session_cache: HashMap<String, SavedAgentSession>,
    custom_titles: HashMap<String, String>,
    theme: ChatTheme,
    layout_widths: ChatLayoutWidths,
    smooth_scroll_enabled: bool,
    system_prompt: Option<AgentSystemPromptConfig>,
    roles: Vec<AgentRole>,
    selected_roles: HashMap<String, String>,
    external_image_viewer: bool,
    chat_subscriptions: Vec<(usize, Subscription)>,
    pending_metadata_persist_tasks: HashMap<usize, gpui::Task<()>>,
    pending_async_persist_tasks: HashMap<usize, gpui::Task<()>>,
}

impl std::fmt::Debug for AgentSessionStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentSessionStore")
            .field("sessions", &self.sessions.len())
            .field("saved_sessions", &self.saved_sessions.len())
            .field("repo_name", &self.repo_name)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentPanelNavigation {
    pub root_session_id: usize,
    pub source_subagent_id: Option<String>,
    pub target_subagent_id: Option<String>,
    pub open_in_new_panel: bool,
}

impl EventEmitter<ConfigMenuOpened> for AgentSessionStore {}
impl EventEmitter<ReviewDiffsRequested> for AgentSessionStore {}
impl EventEmitter<WorkingTreeChanged> for AgentSessionStore {}
impl EventEmitter<PreviewMarkdownRequested> for AgentSessionStore {}
impl EventEmitter<OpenFileRequested> for AgentSessionStore {}
impl EventEmitter<FilePathActionRequested> for AgentSessionStore {}
impl EventEmitter<OpenImageViewerRequested> for AgentSessionStore {}
impl EventEmitter<AgentAttentionRequested> for AgentSessionStore {}
impl EventEmitter<RemoteSessionsRefreshRequested> for AgentSessionStore {}
impl EventEmitter<RemoteSessionKillRequested> for AgentSessionStore {}
impl EventEmitter<ProjectSelectionRequested> for AgentSessionStore {}
impl EventEmitter<ManageRolesRequested> for AgentSessionStore {}
impl EventEmitter<SubagentPanelNavigation> for AgentSessionStore {}

impl AgentSessionStore {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::build(BTreeMap::new(), None, cx)
    }

    pub fn new_with_settings(
        settings: BTreeMap<String, String>,
        on_save_setting: impl Fn(&str, &str) + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(settings, Some(Arc::new(on_save_setting)), cx)
    }

    fn build(
        settings: BTreeMap<String, String>,
        on_save_setting: Option<SaveSettingFn>,
        cx: &mut Context<Self>,
    ) -> Self {
        let installed_agents = settings
            .get(ACP_INSTALLED_AGENTS_KEY)
            .and_then(|raw| serde_json::from_str::<Vec<InstalledAgent>>(raw).ok())
            .unwrap_or_default();

        let (registry_agents, registry_fetched_at) = settings
            .get(ACP_REGISTRY_CACHE_KEY)
            .and_then(|raw| serde_json::from_str::<RegistryCache>(raw).ok())
            .map_or_default(|p| (p.agents, p.fetched_at));

        let selected_profiles = settings
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix("profile:")
                    .map(|root_id| (root_id.to_string(), value.clone()))
            })
            .collect();
        let selected_roles = settings
            .iter()
            .filter_map(|(key, value)| {
                let root_id = key.strip_prefix("role:")?;
                let trimmed = value.trim();
                (!trimmed.is_empty()).then(|| (root_id.to_string(), trimmed.to_string()))
            })
            .collect();
        let has_persistence = on_save_setting.is_some();
        let registry_icon_paths =
            cached_registry_icon_paths(&registry_agents, &default_registry_icons_dir())
                .into_iter()
                .map(|(k, p)| (k, SharedString::from(p.to_string_lossy().into_owned())))
                .collect();
        let mut store = Self {
            sessions: Vec::new(),
            saved_sessions: Vec::new(),
            saved_sessions_revision: 0,
            show_all_projects_sessions: false,
            session_persistence: None,
            next_id: 1,
            next_activity_seq: 0,
            installed_agents,
            selected_profiles,
            saved_agent_paths: Arc::new(Self::build_saved_agent_avatar_paths(&settings)),
            settings,
            user_avatar: None,
            agent_avatars: HashMap::new(),
            on_save_setting,
            repo_name: String::new(),
            default_cwd: None,
            worktrees: Vec::new(),
            work_in: None,
            project_picker_enabled: false,
            active_project_key: None,
            recent_projects: Vec::new(),
            launch_project: None,
            on_create_worktree: None,
            turn_diff_backend: None,
            turn_diff_backend_resolver: None,
            watched_root: None,
            file_icon_renderer: None,
            file_icon_painter: None,
            registry_agents,
            registry_icon_paths,
            registry_fetched_at,
            registry_loading: false,
            registry_error: None,
            registry_install_error: None,
            installing_agent_id: None,
            install_progress: 0.0,
            updating_agent_ids: BTreeSet::new(),
            install_tasks: Vec::new(),
            auto_update_task: None,
            load_saved_session_by_id: None,
            load_saved_session_payload: None,
            remote_connector: None,
            remote_context: None,
            remote_host_labels: BTreeMap::new(),
            remote_active_sessions: BTreeMap::new(),
            remote_saved_session_cache: HashMap::new(),
            custom_titles: HashMap::new(),
            theme: ChatTheme::global(cx),
            layout_widths: ChatLayoutWidths::default(),
            smooth_scroll_enabled: true,
            system_prompt: None,
            roles: default_agent_roles(),
            selected_roles,
            external_image_viewer: false,
            chat_subscriptions: Vec::new(),
            pending_metadata_persist_tasks: HashMap::new(),
            pending_async_persist_tasks: HashMap::new(),
        };
        store.preload_avatars(cx);
        if has_persistence {
            store.sync_registry_icons(cx);
            store.start_periodic_auto_update(cx);
        }
        store
    }

    #[allow(clippy::needless_pass_by_value)]
    fn save_setting(&mut self, key: String, value: String) {
        self.settings.insert(key.clone(), value.clone());
        if let Some(cb) = &self.on_save_setting {
            cb(&key, &value);
        }
    }

    fn save_agents(&mut self) {
        if self.on_save_setting.is_some()
            && let Ok(json) = serde_json::to_string(&self.installed_agents)
        {
            self.save_setting(ACP_INSTALLED_AGENTS_KEY.to_string(), json);
        }
    }

    fn save_registry(&mut self) {
        if self.on_save_setting.is_some()
            && let Ok(json) = serde_json::to_string(&RegistryCache {
                fetched_at: self.registry_fetched_at,
                agents: self.registry_agents.clone(),
            })
        {
            self.save_setting(ACP_REGISTRY_CACHE_KEY.to_string(), json);
        }
    }

    fn config_options_for(&self, agent_id: &str) -> BTreeMap<String, String> {
        let prefix = format!("config:{agent_id}:");
        self.settings
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix(&prefix)
                    .map(|option_id| (option_id.to_string(), value.clone()))
            })
            .collect()
    }

    pub fn sessions(&self) -> &[AgentSession] {
        &self.sessions
    }

    pub fn sessions_by_recent(&self) -> Vec<&AgentSession> {
        let mut list: Vec<&AgentSession> = self.sessions.iter().collect();
        list.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.activity_seq.cmp(&a.activity_seq))
                .then_with(|| b.id.cmp(&a.id))
        });
        list
    }

    fn bump_activity_seq(&mut self) -> u64 {
        self.next_activity_seq = self.next_activity_seq.wrapping_add(1);
        self.next_activity_seq
    }

    pub fn avatar_size(&self) -> f32 {
        self.saved_avatar_size()
            .unwrap_or(crate::avatar_settings::DEFAULT_AVATAR_SIZE)
            .clamp(
                crate::avatar_settings::MIN_AVATAR_SIZE,
                crate::avatar_settings::MAX_AVATAR_SIZE,
            )
    }

    pub fn set_avatar_size(&mut self, size: f32, cx: &mut Context<Self>) {
        if !size.is_finite() {
            return;
        }
        let clamped = size.round().clamp(
            crate::avatar_settings::MIN_AVATAR_SIZE,
            crate::avatar_settings::MAX_AVATAR_SIZE,
        );
        self.save_setting("chat:avatar_size".to_string(), format!("{clamped:.0}"));
        for sess in &self.sessions {
            sess.chat
                .update(cx, |chat, cx| chat.set_avatar_size(clamped, cx));
        }
        cx.notify();
    }

    pub fn theme(&self) -> &ChatTheme {
        &self.theme
    }

    pub fn dismiss_all_chat_popovers(&mut self, cx: &mut Context<Self>) {
        for sess in &self.sessions {
            sess.chat
                .update(cx, crate::chat_view::ChatView::dismiss_popovers);
        }
    }

    pub fn set_external_image_viewer(&mut self, external: bool, cx: &mut Context<Self>) {
        if self.external_image_viewer == external {
            return;
        }
        self.external_image_viewer = external;
        for sess in &self.sessions {
            sess.chat
                .update(cx, |chat, cx| chat.set_external_image_viewer(external, cx));
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn set_theme(&mut self, theme: ChatTheme, cx: &mut Context<Self>) {
        if self.theme == theme {
            return;
        }
        self.theme = theme.clone();
        for sess in &self.sessions {
            sess.chat
                .update(cx, |chat, cx| chat.set_theme(theme.clone(), cx));
        }
        cx.notify();
    }

    pub fn layout_widths(&self) -> ChatLayoutWidths {
        self.layout_widths
    }

    pub fn set_layout_widths(&mut self, widths: ChatLayoutWidths, cx: &mut Context<Self>) {
        let normalized = widths.clamped();
        if self.layout_widths == normalized {
            return;
        }
        self.layout_widths = normalized;
        for sess in &self.sessions {
            sess.chat
                .update(cx, |chat, cx| chat.set_layout_widths(normalized, cx));
        }
        cx.notify();
    }

    pub fn smooth_scroll_enabled(&self) -> bool {
        self.smooth_scroll_enabled
    }

    pub fn set_smooth_scroll_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.smooth_scroll_enabled == enabled {
            return;
        }
        self.smooth_scroll_enabled = enabled;
        for sess in &self.sessions {
            sess.chat
                .update(cx, |chat, cx| chat.set_smooth_scroll(enabled, cx));
        }
        cx.notify();
    }

    pub fn system_prompt(&self) -> Option<&AgentSystemPromptConfig> {
        self.system_prompt.as_ref()
    }

    pub fn set_system_prompt(
        &mut self,
        system_prompt: Option<AgentSystemPromptConfig>,
        cx: &mut Context<Self>,
    ) {
        if self.system_prompt == system_prompt {
            return;
        }
        self.system_prompt = system_prompt;
        cx.notify();
    }

    pub fn roles(&self) -> &[AgentRole] {
        &self.roles
    }

    pub fn role_by_id(&self, role_id: &str) -> Option<&AgentRole> {
        self.roles.iter().find(|r| r.id == role_id)
    }

    pub fn set_roles(&mut self, roles: Vec<AgentRole>, cx: &mut Context<Self>) {
        if self.roles == roles {
            return;
        }
        self.roles = roles;
        let stale_roots: Vec<String> = self
            .selected_roles
            .iter()
            .filter(|(_, role_id)| !self.roles.iter().any(|r| &r.id == *role_id))
            .map(|(root_id, _)| root_id.clone())
            .collect();
        for root_id in stale_roots {
            self.selected_roles.remove(&root_id);
            self.save_setting(format!("role:{root_id}"), String::new());
        }
        for sess in &mut self.sessions {
            if let Some(rid) = sess.role_id.as_deref()
                && let Some(role) = self.roles.iter().find(|r| r.id == rid)
            {
                sess.role_name = Some(SharedString::from(role.name.clone()));
            }
        }
        cx.notify();
    }

    pub fn selected_role_for(&self, root_id: &str) -> Option<&AgentRole> {
        let role_id = self.selected_roles.get(root_id)?;
        self.role_by_id(role_id)
    }

    pub fn select_role(&mut self, root_id: &str, role_id: Option<&str>, cx: &mut Context<Self>) {
        let next_id = role_id
            .and_then(|id| self.role_by_id(id))
            .map(|r| r.id.clone());
        let prev_id = self.selected_roles.get(root_id).cloned();
        if prev_id == next_id {
            return;
        }
        if let Some(ref id) = next_id {
            self.selected_roles.insert(root_id.to_string(), id.clone());
            self.save_setting(format!("role:{root_id}"), id.clone());
        } else {
            self.selected_roles.remove(root_id);
            self.save_setting(format!("role:{root_id}"), String::new());
        }
        cx.notify();
    }

    pub fn request_manage_roles(&mut self, cx: &mut Context<Self>) {
        cx.emit(ManageRolesRequested);
    }

    pub fn saved_sessions(&self) -> &[SavedAgentSession] {
        &self.saved_sessions
    }

    #[must_use]
    pub const fn saved_sessions_revision(&self) -> u64 {
        self.saved_sessions_revision
    }

    pub fn show_all_projects_sessions(&self) -> bool {
        self.show_all_projects_sessions
    }

    pub fn toggle_all_projects_sessions(&mut self, cx: &mut Context<Self>) {
        self.show_all_projects_sessions = !self.show_all_projects_sessions;
        self.reload_saved_sessions(cx);
    }

    fn tool_blob_loader(&self) -> Option<LoadToolBlobFn> {
        self.session_persistence
            .as_ref()
            .map(|cb| Arc::clone(&cb.load_tool_blob))
    }

    pub fn set_session_persistence(
        &mut self,
        callbacks: SessionPersistenceCallbacks,
        cx: &mut Context<Self>,
    ) {
        let loader = Some(Arc::clone(&callbacks.load_tool_blob));
        for sess in &self.sessions {
            let l = loader.clone();
            sess.chat
                .update(cx, |chat, cx| chat.set_tool_blob_loader(l, cx));
        }
        self.session_persistence = Some(callbacks);
        self.reload_saved_sessions(cx);
    }

    #[cfg(test)]
    pub(crate) fn push_installed_agent_for_test(&mut self, agent: InstalledAgent) {
        self.installed_agents.push(agent);
    }

    pub fn set_saved_session_by_id_loader(
        &mut self,
        loader: impl Fn(&str) -> Option<SavedAgentSession> + Send + Sync + 'static,
    ) {
        self.load_saved_session_by_id = Some(Arc::new(loader));
    }

    /// Registers a structured loader returning [`crate::model::PersistedChatSession`] with
    /// binary `Arc<gpui::Image>` attachments pre-hydrated from SQLite (no base64/JSON round-trip).
    pub fn set_session_payload_loader(
        &mut self,
        loader: impl Fn(&str) -> Option<crate::model::PersistedChatSession> + Send + Sync + 'static,
    ) {
        self.load_saved_session_payload = Some(Arc::new(loader));
    }

    pub fn set_remote_connector(&mut self, connector: Option<Arc<dyn RemoteAcpConnector>>) {
        self.remote_connector = connector;
    }

    pub fn set_remote_host_labels(
        &mut self,
        labels: BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        self.remote_host_labels = labels;
        for sess in &mut self.sessions {
            if let Some(ref hid) = sess.remote_host_id {
                sess.remote_host_label = self
                    .remote_host_labels
                    .get(hid)
                    .map(|l| SharedString::from(l.clone()));
            }
        }
        for (hid, list) in &mut self.remote_active_sessions {
            if let Some(label) = self.remote_host_labels.get(hid) {
                for item in list {
                    item.host_label.clone_from(label);
                }
            }
        }
        cx.notify();
    }

    pub fn remote_host_label(&self, host_id: &str) -> Option<&str> {
        self.remote_host_labels.get(host_id).map(String::as_str)
    }

    pub fn remote_context(&self) -> Option<&RemoteAgentContext> {
        self.remote_context.as_ref()
    }

    pub fn set_remote_active_sessions(
        &mut self,
        host_id: &str,
        sessions: Vec<RemoteActiveSessionInfo>,
        cx: &mut Context<Self>,
    ) {
        let changed = if sessions.is_empty() {
            self.remote_active_sessions.remove(host_id).is_some()
        } else {
            let same = self
                .remote_active_sessions
                .get(host_id)
                .is_some_and(|prev| prev == &sessions);
            if same {
                false
            } else {
                self.remote_active_sessions
                    .insert(host_id.to_string(), sessions);
                true
            }
        };
        if !changed {
            return;
        }
        let active_ids: BTreeSet<&str> = self
            .remote_active_sessions
            .values()
            .flatten()
            .map(|s| s.session_id.as_str())
            .collect();
        self.remote_saved_session_cache
            .retain(|id, _| active_ids.contains(id.as_str()));
        if let Some(loader) = &self.load_saved_session_by_id {
            let missing_ids: Vec<String> = active_ids
                .into_iter()
                .filter(|id| {
                    !self.saved_sessions.iter().any(|s| s.id == *id)
                        && !self.remote_saved_session_cache.contains_key(*id)
                })
                .map(str::to_string)
                .collect();
            for id in missing_ids {
                if let Some(mut saved) = loader(&id) {
                    saved.items_json = String::new();
                    self.remote_saved_session_cache.insert(id, saved);
                }
            }
        }
        cx.notify();
    }

    pub fn remote_active_sessions(&self) -> impl Iterator<Item = &RemoteActiveSessionInfo> {
        self.remote_active_sessions.values().flatten()
    }

    pub fn remote_active_session(&self, session_id: &str) -> Option<&RemoteActiveSessionInfo> {
        self.remote_active_sessions()
            .find(|s| s.session_id == session_id)
    }

    fn is_session_attached(&self, remote_session_id: &str, cx: &App) -> bool {
        self.sessions.iter().any(|s| {
            s.persistent_id.as_deref() == Some(remote_session_id)
                || s.chat.read(cx).model.session_id.0.as_ref() == remote_session_id
        })
    }

    pub fn detached_remote_active_sessions(&self, cx: &App) -> Vec<&RemoteActiveSessionInfo> {
        let mut out: Vec<&RemoteActiveSessionInfo> = self
            .remote_active_sessions()
            .filter(|info| !self.is_session_attached(&info.session_id, cx))
            .collect();
        out.sort_by(|a, b| {
            a.status
                .sort_rank()
                .cmp(&b.status.sort_rank())
                .then_with(|| a.host_id.cmp(&b.host_id))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        out
    }

    pub fn saved_session_meta(&self, session_id: &str) -> Option<&SavedAgentSession> {
        self.saved_sessions
            .iter()
            .find(|s| s.id == session_id)
            .or_else(|| self.remote_saved_session_cache.get(session_id))
    }

    fn match_installed_agent(
        &self,
        agent_id: &str,
        agent_name: Option<&str>,
    ) -> Option<InstalledAgent> {
        self.installed_agents
            .iter()
            .find(|a| a.id == agent_id)
            .or_else(|| {
                let root = crate::acp_profiles::root_agent_id(agent_id, None);
                self.installed_agents
                    .iter()
                    .find(|a| a.id == root || a.root_agent_id() == root)
            })
            .or_else(|| {
                agent_name.and_then(|name| self.installed_agents.iter().find(|a| a.name == name))
            })
            .cloned()
    }

    pub fn resolve_remote_agent_label_with_meta(
        &self,
        info: &RemoteActiveSessionInfo,
        saved_meta: Option<&SavedAgentSession>,
    ) -> (String, Option<String>) {
        if let Some(saved) = saved_meta {
            let profile = (!saved.profile.is_empty() && saved.profile != "Default")
                .then(|| saved.profile.clone());
            return (saved.agent_name.clone(), profile);
        }
        let matched = self.match_installed_agent(&info.agent_id, info.agent_name.as_deref());
        let name = info
            .agent_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| matched.as_ref().map(|a| a.name.clone()))
            .unwrap_or_else(|| info.agent_id.clone());
        let profile = matched.and_then(|a| {
            let label = a.profile_display_name();
            (!label.is_empty() && label != "Default").then_some(label)
        });
        (name, profile)
    }

    pub fn resolve_remote_agent_label(
        &self,
        info: &RemoteActiveSessionInfo,
    ) -> (String, Option<String>) {
        self.resolve_remote_agent_label_with_meta(info, self.saved_session_meta(&info.session_id))
    }

    pub fn request_remote_sessions_refresh(&mut self, cx: &mut Context<Self>) {
        cx.emit(RemoteSessionsRefreshRequested);
    }

    pub fn kill_remote_session(&mut self, host_id: &str, session_id: &str, cx: &mut Context<Self>) {
        let attached_ids: Vec<usize> = self
            .sessions
            .iter()
            .filter(|s| {
                s.persistent_id.as_deref() == Some(session_id)
                    || s.chat.read(cx).model.session_id.0.as_ref() == session_id
            })
            .map(|s| s.id)
            .collect();
        for id in &attached_ids {
            self.pending_metadata_persist_tasks.remove(id);
            let had_async = self.pending_async_persist_tasks.remove(id).is_some();
            if had_async
                || self
                    .sessions
                    .iter()
                    .any(|s| s.id == *id && Self::is_session_dirty(s, cx))
            {
                self.persist_session_by_id(*id, cx);
            }
            if let Some(session) = self.sessions.iter().find(|s| s.id == *id) {
                let chat = session.chat.clone();
                chat.update(cx, ChatView::shutdown);
            }
        }
        if !attached_ids.is_empty() {
            self.sessions.retain(|s| !attached_ids.contains(&s.id));
            self.chat_subscriptions
                .retain(|(sid, _)| !attached_ids.contains(sid));
        }

        if let Some(list) = self.remote_active_sessions.get_mut(host_id) {
            list.retain(|s| s.session_id != session_id);
            if list.is_empty() {
                self.remote_active_sessions.remove(host_id);
            }
        }
        self.remote_saved_session_cache.remove(session_id);
        cx.emit(RemoteSessionKillRequested {
            host_id: host_id.to_string(),
            session_id: session_id.to_string(),
        });
        cx.notify();
    }

    pub fn set_remote_project(
        &mut self,
        ctx: Option<RemoteAgentContext>,
        repo_name: String,
        cx: &mut Context<Self>,
    ) {
        let next_cwd = ctx.as_ref().map(|c| PathBuf::from(&c.storage_key));
        let cwd_changed = self.default_cwd != next_cwd || self.remote_context != ctx;
        self.remote_context = ctx;
        self.repo_name = repo_name;
        self.default_cwd.clone_from(&next_cwd);
        if self.remote_context.is_some() {
            self.worktrees.clear();
            self.work_in = next_cwd.map(WorkInTarget::Existing);
        }
        if cwd_changed {
            self.launch_project = None;
            self.reload_saved_sessions(cx);
        }
        cx.notify();
    }

    pub fn set_turn_diff_backend(
        &mut self,
        backend: Option<Arc<dyn TurnDiffBackend>>,
        cx: &mut Context<Self>,
    ) {
        let workspace_host_id = self.remote_context.as_ref().map(|c| c.host_id.as_str());
        for sess in &self.sessions {
            if sess.remote_host_id.as_deref() == workspace_host_id {
                let b = backend.clone();
                sess.chat
                    .update(cx, |chat, cx| chat.set_turn_diff_backend(b, cx));
            }
        }
        self.turn_diff_backend = backend;
        cx.notify();
    }

    pub fn set_turn_diff_backend_resolver(
        &mut self,
        resolver: impl Fn(Option<&RemoteAgentContext>) -> Option<Arc<dyn TurnDiffBackend>>
        + Send
        + Sync
        + 'static,
    ) {
        self.turn_diff_backend_resolver = Some(Arc::new(resolver));
    }

    fn resolve_turn_diff_backend(
        &self,
        remote_ctx: Option<&RemoteAgentContext>,
    ) -> Option<Arc<dyn TurnDiffBackend>> {
        if let Some(ref resolver) = self.turn_diff_backend_resolver {
            return resolver(remote_ctx);
        }
        self.turn_diff_backend.clone()
    }

    pub fn set_watched_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.watched_root == root {
            return;
        }
        for sess in &self.sessions {
            let r = root.clone();
            sess.chat
                .update(cx, |chat, cx| chat.set_watched_root(r, cx));
        }
        self.watched_root = root;
    }

    pub fn notify_working_tree_changed(&mut self, cx: &mut Context<Self>) {
        for sess in &self.sessions {
            let active = {
                let chat = sess.chat.read(cx);
                chat.model.is_streaming || chat.has_any_running_subagent()
            };
            if active {
                sess.chat.update(cx, ChatView::notify_working_tree_changed);
            }
        }
    }

    pub fn set_file_icon_providers(
        &mut self,
        renderer: Option<RenderFileIconFn>,
        painter: Option<aera_multibuffer::PaintFileIconFn>,
        cx: &mut Context<Self>,
    ) {
        for sess in &self.sessions {
            let r = renderer.clone();
            let p = painter.clone();
            sess.chat
                .update(cx, |chat, cx| chat.set_file_icon_providers(r, p, cx));
        }
        self.file_icon_renderer = renderer;
        self.file_icon_painter = painter;
        cx.notify();
    }

    pub(super) fn project_cwds(&self) -> Vec<String> {
        let mut cwds = Vec::new();
        if let Some(cwd) = self.default_cwd() {
            cwds.push(cwd.to_string_lossy().to_string());
        }
        for wt in self.worktrees() {
            let s = wt.path.to_string_lossy().to_string();
            if !cwds.contains(&s) {
                cwds.push(s);
            }
        }
        cwds
    }

    pub fn reload_saved_sessions(&mut self, cx: &mut Context<Self>) {
        if let Some(cb) = &self.session_persistence {
            let cwds = if self.show_all_projects_sessions {
                Vec::new()
            } else {
                self.project_cwds()
            };
            self.saved_sessions = (cb.load)(&cwds);
            self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn search_saved_session_snippets(&self, query_lower: &str) -> HashMap<String, String> {
        if query_lower.is_empty() {
            return HashMap::new();
        }
        let Some((search_fn, cwds)) = self.search_saved_session_snippets_job() else {
            return HashMap::new();
        };
        search_fn(&cwds, query_lower).into_iter().collect()
    }

    pub fn search_saved_session_snippets_job(
        &self,
    ) -> Option<(SearchSavedSessionSnippetsFn, Vec<String>)> {
        let cb = self.session_persistence.as_ref()?;
        let cwds = if self.show_all_projects_sessions {
            Vec::new()
        } else {
            self.project_cwds()
        };
        Some((Arc::clone(&cb.search_snippets), cwds))
    }

    pub fn delete_saved_session(&mut self, id: &str, cx: &mut Context<Self>) {
        let matching_running_ids: Vec<usize> = self
            .sessions
            .iter()
            .filter(|s| s.persistent_id.as_deref() == Some(id))
            .map(|s| s.id)
            .collect();
        for sid in &matching_running_ids {
            if let Some(session) = self.sessions.iter().find(|s| s.id == *sid) {
                let chat = session.chat.clone();
                chat.update(cx, ChatView::shutdown);
            }
        }
        if !matching_running_ids.is_empty() {
            for sid in &matching_running_ids {
                self.pending_metadata_persist_tasks.remove(sid);
                self.pending_async_persist_tasks.remove(sid);
            }
            self.sessions
                .retain(|s| !matching_running_ids.contains(&s.id));
            self.chat_subscriptions
                .retain(|(sid, _)| !matching_running_ids.contains(sid));
        }

        self.saved_sessions.retain(|s| s.id != id);
        self.custom_titles.remove(id);
        if let Some(cb) = &self.session_persistence {
            (cb.delete)(id);
        }
        self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);
        cx.notify();
    }

    pub fn custom_title_for(&self, session_id: &str) -> Option<&str> {
        self.custom_titles.get(session_id).map(String::as_str)
    }

    fn apply_persistent_rename(&mut self, persistent_id: &str, trimmed: &str) -> bool {
        self.custom_titles
            .insert(persistent_id.to_string(), trimmed.to_string());
        let mut updated_saved = false;
        for saved in &mut self.saved_sessions {
            if saved.id == persistent_id {
                saved.title = trimmed.to_string();
                saved.custom_title = Some(trimmed.to_string());
                updated_saved = true;
            }
        }
        if let Some(cached) = self.remote_saved_session_cache.get_mut(persistent_id) {
            cached.title = trimmed.to_string();
            cached.custom_title = Some(trimmed.to_string());
            updated_saved = true;
        }
        if let Some(cb) = &self.session_persistence {
            (cb.rename)(persistent_id, trimmed);
        }
        updated_saved
    }

    pub fn rename_session(
        &mut self,
        session_id: usize,
        new_title: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(ix) = self.sessions.iter().position(|s| s.id == session_id) else {
            return false;
        };
        let persistent_id = self.sessions[ix].persistent_id.clone();
        self.sessions[ix].custom_title = Some(trimmed.to_string());
        if let Some(pid) = persistent_id
            && self.apply_persistent_rename(&pid, trimmed)
        {
            self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);
        }
        cx.notify();
        true
    }

    pub fn rename_session_by_persistent_id(
        &mut self,
        persistent_id: &str,
        new_title: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return false;
        }
        for sess in &mut self.sessions {
            let matches_pid = sess.persistent_id.as_deref() == Some(persistent_id);
            let matches_chat_sid = sess.chat.read(cx).model.session_id.0.as_ref() == persistent_id;
            if matches_pid || matches_chat_sid {
                sess.custom_title = Some(trimmed.to_string());
            }
        }
        self.apply_persistent_rename(persistent_id, trimmed);
        self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);
        cx.notify();
        true
    }

    fn on_chat_updated(
        &mut self,
        session_id: usize,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.sessions.iter().position(|s| s.id == session_id) else {
            return;
        };

        let (
            is_streaming,
            has_running_subagents,
            is_connecting,
            is_auth_required,
            sid_mismatch,
            msg_count,
            prompt_count,
            tool_count,
            metadata_rev,
            chat_sid,
            chat_last_seq,
            draft_rev,
            has_draft,
        ) = {
            let view = chat.read(cx);
            let sess = &self.sessions[ix];
            let msg_count = view.model.non_loading_item_count();
            let prompt_count = if msg_count == sess.last_seen_msg_count {
                sess.last_seen_prompt_count
            } else {
                view.model
                    .items
                    .iter()
                    .filter(|item| item.author == AuthorRole::User && item.is_first_in_turn)
                    .count()
            };
            (
                view.model.is_streaming,
                view.has_any_running_subagent(),
                view.acp.is_connecting,
                view.acp.is_auth_required(),
                sess.has_mismatched_acp_session_id(view),
                msg_count,
                prompt_count,
                view.model.counts().1,
                view.model.metadata_revision,
                view.model.session_id.0.clone(),
                view.acp_last_seq(),
                view.draft_revision(cx),
                view.has_composer_draft(cx),
            )
        };

        if sid_mismatch {
            if msg_count == 0 {
                let old_draft_pid = {
                    let sess = &mut self.sessions[ix];
                    let old_pid = sess
                        .last_persisted_has_draft
                        .then(|| sess.persistent_id.clone())
                        .flatten();
                    let now = unix_now_secs();
                    let prefix: String = chat_sid.chars().take(8).collect();
                    sess.persistent_id = Some(chat_sid.to_string());
                    sess.short_id = SharedString::from(prefix);
                    sess.created_at = now;
                    sess.updated_at = now;
                    sess.last_seen_msg_count = 0;
                    sess.last_seen_prompt_count = 0;
                    sess.last_persisted_count = 0;
                    sess.last_persisted_tool_count = 0;
                    sess.last_persisted_revision = 0;
                    sess.last_persisted_seq = 0;
                    sess.last_persisted_draft_revision = (0, 0, 0);
                    sess.last_persisted_has_draft = false;
                    if chat_last_seq > sess.last_seq {
                        sess.last_seq = chat_last_seq;
                    }
                    old_pid
                };
                if let Some(old_pid) = old_draft_pid {
                    if let Some(cb) = &self.session_persistence {
                        (cb.delete)(&old_pid);
                    }
                    self.saved_sessions.retain(|s| s.id != old_pid);
                    self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);
                }
                if has_draft && !is_streaming {
                    self.schedule_metadata_persist(session_id, cx);
                }
                cx.notify();
            }
            // Never reassign an already-bound persistent_id or overwrite DB with another session's items.
            return;
        }

        let mut pid_assigned = false;
        let had_persisted_draft;
        {
            let sess = &mut self.sessions[ix];
            let needs_acp_sid = (sess.agent.is_some() || sess.remote_host_id.is_some())
                && !is_connecting
                && !is_auth_required;
            if sess.persistent_id.is_none() {
                if needs_acp_sid && !chat_sid.is_empty() {
                    sess.persistent_id = Some(chat_sid.to_string());
                    pid_assigned = true;
                } else {
                    #[cfg(debug_assertions)]
                    if sess.agent.is_none() && sess.remote_host_id.is_none() {
                        sess.persistent_id = Some(format!("mock-{}", sess.short_id));
                        pid_assigned = true;
                    }
                }
            }
            if chat_last_seq > sess.last_seq {
                sess.last_seq = chat_last_seq;
            }
            had_persisted_draft = sess.last_persisted_has_draft;
        }
        if msg_count == 0 && !has_draft && !had_persisted_draft {
            if pid_assigned {
                cx.notify();
            }
            return;
        }

        let mut activity_bumped = false;
        let (immediate_persist, metadata_only_persist) = {
            let next_seq = self.next_activity_seq.wrapping_add(1);
            let sess = &mut self.sessions[ix];
            // During a streaming turn, intermediate tool calls/thoughts/blocks must not float
            // the session to the top; bump activity only when a new user prompt starts or
            // when the turn finishes (`!is_streaming`).
            let should_bump_activity = if is_streaming {
                prompt_count > sess.last_seen_prompt_count
            } else {
                msg_count != sess.last_seen_msg_count || prompt_count != sess.last_seen_prompt_count
            };
            if should_bump_activity {
                if !is_streaming {
                    sess.last_seen_msg_count = msg_count;
                }
                sess.last_seen_prompt_count = prompt_count;
                sess.updated_at = unix_now_secs();
                sess.activity_seq = next_seq;
                activity_bumped = true;
            }
            if is_streaming {
                if sess.streaming_started_at.is_none() {
                    sess.streaming_started_at = Some(unix_now_secs());
                }
                if sess.has_unread_turn || sess.last_turn_outcome.is_some() {
                    sess.has_unread_turn = false;
                    sess.last_turn_outcome = None;
                    activity_bumped = true;
                }
            } else if sess.streaming_started_at.is_some() {
                sess.streaming_started_at = None;
            }
            let any_streaming = is_streaming || has_running_subagents;
            let first_save = msg_count > 0 && sess.last_persisted_count == 0;
            let structural_update = msg_count > 0
                && !any_streaming
                && (msg_count != sess.last_persisted_count
                    || tool_count != sess.last_persisted_tool_count
                    || chat_last_seq > sess.last_persisted_seq);
            let immediate = sess.persistent_id.is_some() && (first_save || structural_update);
            let draft_changed = draft_rev != sess.last_persisted_draft_revision
                && (msg_count > 0 || has_draft || sess.last_persisted_has_draft);
            let metadata_only = !immediate
                && sess.persistent_id.is_some()
                && !any_streaming
                && ((msg_count > 0 && metadata_rev != sess.last_persisted_revision)
                    || draft_changed);
            (immediate, metadata_only)
        };
        if activity_bumped || pid_assigned {
            if activity_bumped {
                self.next_activity_seq = self.next_activity_seq.wrapping_add(1);
            }
            cx.notify();
        }

        if immediate_persist {
            self.persist_session_by_id_async(session_id, cx);
        } else if metadata_only_persist {
            self.schedule_metadata_persist(session_id, cx);
        }
    }

    fn schedule_metadata_persist(&mut self, session_id: usize, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(METADATA_PERSIST_DEBOUNCE)
                .await;
            let _ = this.update(cx, |store, cx| {
                store.pending_metadata_persist_tasks.remove(&session_id);
                let should_persist = store
                    .sessions
                    .iter()
                    .find(|s| s.id == session_id)
                    .is_some_and(|sess| {
                        !sess.chat.read(cx).model.is_streaming && Self::is_session_dirty(sess, cx)
                    });
                if should_persist {
                    store.persist_session_by_id_async(session_id, cx);
                    cx.notify();
                }
            });
        });
        self.pending_metadata_persist_tasks.insert(session_id, task);
    }

    /// Captures a lightweight persistence snapshot on the UI thread and runs diff compaction,
    /// JSON serialization, and SHA-256 hashing for completed tools on the background executor
    /// so opening/replaying large sessions never stalls the UI thread.
    pub fn persist_session_by_id_async(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(prepared) = self.prepare_session_save(id, false, false, cx) else {
            return;
        };
        let Some(mut session) = prepared.session else {
            return;
        };
        let Some(save_cb) = self
            .session_persistence
            .as_ref()
            .map(|cb| Arc::clone(&cb.save))
        else {
            return;
        };
        let record = prepared.record;
        let mut prepared_tool_blobs = prepared.prepared_tool_blobs;
        let prepared_blobs_gen = prepared.prepared_blobs_gen;
        let skip_turn_id = prepared.skip_turn_id;
        let sub_skip_turns = prepared.sub_skip_turns;
        let task = cx.spawn(async move |this, cx| {
            let (session, mut compacted) = cx
                .background_executor()
                .spawn(async move {
                    let compacted = crate::model::compact_persisted_session_tool_blobs(
                        &mut session,
                        skip_turn_id,
                        &sub_skip_turns,
                    );
                    (session, compacted)
                })
                .await;
            prepared_tool_blobs.append(&mut compacted.tool_blobs);
            (save_cb)(SessionSavePayload {
                meta: record,
                session,
                tool_blobs: prepared_tool_blobs,
            });
            let _ = this.update(cx, |store, cx| {
                store.pending_async_persist_tasks.remove(&id);
                if let Some(sess) = store.sessions.iter().find(|s| s.id == id) {
                    sess.chat.update(cx, |view, cx| {
                        if view.tool_blobs.pending_prepared_gen == prepared_blobs_gen {
                            view.tool_blobs.pending_prepared.clear();
                        }
                        view.apply_prepared_tool_hashes_with_subagents(
                            &compacted.root_hashes,
                            &compacted.subagent_hashes,
                            cx,
                        );
                        let live_skip_turn = view.model.active_streaming_turn_id();
                        view.offload_collapsed_tools_and_images_with_subagents(live_skip_turn, cx);
                    });
                }
            });
        });
        self.pending_async_persist_tasks.insert(id, task);
    }

    pub fn persist_session_by_id(&mut self, id: usize, cx: &mut Context<Self>) {
        self.pending_async_persist_tasks.remove(&id);
        let Some(prepared) = self.prepare_session_save(id, true, false, cx) else {
            return;
        };
        if let (Some(cb), Some(session)) = (&self.session_persistence, prepared.session) {
            (cb.save)(SessionSavePayload {
                meta: prepared.record,
                session,
                tool_blobs: prepared.prepared_tool_blobs,
            });
            let prepared_blobs_gen = prepared.prepared_blobs_gen;
            prepared.chat_entity.update(cx, |view, cx| {
                if view.tool_blobs.pending_prepared_gen == prepared_blobs_gen {
                    view.tool_blobs.pending_prepared.clear();
                }
                view.offload_collapsed_tools_and_images_with_subagents(prepared.skip_turn_id, cx);
            });
        }
    }

    fn prepare_session_save(
        &mut self,
        id: usize,
        sync_compact_tools: bool,
        force_include_session: bool,
        cx: &mut Context<Self>,
    ) -> Option<PreparedSessionSave> {
        self.pending_metadata_persist_tasks.remove(&id);
        let ix = self.sessions.iter().position(|s| s.id == id)?;
        let sess = &self.sessions[ix];
        let persistent_id = sess.persistent_id.clone()?;

        let has_db = self.session_persistence.is_some();
        let chat_entity = sess.chat.clone();
        let title = sess.title(cx).to_string();
        let agent_name_str = sess.agent_name.to_string();
        let profile_str = sess.profile.to_string();
        let cwd_str = sess.cwd.to_string_lossy().to_string();
        let created_at = sess.created_at;
        let prev_updated_at = sess.updated_at;
        let prev_last_seq = sess.last_seq;
        let prev_persisted_count = sess.last_persisted_count;
        let prev_persisted_tool_count = sess.last_persisted_tool_count;
        let prev_persisted_revision = sess.last_persisted_revision;
        let prev_persisted_seq = sess.last_persisted_seq;
        let prev_persisted_has_draft = sess.last_persisted_has_draft;
        let remote_host_id = sess.remote_host_id.clone();
        let role_id = sess.role_id.clone();
        let role_name = sess.role_name.as_ref().map(ToString::to_string);
        let custom_title = sess.custom_title.clone();

        let (
            mismatch,
            message_count,
            tool_count,
            prompt_count,
            persisted_session,
            prepared_tool_blobs,
            prepared_blobs_gen,
            agent_id,
            metadata_rev,
            chat_last_seq,
            draft_rev,
            has_draft,
            skip_turn_id,
            sub_skip_turns,
            subagent_summaries,
        ) = chat_entity.update(cx, |view, cx| {
            if self.sessions[ix].has_mismatched_acp_session_id(view) {
                return (
                    true,
                    0,
                    0,
                    0,
                    None,
                    Vec::new(),
                    0,
                    String::new(),
                    0,
                    0,
                    (0, 0, 0),
                    false,
                    None,
                    HashMap::new(),
                    Vec::new(),
                );
            }
            let message_count = view
                .model
                .items
                .iter()
                .filter(|item| !item.is_loading())
                .count();
            let draft_rev = view.draft_revision(cx);
            let has_draft = view.has_composer_draft(cx);
            if message_count == 0 && !has_draft {
                return (
                    false,
                    0,
                    0,
                    0,
                    None,
                    Vec::new(),
                    0,
                    String::new(),
                    0,
                    0,
                    draft_rev,
                    false,
                    None,
                    HashMap::new(),
                    Vec::new(),
                );
            }
            let skip_turn = view.model.active_streaming_turn_id();
            let sub_skip = if sync_compact_tools {
                HashMap::new()
            } else {
                view.subagent_active_streaming_turns(cx)
            };
            let prepared_blobs_gen = view.tool_blobs.pending_prepared_gen;
            let prepared_blobs = if has_db {
                // Clone instead of taking eagerly so cancelling/replacing an in-flight async
                // persist task never drops prepared blobs before they are written to SQLite.
                let mut blobs = view.tool_blobs.pending_prepared.clone();
                if sync_compact_tools {
                    blobs.extend(
                        view.prepare_completed_tools_for_persistence_with_subagents(skip_turn, cx),
                    );
                }
                blobs
            } else {
                Vec::new()
            };
            let prompt_count = view
                .model
                .items
                .iter()
                .filter(|item| item.author == AuthorRole::User && item.is_first_in_turn)
                .count();
            let persisted_session =
                (has_db || force_include_session).then(|| view.to_persisted_session(cx));
            let subagent_summaries = view.subagent_summaries();
            (
                false,
                message_count,
                view.model.counts().1,
                prompt_count,
                persisted_session,
                prepared_blobs,
                prepared_blobs_gen,
                view.avatars.agent_id.clone(),
                view.model.metadata_revision,
                view.acp_last_seq(),
                draft_rev,
                has_draft,
                skip_turn,
                sub_skip,
                subagent_summaries,
            )
        });
        if mismatch {
            return None;
        }
        if message_count == 0 && !has_draft {
            self.pending_async_persist_tasks.remove(&id);
            self.sessions[ix].last_persisted_draft_revision = draft_rev;
            if prev_persisted_has_draft {
                self.sessions[ix].last_persisted_has_draft = false;
                if let Some(cb) = &self.session_persistence {
                    (cb.delete)(&persistent_id);
                }
                self.saved_sessions.retain(|s| s.id != persistent_id);
                self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);
            }
            return None;
        }

        let first_save = prev_persisted_count == 0 && !prev_persisted_has_draft;
        let has_changes = first_save
            || message_count != prev_persisted_count
            || tool_count != prev_persisted_tool_count
            || metadata_rev != prev_persisted_revision
            || chat_last_seq > prev_persisted_seq;
        let updated_at = if has_changes {
            unix_now_secs()
        } else {
            prev_updated_at
        };

        let last_seq = prev_last_seq.max(chat_last_seq);
        let record = SavedAgentSession {
            id: persistent_id,
            agent_id,
            agent_name: agent_name_str,
            profile: profile_str,
            cwd: cwd_str,
            title,
            message_count,
            prompt_count,
            items_json: String::new(),
            created_at,
            updated_at,
            remote_host_id,
            last_seq,
            role_id,
            role_name,
            custom_title,
            subagents: subagent_summaries,
        };

        self.sessions[ix].updated_at = updated_at;
        self.sessions[ix].last_persisted_count = message_count;
        self.sessions[ix].last_persisted_tool_count = tool_count;
        self.sessions[ix].last_persisted_revision = metadata_rev;
        self.sessions[ix].last_persisted_seq = last_seq;
        self.sessions[ix].last_persisted_draft_revision = draft_rev;
        self.sessions[ix].last_persisted_has_draft = has_draft;
        self.saved_sessions_revision = self.saved_sessions_revision.wrapping_add(1);

        let project_cwds = self.project_cwds();
        if self.show_all_projects_sessions
            || project_cwds.is_empty()
            || project_cwds.iter().any(|c| c == &record.cwd)
        {
            self.saved_sessions.retain(|s| s.id != record.id);
            let insert_ix = self
                .saved_sessions
                .iter()
                .position(|s| s.updated_at <= record.updated_at)
                .unwrap_or(self.saved_sessions.len());
            self.saved_sessions.insert(insert_ix, record.clone());
        }

        Some(PreparedSessionSave {
            chat_entity,
            record,
            session: persisted_session,
            prepared_tool_blobs,
            prepared_blobs_gen,
            skip_turn_id,
            sub_skip_turns,
        })
    }

    fn is_session_dirty(sess: &AgentSession, cx: &Context<Self>) -> bool {
        if sess.persistent_id.is_none() {
            return false;
        }
        let view = sess.chat.read(cx);
        if sess.has_mismatched_acp_session_id(view) {
            return false;
        }
        let model = &view.model;
        let count = model.items.iter().filter(|item| !item.is_loading()).count();
        let draft_rev = view.draft_revision(cx);
        let has_draft = view.has_composer_draft(cx);
        if count > 0 {
            count != sess.last_persisted_count
                || model.counts().1 != sess.last_persisted_tool_count
                || model.metadata_revision != sess.last_persisted_revision
                || view.acp_last_seq() > sess.last_persisted_seq
                || draft_rev != sess.last_persisted_draft_revision
        } else {
            (has_draft || sess.last_persisted_has_draft)
                && draft_rev != sess.last_persisted_draft_revision
        }
    }

    pub fn persist_pending_sessions(&mut self, cx: &mut Context<Self>) {
        let dirty_ids: Vec<usize> = self
            .sessions
            .iter()
            .filter(|s| {
                Self::is_session_dirty(s, cx)
                    || self.pending_async_persist_tasks.contains_key(&s.id)
            })
            .map(|s| s.id)
            .collect();
        for id in dirty_ids {
            self.persist_session_by_id(id, cx);
        }
    }

    pub fn set_project_worktrees(
        &mut self,
        repo_name: String,
        default_cwd: Option<PathBuf>,
        worktrees: Vec<WorktreeOption>,
        cx: &mut Context<Self>,
    ) {
        let cwd_changed = self.default_cwd != default_cwd;
        let work_in_needs_update = match &self.work_in {
            Some(WorkInTarget::Existing(p)) => {
                !worktrees.iter().any(|w| &w.path == p)
                    && default_cwd.as_deref() != Some(p.as_path())
            }
            None => default_cwd.is_some(),
            Some(WorkInTarget::NewWorktree) => false,
        };
        if !cwd_changed
            && !work_in_needs_update
            && self.repo_name == repo_name
            && self.worktrees == worktrees
        {
            return;
        }
        self.repo_name = repo_name;
        self.default_cwd.clone_from(&default_cwd);
        self.worktrees = worktrees;
        if work_in_needs_update {
            self.work_in = default_cwd.map(WorkInTarget::Existing);
        }
        if cwd_changed {
            self.launch_project = None;
        }
        if cwd_changed && self.launch_project.is_none() {
            self.reload_saved_sessions(cx);
        }
        cx.notify();
    }

    pub fn set_launch_project(
        &mut self,
        key: String,
        repo_name: String,
        default_cwd: Option<PathBuf>,
        worktrees: Vec<WorktreeOption>,
        remote_context: Option<RemoteAgentContext>,
        cx: &mut Context<Self>,
    ) {
        let work_in = default_cwd.clone().map(WorkInTarget::Existing);
        let next = LaunchProjectState {
            key,
            repo_name,
            default_cwd,
            worktrees,
            work_in,
            remote_context,
        };
        if self.launch_project.as_ref() == Some(&next) {
            return;
        }
        self.launch_project = Some(next);
        self.reload_saved_sessions(cx);
        cx.notify();
    }

    pub fn update_launch_project_worktrees(
        &mut self,
        key: &str,
        repo_name: String,
        default_cwd: Option<PathBuf>,
        worktrees: Vec<WorktreeOption>,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut lp) = self.launch_project else {
            return;
        };
        if lp.key != key {
            return;
        }
        let cwd_changed = lp.default_cwd != default_cwd;
        let work_in_needs_update = match &lp.work_in {
            Some(WorkInTarget::Existing(p)) => {
                !worktrees.iter().any(|w| &w.path == p)
                    && default_cwd.as_deref() != Some(p.as_path())
            }
            None => default_cwd.is_some(),
            Some(WorkInTarget::NewWorktree) => false,
        };
        if !cwd_changed
            && !work_in_needs_update
            && lp.repo_name == repo_name
            && lp.worktrees == worktrees
        {
            return;
        }
        lp.repo_name = repo_name;
        lp.default_cwd.clone_from(&default_cwd);
        lp.worktrees = worktrees;
        if work_in_needs_update {
            lp.work_in = default_cwd.map(WorkInTarget::Existing);
        }
        if cwd_changed {
            self.reload_saved_sessions(cx);
        }
        cx.notify();
    }

    pub fn clear_launch_project(&mut self, cx: &mut Context<Self>) {
        if self.launch_project.take().is_some() {
            self.reload_saved_sessions(cx);
            cx.notify();
        }
    }

    pub fn workspace_repo_name(&self) -> &str {
        &self.repo_name
    }

    pub fn workspace_default_cwd(&self) -> Option<&Path> {
        self.default_cwd.as_deref()
    }

    pub fn workspace_worktrees(&self) -> &[WorktreeOption] {
        &self.worktrees
    }

    pub fn workspace_work_in_target(&self) -> Option<&WorkInTarget> {
        self.work_in.as_ref()
    }

    pub fn set_worktree_creator(
        &mut self,
        cb: impl Fn(&Path) -> Result<WorktreeOption, String> + Send + Sync + 'static,
    ) {
        self.on_create_worktree = Some(Arc::new(cb));
    }

    pub fn set_work_in(&mut self, target: Option<WorkInTarget>, cx: &mut Context<Self>) {
        if let Some(ref mut lp) = self.launch_project {
            lp.work_in = target;
        } else {
            self.work_in = target;
        }
        cx.notify();
    }

    pub fn work_in_target(&self) -> Option<&WorkInTarget> {
        self.launch_project
            .as_ref()
            .map_or(self.work_in.as_ref(), |lp| lp.work_in.as_ref())
    }

    pub fn worktrees(&self) -> &[WorktreeOption] {
        self.launch_project
            .as_ref()
            .map_or(self.worktrees.as_slice(), |lp| lp.worktrees.as_slice())
    }

    /// Configures the project picker shown on agent cards.
    pub fn set_recent_projects(
        &mut self,
        active_key: Option<String>,
        projects: Vec<ProjectOption>,
        cx: &mut Context<Self>,
    ) {
        if self.project_picker_enabled
            && self.active_project_key == active_key
            && self.recent_projects == projects
        {
            return;
        }
        self.project_picker_enabled = true;
        self.active_project_key = active_key;
        self.recent_projects = projects;
        cx.notify();
    }

    pub fn project_picker_enabled(&self) -> bool {
        self.project_picker_enabled
            || !self.recent_projects.is_empty()
            || self.default_cwd().is_some()
            || !self.repo_name().is_empty()
    }

    pub fn active_project_key(&self) -> Option<&str> {
        self.launch_project
            .as_ref()
            .map(|lp| lp.key.as_str())
            .or(self.active_project_key.as_deref())
    }

    pub fn recent_projects(&self) -> &[ProjectOption] {
        &self.recent_projects
    }

    pub fn project_label(&self) -> Cow<'_, str> {
        if let Some(key) = self.active_project_key()
            && let Some(project) = self.recent_projects.iter().find(|p| p.key == key)
        {
            return Cow::Borrowed(project.name.as_str());
        }
        if !self.repo_name().is_empty() {
            return Cow::Borrowed(self.repo_name());
        }
        if let Some(cwd) = self.default_cwd()
            && let Some(name) = cwd.file_name().map(|n| n.to_string_lossy())
            && !name.is_empty()
        {
            return name;
        }
        Cow::Borrowed("Open Project")
    }

    pub fn request_select_project(&mut self, key: String, cx: &mut Context<Self>) {
        cx.emit(ProjectSelectionRequested::Select(key));
    }

    pub fn request_browse_local_project(&mut self, cx: &mut Context<Self>) {
        cx.emit(ProjectSelectionRequested::BrowseLocal);
    }

    pub(super) fn session_location_label(&self, session: &AgentSession) -> Option<String> {
        let folder = session
            .cwd
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())?;
        if let Some(wt) = self
            .worktrees
            .iter()
            .find(|w| w.path == session.cwd && !w.is_main)
        {
            if wt.branch == folder {
                Some(format!("⎇ {folder}"))
            } else {
                Some(format!("{folder} ({})", wt.branch))
            }
        } else {
            Some(folder.to_string())
        }
    }

    pub fn repo_name(&self) -> &str {
        self.launch_project
            .as_ref()
            .map_or(self.repo_name.as_str(), |lp| lp.repo_name.as_str())
    }

    pub fn default_cwd(&self) -> Option<&Path> {
        self.launch_project
            .as_ref()
            .map_or(self.default_cwd.as_deref(), |lp| lp.default_cwd.as_deref())
    }

    pub fn active_remote_context(&self) -> Option<&RemoteAgentContext> {
        self.launch_project
            .as_ref()
            .map_or(self.remote_context.as_ref(), |lp| {
                lp.remote_context.as_ref()
            })
    }

    pub fn work_in_label(&self) -> Cow<'_, str> {
        let worktrees = self.worktrees();
        let repo_name = self.repo_name();
        match self.work_in_target() {
            Some(WorkInTarget::NewWorktree) => Cow::Borrowed("New worktree"),
            Some(WorkInTarget::Existing(p)) => worktrees
                .iter()
                .find(|w| w.path == *p)
                .map(|w| Cow::Borrowed(w.branch.as_str()))
                .or_else(|| {
                    p.file_name()
                        .map(|n| n.to_string_lossy())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(Cow::Borrowed("HEAD")),
            None => worktrees.first().map_or(
                if repo_name.is_empty() {
                    Cow::Borrowed("current")
                } else {
                    Cow::Borrowed(repo_name)
                },
                |w| Cow::Borrowed(w.branch.as_str()),
            ),
        }
    }

    pub fn resolve_launch_cwd(&mut self, cx: &mut Context<Self>) -> PathBuf {
        let fallback = self.default_cwd().map_or_else(
            || std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            Path::to_path_buf,
        );
        match self.work_in_target().cloned() {
            Some(WorkInTarget::NewWorktree) => {
                let base = self
                    .worktrees()
                    .iter()
                    .find(|w| w.is_main)
                    .map_or_else(|| fallback.clone(), |w| w.path.clone());
                if let Some(ref creator) = self.on_create_worktree
                    && let Ok(created) = creator(&base)
                {
                    let path = created.path.clone();
                    if let Some(ref mut lp) = self.launch_project {
                        lp.worktrees.push(created);
                        lp.work_in = Some(WorkInTarget::Existing(path.clone()));
                    } else {
                        self.worktrees.push(created);
                        self.work_in = Some(WorkInTarget::Existing(path.clone()));
                    }
                    cx.notify();
                    return path;
                }
                fallback
            }
            Some(WorkInTarget::Existing(p))
                if self.active_remote_context().is_some() || p.is_dir() =>
            {
                p
            }
            _ => fallback,
        }
    }

    pub fn get(&self, id: usize) -> Option<&AgentSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub fn installed_agents(&self) -> &[InstalledAgent] {
        &self.installed_agents
    }

    pub fn agent_groups(&self) -> Vec<AgentGroup> {
        let mut order: Vec<String> = Vec::new();
        let mut by_root: BTreeMap<String, Vec<InstalledAgent>> = BTreeMap::new();
        for agent in &self.installed_agents {
            let root = agent.root_agent_id();
            if !by_root.contains_key(&root) {
                order.push(root.clone());
            }
            by_root.entry(root).or_default().push(agent.clone());
        }

        order
            .into_iter()
            .filter_map(|root_id| {
                let profiles = by_root.remove(&root_id)?;
                let base = profiles
                    .iter()
                    .find(|a| a.is_default_profile())
                    .cloned()
                    .unwrap_or_else(|| profiles[0].clone());
                let selected = self
                    .selected_profiles
                    .get(&root_id)
                    .and_then(|sel_id| profiles.iter().find(|a| &a.id == sel_id))
                    .cloned()
                    .unwrap_or_else(|| base.clone());
                Some(AgentGroup {
                    root_id,
                    base,
                    profiles,
                    selected,
                })
            })
            .collect()
    }

    pub fn select_profile(&mut self, root_id: &str, agent_id: &str, cx: &mut Context<Self>) {
        self.selected_profiles
            .insert(root_id.to_string(), agent_id.to_string());
        self.save_setting(format!("profile:{root_id}"), agent_id.to_string());
        cx.notify();
    }

    pub fn rename_profile(&mut self, agent_id: &str, new_name: &str, cx: &mut Context<Self>) {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(target) = self.installed_agents.iter_mut().find(|a| a.id == agent_id) {
            target.profile = Some(trimmed.to_string());
            self.save_agents();
            cx.notify();
        }
    }

    pub fn registry_agents(&self) -> &[ACPRegistryAgentEntry] {
        &self.registry_agents
    }

    #[cfg(test)]
    pub(super) fn set_registry_agents_for_test(&mut self, agents: Vec<ACPRegistryAgentEntry>) {
        self.registry_agents = agents;
    }

    pub fn registry_icon_path(&self, agent_id: &str) -> Option<SharedString> {
        self.registry_icon_paths.get(agent_id).cloned()
    }

    fn sync_registry_icons(&mut self, cx: &mut Context<Self>) {
        if self.registry_agents.is_empty() {
            return;
        }
        let agents = self.registry_agents.clone();
        let icons_dir = default_registry_icons_dir();
        cx.spawn(async move |this, cx| {
            let Ok(paths) =
                run_on_tokio(async move { download_registry_icons(&agents, &icons_dir).await })
                    .await
            else {
                return;
            };
            let _ = this.update(cx, |store, cx| {
                for (id, path) in paths {
                    store
                        .registry_icon_paths
                        .insert(id, SharedString::from(path.to_string_lossy().into_owned()));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn is_installed(&self, agent_id: &str) -> bool {
        self.installed_agents.iter().any(|a| a.id == agent_id)
    }

    fn available_avatar_profiles(&self) -> Vec<(String, String)> {
        let mut profiles = Vec::with_capacity(self.installed_agents.len() + 2);
        profiles.push((
            crate::avatar_settings::ALL_AGENTS_AVATAR_ID.to_string(),
            crate::avatar_settings::ALL_AGENTS_AVATAR_LABEL.to_string(),
        ));
        for a in &self.installed_agents {
            let label = if a.is_default_profile() {
                a.name.clone()
            } else {
                format!("{} ({})", a.name, a.profile_display_name())
            };
            profiles.push((a.id.clone(), label));
        }
        #[cfg(debug_assertions)]
        profiles.push(("mock".to_string(), "Mock Agent".to_string()));
        profiles
    }

    fn saved_user_avatar_path(&self) -> Option<PathBuf> {
        self.settings
            .get("avatar:user:path")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    fn build_saved_agent_avatar_paths(
        settings: &BTreeMap<String, String>,
    ) -> BTreeMap<String, PathBuf> {
        settings
            .iter()
            .filter_map(|(k, v)| {
                let agent_id = k.strip_prefix("avatar:agent:")?.strip_suffix(":path")?;
                if v.is_empty() {
                    None
                } else {
                    Some((agent_id.to_string(), PathBuf::from(v)))
                }
            })
            .collect()
    }

    fn agent_avatar_pair(&self, agent_id: &str) -> Option<(Arc<Image>, Arc<Vec<u8>>)> {
        let pair = if agent_id == crate::avatar_settings::ALL_AGENTS_AVATAR_ID {
            self.agent_avatars
                .get(crate::avatar_settings::ALL_AGENTS_AVATAR_ID)
        } else {
            self.agent_avatars.get(agent_id).or_else(|| {
                self.agent_avatars
                    .get(crate::avatar_settings::ALL_AGENTS_AVATAR_ID)
            })
        };
        pair.map(|(img, bytes)| (Arc::clone(img), Arc::clone(bytes)))
    }

    /// Returns the cached custom avatar image for `agent_id` (falling back to the `All Agents`
    /// avatar when no per-profile override is set).
    pub fn agent_avatar(&self, agent_id: &str) -> Option<Arc<Image>> {
        self.agent_avatar_pair(agent_id).map(|(img, _)| img)
    }

    fn clear_per_agent_avatar_overrides(&mut self) {
        let keys_to_clear: Vec<String> = self
            .settings
            .iter()
            .filter_map(|(k, v)| {
                let agent_id = k.strip_prefix("avatar:agent:")?.strip_suffix(":path")?;
                if agent_id != crate::avatar_settings::ALL_AGENTS_AVATAR_ID && !v.is_empty() {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        for key in keys_to_clear {
            self.save_setting(key, String::new());
        }
    }

    fn preload_avatars(&self, cx: &mut Context<Self>) {
        let user_path = self.saved_user_avatar_path();
        let paths = Arc::clone(&self.saved_agent_paths);
        if user_path.is_none() && paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let (loaded_user, loaded_agents) = cx
                .background_executor()
                .spawn(async move {
                    let user = user_path.as_deref().and_then(|p| {
                        crate::avatar_settings::load_avatar_pair(p)
                            .map(|pair| (p.to_path_buf(), pair))
                    });
                    let agents: Vec<(String, PathBuf, (Arc<Image>, Arc<Vec<u8>>))> = paths
                        .iter()
                        .filter_map(|(agent_id, path)| {
                            let pair = crate::avatar_settings::load_avatar_pair(path)?;
                            Some((agent_id.clone(), path.clone(), pair))
                        })
                        .collect();
                    (user, agents)
                })
                .await;
            if loaded_user.is_none() && loaded_agents.is_empty() {
                return;
            }
            let _ = this.update(cx, |store, cx| {
                let mut changed = false;
                if let Some((expected_user, pair)) = loaded_user
                    && store.user_avatar.is_none()
                    && store.saved_user_avatar_path().as_deref() == Some(expected_user.as_path())
                {
                    store.user_avatar = Some(pair.clone());
                    for sess in &store.sessions {
                        sess.chat.update(cx, |chat, cx| {
                            if chat.avatars.user_avatar.is_none() {
                                chat.apply_custom_user_avatar(
                                    Arc::clone(&pair.0),
                                    Arc::clone(&pair.1),
                                    cx,
                                );
                            }
                        });
                    }
                    changed = true;
                }
                for (agent_id, expected_path, pair) in loaded_agents {
                    let key = format!("avatar:agent:{agent_id}:path");
                    if store.settings.get(&key).map(Path::new) == Some(expected_path.as_path()) {
                        store.agent_avatars.entry(agent_id).or_insert_with(|| {
                            changed = true;
                            pair
                        });
                    }
                }
                if changed {
                    for sess in &store.sessions {
                        sess.chat.update(cx, |chat, cx| {
                            if chat.avatars.agent_avatar.is_none()
                                && let Some((img, bytes)) =
                                    store.agent_avatar_pair(&chat.avatars.agent_id)
                            {
                                chat.apply_custom_agent_avatar(img, bytes, cx);
                            }
                        });
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn saved_avatar_size(&self) -> Option<f32> {
        self.settings
            .get("chat:avatar_size")
            .and_then(|v| v.parse::<f32>().ok())
    }

    fn handle_chat_option_selected(&mut self, default_agent_id: &str, ev: &ConfigOptionSelected) {
        self.save_setting(
            format!("config:{default_agent_id}:{}", ev.option_id),
            ev.value.clone(),
        );
    }

    fn handle_avatar_settings_changed(
        &mut self,
        ev: &AvatarSettingsChanged,
        cx: &mut Context<Self>,
    ) {
        match ev {
            AvatarSettingsChanged::Size(size) => {
                self.save_setting("chat:avatar_size".to_string(), format!("{}", *size as u32));
                for sess in &self.sessions {
                    sess.chat
                        .update(cx, |chat, cx| chat.set_avatar_size(*size, cx));
                }
                cx.notify();
            }
            AvatarSettingsChanged::UserPath(path) => {
                self.save_setting("avatar:user:path".to_string(), path.clone());
                if path.is_empty() {
                    self.user_avatar = None;
                    for sess in &self.sessions {
                        sess.chat.update(cx, ChatView::reset_user_avatar);
                    }
                } else {
                    let read_path = PathBuf::from(path);
                    cx.spawn(async move |this, cx| {
                        let expected = read_path.clone();
                        let loaded = cx
                            .background_executor()
                            .spawn(
                                async move { crate::avatar_settings::load_avatar_pair(&read_path) },
                            )
                            .await;
                        let _ = this.update(cx, |store, cx| {
                            if store.saved_user_avatar_path().as_deref() != Some(expected.as_path())
                            {
                                return;
                            }
                            if let Some((img, shared_bytes)) = loaded {
                                store.user_avatar =
                                    Some((Arc::clone(&img), Arc::clone(&shared_bytes)));
                                for sess in &store.sessions {
                                    sess.chat.update(cx, |chat, cx| {
                                        chat.apply_custom_user_avatar(
                                            Arc::clone(&img),
                                            Arc::clone(&shared_bytes),
                                            cx,
                                        );
                                    });
                                }
                            } else {
                                store.user_avatar = None;
                                for sess in &store.sessions {
                                    sess.chat.update(cx, ChatView::reset_user_avatar);
                                }
                            }
                        });
                    })
                    .detach();
                }
            }
            AvatarSettingsChanged::AgentPath { agent_id, path } => {
                let is_all = agent_id == crate::avatar_settings::ALL_AGENTS_AVATAR_ID;
                self.save_setting(format!("avatar:agent:{agent_id}:path"), path.clone());
                if is_all {
                    self.clear_per_agent_avatar_overrides();
                }
                self.saved_agent_paths =
                    Arc::new(Self::build_saved_agent_avatar_paths(&self.settings));
                let new_paths = Arc::clone(&self.saved_agent_paths);
                if path.is_empty() {
                    if is_all {
                        self.agent_avatars.clear();
                        for sess in &self.sessions {
                            let paths = Arc::clone(&new_paths);
                            sess.chat.update(cx, |chat, cx| {
                                chat.avatars.saved_agent_paths = paths;
                                chat.reset_agent_avatar(cx);
                            });
                        }
                    } else {
                        self.agent_avatars.remove(agent_id);
                        let fallback_pair =
                            self.agent_avatar_pair(crate::avatar_settings::ALL_AGENTS_AVATAR_ID);
                        for sess in &self.sessions {
                            let paths = Arc::clone(&new_paths);
                            sess.chat.update(cx, |chat, cx| {
                                chat.avatars.saved_agent_paths = paths;
                                if chat.avatars.agent_id == *agent_id {
                                    if let Some((img, bytes)) = &fallback_pair {
                                        chat.apply_custom_agent_avatar(
                                            Arc::clone(img),
                                            Arc::clone(bytes),
                                            cx,
                                        );
                                    } else {
                                        chat.reset_agent_avatar(cx);
                                    }
                                }
                            });
                        }
                    }
                    cx.notify();
                } else {
                    let agent_id = agent_id.clone();
                    let read_path = PathBuf::from(path);
                    cx.spawn(async move |this, cx| {
                        let expected = read_path.clone();
                        let loaded_pair = cx
                            .background_executor()
                            .spawn(
                                async move { crate::avatar_settings::load_avatar_pair(&read_path) },
                            )
                            .await;
                        let _ = this.update(cx, |store, cx| {
                            let key = format!("avatar:agent:{agent_id}:path");
                            if store.settings.get(&key).map(Path::new) != Some(expected.as_path()) {
                                return;
                            }
                            let latest_paths = Arc::clone(&store.saved_agent_paths);
                            if is_all {
                                store.agent_avatars.clear();
                                if let Some(ref pair) = loaded_pair {
                                    store.agent_avatars.insert(
                                        agent_id.clone(),
                                        (Arc::clone(&pair.0), Arc::clone(&pair.1)),
                                    );
                                }
                                for sess in &store.sessions {
                                    let paths = Arc::clone(&latest_paths);
                                    sess.chat.update(cx, |chat, cx| {
                                        chat.avatars.saved_agent_paths = paths;
                                        if let Some((img, bytes)) = &loaded_pair {
                                            chat.apply_custom_agent_avatar(
                                                Arc::clone(img),
                                                Arc::clone(bytes),
                                                cx,
                                            );
                                        } else {
                                            chat.reset_agent_avatar(cx);
                                        }
                                    });
                                }
                            } else {
                                if let Some(ref pair) = loaded_pair {
                                    store.agent_avatars.insert(
                                        agent_id.clone(),
                                        (Arc::clone(&pair.0), Arc::clone(&pair.1)),
                                    );
                                } else {
                                    store.agent_avatars.remove(&agent_id);
                                }
                                let effective_pair = loaded_pair.or_else(|| {
                                    store.agent_avatar_pair(
                                        crate::avatar_settings::ALL_AGENTS_AVATAR_ID,
                                    )
                                });
                                for sess in &store.sessions {
                                    let paths = Arc::clone(&latest_paths);
                                    sess.chat.update(cx, |chat, cx| {
                                        chat.avatars.saved_agent_paths = paths;
                                        if chat.avatars.agent_id == agent_id {
                                            if let Some((img, bytes)) = &effective_pair {
                                                chat.apply_custom_agent_avatar(
                                                    Arc::clone(img),
                                                    Arc::clone(bytes),
                                                    cx,
                                                );
                                            } else {
                                                chat.reset_agent_avatar(cx);
                                            }
                                        }
                                    });
                                }
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
        }
    }

    fn resolve_session_relative_path(&self, session_id: usize, raw_path: &str) -> String {
        let Some(sess) = self.get(session_id) else {
            return raw_path.to_string();
        };
        if sess.remote_host_id.is_some() || sess.cwd.as_os_str().is_empty() {
            return raw_path.to_string();
        }
        if self.default_cwd.as_deref() == Some(sess.cwd.as_path()) {
            return raw_path.to_string();
        }
        let trimmed = raw_path.trim();
        if !trimmed.is_empty()
            && !aera_ui::has_tilde_prefix(trimmed)
            && Path::new(trimmed).is_relative()
        {
            return sess.cwd.join(trimmed).to_string_lossy().into_owned();
        }
        raw_path.to_string()
    }

    fn attachchat_subscriptions(
        &mut self,
        id: usize,
        agent_id: String,
        chat: &Entity<ChatView>,
        cx: &mut Context<Self>,
    ) {
        #[derive(PartialEq, Eq)]
        struct ChatHeaderSnapshot {
            items_len: usize,
            non_loading_count: usize,
            is_streaming: bool,
            is_connecting: bool,
            connecting_tick: u8,
            is_auth_required: bool,
            is_authenticating: bool,
            can_send: bool,
            notifications_enabled: bool,
            metadata_revision: u64,
            draft_revision: (u64, u64, u64),
            context_usage: Option<crate::model::ContextUsage>,
            config_options_len: usize,
            selected_model_label: String,
            session_id: String,
            has_pending_permission: bool,
            reconnecting_attempt: Option<u8>,
            subagents_revision: u64,
        }

        impl ChatHeaderSnapshot {
            fn capture(view: &ChatView, cx: &App) -> Self {
                Self {
                    items_len: view.model.items.len(),
                    non_loading_count: view.model.non_loading_item_count(),
                    is_streaming: view.model.is_streaming,
                    is_connecting: view.acp.is_connecting,
                    connecting_tick: view.acp.connecting_tick,
                    is_auth_required: view.acp.is_auth_required(),
                    is_authenticating: view.acp.is_authenticating(),
                    can_send: view.can_send(cx),
                    notifications_enabled: view.notifications_enabled,
                    metadata_revision: view.model.metadata_revision,
                    draft_revision: view.draft_revision(cx),
                    context_usage: view.model.context_usage,
                    config_options_len: view.model.config_options.len(),
                    selected_model_label: view.model.selected_model_label().to_string(),
                    session_id: view.model.session_id.0.to_string(),
                    has_pending_permission: view.has_pending_permission(),
                    reconnecting_attempt: view.acp_reconnecting_attempt(),
                    subagents_revision: view.subagents_revision(),
                }
            }

            fn header_matches(&self, view: &ChatView, cx: &App) -> bool {
                self.items_len == view.model.items.len()
                    && self.non_loading_count == view.model.non_loading_item_count()
                    && self.is_streaming == view.model.is_streaming
                    && self.is_connecting == view.acp.is_connecting
                    && self.connecting_tick == view.acp.connecting_tick
                    && self.is_auth_required == view.acp.is_auth_required()
                    && self.is_authenticating == view.acp.is_authenticating()
                    && self.can_send == view.can_send(cx)
                    && self.notifications_enabled == view.notifications_enabled
                    && self.context_usage == view.model.context_usage
                    && self.config_options_len == view.model.config_options.len()
                    && self.selected_model_label == view.model.selected_model_label()
                    && self.session_id == view.model.session_id.0.as_ref()
                    && self.has_pending_permission == view.has_pending_permission()
                    && self.reconnecting_attempt == view.acp_reconnecting_attempt()
                    && self.subagents_revision == view.subagents_revision()
            }
        }

        let mut last_snap = ChatHeaderSnapshot::capture(chat.read(cx), cx);
        let sub = cx.observe(chat, move |store, chat, cx| {
            let view = chat.read(cx);
            let header_changed = !last_snap.header_matches(view, cx);
            let metadata_changed = last_snap.metadata_revision != view.model.metadata_revision;
            let draft_changed = last_snap.draft_revision != view.draft_revision(cx);
            if !header_changed && !metadata_changed && !draft_changed {
                return;
            }
            let title_may_have_changed = draft_changed && view.model.non_loading_item_count() == 0;
            last_snap = ChatHeaderSnapshot::capture(view, cx);
            store.on_chat_updated(id, &chat, cx);
            if header_changed || title_may_have_changed {
                cx.notify();
            }
        });
        let sub_cfg = cx.subscribe(chat, move |store, _, ev: &ConfigOptionSelected, _| {
            store.handle_chat_option_selected(&agent_id, ev);
        });
        let sub_avatar = cx.subscribe(chat, |store, _, ev: &AvatarSettingsChanged, cx| {
            store.handle_avatar_settings_changed(ev, cx);
        });
        let sub_menu = cx.subscribe(chat, |_, _, _: &ConfigMenuOpened, cx| {
            cx.emit(ConfigMenuOpened);
        });
        let sub_review = cx.subscribe(chat, |_, _, ev: &ReviewDiffsRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_wt = cx.subscribe(chat, |_, _, _: &WorkingTreeChanged, cx| {
            cx.emit(WorkingTreeChanged);
        });
        let sub_img = cx.subscribe(chat, |_, _, ev: &OpenImageViewerRequested, cx| {
            cx.emit(ev.clone());
        });
        let sub_md = cx.subscribe(chat, move |store, _, ev: &PreviewMarkdownRequested, cx| {
            let path = store.resolve_session_relative_path(id, &ev.path);
            cx.emit(PreviewMarkdownRequested { path });
        });
        let sub_file = cx.subscribe(chat, move |store, _, ev: &OpenFileRequested, cx| {
            let path = store.resolve_session_relative_path(id, &ev.path);
            cx.emit(OpenFileRequested {
                path,
                line: ev.line,
            });
        });
        let sub_file_act = cx.subscribe(chat, move |store, _, ev: &FilePathActionRequested, cx| {
            let path = store.resolve_session_relative_path(id, &ev.path);
            cx.emit(FilePathActionRequested {
                path,
                action: ev.action,
            });
        });
        let sub_attention =
            cx.subscribe(chat, move |store, _, ev: &AgentAttentionRequested, cx| {
                let root_still_streaming = store
                    .sessions
                    .iter()
                    .find(|s| s.id == id)
                    .is_some_and(|s| s.is_streaming(cx));
                if !root_still_streaming
                    && let Some(sess) = store.sessions.iter_mut().find(|s| s.id == id)
                {
                    match ev.reason {
                        AgentAttentionReason::TurnFinished => {
                            sess.last_turn_outcome = Some(AgentTurnOutcome::Finished);
                            sess.has_unread_turn = true;
                            sess.streaming_started_at = None;
                            cx.notify();
                        }
                        AgentAttentionReason::TurnFailed => {
                            sess.last_turn_outcome = Some(AgentTurnOutcome::Failed);
                            sess.has_unread_turn = true;
                            sess.streaming_started_at = None;
                            cx.notify();
                        }
                        AgentAttentionReason::PermissionRequested => {}
                    }
                }
                cx.emit(*ev);
            });
        let sub_nav = cx.subscribe(chat, move |_, _, ev: &SubagentNavigateRequested, cx| {
            cx.emit(SubagentPanelNavigation {
                root_session_id: id,
                source_subagent_id: ev.source_subagent_id.clone(),
                target_subagent_id: ev.target_subagent_id.clone(),
                open_in_new_panel: ev.open_in_new_panel,
            });
        });
        self.chat_subscriptions.extend([
            (id, sub),
            (id, sub_cfg),
            (id, sub_avatar),
            (id, sub_menu),
            (id, sub_review),
            (id, sub_wt),
            (id, sub_img),
            (id, sub_md),
            (id, sub_file),
            (id, sub_file_act),
            (id, sub_attention),
            (id, sub_nav),
        ]);
    }

    /// Starts a new Mock Agent session and returns its id.
    #[cfg(debug_assertions)]
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let id = self.next_id;
        self.next_id += 1;

        let short_id =
            SharedString::from(format!("{:08x}", 0xE3C0_E920u32.wrapping_add(id as u32)));
        let saved_config = self.config_options_for("mock");
        let profiles = self.available_avatar_profiles();
        let user_path = self.saved_user_avatar_path();
        let agent_paths = Arc::clone(&self.saved_agent_paths);
        let preloaded_user = self.user_avatar.clone();
        let preloaded_agent = self.agent_avatar_pair("mock");
        let avatar_size = self.saved_avatar_size();
        let chat_theme = self.theme.clone();
        let layout_widths = self.layout_widths;
        let cwd = self.default_cwd().map_or_default(Path::to_path_buf);
        let chat_cwd = (!cwd.as_os_str().is_empty()).then(|| cwd.clone());
        let turn_diff_backend = self.resolve_turn_diff_backend(None);
        let chat = cx.new(|cx| {
            ChatView::new(window, cx)
                .with_titlebar(false)
                .with_theme(chat_theme)
                .with_layout_widths(layout_widths)
                .with_smooth_scroll(self.smooth_scroll_enabled)
                .with_external_image_viewer(self.external_image_viewer)
                .with_remote_session(self.remote_context.is_some())
                .with_working_dir(chat_cwd)
                .with_watched_root(self.watched_root.clone())
                .with_turn_diff_backend(turn_diff_backend)
                .with_tool_blob_loader(self.tool_blob_loader())
                .with_file_icon_providers(
                    self.file_icon_renderer.clone(),
                    self.file_icon_painter.clone(),
                )
                .with_saved_config_options(saved_config)
                .with_preloaded_avatars(preloaded_user, preloaded_agent)
                .with_avatar_settings(
                    "mock".to_string(),
                    "Mock Agent".to_string(),
                    profiles,
                    user_path,
                    agent_paths,
                    avatar_size,
                    cx,
                )
        });
        self.attachchat_subscriptions(id, "mock".to_string(), &chat, cx);

        let now = unix_now_secs();
        let activity_seq = self.bump_activity_seq();
        self.sessions.push(AgentSession {
            id,
            short_id: short_id.clone(),
            persistent_id: Some(format!("mock-{short_id}")),
            agent_name: SharedString::from("Mock Agent"),
            profile: SharedString::from("Default"),
            role_id: None,
            role_name: None,
            custom_title: None,
            agent: None,
            cwd,
            remote_host_id: None,
            remote_host_label: None,
            last_seq: 0,
            created_at: now,
            updated_at: now,
            activity_seq,
            last_seen_msg_count: 0,
            last_seen_prompt_count: 0,
            last_turn_outcome: None,
            has_unread_turn: false,
            streaming_started_at: None,
            last_turn_diff_cache: std::cell::RefCell::new(None),
            last_persisted_count: 0,
            last_persisted_tool_count: 0,
            last_persisted_revision: 0,
            last_persisted_seq: 0,
            last_persisted_draft_revision: chat.read(cx).draft_revision(cx),
            last_persisted_has_draft: false,
            chat,
        });
        cx.notify();
        id
    }

    /// Clears the unread finished/failed turn flag for a running session once the user views it.
    pub fn mark_session_read(&mut self, session_id: usize, cx: &mut Context<Self>) {
        if let Some(sess) = self.sessions.iter_mut().find(|s| s.id == session_id)
            && sess.has_unread_turn
        {
            sess.has_unread_turn = false;
            cx.notify();
        }
    }

    /// Starts a new real ACP agent session (local or bound to the active remote project) and returns its id.
    pub fn launch_acp_agent(
        &mut self,
        agent: &InstalledAgent,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let role = self.selected_role_for(&agent.root_agent_id()).cloned();
        self.launch_acp_agent_with_role(agent, cwd, role.as_ref(), window, cx)
    }

    /// Starts a new real ACP agent session using an explicit optional [`AgentRole`].
    pub fn launch_acp_agent_with_role(
        &mut self,
        agent: &InstalledAgent,
        cwd: PathBuf,
        role: Option<&AgentRole>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(ctx) = self.active_remote_context().cloned()
            && self.remote_connector.is_some()
        {
            let prefix = format!("remote://{}", ctx.host_id);
            let raw = cwd.to_string_lossy();
            if cwd == Path::new(&ctx.storage_key) {
                return self.launch_remote_acp_agent_with_role(
                    agent,
                    ctx.host_id,
                    ctx.host_label,
                    ctx.remote_cwd,
                    ctx.storage_key,
                    role,
                    window,
                    cx,
                );
            } else if let Some(remote_wt) = raw.strip_prefix(&prefix) {
                return self.launch_remote_acp_agent_with_role(
                    agent,
                    ctx.host_id,
                    ctx.host_label,
                    remote_wt.to_string(),
                    raw.into_owned(),
                    role,
                    window,
                    cx,
                );
            }
        }
        self.launch_acp_with_transport(agent, cwd, None, None, None, role, window, cx)
    }

    /// Starts a new autonomous ACP agent session on a remote host via `RemoteAcpConnector`.
    #[allow(clippy::too_many_arguments)]
    pub fn launch_remote_acp_agent(
        &mut self,
        agent: &InstalledAgent,
        host_id: String,
        host_label: String,
        remote_cwd: String,
        storage_key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let role = self.selected_role_for(&agent.root_agent_id()).cloned();
        self.launch_remote_acp_agent_with_role(
            agent,
            host_id,
            host_label,
            remote_cwd,
            storage_key,
            role.as_ref(),
            window,
            cx,
        )
    }

    /// Starts a new remote ACP agent session with an explicit optional [`AgentRole`].
    #[allow(clippy::too_many_arguments)]
    pub fn launch_remote_acp_agent_with_role(
        &mut self,
        agent: &InstalledAgent,
        host_id: String,
        host_label: String,
        remote_cwd: String,
        storage_key: String,
        role: Option<&AgentRole>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        self.launch_acp_with_transport(
            agent,
            PathBuf::from(storage_key),
            Some(host_id),
            Some(host_label),
            Some(remote_cwd),
            role,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_acp_with_transport(
        &mut self,
        agent: &InstalledAgent,
        cwd: PathBuf,
        remote_host_id: Option<String>,
        remote_host_label: Option<String>,
        remote_cwd: Option<String>,
        role: Option<&AgentRole>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let id = self.next_id;
        self.next_id += 1;

        let short_id =
            SharedString::from(format!("{:08x}", 0xA3C0_0000u32.wrapping_add(id as u32)));
        let mut launch_cfg = AcpLaunchConfig::from_installed(agent, cwd.clone());
        launch_cfg.system_prompt = compose_system_prompt(self.system_prompt.as_ref(), role);
        if remote_host_id.is_some()
            && let Some(connector) = &self.remote_connector
        {
            launch_cfg.transport = AcpTransport::Remote(Arc::clone(connector));
            launch_cfg.remote_cwd = remote_cwd.or_else(|| {
                let raw = cwd.to_string_lossy();
                remote_host_id.as_deref().and_then(|hid| {
                    let prefix = format!("remote://{hid}");
                    raw.strip_prefix(&prefix).map(str::to_string)
                })
            });
        }
        let saved_config = self.config_options_for(&agent.id);
        let profiles = self.available_avatar_profiles();
        let user_path = self.saved_user_avatar_path();
        let agent_paths = Arc::clone(&self.saved_agent_paths);
        let preloaded_user = self.user_avatar.clone();
        let role_id = role.map(|r| r.id.clone());
        let role_name = role.map(|r| SharedString::from(r.name.clone()));
        let preloaded_agent = self.agent_avatar_pair(&agent.id);
        let avatar_size = self.saved_avatar_size();
        let chat_theme = self.theme.clone();
        let layout_widths = self.layout_widths;
        let avatar_id_str = agent.id.clone();
        let avatar_label_str = agent.name.clone();
        let remote_ctx_for_backend = remote_host_id.as_ref().map(|hid| RemoteAgentContext {
            host_id: hid.clone(),
            host_label: remote_host_label.clone().unwrap_or_else(|| hid.clone()),
            remote_cwd: launch_cfg
                .remote_cwd
                .clone()
                .unwrap_or_else(|| cwd.to_string_lossy().into_owned()),
            storage_key: cwd.to_string_lossy().into_owned(),
        });
        let turn_diff_backend = self.resolve_turn_diff_backend(remote_ctx_for_backend.as_ref());
        let watched_root = if remote_host_id.is_some() {
            None
        } else {
            self.watched_root.clone()
        };
        let chat = cx.new(|cx| {
            ChatView::new_acp(launch_cfg, window, cx)
                .with_titlebar(false)
                .with_theme(chat_theme)
                .with_layout_widths(layout_widths)
                .with_smooth_scroll(self.smooth_scroll_enabled)
                .with_external_image_viewer(self.external_image_viewer)
                .with_remote_session(self.remote_context.is_some())
                .with_watched_root(watched_root)
                .with_turn_diff_backend(turn_diff_backend)
                .with_tool_blob_loader(self.tool_blob_loader())
                .with_file_icon_providers(
                    self.file_icon_renderer.clone(),
                    self.file_icon_painter.clone(),
                )
                .with_saved_config_options(saved_config)
                .with_preloaded_avatars(preloaded_user, preloaded_agent)
                .with_avatar_settings(
                    avatar_id_str,
                    avatar_label_str,
                    profiles,
                    user_path,
                    agent_paths,
                    avatar_size,
                    cx,
                )
        });
        self.attachchat_subscriptions(id, agent.id.clone(), &chat, cx);

        let now = unix_now_secs();
        let activity_seq = self.bump_activity_seq();
        self.sessions.push(AgentSession {
            id,
            short_id,
            persistent_id: None,
            agent_name: SharedString::from(agent.name.clone()),
            profile: SharedString::from(agent.profile_display_name()),
            role_id,
            role_name,
            custom_title: None,
            agent: Some(agent.clone()),
            cwd,
            remote_host_id,
            remote_host_label: remote_host_label.map(SharedString::from),
            last_seq: 0,
            created_at: now,
            updated_at: now,
            activity_seq,
            last_seen_msg_count: 0,
            last_seen_prompt_count: 0,
            last_turn_outcome: None,
            has_unread_turn: false,
            streaming_started_at: None,
            last_turn_diff_cache: std::cell::RefCell::new(None),
            last_persisted_count: 0,
            last_persisted_tool_count: 0,
            last_persisted_revision: 0,
            last_persisted_seq: 0,
            last_persisted_draft_revision: chat.read(cx).draft_revision(cx),
            last_persisted_has_draft: false,
            chat,
        });
        cx.notify();
        id
    }

    /// Restores a previously saved session from SQLite (and resumes via ACP `session/load` if supported).
    pub fn restore_saved_session(
        &mut self,
        saved: &SavedAgentSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(existing) = self
            .sessions
            .iter()
            .find(|s| s.persistent_id.as_deref() == Some(saved.id.as_str()))
        {
            return existing.id;
        }

        let id = self.next_id;
        self.next_id += 1;

        let short_prefix: String = saved.id.chars().take(8).collect();
        let short_id = SharedString::from(short_prefix);
        let cwd = if saved.cwd.is_empty() {
            self.default_cwd.clone().unwrap_or_default()
        } else {
            PathBuf::from(&saved.cwd)
        };

        let matched_agent = if saved.agent_id == "mock" {
            None
        } else {
            self.match_installed_agent(&saved.agent_id, Some(&saved.agent_name))
        };

        let resolved_role = saved
            .role_id
            .as_deref()
            .and_then(|rid| self.role_by_id(rid))
            .cloned();
        let role_id = saved.role_id.clone();
        let role_name = resolved_role
            .as_ref()
            .map(|r| SharedString::from(r.name.clone()))
            .or_else(|| saved.role_name.clone().map(SharedString::from));

        let profiles = self.available_avatar_profiles();
        let user_path = self.saved_user_avatar_path();
        let agent_paths = Arc::clone(&self.saved_agent_paths);
        let preloaded_user = self.user_avatar.clone();
        let preloaded_agent = self.agent_avatar_pair(
            matched_agent
                .as_ref()
                .map_or(saved.agent_id.as_str(), |a| a.id.as_str()),
        );
        let avatar_size = self.saved_avatar_size();
        let saved_config = self.config_options_for(&saved.agent_id);
        let agent_id_for_sub = saved.agent_id.clone();

        let (restored_session, restored_json) = if !saved.items_json.is_empty() {
            (None, saved.items_json.clone())
        } else if let Some(loader) = &self.load_saved_session_payload {
            if let Some(session) = loader(&saved.id) {
                (Some(session), String::new())
            } else if let Some(cb) = &self.session_persistence {
                (None, (cb.load_items)(&saved.id).unwrap_or_default())
            } else {
                (None, String::new())
            }
        } else if let Some(cb) = &self.session_persistence {
            (None, (cb.load_items)(&saved.id).unwrap_or_default())
        } else {
            (None, String::new())
        };

        let chat_theme = self.theme.clone();
        let layout_widths = self.layout_widths;
        let remote_connector_for_restore = saved
            .remote_host_id
            .as_ref()
            .and_then(|_| self.remote_connector.as_ref().map(Arc::clone));
        let chat = if matched_agent.is_some() || remote_connector_for_restore.is_some() {
            let mut launch_cfg = if let Some(ref agent) = matched_agent {
                AcpLaunchConfig::from_installed(agent, cwd.clone())
            } else {
                AcpLaunchConfig {
                    agent_id: Some(saved.agent_id.clone()),
                    agent_version: None,
                    command: saved.agent_id.clone(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    cwd: cwd.clone(),
                    remote_cwd: None,
                    resume_session_id: None,
                    attach_session_id: None,
                    system_prompt: None,
                    transport: AcpTransport::Local,
                }
            };
            launch_cfg.agent_id = Some(saved.agent_id.clone());
            launch_cfg.resume_session_id = Some(saved.id.clone());
            launch_cfg.system_prompt =
                compose_system_prompt(self.system_prompt.as_ref(), resolved_role.as_ref());
            if let Some(ref hid) = saved.remote_host_id
                && let Some(connector) = remote_connector_for_restore
            {
                let prefix = format!("remote://{hid}");
                let r_cwd = saved
                    .cwd
                    .strip_prefix(&prefix)
                    .unwrap_or(&saved.cwd)
                    .to_string();
                launch_cfg.transport = AcpTransport::Remote(connector);
                launch_cfg.remote_cwd = Some(r_cwd);
                launch_cfg.attach_session_id = Some((saved.id.clone(), saved.last_seq));
                // Remote delta attach streams only `seq > last_seq`; keep saved items intact.
                launch_cfg.resume_session_id = None;
            }
            let agent_id_str = matched_agent
                .as_ref()
                .map_or_else(|| saved.agent_id.clone(), |a| a.id.clone());
            let agent_label_str = matched_agent
                .as_ref()
                .map_or_else(|| saved.agent_name.clone(), |a| a.name.clone());
            let sid = saved.id.clone();
            let json = restored_json;
            let remote_ctx_for_backend = saved.remote_host_id.as_ref().map(|hid| {
                let r_cwd = launch_cfg
                    .remote_cwd
                    .clone()
                    .unwrap_or_else(|| saved.cwd.clone());
                RemoteAgentContext {
                    host_id: hid.clone(),
                    host_label: self.remote_host_label(hid).unwrap_or(hid).to_string(),
                    remote_cwd: r_cwd,
                    storage_key: saved.cwd.clone(),
                }
            });
            let turn_diff_backend = self.resolve_turn_diff_backend(remote_ctx_for_backend.as_ref());
            let watched_root = if saved.remote_host_id.is_some() {
                None
            } else {
                self.watched_root.clone()
            };
            cx.new(|cx| {
                let view = ChatView::new_acp(launch_cfg, window, cx)
                    .with_titlebar(false)
                    .with_theme(chat_theme)
                    .with_layout_widths(layout_widths)
                    .with_smooth_scroll(self.smooth_scroll_enabled)
                    .with_external_image_viewer(self.external_image_viewer)
                    .with_remote_session(self.remote_context.is_some())
                    .with_watched_root(watched_root)
                    .with_turn_diff_backend(turn_diff_backend)
                    .with_tool_blob_loader(self.tool_blob_loader())
                    .with_file_icon_providers(
                        self.file_icon_renderer.clone(),
                        self.file_icon_painter.clone(),
                    )
                    .with_saved_config_options(saved_config)
                    .with_preloaded_avatars(preloaded_user, preloaded_agent)
                    .with_avatar_settings(
                        agent_id_str,
                        agent_label_str,
                        profiles,
                        user_path,
                        agent_paths,
                        avatar_size,
                        cx,
                    );
                if let Some(session) = restored_session {
                    view.with_restored_session(&sid, session, cx)
                } else {
                    view.with_restored_items(&sid, &json, cx)
                }
            })
        } else {
            let sid = saved.id.clone();
            let json = restored_json;
            let agent_id_str = saved.agent_id.clone();
            let agent_label_str = saved.agent_name.clone();
            let chat_cwd = (!cwd.as_os_str().is_empty()).then(|| cwd.clone());
            let turn_diff_backend = self.resolve_turn_diff_backend(None);
            cx.new(|cx| {
                let view = ChatView::new_empty(window, cx)
                    .with_titlebar(false)
                    .with_theme(chat_theme)
                    .with_layout_widths(layout_widths)
                    .with_smooth_scroll(self.smooth_scroll_enabled)
                    .with_external_image_viewer(self.external_image_viewer)
                    .with_remote_session(self.remote_context.is_some())
                    .with_working_dir(chat_cwd)
                    .with_watched_root(self.watched_root.clone())
                    .with_turn_diff_backend(turn_diff_backend)
                    .with_tool_blob_loader(self.tool_blob_loader())
                    .with_file_icon_providers(
                        self.file_icon_renderer.clone(),
                        self.file_icon_painter.clone(),
                    )
                    .with_saved_config_options(saved_config)
                    .with_preloaded_avatars(preloaded_user, preloaded_agent)
                    .with_avatar_settings(
                        agent_id_str,
                        agent_label_str,
                        profiles,
                        user_path,
                        agent_paths,
                        avatar_size,
                        cx,
                    );
                if let Some(session) = restored_session {
                    view.with_restored_session(&sid, session, cx)
                } else {
                    view.with_restored_items(&sid, &json, cx)
                }
            })
        };

        chat.update(cx, |view, cx| {
            view.rehydrate_expanded_offloaded_tools(cx);
        });

        let (initial_rev, initial_tool_count, initial_draft_rev, initial_has_draft) = {
            let view = chat.read(cx);
            (
                view.model.metadata_revision,
                view.model.counts().1,
                view.draft_revision(cx),
                view.has_composer_draft(cx),
            )
        };
        self.attachchat_subscriptions(id, agent_id_for_sub, &chat, cx);

        let restored_custom_title = saved
            .custom_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.custom_titles.get(&saved.id).cloned());
        let activity_seq = self.bump_activity_seq();
        self.sessions.push(AgentSession {
            id,
            short_id,
            persistent_id: Some(saved.id.clone()),
            agent_name: SharedString::from(saved.agent_name.clone()),
            profile: SharedString::from(saved.profile.clone()),
            role_id,
            role_name,
            custom_title: restored_custom_title,
            agent: matched_agent,
            cwd,
            remote_host_id: saved.remote_host_id.clone(),
            remote_host_label: saved
                .remote_host_id
                .as_deref()
                .and_then(|hid| self.remote_host_labels.get(hid))
                .map(|l| SharedString::from(l.clone())),
            last_seq: saved.last_seq,
            created_at: saved.created_at,
            updated_at: saved.updated_at,
            activity_seq,
            last_seen_msg_count: saved.message_count,
            last_seen_prompt_count: saved.prompt_count,
            last_turn_outcome: None,
            has_unread_turn: false,
            streaming_started_at: None,
            last_turn_diff_cache: std::cell::RefCell::new(None),
            last_persisted_count: saved.message_count,
            last_persisted_tool_count: initial_tool_count,
            last_persisted_revision: initial_rev,
            last_persisted_seq: saved.last_seq,
            last_persisted_draft_revision: initial_draft_rev,
            last_persisted_has_draft: initial_has_draft,
            chat,
        });
        cx.notify();
        id
    }

    /// Opens or attaches to an active remote session running on a connected host.
    pub fn open_remote_active_session(
        &mut self,
        info: &RemoteActiveSessionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        if let Some(existing) = self.sessions.iter().find(|s| {
            s.persistent_id.as_deref() == Some(info.session_id.as_str())
                || s.chat.read(cx).model.session_id.0.as_ref() == info.session_id
        }) {
            return Some(existing.id);
        }

        if let Some(mut saved) = self
            .saved_session_meta(&info.session_id)
            .cloned()
            .or_else(|| {
                self.load_saved_session_by_id
                    .as_ref()
                    .and_then(|loader| loader(&info.session_id))
            })
        {
            if saved.remote_host_id.is_none() {
                saved.remote_host_id = Some(info.host_id.clone());
            }
            return Some(self.restore_saved_session(&saved, window, cx));
        }

        let connector = self.remote_connector.as_ref().map(Arc::clone)?;
        let id = self.next_id;
        self.next_id += 1;

        let short_prefix: String = info.session_id.chars().take(8).collect();
        let short_id = SharedString::from(short_prefix);
        let cwd = PathBuf::from(&info.storage_key);
        let matched_agent = self.match_installed_agent(&info.agent_id, info.agent_name.as_deref());
        let (resolved_name, resolved_profile) = self.resolve_remote_agent_label(info);
        let profile_label = resolved_profile.unwrap_or_else(|| "Default".to_string());

        let mut launch_cfg = if let Some(ref agent) = matched_agent {
            AcpLaunchConfig::from_installed(agent, cwd.clone())
        } else {
            AcpLaunchConfig {
                agent_id: Some(info.agent_id.clone()),
                agent_version: None,
                command: info.agent_id.clone(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: cwd.clone(),
                remote_cwd: None,
                resume_session_id: None,
                attach_session_id: None,
                system_prompt: None,
                transport: AcpTransport::Local,
            }
        };
        let saved_role = self
            .saved_sessions
            .iter()
            .find(|s| s.id == info.session_id)
            .and_then(|s| s.role_id.clone().map(|rid| (rid, s.role_name.clone())));
        let resolved_role = saved_role
            .as_ref()
            .and_then(|(rid, _)| self.role_by_id(rid))
            .cloned();
        let (role_id, role_name) = match saved_role {
            Some((rid, rname)) => {
                let resolved = resolved_role
                    .as_ref()
                    .map(|r| SharedString::from(r.name.clone()))
                    .or_else(|| rname.map(SharedString::from));
                (Some(rid), resolved)
            }
            None => (None, None),
        };
        launch_cfg.agent_id = Some(info.agent_id.clone());
        launch_cfg.transport = AcpTransport::Remote(connector);
        launch_cfg.remote_cwd = Some(info.remote_cwd.clone());
        launch_cfg.attach_session_id = Some((info.session_id.clone(), 0));
        launch_cfg.resume_session_id = None;
        launch_cfg.system_prompt =
            compose_system_prompt(self.system_prompt.as_ref(), resolved_role.as_ref());

        let saved_config = self.config_options_for(&info.agent_id);
        let profiles = self.available_avatar_profiles();
        let user_path = self.saved_user_avatar_path();
        let agent_paths = Arc::clone(&self.saved_agent_paths);
        let preloaded_user = self.user_avatar.clone();
        let agent_id_str = matched_agent
            .as_ref()
            .map_or_else(|| info.agent_id.clone(), |a| a.id.clone());
        let preloaded_agent = self.agent_avatar_pair(&agent_id_str);
        let avatar_size = self.saved_avatar_size();
        let chat_theme = self.theme.clone();
        let layout_widths = self.layout_widths;
        let agent_label_str = resolved_name.clone();
        let chat = cx.new(|cx| {
            ChatView::new_acp(launch_cfg, window, cx)
                .with_titlebar(false)
                .with_theme(chat_theme)
                .with_layout_widths(layout_widths)
                .with_smooth_scroll(self.smooth_scroll_enabled)
                .with_external_image_viewer(self.external_image_viewer)
                .with_remote_session(self.remote_context.is_some())
                .with_turn_diff_backend(self.turn_diff_backend.clone())
                .with_tool_blob_loader(self.tool_blob_loader())
                .with_file_icon_providers(
                    self.file_icon_renderer.clone(),
                    self.file_icon_painter.clone(),
                )
                .with_saved_config_options(saved_config)
                .with_preloaded_avatars(preloaded_user, preloaded_agent)
                .with_avatar_settings(
                    agent_id_str,
                    agent_label_str,
                    profiles,
                    user_path,
                    agent_paths,
                    avatar_size,
                    cx,
                )
        });
        self.attachchat_subscriptions(id, info.agent_id.clone(), &chat, cx);

        let now = unix_now_secs();
        let activity_seq = self.bump_activity_seq();
        let host_label = self
            .remote_host_labels
            .get(&info.host_id)
            .cloned()
            .unwrap_or_else(|| info.host_label.clone());
        let remote_custom_title = self.custom_titles.get(&info.session_id).cloned();
        self.sessions.push(AgentSession {
            id,
            short_id,
            persistent_id: Some(info.session_id.clone()),
            agent_name: SharedString::from(resolved_name),
            profile: SharedString::from(profile_label),
            role_id,
            role_name,
            custom_title: remote_custom_title,
            agent: matched_agent,
            cwd,
            remote_host_id: Some(info.host_id.clone()),
            remote_host_label: Some(SharedString::from(host_label)),
            last_seq: 0,
            created_at: now,
            updated_at: now,
            activity_seq,
            last_seen_msg_count: 0,
            last_seen_prompt_count: 0,
            last_turn_outcome: None,
            has_unread_turn: false,
            streaming_started_at: None,
            last_turn_diff_cache: std::cell::RefCell::new(None),
            last_persisted_count: 0,
            last_persisted_tool_count: 0,
            last_persisted_revision: 0,
            last_persisted_seq: 0,
            last_persisted_draft_revision: chat.read(cx).draft_revision(cx),
            last_persisted_has_draft: false,
            chat,
        });
        cx.notify();
        Some(id)
    }

    /// Stops and removes a running session by id.
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        self.pending_metadata_persist_tasks.remove(&id);
        let had_async = self.pending_async_persist_tasks.remove(&id).is_some();
        if had_async
            || self
                .sessions
                .iter()
                .any(|s| s.id == id && Self::is_session_dirty(s, cx))
        {
            self.persist_session_by_id(id, cx);
        }
        let mut was_remote = false;
        if let Some(session) = self.sessions.iter().find(|s| s.id == id) {
            was_remote = session.remote_host_id.is_some();
            let chat = session.chat.clone();
            chat.update(cx, ChatView::shutdown);
        }
        let before = self.sessions.len();
        self.sessions.retain(|s| s.id != id);
        self.chat_subscriptions.retain(|(sid, _)| *sid != id);
        if self.sessions.len() != before {
            if was_remote {
                cx.emit(RemoteSessionsRefreshRequested);
            }
            cx.notify();
        }
    }

    /// Persists a running session, shuts down its agent subprocess, and restarts it with a fresh
    /// process while preserving conversation history and identity (useful after switching accounts).
    pub fn restart_session(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let (agent, cwd, role_id, remote_host_id, remote_host_label, persistent_id, chat) = {
            let sess = self.sessions.iter().find(|s| s.id == id)?;
            (
                sess.agent.clone(),
                sess.cwd.clone(),
                sess.role_id.clone(),
                sess.remote_host_id.clone(),
                sess.remote_host_label.clone(),
                sess.persistent_id.clone(),
                sess.chat.clone(),
            )
        };

        self.pending_metadata_persist_tasks.remove(&id);
        self.pending_async_persist_tasks.remove(&id);

        let prepared = self.prepare_session_save(id, true, true, cx);
        let saved_to_restore: Option<SavedAgentSession> = if let Some(prepared) = prepared {
            let mut record = prepared.record;
            let session_payload = prepared.session;
            if let (Some(cb), Some(session)) = (&self.session_persistence, session_payload.clone())
            {
                (cb.save)(SessionSavePayload {
                    meta: record.clone(),
                    session,
                    tool_blobs: prepared.prepared_tool_blobs,
                });
                let prepared_blobs_gen = prepared.prepared_blobs_gen;
                prepared.chat_entity.update(cx, |view, _| {
                    if view.tool_blobs.pending_prepared_gen == prepared_blobs_gen {
                        view.tool_blobs.pending_prepared.clear();
                    }
                });
            } else if record.items_json.is_empty()
                && let Some(session) = session_payload
            {
                record.items_json =
                    serde_json::to_string(&session).unwrap_or_else(|_| "[]".to_string());
            }
            if record.message_count > 0 || !record.items_json.is_empty() {
                Some(record)
            } else {
                persistent_id
                    .as_deref()
                    .and_then(|pid| self.saved_session_meta(pid).cloned())
            }
        } else {
            persistent_id
                .as_deref()
                .and_then(|pid| self.saved_session_meta(pid).cloned())
        };

        chat.update(cx, ChatView::shutdown);
        self.sessions.retain(|s| s.id != id);
        self.chat_subscriptions.retain(|(sid, _)| *sid != id);

        let new_id = if let Some(saved) = saved_to_restore {
            Some(self.restore_saved_session(&saved, window, cx))
        } else {
            let role = role_id
                .as_deref()
                .and_then(|rid| self.role_by_id(rid))
                .cloned();
            if let Some(agent) = agent {
                if let Some(host_id) = remote_host_id {
                    let host_label = remote_host_label
                        .map(|s| s.to_string())
                        .or_else(|| self.remote_host_label(&host_id).map(str::to_string))
                        .unwrap_or_else(|| host_id.clone());
                    let storage_key = cwd.to_string_lossy().to_string();
                    let remote_cwd = self
                        .active_remote_context()
                        .filter(|ctx| ctx.host_id == host_id && ctx.storage_key == storage_key)
                        .map(|ctx| ctx.remote_cwd.clone())
                        .or_else(|| {
                            let prefix = format!("remote://{host_id}");
                            storage_key.strip_prefix(&prefix).map(str::to_string)
                        })
                        .unwrap_or_else(|| storage_key.clone());
                    Some(self.launch_remote_acp_agent_with_role(
                        &agent,
                        host_id,
                        host_label,
                        remote_cwd,
                        storage_key,
                        role.as_ref(),
                        window,
                        cx,
                    ))
                } else {
                    Some(self.launch_acp_with_transport(
                        &agent,
                        cwd,
                        None,
                        None,
                        None,
                        role.as_ref(),
                        window,
                        cx,
                    ))
                }
            } else {
                #[cfg(debug_assertions)]
                {
                    Some(self.launch_mock_agent(window, cx))
                }
                #[cfg(not(debug_assertions))]
                {
                    None
                }
            }
        };

        cx.notify();
        new_id
    }

    /// Fetches the ACP Registry manifest asynchronously via Tokio + reqwest.
    pub fn refresh_registry(&mut self, force_refresh: bool, cx: &mut Context<Self>) {
        if self.registry_loading {
            return;
        }
        self.registry_loading = true;
        self.registry_error = None;
        self.registry_install_error = None;
        cx.notify();

        let cached = self.registry_agents.clone();
        let cache_fresh = self.registry_fetched_at > 0 && is_cache_fresh(self.registry_fetched_at);
        cx.spawn(async move |this, cx| {
            let result = run_on_tokio(async move {
                fetch_registry(DEFAULT_REGISTRY_URL, cached, cache_fresh, force_refresh).await
            })
            .await
            .and_then(|res| res);

            let _ = this.update(cx, |store, cx| {
                store.registry_loading = false;
                match result {
                    Ok(agents) => {
                        store.registry_agents = agents;
                        store.registry_fetched_at = u64::try_from(unix_now_secs()).unwrap_or(0);
                        store.registry_error = None;
                        store.registry_install_error = None;
                        store.save_registry();
                        store.sync_registry_icons(cx);
                    }
                    Err(err) => {
                        store.registry_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Clears any visible ACP registry fetch or install error.
    pub(super) fn clear_registry_error(&mut self, cx: &mut Context<Self>) {
        self.registry_error = None;
        self.registry_install_error = None;
        cx.notify();
    }

    /// Installs an agent from the ACP Registry (npx or native binary download).
    pub fn install_from_registry(&mut self, entry: ACPRegistryAgentEntry, cx: &mut Context<Self>) {
        if self.installing_agent_id.is_some() {
            return;
        }
        let entry_id = entry.id.clone();
        self.installing_agent_id = Some(entry_id.clone());
        self.install_progress = 0.0;
        self.registry_error = None;
        self.registry_install_error = None;
        self.install_tasks.clear();
        cx.notify();

        let (prog_tx, prog_rx) = async_channel::unbounded::<f32>();
        let prog_task = cx.spawn(async move |this, cx| {
            while let Ok(p) = prog_rx.recv().await {
                let updated = this.update(cx, |store, cx| {
                    store.install_progress = p;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });

        let bin_dir = default_bin_dir();
        let main_task = cx.spawn(async move |this, cx| {
            let result =
                run_on_tokio(async move { install_agent(&entry, &bin_dir, Some(prog_tx)).await })
                    .await
                    .and_then(|res| res);

            let _ = this.update(cx, |store, cx| {
                store.installing_agent_id = None;
                store.install_progress = 0.0;
                store.install_tasks.clear();
                match result {
                    Ok(installed) => {
                        store.apply_installed_agent_update(installed);
                        store.registry_error = None;
                        store.registry_install_error = None;
                    }
                    Err(err) => {
                        store.registry_error = Some(err.clone());
                        store.registry_install_error = Some((entry_id, err));
                    }
                }
                cx.notify();
            });
        });

        self.install_tasks = vec![prog_task, main_task];
    }

    pub fn cancel_install(&mut self, cx: &mut Context<Self>) {
        self.install_tasks.clear();
        self.installing_agent_id = None;
        self.install_progress = 0.0;
        cx.notify();
    }

    /// Creates an isolated profile copy of `base_agent` under `~/aera/profiles/<id>`.
    pub fn create_profile(
        &mut self,
        base_agent: &InstalledAgent,
        profile_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<InstalledAgent, String> {
        let existing_ids: Vec<String> =
            self.installed_agents.iter().map(|a| a.id.clone()).collect();
        let new_agent = base_agent.duplicating_with_profile(profile_name, &existing_ids);
        let root_id = new_agent.root_agent_id();
        if let Some(existing) = self
            .installed_agents
            .iter_mut()
            .find(|a| a.id == new_agent.id)
        {
            *existing = new_agent.clone();
        } else {
            self.installed_agents.push(new_agent.clone());
        }
        self.save_agents();
        self.selected_profiles.insert(root_id, new_agent.id.clone());
        cx.notify();
        Ok(new_agent)
    }

    /// Removes an installed agent or profile. Keeps the shared binary if other profiles still use it.
    pub fn remove_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let root_id = self
            .installed_agents
            .iter()
            .find(|a| a.id == agent_id)
            .map(InstalledAgent::root_agent_id);

        let profile_dir = base_profiles_dir().join(agent_id);
        cx.background_executor()
            .spawn(async move {
                let _ = std::fs::remove_dir_all(&profile_dir);
            })
            .detach();

        let remaining_with_same_root = root_id.as_ref().is_some_and(|root| {
            self.installed_agents
                .iter()
                .any(|a| a.id != agent_id && a.root_agent_id() == *root)
        });

        self.installed_agents.retain(|a| a.id != agent_id);
        if self
            .registry_install_error
            .as_ref()
            .is_some_and(|(failed_id, _)| failed_id == agent_id)
        {
            self.registry_install_error = None;
            self.registry_error = None;
        }
        if !remaining_with_same_root {
            remove_agent_bin(&default_bin_dir(), agent_id);
        }
        self.save_agents();
        cx.notify();
    }

    /// Returns `true` if `entry` is installed and has a newer/different version in the registry.
    pub fn has_update_available(&self, entry: &ACPRegistryAgentEntry) -> bool {
        self.installed_agents
            .iter()
            .find(|a| a.root_agent_id() == entry.id)
            .is_some_and(|installed| installed.version != entry.version)
    }

    pub fn is_agent_updating(&self, agent_id: &str) -> bool {
        self.updating_agent_ids.contains(agent_id)
    }

    pub fn is_agent_in_active_use(&self, agent_id: &str) -> bool {
        self.sessions.iter().any(|s| {
            s.agent
                .as_ref()
                .is_some_and(|a| a.root_agent_id() == agent_id)
        })
    }

    fn apply_installed_agent_update(&mut self, updated: InstalledAgent) {
        let mut found_any = false;
        for existing in &mut self.installed_agents {
            if existing.root_agent_id() == updated.id {
                found_any = true;
                existing.version.clone_from(&updated.version);
                existing.description.clone_from(&updated.description);
                existing.provider.clone_from(&updated.provider);
                existing.command.clone_from(&updated.command);
                existing.args.clone_from(&updated.args);
                existing.is_npx = updated.is_npx;
                let mut merged_env = updated.env.clone();
                for (k, v) in &existing.env {
                    merged_env.insert(k.clone(), v.clone());
                }
                existing.env = merged_env;
            }
        }
        if !found_any {
            self.installed_agents.push(updated);
        }
        self.save_agents();
    }

    pub fn start_periodic_auto_update(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            // Initial check 3 seconds after startup.
            cx.background_executor()
                .timer(std::time::Duration::from_secs(3))
                .await;
            loop {
                Self::run_auto_update_pass(&this, cx).await;
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3600))
                    .await;
            }
        });
        self.auto_update_task = Some(task);
    }

    async fn run_auto_update_pass(this: &gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp) {
        let Ok((cached, cache_fresh)) = this.read_with(cx, |store, _| {
            let cached = store.registry_agents.clone();
            let cache_fresh =
                store.registry_fetched_at > 0 && is_cache_fresh(store.registry_fetched_at);
            (cached, cache_fresh)
        }) else {
            return;
        };

        let fetch_result = run_on_tokio(async move {
            fetch_registry(DEFAULT_REGISTRY_URL, cached, cache_fresh, false).await
        })
        .await
        .and_then(|res| res);

        let Ok(agents) = fetch_result else {
            return;
        };

        let Ok(candidates) = this.update(cx, |store, cx| {
            store.registry_agents = agents;
            store.registry_fetched_at = u64::try_from(unix_now_secs()).unwrap_or(0);
            store.save_registry();
            store.sync_registry_icons(cx);

            let candidates: Vec<ACPRegistryAgentEntry> = store
                .registry_agents
                .iter()
                .filter(|entry| {
                    store.has_update_available(entry)
                        && !store.is_agent_in_active_use(&entry.id)
                        && !store.updating_agent_ids.contains(&entry.id)
                        && store.installing_agent_id.as_deref() != Some(entry.id.as_str())
                })
                .cloned()
                .collect();
            cx.notify();
            candidates
        }) else {
            return;
        };

        let bin_dir = default_bin_dir();
        for entry in candidates {
            let entry_id = entry.id.clone();
            let still_eligible = this
                .update(cx, |store, cx| {
                    if store.is_agent_in_active_use(&entry_id)
                        || store.installing_agent_id.as_deref() == Some(entry_id.as_str())
                    {
                        return false;
                    }
                    store.updating_agent_ids.insert(entry_id.clone());
                    cx.notify();
                    true
                })
                .unwrap_or(false);

            if !still_eligible {
                continue;
            }

            let bin_dir_c = bin_dir.clone();
            let install_res =
                run_on_tokio(async move { install_agent(&entry, &bin_dir_c, None).await })
                    .await
                    .and_then(|res| res);

            let updated = this.update(cx, |store, cx| {
                store.updating_agent_ids.remove(&entry_id);
                if let Ok(installed) = install_res {
                    store.apply_installed_agent_update(installed);
                }
                cx.notify();
            });
            if updated.is_err() {
                break;
            }
        }
    }
}
