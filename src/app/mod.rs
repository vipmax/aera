//! The root view: toolbar, panels, dividers and global actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aera_agent_chat::{
    AgentPanel, AgentSessionStore, ChatTheme, MarkdownInlineQuoteRequest, MarkdownQuoteCallbacks,
    OpenedMarkdownInlineQuote, OpenedTerminalInlineQuote, SessionPersistenceCallbacks,
    TerminalInlineQuoteRequest, TerminalQuoteCallbacks, WorktreeOption,
};
use aera_markdown_preview::{
    MarkdownInlineQuoteSlot, MarkdownPreviewEvent, MarkdownPreviewTheme, MarkdownPreviewView,
    MarkdownQuoteHighlightRange, is_markdown_path,
};
use aera_multibuffer::{
    DisplayMap, FileDiffStatus, MultiBuffer, MultiBufferEvent, MultiBufferTheme, MultiBufferView,
};
use aera_terminal::{
    LINE_HEIGHT as TERMINAL_LINE_HEIGHT, TerminalInlineQuoteBlock, TerminalInlineQuoteSlot,
    TerminalOptions, TerminalPanel, TerminalPanelEvent, TerminalQuoteHighlightRange, TerminalTheme,
};
use aera_ui::{SubmitPrompt, TextInput};
use gpui::{
    App, AppContext as _, ClipboardItem, Context, CursorStyle, Entity, ExternalPaths, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, Menu, MenuItem, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions, Render,
    StatefulInteractiveElement as _, Styled, Window, actions, div, prelude::FluentBuilder as _, px,
    uniform_list,
};

use crate::content::PanelContent;
use crate::files::{
    CleanFileLoad, FileEntry, FileSearchRequest, FileTreeState, RepoPathMode, VisibleFileRow,
    load_clean_file_buffer, load_directories_batch, repo_relative_path, search_project_files,
    try_load_clean_file_buffer,
};
use crate::git::{ComparisonTarget, GitBranchMetadata, GitChangeStatus, GitChangedFile};
use crate::global_search::GlobalSearchState;
use crate::history::{
    GitCommit, GraphLayout, HISTORY_BATCH_SIZE, build_graph_layout,
    calculate_graph_rows_with_search, now_unix_seconds, read_commit_files, read_commits,
};
use crate::history_view::{
    CommitContextMenuCallbacks, CommitContextMenuState, CommitDetailPopoverState, CommitDiffState,
    CommitPopoverCallbacks, HistoryRowCallbacks, HistoryState, render_commit_context_menu,
    render_commit_detail_popover, render_history_row,
};
use crate::icons::Icon;
use crate::layout::{DIVIDER_WIDTH, Layout, PanelId};
use crate::markdown_preview::{
    ActiveMarkdownPreview, FileContextMenuCallbacks, FileContextMenuState,
    changed_paths_match_preview, extract_file_text_from_multibuffer,
    markdown_candidate_in_multibuffer, relative_display_path, render_file_context_menu,
    render_markdown_preview_header_extra, resolve_project_file_path,
};
use crate::panel::{EventHandler, PanelEvent, PanelView};
use crate::project_backend::{
    LocalProjectBackend, ProjectBackend, ProjectTarget, ProjectWatcherHandle, RemoteProjectBackend,
    RemoteTurnDiffBackend, WriteFileError, expand_remote_tilde, normalize_lexical_path,
};
use crate::settings::{
    AppSettings, DEFAULT_UI_ZOOM, DockBounceMode, MAX_FONT_SIZE, MAX_LINE_HEIGHT, MAX_UI_ZOOM,
    MIN_FONT_SIZE, MIN_LINE_HEIGHT, MIN_UI_ZOOM, TerminalModeSetting, UI_ZOOM_STEP,
    YamlSettingsBundle, chat_theme_from, markdown_preview_theme_from, multibuffer_theme_from,
};
use crate::storage::{AppDatabase, StartupSnapshot};
use crate::theme::Theme;
use crate::watcher::{RepoWatchEvent, RepoWatcher, SingleFileWatcher};
use crate::widgets::{ActionChip, IconButton};
use crate::workspace::{Divider, Workspace};

actions!(
    aera,
    [
        Quit,
        OpenProject,
        ToggleLeftPanel,
        ToggleCenterPanel,
        ToggleRightPanel,
        ResetPanels,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        GlobalSearch,
        OpenSettings,
        ToggleMarkdownPreview,
        ToggleEditingLock,
        SaveFiles
    ]
);

/// Key context of the root view; scopes the panel shortcuts.
const KEY_CONTEXT: &str = "AeraApp";
const TOOLBAR_HEIGHT: f32 = 44.0;
/// Room reserved for the macOS traffic-light buttons.
const TRAFFIC_LIGHTS_INSET: f32 = 88.0;

fn toolbar_height(window: &Window) -> f32 {
    (TOOLBAR_HEIGHT * aera_ui::rem_scale(window)).max(TOOLBAR_HEIGHT)
}

/// Registers global key bindings, the menu bar and application-level actions.
pub fn init(cx: &mut App) {
    aera_ui::init(cx);
    aera_agent_chat::init(cx);
    #[cfg(target_os = "macos")]
    aera_agent_chat::set_inline_video_backend(
        Arc::new(crate::video_player::MacInlineVideoBackend),
        cx,
    );
    aera_multibuffer::init(cx);
    aera_markdown_preview::init(cx);
    aera_terminal::init(cx);
    bind_keys(cx);
    set_menus(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        aera_ui::key_binding(cx, "secondary-q", Quit, None),
        aera_ui::key_binding(cx, "secondary-o", OpenProject, None),
        aera_ui::key_binding(cx, "secondary-1", ToggleLeftPanel, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-2", ToggleCenterPanel, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-3", ToggleRightPanel, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-alt-0", ResetPanels, Some(KEY_CONTEXT)),
        aera_ui::key_binding(cx, "secondary-=", ZoomIn, None),
        aera_ui::key_binding(cx, "secondary-+", ZoomIn, None),
        aera_ui::key_binding(cx, "secondary-shift-=", ZoomIn, None),
        aera_ui::key_binding(cx, "secondary--", ZoomOut, None),
        aera_ui::key_binding(cx, "secondary-_", ZoomOut, None),
        aera_ui::key_binding(cx, "secondary-shift--", ZoomOut, None),
        aera_ui::key_binding(cx, "secondary-0", ResetZoom, None),
        aera_ui::key_binding(cx, "secondary-shift-f", GlobalSearch, None),
        aera_ui::key_binding(cx, "secondary-,", OpenSettings, None),
        aera_ui::key_binding(cx, "secondary-e", ToggleMarkdownPreview, Some(KEY_CONTEXT)),
        aera_ui::key_binding(
            cx,
            "secondary-shift-l",
            ToggleEditingLock,
            Some(KEY_CONTEXT),
        ),
        aera_ui::key_binding(cx, "secondary-s", SaveFiles, Some(KEY_CONTEXT)),
    ]);
}

fn set_menus(cx: &mut App) {
    cx.set_menus(vec![Menu {
        name: "aera".into(),
        items: vec![
            MenuItem::action("Open Project...", OpenProject),
            MenuItem::separator(),
            MenuItem::action("Toggle Left Panel", ToggleLeftPanel),
            MenuItem::action("Toggle Center Panel", ToggleCenterPanel),
            MenuItem::action("Toggle Right Panel", ToggleRightPanel),
            MenuItem::action("Show All Panels", ResetPanels),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Reset Zoom", ResetZoom),
            MenuItem::separator(),
            MenuItem::action("Settings...", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ],
        disabled: false,
    }]);
}

#[cfg(test)]
use aera_ui::compute_vertical_thumb;

pub(crate) use aera_ui::OverlayScrollbar;

fn viewport_width(window: &Window) -> f32 {
    let (left_inset, right_inset) = csd::horizontal_insets(window.window_decorations());
    (f32::from(window.viewport_size().width) - left_inset - right_inset).max(1.0)
}

fn terminal_theme_from(theme: &Theme) -> TerminalTheme {
    TerminalTheme {
        is_dark: theme.is_dark,
        background: theme.background,
        foreground: theme.foreground,
        gutter_foreground: theme.gutter_foreground,
        accent: theme.accent,
        input_background: theme.current_line_background,
        header_background: theme.header_background,
        header_border: theme.header_border,
        selection_background: theme.selection_background,
        cursor_color: theme.accent,
        success: theme.diff_added_gutter,
        failure: theme.diff_deleted_gutter,
        warning: theme.diff_modified_gutter,
    }
}

fn panel_icon(id: PanelId, open: bool) -> Icon {
    match (id, open) {
        (PanelId::Left, true) => Icon::PanelLeftOpen,
        (PanelId::Left, false) => Icon::PanelLeftClosed,
        (PanelId::Center, true) => Icon::PanelCenterOpen,
        (PanelId::Center, false) => Icon::PanelCenterClosed,
        (PanelId::Right, true) => Icon::PanelRightOpen,
        (PanelId::Right, false) => Icon::PanelRightClosed,
    }
}

struct ReviewState {
    view: Entity<MultiBufferView>,
    file_count: usize,
    additions: usize,
    deletions: usize,
    turn_key: Option<(gpui::EntityId, i32)>,
    turn_label: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct RemoteSaveConflict {
    pub(crate) rel_path: String,
    pub(crate) full_path: PathBuf,
}

#[derive(Clone, Debug)]
pub(crate) struct SettingsStatusMessage {
    pub(crate) text: String,
    pub(crate) is_error: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorMode {
    Code,
    GlobalSearch,
    MarkdownPreview,
}

#[derive(Default)]
pub(crate) struct PanelSlot {
    pub(crate) agent: Option<Entity<AgentPanel>>,
    pub(crate) terminal: Option<Entity<TerminalPanel>>,
    pub(crate) editor: Option<Entity<MultiBufferView>>,
    pub(crate) global_search: Option<GlobalSearchState>,
    pub(crate) markdown_preview: Option<ActiveMarkdownPreview>,
    pub(crate) markdown_preview_generation: u64,
}

impl PanelSlot {
    pub(crate) fn editor_mode(&self) -> EditorMode {
        if self.global_search.as_ref().is_some_and(|gs| gs.active) {
            EditorMode::GlobalSearch
        } else if self.markdown_preview.is_some() {
            EditorMode::MarkdownPreview
        } else {
            EditorMode::Code
        }
    }

    pub(crate) fn clear_markdown_preview(&mut self) -> Option<ActiveMarkdownPreview> {
        self.markdown_preview_generation = self.markdown_preview_generation.wrapping_add(1);
        self.markdown_preview.take()
    }
}

#[derive(Default)]
pub(crate) struct PanelSlots([PanelSlot; 3]);

impl PanelSlots {
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, PanelSlot> {
        self.0.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> std::slice::IterMut<'_, PanelSlot> {
        self.0.iter_mut()
    }
}

impl std::ops::Index<PanelId> for PanelSlots {
    type Output = PanelSlot;

    fn index(&self, id: PanelId) -> &Self::Output {
        &self.0[id.index()]
    }
}

impl std::ops::IndexMut<PanelId> for PanelSlots {
    fn index_mut(&mut self, id: PanelId) -> &mut Self::Output {
        &mut self.0[id.index()]
    }
}

impl std::ops::Index<usize> for PanelSlots {
    type Output = PanelSlot;

    fn index(&self, idx: usize) -> &Self::Output {
        &self.0[idx]
    }
}

impl std::ops::IndexMut<usize> for PanelSlots {
    fn index_mut(&mut self, idx: usize) -> &mut Self::Output {
        &mut self.0[idx]
    }
}

pub(crate) struct SettingsUiState {
    pub(crate) popup_open: bool,
    pub(crate) search_open: bool,
    pub(crate) search_input: Entity<TextInput>,
    pub(crate) shell_input: Entity<TextInput>,
    pub(crate) system_prompt_input: Entity<TextInput>,
    pub(crate) system_prompt_scroll_handle: gpui::ScrollHandle,
    pub(crate) selected_role_id: Option<String>,
    pub(crate) creating_new_role: bool,
    pub(crate) role_name_input: Entity<TextInput>,
    pub(crate) role_desc_input: Entity<TextInput>,
    pub(crate) role_prompt_input: Entity<TextInput>,
    pub(crate) role_prompt_scroll_handle: gpui::ScrollHandle,
    pub(crate) role_draft_mode: aera_agent_chat::AgentSystemPromptMode,
    pub(crate) theme_picker_open: bool,
    pub(crate) theme_scroll_handle: gpui::ScrollHandle,
    pub(crate) scroll_handle: gpui::ScrollHandle,
    pub(crate) status: Option<SettingsStatusMessage>,
}

pub(crate) struct ProjectPopoverState {
    pub(crate) recent_projects: Vec<String>,
    pub(crate) recent_project_mru: Vec<String>,
    pub(crate) open: bool,
    pub(crate) tab: ProjectPopoverTab,
    pub(crate) recent_filter_input: Entity<TextInput>,
    pub(crate) path_input: Entity<TextInput>,
    pub(crate) remote_path_input: Entity<TextInput>,
    pub(crate) selected_host_id: Option<String>,
    pub(crate) agents_drawer_host_id: Option<String>,
    pub(crate) ssh_config_candidates: Vec<aera_remote::client::SshConfigHostEntry>,
    pub(crate) ssh_candidates_scroll_handle: gpui::ScrollHandle,
    pub(crate) add_host_open: bool,
    pub(crate) editing_host_id: Option<String>,
    pub(crate) host_name_input: Entity<TextInput>,
    pub(crate) host_target_input: Entity<TextInput>,
    pub(crate) host_port_input: Entity<TextInput>,
    pub(crate) host_identity_input: Entity<TextInput>,
    pub(crate) host_cwd_input: Entity<TextInput>,
    pub(crate) host_auto_sync_profiles: bool,
    pub(crate) host_upload_over_ssh: bool,
    pub(crate) error: Option<String>,
    pub(crate) scroll_handle: gpui::ScrollHandle,
    pub(crate) remote_browser: RemoteFolderBrowserState,
}

impl ProjectPopoverState {
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.error = None;
        self.remote_browser.close();
    }
}

pub(crate) struct BranchPopoverState {
    pub(crate) metadata: GitBranchMetadata,
    pub(crate) comparison_target: ComparisonTarget,
    pub(crate) open: bool,
    pub(crate) filter_input: Entity<TextInput>,
    pub(crate) new_worktree_open: bool,
    pub(crate) new_worktree_branch_input: Entity<TextInput>,
    pub(crate) new_worktree_base_input: Entity<TextInput>,
    pub(crate) worktree_creating: bool,
    pub(crate) worktree_error: Option<String>,
    pub(crate) scroll_handle: gpui::ScrollHandle,
}

pub(crate) struct ChangesPanelState {
    pub(crate) git_files: Vec<GitChangedFile>,
    pub(crate) search_open: bool,
    pub(crate) search_input: Entity<TextInput>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesInlineEdit {
    CreateFile {
        parent_dir: PathBuf,
    },
    CreateFolder {
        parent_dir: PathBuf,
    },
    Rename {
        target_path: Arc<Path>,
        is_dir: bool,
    },
}

pub(crate) struct FilesPanelState {
    pub(crate) tree: FileTreeState,
    pub(crate) search_open: bool,
    pub(crate) search_input: Entity<TextInput>,
    pub(crate) search_task: Option<gpui::Task<()>>,
    pub(crate) manually_opened: HashSet<String>,
    pub(crate) reload_in_flight: bool,
    pub(crate) reload_pending: bool,
    pub(crate) inline_edit: Option<Box<FilesInlineEdit>>,
    pub(crate) inline_input: Entity<TextInput>,
    pub(crate) inline_focus_sub: Option<gpui::Subscription>,
    pub(crate) selected_target_dir: Option<PathBuf>,
    pub(crate) error_message: Option<gpui::SharedString>,
    #[cfg(test)]
    pub(crate) test_trash_dir: Option<PathBuf>,
}

pub struct AeraApp {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) panel_focus_handles: [FocusHandle; 3],
    db: Option<AppDatabase>,
    pub(crate) workspace: Workspace,
    pub(crate) theme: &'static Theme,
    pub(crate) settings: AppSettings,
    pub(crate) settings_ui: SettingsUiState,
    pub(crate) agent_store: Entity<AgentSessionStore>,
    pub(crate) slots: PanelSlots,
    /// Per-project terminal panel pool so switching between local and remote projects
    /// preserves live terminal tabs, running processes, and scrollback.
    pub(crate) terminal_panels_by_project: HashMap<(PanelId, String), Entity<TerminalPanel>>,
    pub(crate) active_terminal_project_key: Option<String>,
    pub(crate) conversations_path: Option<PathBuf>,
    pub(crate) project_path: Option<PathBuf>,
    pub(crate) active_remote_project: Option<crate::remote_acp::RemoteProjectTarget>,
    pub(crate) remote_registry: Arc<crate::remote_acp::SharedRemoteHosts>,
    pub(crate) remote_hosts: Vec<crate::storage::RemoteHostRecord>,
    pub(crate) remote_projects: Vec<crate::storage::RemoteProjectRecord>,
    pub(crate) remote_host_meta: HashMap<String, crate::remote_acp::HostUiMeta>,
    pub(crate) remote_host_watcher_tasks: HashMap<String, gpui::Task<()>>,
    pub(crate) remote_file_hashes: HashMap<String, [u8; 32]>,
    pub(crate) remote_save_conflicts: HashMap<String, RemoteSaveConflict>,
    pub(crate) remote_save_in_flight: HashMap<aera_multibuffer::BufferId, u64>,
    pub(crate) project_popover: ProjectPopoverState,
    pub(crate) branch_popover: BranchPopoverState,
    pub(crate) repo_root: Option<PathBuf>,
    pub(crate) canonical_repo_root: Option<PathBuf>,
    pub(crate) remote_git_probed_target: Option<PathBuf>,
    repo_generation: u64,
    multi_buffer: Arc<MultiBuffer>,
    display_map: Arc<DisplayMap>,
    pub(crate) multibuffer_theme: Arc<MultiBufferTheme>,
    pub(crate) markdown_preview_theme: Arc<MarkdownPreviewTheme>,
    last_focused_editor_panel: Option<PanelId>,
    last_focused_agent_panel: Option<PanelId>,
    pub(crate) is_editing_locked: bool,
    autosave_task: Option<gpui::Task<()>>,
    file_context_menu: Option<Box<FileContextMenuState>>,
    pending_focus: Option<FocusHandle>,
    review_state: Option<ReviewState>,
    image_viewer: Option<Entity<aera_agent_chat::ImageViewerModal>>,
    image_viewer_sub: Option<gpui::Subscription>,
    #[cfg(target_os = "macos")]
    video_viewer: Option<Entity<crate::video_viewer::VideoViewerModal>>,
    #[cfg(target_os = "macos")]
    video_viewer_sub: Option<gpui::Subscription>,
    #[cfg(target_os = "macos")]
    video_open_task: Option<gpui::Task<()>>,
    commit_diff: Option<CommitDiffState>,
    commit_diff_generation: u64,
    history: HistoryState,
    pub(crate) changes: ChangesPanelState,
    pub(crate) files: FilesPanelState,
    pub(crate) projects_panel: ProjectsPanelState,
    repo_watcher: Option<ProjectWatcherHandle>,
    watcher_task: Option<gpui::Task<()>>,
    #[cfg(test)]
    disable_live_file_watcher: bool,
    #[cfg(test)]
    disable_terminal_pty: bool,
    #[expect(dead_code, reason = "kept alive to hold window bounds subscription")]
    window_bounds_sub: gpui::Subscription,
    window_bounds_task: Option<gpui::Task<()>>,
    #[expect(dead_code, reason = "kept alive to hold app quit flush subscription")]
    quit_sub: gpui::Subscription,
    pub(crate) update_state: crate::update::UpdateState,
    pub(crate) update_badge_dismissed: bool,
    pub(crate) update_generation: u64,
    pub(crate) update_poll_task: Option<gpui::Task<()>>,
    pub(crate) update_restart_in_flight: bool,
    pub(crate) toolbar_window_drag_armed: bool,
}

mod branch_popover;
mod changes_panel;
mod csd;
mod editor;
mod files_panel;
mod history_panel;
mod markdown;
mod project_popover;
mod projects_panel;
mod remote;
mod remote_browser;
mod review;

use projects_panel::ProjectsPanelState;
use remote::ProjectPopoverTab;
use remote_browser::RemoteFolderBrowserState;
mod settings_panel;
#[cfg(test)]
mod tests;
mod toolbar;
mod updates;

fn local_worktree_creator(base_root: &Path) -> Result<WorktreeOption, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_secs() % 100_000);
    let branch = format!("agent-{ts}");
    let path = crate::git::create_worktree(base_root, &branch, None)?;
    Ok(WorktreeOption {
        path,
        branch,
        is_main: false,
    })
}

fn install_agent_store_project_resolvers(
    store: &mut AgentSessionStore,
    remote_registry: &Arc<crate::remote_acp::SharedRemoteHosts>,
) {
    let registry_for_diff = Arc::clone(remote_registry);
    store.set_turn_diff_backend_resolver(move |remote_ctx| {
        if let Some(ctx) = remote_ctx {
            let client = registry_for_diff.get_client(&ctx.host_id)?;
            Some(Arc::new(RemoteTurnDiffBackend {
                default_repo_root: ctx.remote_cwd.clone(),
                client,
            }))
        } else {
            Some(Arc::new(crate::git::GitTurnDiffBackend))
        }
    });

    let registry_for_wt = Arc::clone(remote_registry);
    store.set_worktree_creator(move |base_root| {
        let raw_base = crate::project_backend::path_to_remote_string(base_root);
        if let Some((host_id, base_str)) = crate::remote_acp::parse_remote_storage_key(&raw_base) {
            let Some(client) = registry_for_wt.get_client(&host_id) else {
                return Err("Connect to the remote host before creating a worktree.".to_string());
            };
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_secs() % 100_000);
            let branch = format!("agent-{ts}");
            let branch_clone = branch.clone();
            let created_path =
                futures::executor::block_on(crate::remote_acp::spawn_on_tokio(async move {
                    client
                        .git_create_worktree(base_str, branch_clone, None)
                        .await
                }))
                .map_err(|err| err.to_string())?
                .map_err(|err| err.message)?;
            let storage_key = crate::remote_acp::encode_remote_storage_key(&host_id, &created_path);
            return Ok(WorktreeOption {
                path: PathBuf::from(storage_key),
                branch,
                is_main: false,
            });
        }
        local_worktree_creator(base_root)
    });
}

impl AeraApp {
    pub fn new(
        db: Option<AppDatabase>,
        startup: StartupSnapshot,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_settings = startup.agent_settings;
        let mut recent_projects = startup.recent_projects;
        let pinned_sessions = startup.pinned_sessions;
        let project_order = startup.project_order;
        let remote_hosts = startup.remote_hosts;
        let remote_projects = startup.remote_projects;
        let remote_registry = Arc::new(crate::remote_acp::SharedRemoteHosts::default());
        remote_registry.set_saved_hosts(&remote_hosts);
        let settings = AppSettings::from_json_str(startup.app_settings_json.as_deref());
        let startup_remote_key = if settings.restore_last_project {
            startup
                .current_project
                .as_deref()
                .filter(|raw| {
                    crate::remote_acp::parse_remote_storage_key(raw)
                        .is_some_and(|(hid, _)| remote_hosts.iter().any(|h| h.id == hid))
                })
                .map(str::to_string)
        } else {
            None
        };
        let saved_current = if settings.restore_last_project && startup_remote_key.is_none() {
            startup
                .current_project
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
        } else {
            None
        };
        let raw_conversations_dir = crate::storage::default_conversations_dir();
        let project_path = if startup_remote_key.is_some() {
            None
        } else {
            crate::storage::resolve_startup_project(
                saved_current,
                std::env::current_dir().ok(),
                aera_ui::home_dir().as_deref(),
                raw_conversations_dir.clone(),
            )
        };
        let conversations_path =
            raw_conversations_dir.map(|dir| aera_ui::canonicalize_path(&dir).unwrap_or(dir));
        if let Some(ref p) = project_path {
            let s = p.to_string_lossy().to_string();
            recent_projects.retain(|item| item != &s);
            recent_projects.insert(0, s);
            recent_projects.truncate(20);
        }
        let mut recent_project_mru: Vec<String> = Vec::new();
        for key in startup.recent_project_mru {
            let valid = if crate::remote_acp::parse_remote_storage_key(&key).is_some() {
                remote_projects.iter().any(|rp| {
                    crate::remote_acp::encode_remote_storage_key(&rp.host_id, &rp.remote_path)
                        == key
                })
            } else {
                recent_projects.iter().any(|lp| lp == &key)
            };
            if valid && !recent_project_mru.iter().any(|existing| existing == &key) {
                recent_project_mru.push(key);
            }
        }
        for lp in &recent_projects {
            if !recent_project_mru.iter().any(|existing| existing == lp) {
                recent_project_mru.push(lp.clone());
            }
        }
        for rp in &remote_projects {
            let key = crate::remote_acp::encode_remote_storage_key(&rp.host_id, &rp.remote_path);
            if !recent_project_mru.iter().any(|existing| existing == &key) {
                recent_project_mru.push(key);
            }
        }
        if let Some(ref remote_key) = startup_remote_key {
            recent_project_mru.retain(|k| k != remote_key);
            recent_project_mru.insert(0, remote_key.clone());
        } else if let Some(ref p) = project_path {
            let key = p.to_string_lossy().to_string();
            recent_project_mru.retain(|k| k != &key);
            recent_project_mru.insert(0, key);
        }
        recent_project_mru.truncate(60);

        let db_for_agent_setting = db.clone();
        let session_db_for_store = db.clone();
        let agent_store = cx.new(|cx| {
            let mut store = AgentSessionStore::new_with_settings(
                initial_settings,
                move |key, value| {
                    if let Some(db) = db_for_agent_setting.as_ref() {
                        db.save_agent_setting(key.to_string(), value.to_string());
                    }
                },
                cx,
            );
            store.set_turn_diff_backend(
                Some(std::sync::Arc::new(crate::git::GitTurnDiffBackend)),
                cx,
            );
            store.set_remote_connector(Some(Arc::new(
                crate::remote_acp::AeraRemoteConnector::new(Arc::clone(&remote_registry)),
            )));
            let labels: std::collections::BTreeMap<String, String> = remote_hosts
                .iter()
                .map(|h| (h.id.clone(), h.name.clone()))
                .collect();
            store.set_remote_host_labels(labels, cx);
            store.set_file_icon_providers(
                Some(Arc::new(aera_file_icons::render_file_icon)),
                Some(Arc::new(aera_file_icons::paint_file_icon)),
                cx,
            );
            install_agent_store_project_resolvers(&mut store, &remote_registry);
            let db_for_load = session_db_for_store.clone();
            let db_for_by_id = session_db_for_store.clone();
            let db_for_payload = session_db_for_store.clone();
            let db_for_items = session_db_for_store.clone();
            let db_for_tool_blob = session_db_for_store.clone();
            let db_for_search = session_db_for_store.clone();
            let db_for_save = session_db_for_store.clone();
            let db_for_rename = session_db_for_store.clone();
            let db_for_delete = session_db_for_store;
            store.set_saved_session_by_id_loader(move |id| {
                db_for_by_id
                    .as_ref()
                    .and_then(|db| db.load_agent_session_by_id(id))
            });
            store.set_session_payload_loader(move |id| {
                db_for_payload
                    .as_ref()
                    .and_then(|db| db.load_agent_session_payload(id))
            });
            store.set_session_persistence(
                SessionPersistenceCallbacks {
                    load: Arc::new(move |cwds| {
                        db_for_load
                            .as_ref()
                            .map_or_default(|db| db.load_agent_sessions(cwds))
                    }),
                    load_items: Arc::new(move |id| {
                        db_for_items
                            .as_ref()
                            .and_then(|db| db.load_agent_session_items(id))
                    }),
                    load_tool_blob: Arc::new(move |hash| {
                        db_for_tool_blob
                            .as_ref()
                            .and_then(|db| db.load_agent_tool_blob(hash))
                    }),
                    search_snippets: Arc::new(move |cwds, query| {
                        db_for_search
                            .as_ref()
                            .map_or_default(|db| db.search_agent_session_snippets(cwds, query))
                    }),
                    save: Arc::new(move |payload: aera_agent_chat::SessionSavePayload| {
                        if let Some(db) = db_for_save.as_ref() {
                            db.upsert_agent_session_payload(
                                payload.meta,
                                payload.session,
                                payload.tool_blobs,
                            );
                        }
                    }),
                    rename: Arc::new(move |id: &str, title: &str| {
                        if let Some(db) = db_for_rename.as_ref() {
                            db.rename_agent_session(id.to_string(), title.to_string());
                        }
                    }),
                    delete: Arc::new(move |id: &str| {
                        if let Some(db) = db_for_delete.as_ref() {
                            db.delete_agent_session(id.to_string());
                        }
                    }),
                },
                cx,
            );
            store
        });
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::ReviewDiffsRequested, cx| {
                this.open_review_diffs(ev, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &agent_store,
            window,
            |this, _, ev: &aera_agent_chat::SubagentPanelNavigation, window, cx| {
                if ev.open_in_new_panel {
                    this.open_subagent_in_adjacent_panel(
                        ev.root_session_id,
                        ev.source_subagent_id.as_deref(),
                        ev.target_subagent_id.clone(),
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, _: &aera_agent_chat::WorkingTreeChanged, cx| {
                this.reload_repo(cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::OpenImageViewerRequested, cx| {
                this.open_image_viewer(ev.clone(), cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::PreviewMarkdownRequested, cx| {
                this.open_markdown_preview_by_rel_path(&ev.path, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::OpenFileRequested, cx| {
                this.open_chat_file_link_in_multibuffer(&ev.path, ev.line, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::FilePathActionRequested, cx| {
                this.handle_chat_file_path_action(&ev.path, ev.action, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::AgentAttentionRequested, cx| {
                this.handle_agent_attention_requested(*ev, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::ProjectSelectionRequested, cx| {
                this.handle_project_selection_requested(ev, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, _: &aera_agent_chat::ManageRolesRequested, cx| {
                this.open_settings_for_roles(cx);
            },
        )
        .detach();
        cx.observe(&agent_store, |this, store, cx| {
            this.projects_panel.agent_store_revision =
                this.projects_panel.agent_store_revision.wrapping_add(1);
            let saved_rev = store.read(cx).saved_sessions_revision();
            if this.has_projects_panel_visible() {
                if saved_rev != this.projects_panel.last_observed_saved_revision {
                    this.projects_panel.last_observed_saved_revision = saved_rev;
                    this.refresh_projects_saved_sessions(cx);
                }
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, _: &aera_agent_chat::RemoteSessionsRefreshRequested, cx| {
                this.refresh_all_connected_remote_sessions(cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::RemoteSessionKillRequested, cx| {
                this.kill_remote_host_session(ev.host_id.clone(), ev.session_id.clone(), cx);
            },
        )
        .detach();

        let repo_root = project_path.as_deref().and_then(crate::git::find_repo_root);
        let canonical_repo_root = repo_root
            .as_deref()
            .and_then(|p| aera_ui::canonicalize_path(p).ok());
        let mut empty_mb = MultiBuffer::new();
        empty_mb.base_directory = repo_root.clone().or_else(|| project_path.clone());
        let empty_mb = Arc::new(empty_mb);
        let display_map = Arc::new(DisplayMap::from_shared(empty_mb.clone()));
        let theme = settings.resolved_theme();
        window.set_rem_size(px(settings.effective_rem_size()));
        let icon_scale = settings.effective_icon_scale();
        aera_ui::set_icon_scale(icon_scale);
        aera_file_icons::set_icon_scale(icon_scale);
        aera_agent_chat::set_aura_fps(settings.projects_aura_fps);
        let multibuffer_theme = Arc::new(multibuffer_theme_from(
            theme,
            settings.editor_font_size,
            settings.editor_line_height,
            settings.ui_zoom,
            settings.editor_font_weight,
        ));
        let markdown_preview_theme = Arc::new(markdown_preview_theme_from(
            theme,
            settings.editor_font_size,
            settings.ui_zoom,
        ));
        let chat_theme = chat_theme_from(
            theme,
            multibuffer_theme.clone(),
            settings.ui_zoom,
            settings.agent_chat_font_size,
            settings.agent_chat_font_weight,
            icon_scale,
        );
        ChatTheme::set_global(chat_theme.clone(), cx);
        let layout_widths = settings.chat_layout_widths();
        let smooth_scroll = settings.agent_chat_smooth_scroll;
        let system_prompt = settings.agent_system_prompt_config();
        let initial_roles = settings.agent_roles.clone();
        agent_store.update(cx, |store, cx| {
            store.set_external_image_viewer(true, cx);
            store.set_theme(chat_theme, cx);
            store.set_layout_widths(layout_widths, cx);
            store.set_smooth_scroll_enabled(smooth_scroll, cx);
            store.set_system_prompt(system_prompt, cx);
            store.set_roles(initial_roles, cx);
        });

        let mut repo_watcher = None;
        let mut watcher_task = None;
        if let Some(ref root) = repo_root {
            let root_clone = root.clone();
            cx.spawn(async move |this, cx| {
                let (snapshot, meta) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            crate::git::load_repo_snapshot(&root_clone),
                            crate::git::load_branch_metadata(&root_clone),
                        )
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if app.repo_generation != 0 {
                        return;
                    }
                    app.apply_branch_metadata(meta, cx);
                    app.apply_repo_snapshot(snapshot, cx);
                });
            })
            .detach();
        }
        if let Some(watch_root) = repo_root.clone().or_else(|| project_path.clone())
            && let Some((watcher, rx)) = RepoWatcher::start(watch_root.clone())
        {
            agent_store.update(cx, |store, cx| {
                store.set_watched_root(Some(watch_root), cx);
            });
            repo_watcher = Some(ProjectWatcherHandle::Local(watcher));
            watcher_task = Some(cx.spawn(async move |this, cx| {
                while let Ok(event) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| {
                        app.handle_repo_watch_event(event, cx);
                    });
                }
            }));
        }

        let observe_text_notify = |input: &Entity<TextInput>, cx: &mut Context<Self>| {
            let mut last_rev = input.read(cx).content_revision();
            cx.observe(input, move |_, ent, cx| {
                let rev = ent.read(cx).content_revision();
                if rev != last_rev {
                    last_rev = rev;
                    cx.notify();
                }
            })
            .detach();
        };

        let changes_search_input = cx.new(|cx| TextInput::new("Filter changes...", cx));
        observe_text_notify(&changes_search_input, cx);

        let projects_search_input = cx.new(|cx| TextInput::new("Filter projects & agents...", cx));
        observe_text_notify(&projects_search_input, cx);

        let projects_rename_input =
            cx.new(|cx| TextInput::new("Session name...", cx).with_compact(true));
        cx.subscribe(&projects_rename_input, |this, _, _: &SubmitPrompt, cx| {
            this.commit_project_session_rename(cx);
        })
        .detach();

        let history_search_input =
            cx.new(|cx| TextInput::new("Filter commits (message, author, hash)...", cx));
        let mut last_history_search_rev = history_search_input.read(cx).content_revision();
        cx.observe(&history_search_input, move |this, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev == last_history_search_rev {
                return;
            }
            last_history_search_rev = rev;
            let query = input.read(cx).value().to_string();
            this.trigger_history_search(&query, cx);
        })
        .detach();

        let files_inline_input = cx.new(|cx| TextInput::new("File name...", cx).with_compact(true));
        observe_text_notify(&files_inline_input, cx);
        cx.subscribe(&files_inline_input, |this, _, _: &SubmitPrompt, cx| {
            this.commit_files_inline_edit(cx);
        })
        .detach();

        let files_search_input = cx.new(|cx| TextInput::new("Filter files...", cx));
        let mut last_files_search_rev = files_search_input.read(cx).content_revision();
        cx.observe(&files_search_input, move |this, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev == last_files_search_rev {
                return;
            }
            last_files_search_rev = rev;
            let query = input.read(cx).value().to_string();
            this.update_files_search_query(&query, cx);
        })
        .detach();
        let mut files_tree = FileTreeState::default();
        if let Some(root_to_load) =
            files_tree.set_root(project_path.clone().or_else(|| repo_root.clone()))
        {
            let root_gen = files_tree.root_generation();
            let root_dir_opt = files_tree.root_dir().map(Path::to_path_buf);
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move {
                        load_directories_batch(vec![root_to_load], root_dir_opt.as_deref())
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.files.tree.apply_loaded_dirs(root_gen, loaded);
                    cx.notify();
                });
            })
            .detach();
        }

        let recent_filter_input =
            cx.new(|cx| TextInput::new("Filter projects...", cx).with_compact(true));
        observe_text_notify(&recent_filter_input, cx);
        cx.subscribe(&recent_filter_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_first_filtered_recent_project(cx);
        })
        .detach();

        let project_path_input = cx.new(|cx| TextInput::new("~/path/to/project or /Users/...", cx));
        observe_text_notify(&project_path_input, cx);
        cx.subscribe(&project_path_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_project_path(cx);
        })
        .detach();

        let remote_path_input = cx.new(|cx| TextInput::new("/path/on/server or ~/project", cx));
        observe_text_notify(&remote_path_input, cx);
        cx.subscribe(&remote_path_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_remote_folder(cx);
        })
        .detach();

        let host_name_input =
            cx.new(|cx| TextInput::new("Display name (e.g. gpu-box)", cx).with_compact(true));
        observe_text_notify(&host_name_input, cx);
        cx.subscribe(&host_name_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_add_host_form(cx);
        })
        .detach();
        let host_target_input =
            cx.new(|cx| TextInput::new("SSH target (user@host or alias)", cx).with_compact(true));
        observe_text_notify(&host_target_input, cx);
        cx.subscribe(&host_target_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_add_host_form(cx);
        })
        .detach();
        let host_port_input =
            cx.new(|cx| TextInput::new("Port (default 22)", cx).with_compact(true));
        observe_text_notify(&host_port_input, cx);
        cx.subscribe(&host_port_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_add_host_form(cx);
        })
        .detach();
        let host_identity_input =
            cx.new(|cx| TextInput::new("Identity file (optional)", cx).with_compact(true));
        observe_text_notify(&host_identity_input, cx);
        cx.subscribe(&host_identity_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_add_host_form(cx);
        })
        .detach();
        let host_cwd_input =
            cx.new(|cx| TextInput::new("Default remote path (optional)", cx).with_compact(true));
        observe_text_notify(&host_cwd_input, cx);
        cx.subscribe(&host_cwd_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_add_host_form(cx);
        })
        .detach();

        let mut remote_host_meta = HashMap::new();
        for rec in &remote_hosts {
            remote_host_meta.insert(
                rec.id.clone(),
                crate::remote_acp::HostUiMeta {
                    sync_mode: if rec.auto_sync_profiles {
                        aera_remote::protocol::profile::ProfileSyncMode::BidirectionalSync
                    } else {
                        aera_remote::protocol::profile::ProfileSyncMode::RemoteOnly
                    },
                    ..Default::default()
                },
            );
        }
        let default_selected_host_id = remote_hosts.first().map(|h| h.id.clone());

        let branch_filter_input = cx.new(|cx| TextInput::new("Filter branches...", cx));
        observe_text_notify(&branch_filter_input, cx);

        let new_worktree_branch_input = cx.new(|cx| TextInput::new("New branch name...", cx));
        observe_text_notify(&new_worktree_branch_input, cx);
        cx.subscribe(
            &new_worktree_branch_input,
            |this, _, _: &SubmitPrompt, cx| {
                this.create_new_worktree(cx);
            },
        )
        .detach();

        let new_worktree_base_input = cx.new(|cx| TextInput::new("Base ref (optional)", cx));
        observe_text_notify(&new_worktree_base_input, cx);
        cx.subscribe(&new_worktree_base_input, |this, _, _: &SubmitPrompt, cx| {
            this.create_new_worktree(cx);
        })
        .detach();

        let settings_search_input =
            cx.new(|cx| TextInput::new("Search settings...", cx).with_compact(true));
        observe_text_notify(&settings_search_input, cx);

        let settings_shell_input =
            cx.new(|cx| TextInput::new("System default ($SHELL)", cx).with_compact(true));
        if !settings.terminal_shell.is_empty() {
            let initial_shell = settings.terminal_shell.clone();
            settings_shell_input.update(cx, |input, cx| input.set_value(initial_shell, cx));
        }
        observe_text_notify(&settings_shell_input, cx);
        cx.subscribe(&settings_shell_input, |this, _, _: &SubmitPrompt, cx| {
            this.apply_terminal_shell_from_input(cx);
        })
        .detach();

        let settings_system_prompt_input = cx.new(|cx| {
            TextInput::new(
                "Global instructions for ACP agents... (Shift+Enter for newline)",
                cx,
            )
            .with_compact(true)
        });
        if !settings.agent_system_prompt.is_empty() {
            let initial_prompt = settings.agent_system_prompt.clone();
            settings_system_prompt_input
                .update(cx, |input, cx| input.set_value(initial_prompt, cx));
        }
        observe_text_notify(&settings_system_prompt_input, cx);
        cx.subscribe(
            &settings_system_prompt_input,
            |this, _, _: &SubmitPrompt, cx| {
                this.apply_agent_system_prompt_from_input(cx);
            },
        )
        .detach();

        let role_name_input =
            cx.new(|cx| TextInput::new("Role name (e.g. Code Reviewer)", cx).with_compact(true));
        observe_text_notify(&role_name_input, cx);
        let role_desc_input =
            cx.new(|cx| TextInput::new("Short description (optional)", cx).with_compact(true));
        observe_text_notify(&role_desc_input, cx);
        let role_prompt_input = cx.new(|cx| {
            TextInput::new("Instructions for this role… (Shift+Enter for newline)", cx)
                .with_compact(true)
        });
        observe_text_notify(&role_prompt_input, cx);
        cx.subscribe(&role_prompt_input, |this, _, _: &SubmitPrompt, cx| {
            this.save_role_draft(cx);
        })
        .detach();

        let db_for_bounds = db.clone();
        let window_bounds_sub = cx.observe_window_bounds(window, move |this, window, cx| {
            if window.is_fullscreen() || !this.settings.remember_window_bounds {
                return;
            }
            let b = window.bounds();
            let saved = crate::storage::SavedWindowBounds {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                width: f32::from(b.size.width),
                height: f32::from(b.size.height),
            };
            let db = db_for_bounds.clone();
            this.window_bounds_task = Some(cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                if let Some(db) = db {
                    db.save_window_bounds(saved);
                }
            }));
        });

        let mut history = HistoryState::new(history_search_input);
        history.graph_visible = settings.history_show_graph;

        let is_first_launch = startup.panels.is_none();
        let mut workspace = Workspace::from_startup(startup.panels, db.clone());
        if is_first_launch {
            workspace.select_content(PanelId::Left, PanelContent::Projects);
            workspace.select_content(PanelId::Center, PanelContent::Agent);
            workspace.hide(PanelId::Right);
        }

        let db_for_quit = db.clone();
        let mut app = Self {
            focus_handle: cx.focus_handle(),
            panel_focus_handles: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            db,
            workspace,
            theme,
            settings,
            settings_ui: SettingsUiState {
                popup_open: false,
                search_open: false,
                search_input: settings_search_input,
                shell_input: settings_shell_input,
                system_prompt_input: settings_system_prompt_input,
                system_prompt_scroll_handle: gpui::ScrollHandle::new(),
                selected_role_id: None,
                creating_new_role: false,
                role_name_input,
                role_desc_input,
                role_prompt_input,
                role_prompt_scroll_handle: gpui::ScrollHandle::new(),
                role_draft_mode: aera_agent_chat::AgentSystemPromptMode::Append,
                theme_picker_open: false,
                theme_scroll_handle: gpui::ScrollHandle::new(),
                scroll_handle: gpui::ScrollHandle::new(),
                status: None,
            },
            agent_store,
            slots: PanelSlots::default(),
            terminal_panels_by_project: HashMap::new(),
            active_terminal_project_key: None,
            conversations_path,
            project_path,
            active_remote_project: None,
            remote_registry,
            remote_hosts,
            remote_projects,
            remote_host_meta,
            remote_host_watcher_tasks: HashMap::new(),
            remote_file_hashes: HashMap::new(),
            remote_save_conflicts: HashMap::new(),
            remote_save_in_flight: HashMap::new(),
            project_popover: ProjectPopoverState {
                recent_projects,
                open: false,
                tab: if recent_project_mru.is_empty() {
                    ProjectPopoverTab::Local
                } else {
                    ProjectPopoverTab::Recent
                },
                recent_project_mru,
                recent_filter_input,
                path_input: project_path_input,
                remote_path_input,
                selected_host_id: default_selected_host_id,
                agents_drawer_host_id: None,
                ssh_config_candidates: Vec::new(),
                ssh_candidates_scroll_handle: gpui::ScrollHandle::new(),
                add_host_open: false,
                editing_host_id: None,
                host_name_input,
                host_target_input,
                host_port_input,
                host_identity_input,
                host_cwd_input,
                host_auto_sync_profiles: true,
                host_upload_over_ssh: false,
                error: None,
                scroll_handle: gpui::ScrollHandle::new(),
                remote_browser: RemoteFolderBrowserState::default(),
            },
            branch_popover: BranchPopoverState {
                metadata: GitBranchMetadata::default(),
                comparison_target: ComparisonTarget::WorkingTree,
                open: false,
                filter_input: branch_filter_input,
                new_worktree_open: false,
                new_worktree_branch_input,
                new_worktree_base_input,
                worktree_creating: false,
                worktree_error: None,
                scroll_handle: gpui::ScrollHandle::new(),
            },
            repo_root,
            canonical_repo_root,
            remote_git_probed_target: None,
            repo_generation: 0,
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            markdown_preview_theme,
            last_focused_editor_panel: None,
            last_focused_agent_panel: None,
            is_editing_locked: true,
            autosave_task: None,
            file_context_menu: None,
            pending_focus: None,
            review_state: None,
            image_viewer: None,
            image_viewer_sub: None,
            #[cfg(target_os = "macos")]
            video_viewer: None,
            #[cfg(target_os = "macos")]
            video_viewer_sub: None,
            #[cfg(target_os = "macos")]
            video_open_task: None,
            commit_diff: None,
            commit_diff_generation: 0,
            history,
            changes: ChangesPanelState {
                git_files: Vec::new(),
                search_open: false,
                search_input: changes_search_input,
            },
            files: FilesPanelState {
                tree: files_tree,
                search_open: false,
                search_input: files_search_input,
                search_task: None,
                manually_opened: HashSet::new(),
                reload_in_flight: false,
                reload_pending: false,
                inline_edit: None,
                inline_input: files_inline_input,
                inline_focus_sub: None,
                selected_target_dir: None,
                error_message: None,
                #[cfg(test)]
                test_trash_dir: None,
            },
            projects_panel: ProjectsPanelState::new(
                projects_search_input,
                projects_rename_input,
                pinned_sessions,
                project_order,
            ),
            repo_watcher,
            watcher_task,
            #[cfg(test)]
            disable_live_file_watcher: false,
            #[cfg(test)]
            disable_terminal_pty: false,
            window_bounds_sub,
            window_bounds_task: None,
            quit_sub: cx.on_app_quit(move |this, cx| {
                let mut pending_remote_saves = Vec::new();
                if this.active_remote_project.is_none() {
                    if this.multi_buffer.has_dirty_buffers() {
                        let _ = Arc::make_mut(&mut this.multi_buffer).save_all_dirty_buffers();
                    }
                } else if this.multi_buffer.has_dirty_buffers()
                    && let Some(ProjectBackend::Remote(remote_backend)) =
                        this.active_project_backend()
                {
                    let remote_root = PathBuf::from(&remote_backend.remote_root);
                    for snap in this.multi_buffer.prepare_external_saves() {
                        let rel_path = snap.file_path.as_ref();
                        if this.remote_save_conflicts.contains_key(rel_path) {
                            continue;
                        }
                        let full_path = snap
                            .full_disk_path
                            .unwrap_or_else(|| normalize_lexical_path(&remote_root.join(rel_path)));
                        let expected_sha256 = this.remote_file_hashes.get(rel_path).copied();
                        pending_remote_saves.push(crate::remote_acp::PendingRemoteSave {
                            client: Arc::clone(&remote_backend.client),
                            remote_path: crate::project_backend::path_to_remote_string(&full_path),
                            content: snap.content,
                            expected_sha256,
                        });
                    }
                }
                this.agent_store.update(cx, |store, cx| {
                    store.persist_pending_sessions(cx);
                });
                let entries = this.remote_registry.take_all_entries();
                let db = db_for_quit.clone();
                cx.background_executor().spawn(async move {
                    if !pending_remote_saves.is_empty() || !entries.is_empty() {
                        let _ = crate::remote_acp::spawn_on_tokio(async move {
                            crate::remote_acp::flush_remote_saves_and_shutdown(
                                pending_remote_saves,
                                entries,
                                std::time::Duration::from_millis(1500),
                                std::time::Duration::from_millis(1000),
                            )
                            .await;
                        })
                        .await;
                    }
                    if let Some(db) = db {
                        db.flush();
                    }
                })
            }),
            update_state: crate::update::UpdateState::Idle,
            update_badge_dismissed: false,
            update_generation: 0,
            update_poll_task: None,
            update_restart_in_flight: false,
            toolbar_window_drag_armed: false,
        };
        #[cfg(target_os = "windows")]
        cx.background_executor()
            .spawn(async {
                crate::update::cleanup_stale_update_artifacts();
            })
            .detach();
        if let Some(remote_key) = startup_remote_key {
            app.restore_startup_remote_project_if_any(Some(&remote_key), cx);
        } else if app.repo_root.is_some() {
            app.load_history_commits(true, cx);
        } else {
            app.sync_agent_store_worktrees(cx);
        }
        app.sync_agent_store_projects(cx);
        app.refresh_projects_saved_sessions(cx);
        app.sync_panel_entities(cx);
        app.spawn_startup_update_check(cx);
        app
    }

    #[cfg(test)]
    fn new_for_test(
        project_dir: PathBuf,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = AppSettings::default();
        let agent_store = cx.new(AgentSessionStore::new);
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::ReviewDiffsRequested, cx| {
                this.open_review_diffs(ev, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &agent_store,
            window,
            |this, _, ev: &aera_agent_chat::SubagentPanelNavigation, window, cx| {
                if ev.open_in_new_panel {
                    this.open_subagent_in_adjacent_panel(
                        ev.root_session_id,
                        ev.source_subagent_id.as_deref(),
                        ev.target_subagent_id.clone(),
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, _: &aera_agent_chat::WorkingTreeChanged, cx| {
                this.reload_repo(cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::OpenImageViewerRequested, cx| {
                this.open_image_viewer(ev.clone(), cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::PreviewMarkdownRequested, cx| {
                this.open_markdown_preview_by_rel_path(&ev.path, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::OpenFileRequested, cx| {
                this.open_chat_file_link_in_multibuffer(&ev.path, ev.line, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::FilePathActionRequested, cx| {
                this.handle_chat_file_path_action(&ev.path, ev.action, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::AgentAttentionRequested, cx| {
                this.handle_agent_attention_requested(*ev, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, ev: &aera_agent_chat::ProjectSelectionRequested, cx| {
                this.handle_project_selection_requested(ev, cx);
            },
        )
        .detach();
        cx.subscribe(
            &agent_store,
            |this, _, _: &aera_agent_chat::ManageRolesRequested, cx| {
                this.open_settings_for_roles(cx);
            },
        )
        .detach();
        cx.observe(&agent_store, |this, store, cx| {
            this.projects_panel.agent_store_revision =
                this.projects_panel.agent_store_revision.wrapping_add(1);
            let saved_rev = store.read(cx).saved_sessions_revision();
            if this.has_projects_panel_visible() {
                if saved_rev != this.projects_panel.last_observed_saved_revision {
                    this.projects_panel.last_observed_saved_revision = saved_rev;
                    this.refresh_projects_saved_sessions(cx);
                }
                cx.notify();
            }
        })
        .detach();

        let mut empty_mb = MultiBuffer::new();
        empty_mb.base_directory = Some(project_dir.clone());
        let empty_mb = Arc::new(empty_mb);
        let display_map = Arc::new(DisplayMap::from_shared(empty_mb.clone()));
        let theme = settings.resolved_theme();
        let multibuffer_theme = Arc::new(multibuffer_theme_from(
            theme,
            settings.editor_font_size,
            settings.editor_line_height,
            settings.ui_zoom,
            settings.editor_font_weight,
        ));
        let markdown_preview_theme = Arc::new(markdown_preview_theme_from(
            theme,
            settings.editor_font_size,
            settings.ui_zoom,
        ));
        let mut files_tree = FileTreeState::default();
        let _ = files_tree.set_root(Some(project_dir.clone()));

        let history_search_input = cx.new(|cx| TextInput::new("Filter commits...", cx));
        let mut history = HistoryState::new(history_search_input);
        history.graph_visible = settings.history_show_graph;

        let app = Self {
            focus_handle: cx.focus_handle(),
            panel_focus_handles: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            db: None,
            workspace: Workspace::default(),
            theme,
            settings,
            settings_ui: SettingsUiState {
                popup_open: false,
                search_open: false,
                search_input: cx.new(|cx| TextInput::new("Search settings...", cx)),
                shell_input: cx.new(|cx| TextInput::new("Shell...", cx)),
                system_prompt_input: cx.new(|cx| TextInput::new("System prompt...", cx)),
                system_prompt_scroll_handle: gpui::ScrollHandle::new(),
                selected_role_id: None,
                creating_new_role: false,
                role_name_input: cx.new(|cx| TextInput::new("Role name...", cx)),
                role_desc_input: cx.new(|cx| TextInput::new("Role description...", cx)),
                role_prompt_input: cx.new(|cx| TextInput::new("Role prompt...", cx)),
                role_prompt_scroll_handle: gpui::ScrollHandle::new(),
                role_draft_mode: aera_agent_chat::AgentSystemPromptMode::Append,
                theme_picker_open: false,
                theme_scroll_handle: gpui::ScrollHandle::new(),
                scroll_handle: gpui::ScrollHandle::new(),
                status: None,
            },
            agent_store,
            slots: PanelSlots::default(),
            terminal_panels_by_project: HashMap::new(),
            active_terminal_project_key: None,
            conversations_path: None,
            project_path: Some(project_dir.clone()),
            active_remote_project: None,
            remote_registry: Arc::default(),
            remote_hosts: Vec::new(),
            remote_projects: Vec::new(),
            remote_host_meta: HashMap::new(),
            remote_host_watcher_tasks: HashMap::new(),
            remote_file_hashes: HashMap::new(),
            remote_save_conflicts: HashMap::new(),
            remote_save_in_flight: HashMap::new(),
            project_popover: ProjectPopoverState {
                recent_projects: Vec::new(),
                recent_project_mru: Vec::new(),
                open: false,
                tab: ProjectPopoverTab::Local,
                recent_filter_input: cx
                    .new(|cx| TextInput::new("Filter...", cx).with_compact(true)),
                path_input: cx.new(|cx| TextInput::new("Path...", cx)),
                remote_path_input: cx.new(|cx| TextInput::new("Remote path...", cx)),
                selected_host_id: None,
                agents_drawer_host_id: None,
                ssh_config_candidates: Vec::new(),
                ssh_candidates_scroll_handle: gpui::ScrollHandle::new(),
                add_host_open: false,
                editing_host_id: None,
                host_name_input: cx.new(|cx| TextInput::new("Name...", cx)),
                host_target_input: cx.new(|cx| TextInput::new("Target...", cx)),
                host_port_input: cx.new(|cx| TextInput::new("Port...", cx)),
                host_identity_input: cx.new(|cx| TextInput::new("Key...", cx)),
                host_cwd_input: cx.new(|cx| TextInput::new("Cwd...", cx)),
                host_auto_sync_profiles: true,
                host_upload_over_ssh: false,
                error: None,
                scroll_handle: gpui::ScrollHandle::new(),
                remote_browser: RemoteFolderBrowserState::default(),
            },
            branch_popover: BranchPopoverState {
                metadata: GitBranchMetadata::default(),
                comparison_target: ComparisonTarget::WorkingTree,
                open: false,
                filter_input: cx.new(|cx| TextInput::new("Branch...", cx)),
                new_worktree_open: false,
                new_worktree_branch_input: cx.new(|cx| TextInput::new("New branch...", cx)),
                new_worktree_base_input: cx.new(|cx| TextInput::new("Base...", cx)),
                worktree_creating: false,
                worktree_error: None,
                scroll_handle: gpui::ScrollHandle::new(),
            },
            canonical_repo_root: aera_ui::canonicalize_path(&project_dir).ok(),
            repo_root: Some(project_dir),
            remote_git_probed_target: None,
            repo_generation: 0,
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            markdown_preview_theme,
            last_focused_editor_panel: None,
            last_focused_agent_panel: None,
            is_editing_locked: true,
            autosave_task: None,
            file_context_menu: None,
            pending_focus: None,
            review_state: None,
            image_viewer: None,
            image_viewer_sub: None,
            #[cfg(target_os = "macos")]
            video_viewer: None,
            #[cfg(target_os = "macos")]
            video_viewer_sub: None,
            #[cfg(target_os = "macos")]
            video_open_task: None,
            commit_diff: None,
            commit_diff_generation: 0,
            history,
            changes: ChangesPanelState {
                git_files: Vec::new(),
                search_open: false,
                search_input: cx.new(|cx| TextInput::new("Filter changes...", cx)),
            },
            files: FilesPanelState {
                tree: files_tree,
                search_open: false,
                search_input: cx.new(|cx| TextInput::new("Filter files...", cx)),
                search_task: None,
                manually_opened: HashSet::new(),
                reload_in_flight: false,
                reload_pending: false,
                inline_edit: None,
                inline_input: {
                    let inline_input =
                        cx.new(|cx| TextInput::new("File name...", cx).with_compact(true));
                    cx.subscribe(&inline_input, |this, _, _: &SubmitPrompt, cx| {
                        this.commit_files_inline_edit(cx);
                    })
                    .detach();
                    inline_input
                },
                inline_focus_sub: None,
                selected_target_dir: None,
                error_message: None,
                #[cfg(test)]
                test_trash_dir: None,
            },
            projects_panel: ProjectsPanelState::new(
                cx.new(|cx| TextInput::new("Filter projects & agents...", cx)),
                {
                    let rename_input =
                        cx.new(|cx| TextInput::new("Session name...", cx).with_compact(true));
                    cx.subscribe(&rename_input, |this, _, _: &SubmitPrompt, cx| {
                        this.commit_project_session_rename(cx);
                    })
                    .detach();
                    rename_input
                },
                Vec::new(),
                Vec::new(),
            ),
            repo_watcher: None,
            watcher_task: None,
            disable_live_file_watcher: true,
            disable_terminal_pty: true,
            window_bounds_sub: cx.observe_window_bounds(window, |_, _, _| {}),
            window_bounds_task: None,
            quit_sub: cx.on_app_quit(|_, _| async {}),
            update_state: crate::update::UpdateState::Idle,
            update_badge_dismissed: false,
            update_generation: 0,
            update_poll_task: None,
            update_restart_in_flight: false,
            toolbar_window_drag_armed: false,
        };
        let mut app = app;
        app.sync_panel_entities(cx);
        app
    }

    pub(crate) fn active_project_target(&self) -> Option<ProjectTarget> {
        if let Some(ref remote) = self.active_remote_project {
            return Some(ProjectTarget::Remote {
                host_id: aera_remote::protocol::rpc::RemoteHostId(remote.host_id.clone()),
                remote_path: remote.remote_path.clone(),
            });
        }
        self.project_path
            .clone()
            .or_else(|| self.repo_root.clone())
            .map(ProjectTarget::Local)
    }

    pub(crate) fn resolved_remote_project_root(&self) -> Option<String> {
        let remote = self.active_remote_project.as_ref()?;
        let home = self
            .remote_host_meta
            .get(&remote.host_id)
            .and_then(|m| m.remote_home.as_deref());
        Some(expand_remote_tilde(&remote.remote_path, home))
    }

    pub(crate) fn active_project_backend(&self) -> Option<ProjectBackend> {
        if let Some(ref remote) = self.active_remote_project {
            let client = self.remote_registry.get_client(&remote.host_id)?;
            let remote_root = self
                .resolved_remote_project_root()
                .unwrap_or_else(|| remote.remote_path.clone());
            return Some(ProjectBackend::Remote(Arc::new(RemoteProjectBackend {
                host_id: aera_remote::protocol::rpc::RemoteHostId(remote.host_id.clone()),
                remote_root,
                client,
            })));
        }
        let root = self
            .repo_root
            .clone()
            .or_else(|| self.project_path.clone())?;
        Some(ProjectBackend::Local(LocalProjectBackend { root }))
    }

    pub(crate) fn set_repo_root(&mut self, root: Option<PathBuf>) {
        self.canonical_repo_root = if self.active_remote_project.is_some() {
            root.clone()
        } else {
            root.as_deref()
                .and_then(|p| aera_ui::canonicalize_path(p).ok())
        };
        self.repo_root = root;
    }

    pub(crate) fn handle_project_selection_requested(
        &mut self,
        ev: &aera_agent_chat::ProjectSelectionRequested,
        cx: &mut Context<Self>,
    ) {
        match ev {
            aera_agent_chat::ProjectSelectionRequested::Select(key) => {
                self.select_agent_launch_project(key, cx);
            }
            aera_agent_chat::ProjectSelectionRequested::BrowseLocal => {
                Self::browse_agent_launch_project_folder(cx);
            }
        }
    }

    pub(crate) fn sync_agent_store_project_backends(&self, cx: &mut Context<Self>) {
        if let Some(ref remote) = self.active_remote_project {
            let client_opt = self.remote_registry.get_client(&remote.host_id);
            let default_repo_root = self
                .repo_root
                .as_deref()
                .map(crate::project_backend::path_to_remote_string)
                .or_else(|| self.resolved_remote_project_root())
                .unwrap_or_else(|| remote.remote_path.clone());
            self.agent_store.update(cx, |store, cx| {
                if let Some(client) = client_opt {
                    store.set_turn_diff_backend(
                        Some(Arc::new(RemoteTurnDiffBackend {
                            default_repo_root,
                            client,
                        })),
                        cx,
                    );
                } else {
                    store.set_turn_diff_backend(None, cx);
                }
            });
        } else {
            self.agent_store.update(cx, |store, cx| {
                store.set_turn_diff_backend(Some(Arc::new(crate::git::GitTurnDiffBackend)), cx);
            });
        }
    }

    pub(crate) fn save_settings(&self) {
        if let Some(db) = &self.db {
            self.settings.save_to_db(db);
        }
    }

    fn handle_panel_event(&mut self, event: PanelEvent, cx: &mut Context<Self>) {
        match event {
            PanelEvent::SelectContent { panel, content } => {
                if content != PanelContent::Editor {
                    self.clear_markdown_preview_in_panel(panel, cx);
                    self.detach_global_search_inline_quotes(panel, cx);
                    if self.last_focused_editor_panel == Some(panel) {
                        self.last_focused_editor_panel = None;
                    }
                }
                if content == PanelContent::Agent {
                    self.last_focused_agent_panel = Some(panel);
                } else if self.last_focused_agent_panel == Some(panel) {
                    self.last_focused_agent_panel = None;
                }
                if self
                    .projects_panel
                    .settings_popup
                    .as_ref()
                    .is_some_and(|p| p.panel == panel && content != PanelContent::Projects)
                {
                    self.projects_panel.settings_popup = None;
                }
                self.select_panel_content(panel, content, cx);
                self.workspace.save();
            }
            PanelEvent::ClearContent(panel) => {
                self.clear_markdown_preview_in_panel(panel, cx);
                self.detach_global_search_inline_quotes(panel, cx);
                if self.last_focused_editor_panel == Some(panel) {
                    self.last_focused_editor_panel = None;
                }
                if self.last_focused_agent_panel == Some(panel) {
                    self.last_focused_agent_panel = None;
                }
                if self
                    .projects_panel
                    .settings_popup
                    .as_ref()
                    .is_some_and(|p| p.panel == panel)
                {
                    self.projects_panel.settings_popup = None;
                }
                self.workspace.clear_content(panel);
                self.workspace.save();
            }
            PanelEvent::Close(panel) => {
                self.clear_markdown_preview_in_panel(panel, cx);
                self.detach_global_search_inline_quotes(panel, cx);
                if self.last_focused_editor_panel == Some(panel) {
                    self.last_focused_editor_panel = None;
                }
                if self.last_focused_agent_panel == Some(panel) {
                    self.last_focused_agent_panel = None;
                }
                if self
                    .projects_panel
                    .settings_popup
                    .as_ref()
                    .is_some_and(|p| p.panel == panel)
                {
                    self.projects_panel.settings_popup = None;
                }
                self.workspace.hide(panel);
                self.workspace.save();
            }
            PanelEvent::Back(panel) => {
                if self.workspace.panel(panel).content == Some(PanelContent::Agent)
                    && let Some(agent_panel) = &self.slots[panel.index()].agent
                {
                    self.last_focused_agent_panel = Some(panel);
                    agent_panel.update(cx, AgentPanel::go_back);
                }
            }
            PanelEvent::TitleClick {
                panel,
                anchor,
                trigger_bounds,
            } => {
                if self.workspace.panel(panel).content == Some(PanelContent::Agent)
                    && let Some(agent_panel) = &self.slots[panel.index()].agent
                {
                    self.last_focused_agent_panel = Some(panel);
                    agent_panel.update(cx, |agent, cx| {
                        agent.toggle_sessions_popover_with_trigger(anchor, trigger_bounds, cx);
                    });
                }
            }
            PanelEvent::TitleRightClick { .. } => {
                return;
            }
            PanelEvent::Focus(panel) => {
                match self.workspace.panel(panel).content {
                    Some(PanelContent::Agent) => {
                        self.last_focused_agent_panel = Some(panel);
                    }
                    Some(PanelContent::Editor) => {
                        self.last_focused_editor_panel = Some(panel);
                    }
                    _ => {}
                }
                return;
            }
        }
        cx.notify();
    }

    pub(super) fn close_all_agent_popovers(&mut self, cx: &mut Context<Self>) {
        for slot in self.slots.iter() {
            if let Some(agent) = &slot.agent {
                agent.update(cx, aera_agent_chat::AgentPanel::close_all_popovers);
            }
        }
        self.agent_store.update(
            cx,
            aera_agent_chat::AgentSessionStore::dismiss_all_chat_popovers,
        );
    }

    pub(crate) fn select_panel_content(
        &mut self,
        id: PanelId,
        content: PanelContent,
        cx: &mut Context<Self>,
    ) {
        let prev = self.workspace.panel(id).content;
        if prev == Some(PanelContent::Projects) && content != PanelContent::Projects {
            self.projects_panel.settings_popup = None;
        }
        if prev == Some(PanelContent::Agent) && content != PanelContent::Agent {
            aera_agent_chat::pause_active_inline_video(cx);
        }
        self.workspace.select_content(id, content);
        self.ensure_panel_entity(id, content, cx);
        if content == PanelContent::Projects {
            self.refresh_projects_saved_sessions(cx);
        }
    }

    fn ensure_panel_entity(&mut self, id: PanelId, content: PanelContent, cx: &mut Context<Self>) {
        match content {
            PanelContent::Agent if self.slots[id].agent.is_none() => {
                let store = self.agent_store.clone();
                let entity = cx.new(|cx| AgentPanel::new(store, cx));
                cx.observe(&entity, move |this, _, cx| {
                    if this.workspace.panel(id).visible
                        && this.workspace.panel(id).content == Some(PanelContent::Agent)
                    {
                        cx.notify();
                    }
                })
                .detach();
                self.slots[id].agent = Some(entity);
            }
            PanelContent::Editor if self.slots[id].editor.is_none() => {
                let entity = self.create_editor_entity(cx);
                self.slots[id].editor = Some(entity);
            }
            PanelContent::Terminal if self.slots[id].terminal.is_none() => {
                let key = self.current_terminal_project_key();
                self.active_terminal_project_key = Some(key.clone());
                let entity = self
                    .terminal_panels_by_project
                    .remove(&(id, key))
                    .unwrap_or_else(|| self.create_terminal_entity(cx));
                self.slots[id].terminal = Some(entity.clone());
                self.adopt_remote_ptys_for_panel(entity, cx);
            }
            _ => {}
        }
    }

    fn sync_panel_entities(&mut self, cx: &mut Context<Self>) {
        for id in PanelId::ALL {
            if let Some(content) = self.workspace.panel(id).content {
                self.ensure_panel_entity(id, content, cx);
            }
        }
    }
}

impl Focusable for AeraApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AeraApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target_rem_size = px(self.settings.effective_rem_size());
        if (f32::from(window.rem_size()) - f32::from(target_rem_size)).abs() > 0.001 {
            window.set_rem_size(target_rem_size);
        }
        let target_icon_scale = self.settings.effective_icon_scale();
        if (aera_ui::icon_scale() - target_icon_scale).abs() > 0.001 {
            aera_ui::set_icon_scale(target_icon_scale);
        }
        if (aera_file_icons::icon_scale() - target_icon_scale).abs() > 0.001 {
            aera_file_icons::set_icon_scale(target_icon_scale);
        }
        if let Some(focus) = self.pending_focus.take() {
            window.focus(&focus, cx);
        }
        for id in PanelId::ALL {
            if !self.workspace.panel(id).visible {
                continue;
            }
            match self.workspace.panel(id).content {
                Some(PanelContent::Editor) => {
                    let preview_focused = self.slots[id.index()]
                        .markdown_preview
                        .as_ref()
                        .is_some_and(|p| p.view.read(cx).is_focused(window));
                    let gs_focused =
                        self.slots[id.index()]
                            .global_search
                            .as_ref()
                            .is_some_and(|gs| {
                                gs.active
                                    && (gs.query_input.focus_handle(cx).is_focused(window)
                                        || gs.include_input.focus_handle(cx).is_focused(window)
                                        || gs.exclude_input.focus_handle(cx).is_focused(window)
                                        || gs.view.focus_handle(cx).is_focused(window))
                            });
                    let editor_focused = self.slots[id.index()]
                        .editor
                        .as_ref()
                        .is_some_and(|e| e.focus_handle(cx).is_focused(window));
                    if preview_focused || gs_focused || editor_focused {
                        self.last_focused_editor_panel = Some(id);
                    }
                }
                Some(PanelContent::Agent) => {
                    let agent_focused = self.slots[id.index()].agent.as_ref().is_some_and(|ap| {
                        ap.focus_handle(cx).is_focused(window)
                            || ap.read(cx).active_chat_view(cx).is_some_and(|chat| {
                                let cv = chat.read(cx);
                                cv.input_focus_handle(cx).is_focused(window)
                                    || cv.focus_handle.is_focused(window)
                            })
                    });
                    if agent_focused {
                        self.last_focused_agent_panel = Some(id);
                    }
                }
                _ => {}
            }
        }

        if self.has_projects_panel_visible() {
            self.prepare_projects_panel_for_render(cx);
        }

        let layout = self.workspace.layout(viewport_width(window));
        let body = if layout.is_empty() {
            self.render_empty_state(cx).into_any_element()
        } else {
            self.render_panels(&layout, cx).into_any_element()
        };

        let toolbar_left_inset = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            TRAFFIC_LIGHTS_INSET
        } else {
            12.0
        };

        let popover_element = self.history.popover.as_ref().map(|popover| {
            let app_close = cx.entity().clone();
            let app_hash = cx.entity().clone();
            let app_msg = cx.entity().clone();
            let app_file = cx.entity().clone();
            let callbacks = Rc::new(CommitPopoverCallbacks {
                on_close: Box::new(move |cx| {
                    app_close.update(cx, AeraApp::close_commit_detail_popover);
                }),
                on_copy_hash: Box::new(move |hash, cx| {
                    app_hash.update(cx, |this, cx| this.copy_popover_hash(hash, cx));
                }),
                on_copy_message: Box::new(move |msg, cx| {
                    app_msg.update(cx, |this, cx| this.copy_popover_message(msg, cx));
                }),
                on_select_file: Box::new(move |commit, file_path, cx| {
                    let commit_owned = commit.clone();
                    let file_owned = file_path.to_string();
                    app_file.update(cx, |this, cx| {
                        this.close_commit_detail_popover(cx);
                        this.select_history_commit(&commit_owned, Some(&file_owned), cx);
                    });
                }),
            });
            render_commit_detail_popover(popover, self.theme, &callbacks)
        });

        let context_menu_element = self.history.context_menu.as_ref().map(|menu| {
            let app_dismiss = cx.entity().clone();
            let app_details = cx.entity().clone();
            let app_hash = cx.entity().clone();
            let app_msg = cx.entity().clone();
            let callbacks = Rc::new(CommitContextMenuCallbacks {
                on_dismiss: Box::new(move |cx| {
                    app_dismiss.update(cx, AeraApp::close_commit_context_menu);
                }),
                on_view_details: Box::new(move |commit, pos, cx| {
                    let commit_owned = commit.clone();
                    app_details.update(cx, |this, cx| {
                        this.close_commit_context_menu(cx);
                        this.open_commit_detail_popover(&commit_owned, pos, cx);
                    });
                }),
                on_copy_hash: Box::new(move |hash, cx| {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        ClipboardItem::new_string(hash.to_string()),
                    );
                    app_hash.update(cx, AeraApp::close_commit_context_menu);
                }),
                on_copy_message: Box::new(move |msg, cx| {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        ClipboardItem::new_string(msg.to_string()),
                    );
                    app_msg.update(cx, AeraApp::close_commit_context_menu);
                }),
            });
            render_commit_context_menu(menu, self.theme, &callbacks)
        });

        let file_context_menu_element = self.file_context_menu.as_deref().map(|menu| {
            let app_dismiss = cx.entity().clone();
            let app_editor = cx.entity().clone();
            let app_preview = cx.entity().clone();
            let app_new_file = cx.entity().clone();
            let app_new_folder = cx.entity().clone();
            let app_rename = cx.entity().clone();
            let app_trash = cx.entity().clone();
            let app_system = cx.entity().clone();
            let app_reveal = cx.entity().clone();
            let callbacks = Rc::new(FileContextMenuCallbacks {
                on_dismiss: Box::new(move |cx| {
                    app_dismiss.update(cx, AeraApp::close_file_context_menu);
                }),
                on_open_editor: Box::new(move |full_path, rel_path, cx| {
                    let full = full_path.to_path_buf();
                    let rel = rel_path.to_string();
                    app_editor.update(cx, |this, cx| {
                        this.close_file_context_menu(cx);
                        this.open_file_in_multibuffer(&full, &rel, cx);
                    });
                }),
                on_preview_markdown: Box::new(move |full_path, rel_path, cx| {
                    let full = full_path.to_path_buf();
                    let rel = rel_path.to_string();
                    app_preview.update(cx, |this, cx| {
                        this.open_markdown_preview(full, rel, cx);
                    });
                }),
                on_new_file: Box::new(move |parent_dir, window, cx| {
                    let dir = parent_dir.to_path_buf();
                    app_new_file.update(cx, |this, cx| {
                        this.start_create_file(dir, window, cx);
                    });
                }),
                on_new_folder: Box::new(move |parent_dir, window, cx| {
                    let dir = parent_dir.to_path_buf();
                    app_new_folder.update(cx, |this, cx| {
                        this.start_create_folder(dir, window, cx);
                    });
                }),
                on_rename: Box::new(move |full_path, is_dir, window, cx| {
                    let path = full_path.to_path_buf();
                    app_rename.update(cx, |this, cx| {
                        this.start_rename_entry(path, is_dir, window, cx);
                    });
                }),
                on_trash: Box::new(move |full_path, cx| {
                    let path = full_path.to_path_buf();
                    app_trash.update(cx, |this, cx| {
                        this.trash_file_entry(path, cx);
                    });
                }),
                on_open_system: Box::new(move |full_path, cx| {
                    let full = full_path.to_path_buf();
                    app_system.update(cx, |this, cx| {
                        this.close_file_context_menu(cx);
                        if this.active_remote_project.is_none() {
                            cx.open_with_system(&full);
                        }
                    });
                }),
                on_reveal_path: Box::new(move |full_path, cx| {
                    let full = full_path.to_path_buf();
                    app_reveal.update(cx, |this, cx| {
                        this.close_file_context_menu(cx);
                        if this.active_remote_project.is_none() {
                            cx.reveal_path(&full);
                        }
                    });
                }),
            });
            render_file_context_menu(menu, self.theme, &callbacks)
        });

        let project_session_context_menu_element = self
            .projects_panel
            .context_menu
            .as_ref()
            .and_then(|menu| self.render_project_session_context_menu(menu, cx));

        let projects_settings_popup_element = self
            .projects_panel
            .settings_popup
            .as_ref()
            .and_then(|popup| self.render_projects_settings_popup(popup, window, cx));

        let root = div()
            .id("aera-root")
            .font_weight(self.settings.ui_font_weight.to_gpui())
            .relative()
            .track_focus(&self.focus_handle)
            .key_context(KEY_CONTEXT)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    if this.image_viewer.is_some() {
                        this.close_image_viewer(Some(window), cx);
                        cx.stop_propagation();
                    } else if this.has_video_viewer() {
                        this.close_video_viewer(Some(window), cx);
                        cx.stop_propagation();
                    } else if this.projects_panel.settings_popup.is_some() {
                        this.close_projects_settings_popup(cx);
                        cx.stop_propagation();
                    } else if this.projects_panel.context_menu.is_some() {
                        this.close_project_session_context_menu(cx);
                        cx.stop_propagation();
                    } else if this.project_popover.open {
                        let had_focus = [
                            &this.project_popover.recent_filter_input,
                            &this.project_popover.path_input,
                            &this.project_popover.remote_path_input,
                            &this.project_popover.host_name_input,
                            &this.project_popover.host_target_input,
                            &this.project_popover.host_port_input,
                            &this.project_popover.host_identity_input,
                            &this.project_popover.host_cwd_input,
                        ]
                        .into_iter()
                        .any(|input| input.read(cx).focus_handle(cx).is_focused(window));
                        this.close_project_popover(cx);
                        if had_focus {
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.stop_propagation();
                    } else if this.branch_popover.open {
                        let had_focus = this
                            .branch_popover
                            .filter_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                            || this
                                .branch_popover
                                .new_worktree_branch_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window)
                            || this
                                .branch_popover
                                .new_worktree_base_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window);
                        this.close_branch_popover(cx);
                        if had_focus {
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.stop_propagation();
                    } else if this.settings_ui.popup_open {
                        let search_focused = this.settings_ui.search_open
                            && this
                                .settings_ui
                                .search_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window);
                        if search_focused {
                            if this.settings_ui.search_input.read(cx).value().is_empty() {
                                this.toggle_settings_search(window, cx);
                                window.focus(&this.focus_handle, cx);
                            } else {
                                this.clear_settings_search(Some(window), cx);
                            }
                        } else {
                            let had_focus = search_focused
                                || this
                                    .settings_ui
                                    .shell_input
                                    .read(cx)
                                    .focus_handle(cx)
                                    .is_focused(window)
                                || this
                                    .settings_ui
                                    .system_prompt_input
                                    .read(cx)
                                    .focus_handle(cx)
                                    .is_focused(window);
                            this.close_settings_popup(cx);
                            if had_focus {
                                window.focus(&this.focus_handle, cx);
                            }
                        }
                        cx.stop_propagation();
                    } else if this.file_context_menu.is_some() {
                        this.close_file_context_menu(cx);
                        cx.stop_propagation();
                    } else if this.files.inline_edit.is_some() {
                        let had_focus = this
                            .files
                            .inline_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window);
                        this.cancel_files_inline_edit(cx);
                        if had_focus {
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.stop_propagation();
                    } else if this.projects_panel.renaming_target.is_some() {
                        let had_focus = this
                            .projects_panel
                            .rename_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window);
                        this.cancel_project_session_rename(cx);
                        if had_focus {
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.stop_propagation();
                    } else if this.history.context_menu.is_some() {
                        this.close_commit_context_menu(cx);
                        cx.stop_propagation();
                    } else if this.history.popover.is_some() {
                        this.close_commit_detail_popover(cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    if this.history.search_open {
                        this.history.search_open = false;
                        this.history.search_task = None;
                        this.history
                            .search_input
                            .update(cx, |input, cx| input.set_value("", cx));
                        this.history.graph_layout =
                            Arc::new(build_graph_layout(Arc::clone(&this.history.commits), true));
                        cx.notify();
                    } else if this.settings_ui.search_open
                        && this
                            .settings_ui
                            .search_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                    {
                        if this.settings_ui.search_input.read(cx).value().is_empty() {
                            this.toggle_settings_search(window, cx);
                        } else {
                            this.clear_settings_search(Some(window), cx);
                        }
                    } else if let Some(panel_id) = this.focused_markdown_preview_panel(window, cx)
                        && let Some(preview) = &this.slots[panel_id.index()].markdown_preview
                    {
                        if preview.view.read(cx).has_context_menu() {
                            preview
                                .view
                                .update(cx, MarkdownPreviewView::close_context_menu);
                        } else if preview.view.read(cx).is_search_open() {
                            preview
                                .view
                                .update(cx, |v, cx| v.close_search(Some(window), cx));
                        } else {
                            this.close_markdown_preview_in_panel(panel_id, Some(window), cx);
                        }
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &OpenProject, window, cx| {
                this.toggle_project_popover(window, cx);
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first()
                    && first.is_dir()
                {
                    this.open_project(first.clone(), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleLeftPanel, window, cx| {
                this.toggle_panel(PanelId::Left, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCenterPanel, window, cx| {
                this.toggle_panel(PanelId::Center, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleRightPanel, window, cx| {
                this.toggle_panel(PanelId::Right, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetPanels, _, cx| {
                this.show_all_panels(cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                if let Some(viewer) = &this.image_viewer {
                    viewer.update(cx, aera_agent_chat::ImageViewerModal::zoom_in);
                } else if !this.zoom_video_viewer_in(cx) {
                    this.step_ui_zoom(UI_ZOOM_STEP, Some(window), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                if let Some(viewer) = &this.image_viewer {
                    viewer.update(cx, aera_agent_chat::ImageViewerModal::zoom_out);
                } else if !this.zoom_video_viewer_out(cx) {
                    this.step_ui_zoom(-UI_ZOOM_STEP, Some(window), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ResetZoom, window, cx| {
                if let Some(viewer) = &this.image_viewer {
                    viewer.update(cx, aera_agent_chat::ImageViewerModal::set_fit);
                } else if !this.reset_video_viewer_zoom(cx) {
                    this.reset_ui_zoom(Some(window), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GlobalSearch, window, cx| {
                this.toggle_global_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.toggle_settings_popup(Some(window), cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleMarkdownPreview, window, cx| {
                this.toggle_markdown_preview(Some(window), cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleEditingLock, _, cx| {
                this.toggle_editing_lock(cx);
            }))
            .on_action(cx.listener(|this, _: &SaveFiles, _, cx| {
                this.flush_dirty_saves(cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(self.theme.panel_bg())
            .text_color(self.theme.foreground)
            .child(toolbar::DividerDragTracker::new(
                cx.entity(),
                self.workspace.is_dragging(),
            ))
            .child(self.render_toolbar(toolbar_left_inset, window, cx))
            .child(body)
            .when(self.project_popover.open, |root| {
                root.child(self.render_project_popover(
                    toolbar_left_inset,
                    toolbar_height(window),
                    window,
                    cx,
                ))
            })
            .when(self.branch_popover.open, |root| {
                root.child(self.render_branch_popover(
                    toolbar_left_inset,
                    toolbar_height(window),
                    window,
                    cx,
                ))
            })
            .when(self.settings_ui.popup_open, |root| {
                root.child(self.render_settings_popup(
                    toolbar_left_inset,
                    toolbar_height(window),
                    window,
                    cx,
                ))
            })
            .when_some(popover_element, gpui::ParentElement::child)
            .when_some(context_menu_element, gpui::ParentElement::child)
            .when_some(file_context_menu_element, gpui::ParentElement::child)
            .when_some(
                project_session_context_menu_element,
                gpui::ParentElement::child,
            )
            .when_some(projects_settings_popup_element, gpui::ParentElement::child)
            .when_some(self.image_viewer.as_ref(), |root, viewer| {
                root.child(viewer.clone())
            });
        #[cfg(target_os = "macos")]
        let root = root.when_some(self.video_viewer.as_ref(), |root, viewer| {
            root.child(viewer.clone())
        });

        csd::wrap_window_decorations(root, self.theme.header_border, window)
    }
}
