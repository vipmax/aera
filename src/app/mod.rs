//! The root view: toolbar, panels, dividers and global actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aera_agent_chat::{
    AgentPanel, AgentSessionStore, ChatTheme, OpenedTerminalInlineQuote, SavedAgentSession,
    SessionPersistenceCallbacks, TerminalInlineQuoteRequest, TerminalQuoteCallbacks,
    WorktreeOption,
};
use aera_markdown_preview::{
    MarkdownPreviewEvent, MarkdownPreviewTheme, MarkdownPreviewView, is_markdown_path,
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
    Focusable, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, Menu, MenuItem,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions,
    Render, StatefulInteractiveElement as _, Styled, Window, actions, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::content::PanelContent;
use crate::files::{
    FileEntry, FileSearchRequest, FileTreeState, RepoPathMode, VisibleFileRow,
    load_clean_file_buffer, load_directories_batch, repo_relative_path, search_project_files,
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
use crate::settings::{
    AppSettings, DockBounceMode, MAX_FONT_SIZE, MAX_LINE_HEIGHT, MIN_FONT_SIZE, MIN_LINE_HEIGHT,
    TerminalModeSetting, YamlSettingsBundle, chat_theme_from, markdown_preview_theme_from,
    multibuffer_theme_from,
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

/// Registers global key bindings, the menu bar and application-level actions.
pub fn init(cx: &mut App) {
    aera_ui::init(cx);
    aera_agent_chat::init(cx);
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
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-o", OpenProject, None),
        KeyBinding::new("cmd-1", ToggleLeftPanel, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-2", ToggleCenterPanel, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-3", ToggleRightPanel, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-0", ResetPanels, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-f", GlobalSearch, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-e", ToggleMarkdownPreview, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-l", ToggleEditingLock, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-s", SaveFiles, Some(KEY_CONTEXT)),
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
    f32::from(window.viewport_size().width).max(1.0)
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
    pub(crate) theme_picker_open: bool,
    pub(crate) theme_scroll_handle: gpui::ScrollHandle,
    pub(crate) scroll_handle: gpui::ScrollHandle,
    pub(crate) status: Option<SettingsStatusMessage>,
}

pub(crate) struct ProjectPopoverState {
    pub(crate) recent_projects: Vec<String>,
    pub(crate) open: bool,
    pub(crate) path_input: Entity<TextInput>,
    pub(crate) error: Option<String>,
    pub(crate) scroll_handle: gpui::ScrollHandle,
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

pub(crate) struct FilesPanelState {
    pub(crate) tree: FileTreeState,
    pub(crate) search_open: bool,
    pub(crate) search_input: Entity<TextInput>,
    pub(crate) search_task: Option<gpui::Task<()>>,
    pub(crate) manually_opened: HashSet<String>,
}

pub struct AeraApp {
    pub(crate) focus_handle: FocusHandle,
    db: Option<AppDatabase>,
    pub(crate) workspace: Workspace,
    pub(crate) theme: &'static Theme,
    pub(crate) settings: AppSettings,
    pub(crate) settings_ui: SettingsUiState,
    pub(crate) agent_store: Entity<AgentSessionStore>,
    pub(crate) slots: PanelSlots,
    pub(crate) project_path: Option<PathBuf>,
    pub(crate) project_popover: ProjectPopoverState,
    pub(crate) branch_popover: BranchPopoverState,
    pub(crate) repo_root: Option<PathBuf>,
    pub(crate) canonical_repo_root: Option<PathBuf>,
    repo_generation: u64,
    multi_buffer: Arc<MultiBuffer>,
    display_map: Arc<DisplayMap>,
    pub(crate) multibuffer_theme: Arc<MultiBufferTheme>,
    pub(crate) markdown_preview_theme: Arc<MarkdownPreviewTheme>,
    last_focused_editor_panel: Option<PanelId>,
    pub(crate) is_editing_locked: bool,
    autosave_task: Option<gpui::Task<()>>,
    file_context_menu: Option<FileContextMenuState>,
    pending_focus: Option<FocusHandle>,
    review_state: Option<ReviewState>,
    image_viewer: Option<Entity<aera_agent_chat::ImageViewerModal>>,
    image_viewer_sub: Option<gpui::Subscription>,
    commit_diff: Option<CommitDiffState>,
    commit_diff_generation: u64,
    history: HistoryState,
    pub(crate) changes: ChangesPanelState,
    pub(crate) files: FilesPanelState,
    repo_watcher: Option<RepoWatcher>,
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
    available_update: Option<crate::update::AvailableUpdate>,
}

mod branch_popover;
mod changes_panel;
mod editor;
mod files_panel;
mod history_panel;
mod markdown;
mod project_popover;
mod review;
mod settings_panel;
#[cfg(test)]
mod tests;
mod toolbar;

impl AeraApp {
    pub fn new(
        db: Option<AppDatabase>,
        startup: StartupSnapshot,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_settings = startup.agent_settings;
        let mut recent_projects = startup.recent_projects;
        let settings = AppSettings::from_json_str(startup.app_settings_json.as_deref());
        let saved_current = if settings.restore_last_project {
            startup
                .current_project
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
        } else {
            None
        };
        let project_path = saved_current.or_else(|| std::env::current_dir().ok());
        if let Some(ref p) = project_path {
            let s = p.to_string_lossy().to_string();
            recent_projects.retain(|item| item != &s);
            recent_projects.insert(0, s);
            recent_projects.truncate(20);
        }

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
            store.set_file_icon_providers(
                Some(Arc::new(aera_file_icons::render_file_icon)),
                Some(Arc::new(aera_file_icons::paint_file_icon)),
                cx,
            );
            store.set_worktree_creator(|base_root| {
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
            });
            let db_for_load = session_db_for_store.clone();
            let db_for_items = session_db_for_store.clone();
            let db_for_search = session_db_for_store.clone();
            let db_for_save = session_db_for_store.clone();
            let db_for_delete = session_db_for_store;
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
                    search_snippets: Arc::new(move |cwds, query| {
                        db_for_search
                            .as_ref()
                            .map_or_default(|db| db.search_agent_session_snippets(cwds, query))
                    }),
                    save: Arc::new(move |session: &SavedAgentSession| {
                        if let Some(db) = db_for_save.as_ref() {
                            db.upsert_agent_session(session.clone());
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
            |this, _, ev: &aera_agent_chat::AgentAttentionRequested, cx| {
                this.handle_agent_attention_requested(*ev, cx);
            },
        )
        .detach();

        let repo_root = project_path.as_deref().and_then(crate::git::find_repo_root);
        let canonical_repo_root = repo_root
            .as_deref()
            .and_then(|p| std::fs::canonicalize(p).ok());
        let mut empty_mb = MultiBuffer::new();
        empty_mb.base_directory = repo_root.clone().or_else(|| project_path.clone());
        let empty_mb = Arc::new(empty_mb);
        let display_map = Arc::new(DisplayMap::from_shared(empty_mb.clone()));
        let theme = settings.resolved_theme();
        let multibuffer_theme = Arc::new(multibuffer_theme_from(
            theme,
            settings.editor_font_size,
            settings.editor_line_height,
        ));
        let markdown_preview_theme = Arc::new(markdown_preview_theme_from(
            theme,
            settings.editor_font_size,
        ));
        let chat_theme = chat_theme_from(theme, multibuffer_theme.clone());
        ChatTheme::set_global(chat_theme.clone(), cx);
        let layout_widths = settings.chat_layout_widths();
        let system_prompt = settings.agent_system_prompt_config();
        agent_store.update(cx, |store, cx| {
            store.set_external_image_viewer(true, cx);
            store.set_theme(chat_theme, cx);
            store.set_layout_widths(layout_widths, cx);
            store.set_system_prompt(system_prompt, cx);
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
                    app.branch_popover.metadata = meta;
                    app.sync_agent_store_worktrees(cx);
                    app.apply_repo_snapshot(snapshot, cx);
                });
            })
            .detach();
        }
        if let Some(watch_root) = repo_root.clone().or_else(|| project_path.clone())
            && let Some((watcher, rx)) = RepoWatcher::start(watch_root)
        {
            repo_watcher = Some(watcher);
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

        let project_path_input = cx.new(|cx| TextInput::new("~/path/to/project or /Users/...", cx));
        observe_text_notify(&project_path_input, cx);
        cx.subscribe(&project_path_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_project_path(cx);
        })
        .detach();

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

        let db_for_quit = db.clone();
        let mut app = Self {
            focus_handle: cx.focus_handle(),
            db: db.clone(),
            workspace: Workspace::from_startup(startup.panels, db),
            theme,
            settings,
            settings_ui: SettingsUiState {
                popup_open: false,
                search_open: false,
                search_input: settings_search_input,
                shell_input: settings_shell_input,
                system_prompt_input: settings_system_prompt_input,
                system_prompt_scroll_handle: gpui::ScrollHandle::new(),
                theme_picker_open: false,
                theme_scroll_handle: gpui::ScrollHandle::new(),
                scroll_handle: gpui::ScrollHandle::new(),
                status: None,
            },
            agent_store,
            slots: PanelSlots::default(),
            project_path,
            project_popover: ProjectPopoverState {
                recent_projects,
                open: false,
                path_input: project_path_input,
                error: None,
                scroll_handle: gpui::ScrollHandle::new(),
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
            repo_generation: 0,
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            markdown_preview_theme,
            last_focused_editor_panel: None,
            is_editing_locked: false,
            autosave_task: None,
            file_context_menu: None,
            pending_focus: None,
            review_state: None,
            image_viewer: None,
            image_viewer_sub: None,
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
            },
            repo_watcher,
            watcher_task,
            #[cfg(test)]
            disable_live_file_watcher: false,
            #[cfg(test)]
            disable_terminal_pty: false,
            window_bounds_sub,
            window_bounds_task: None,
            quit_sub: cx.on_app_quit(move |this, cx| {
                if this.multi_buffer.has_dirty_buffers() {
                    let _ = Arc::make_mut(&mut this.multi_buffer).save_all_dirty_buffers();
                }
                this.agent_store.update(cx, |store, cx| {
                    store.persist_pending_sessions(cx);
                });
                let db = db_for_quit.clone();
                cx.background_executor().spawn(async move {
                    if let Some(db) = db {
                        db.flush();
                    }
                })
            }),
            available_update: None,
        };
        if app.repo_root.is_some() {
            app.load_history_commits(true, cx);
        }
        app.sync_panel_entities(cx);
        Self::spawn_update_check(cx);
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
            |this, _, ev: &aera_agent_chat::AgentAttentionRequested, cx| {
                this.handle_agent_attention_requested(*ev, cx);
            },
        )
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
        ));
        let markdown_preview_theme = Arc::new(markdown_preview_theme_from(
            theme,
            settings.editor_font_size,
        ));
        let mut files_tree = FileTreeState::default();
        let _ = files_tree.set_root(Some(project_dir.clone()));

        let history_search_input = cx.new(|cx| TextInput::new("Filter commits...", cx));
        let mut history = HistoryState::new(history_search_input);
        history.graph_visible = settings.history_show_graph;

        let app = Self {
            focus_handle: cx.focus_handle(),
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
                theme_picker_open: false,
                theme_scroll_handle: gpui::ScrollHandle::new(),
                scroll_handle: gpui::ScrollHandle::new(),
                status: None,
            },
            agent_store,
            slots: PanelSlots::default(),
            project_path: Some(project_dir.clone()),
            project_popover: ProjectPopoverState {
                recent_projects: Vec::new(),
                open: false,
                path_input: cx.new(|cx| TextInput::new("Path...", cx)),
                error: None,
                scroll_handle: gpui::ScrollHandle::new(),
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
            canonical_repo_root: std::fs::canonicalize(&project_dir).ok(),
            repo_root: Some(project_dir),
            repo_generation: 0,
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            markdown_preview_theme,
            last_focused_editor_panel: None,
            is_editing_locked: false,
            autosave_task: None,
            file_context_menu: None,
            pending_focus: None,
            review_state: None,
            image_viewer: None,
            image_viewer_sub: None,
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
            },
            repo_watcher: None,
            watcher_task: None,
            disable_live_file_watcher: true,
            disable_terminal_pty: true,
            window_bounds_sub: cx.observe_window_bounds(window, |_, _, _| {}),
            window_bounds_task: None,
            quit_sub: cx.on_app_quit(|_, _| async {}),
            available_update: None,
        };
        let mut app = app;
        app.sync_panel_entities(cx);
        app
    }

    pub(crate) fn set_repo_root(&mut self, root: Option<PathBuf>) {
        self.canonical_repo_root = root.as_deref().and_then(|p| std::fs::canonicalize(p).ok());
        self.repo_root = root;
    }

    fn spawn_update_check(cx: &mut Context<Self>) {
        let http_client = cx.http_client();
        cx.spawn(async move |this, cx| {
            let update =
                crate::update::check_for_update(http_client, crate::update::CURRENT_VERSION).await;
            if let Some(update) = update {
                let _ = this.update(cx, |app, cx| {
                    app.available_update = Some(update);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn dismiss_available_update(&mut self, cx: &mut Context<Self>) {
        if self.available_update.take().is_some() {
            cx.notify();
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
                    self.slots[panel].clear_markdown_preview();
                    if self.last_focused_editor_panel == Some(panel) {
                        self.last_focused_editor_panel = None;
                    }
                }
                self.select_panel_content(panel, content, cx);
                self.workspace.save();
            }
            PanelEvent::ClearContent(panel) => {
                self.slots[panel].clear_markdown_preview();
                if self.last_focused_editor_panel == Some(panel) {
                    self.last_focused_editor_panel = None;
                }
                self.workspace.clear_content(panel);
                self.workspace.save();
            }
            PanelEvent::Back(panel) => {
                if self.workspace.panel(panel).content == Some(PanelContent::Agent)
                    && let Some(agent_panel) = &self.slots[panel.index()].agent
                {
                    agent_panel.update(cx, AgentPanel::go_back);
                }
            }
            PanelEvent::TitleClick { panel, anchor } => {
                if self.workspace.panel(panel).content == Some(PanelContent::Agent)
                    && let Some(agent_panel) = &self.slots[panel.index()].agent
                {
                    agent_panel.update(cx, |agent, cx| agent.toggle_sessions_popover(anchor, cx));
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn select_panel_content(
        &mut self,
        id: PanelId,
        content: PanelContent,
        cx: &mut Context<Self>,
    ) {
        self.workspace.select_content(id, content);
        self.ensure_panel_entity(id, content, cx);
    }

    fn ensure_panel_entity(&mut self, id: PanelId, content: PanelContent, cx: &mut Context<Self>) {
        match content {
            PanelContent::Agent if self.slots[id].agent.is_none() => {
                let store = self.agent_store.clone();
                let entity = cx.new(|cx| AgentPanel::new(store, cx));
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
                self.slots[id].agent = Some(entity);
            }
            PanelContent::Editor if self.slots[id].editor.is_none() => {
                let entity = self.create_editor_entity(cx);
                self.slots[id].editor = Some(entity);
            }
            PanelContent::Terminal if self.slots[id].terminal.is_none() => {
                let entity = self.create_terminal_entity(cx);
                self.slots[id].terminal = Some(entity);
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
        if let Some(focus) = self.pending_focus.take() {
            window.focus(&focus, cx);
        }
        for id in PanelId::ALL {
            if self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
            {
                let preview_focused = self.slots[id.index()]
                    .markdown_preview
                    .as_ref()
                    .is_some_and(|p| p.view.read(cx).is_focused(window));
                let gs_focused = self.slots[id.index()]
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
                    break;
                }
            }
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
                    cx.write_to_clipboard(ClipboardItem::new_string(hash.to_string()));
                    app_hash.update(cx, AeraApp::close_commit_context_menu);
                }),
                on_copy_message: Box::new(move |msg, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(msg.to_string()));
                    app_msg.update(cx, AeraApp::close_commit_context_menu);
                }),
            });
            render_commit_context_menu(menu, self.theme, &callbacks)
        });

        let file_context_menu_element = self.file_context_menu.as_ref().map(|menu| {
            let app_dismiss = cx.entity().clone();
            let app_editor = cx.entity().clone();
            let app_preview = cx.entity().clone();
            let callbacks = Rc::new(FileContextMenuCallbacks {
                on_dismiss: Box::new(move |cx| {
                    app_dismiss.update(cx, AeraApp::close_file_context_menu);
                }),
                on_open_editor: Box::new(move |full_path, rel_path, cx| {
                    let full = full_path.to_path_buf();
                    let rel = rel_path.to_string();
                    app_editor.update(cx, |this, cx| {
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
            });
            render_file_context_menu(menu, self.theme, &callbacks)
        });

        div()
            .id("aera-root")
            .relative()
            .track_focus(&self.focus_handle)
            .key_context(KEY_CONTEXT)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    if this.image_viewer.is_some() {
                        this.close_image_viewer(Some(window), cx);
                        cx.stop_propagation();
                    } else if this.project_popover.open {
                        let had_focus = this
                            .project_popover
                            .path_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window);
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
                        if preview.view.read(cx).is_search_open() {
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
            .on_action(cx.listener(|this, _: &ToggleLeftPanel, _, cx| {
                this.toggle_panel(PanelId::Left, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCenterPanel, _, cx| {
                this.toggle_panel(PanelId::Center, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleRightPanel, _, cx| {
                this.toggle_panel(PanelId::Right, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetPanels, _, cx| {
                this.show_all_panels(cx);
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
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(self.theme.panel_bg())
            .text_color(self.theme.foreground)
            .child(self.render_toolbar(toolbar_left_inset, cx))
            .child(body)
            .when(self.project_popover.open, |root| {
                root.child(self.render_project_popover(toolbar_left_inset, cx))
            })
            .when(self.branch_popover.open, |root| {
                root.child(self.render_branch_popover(toolbar_left_inset, cx))
            })
            .when(self.settings_ui.popup_open, |root| {
                root.child(self.render_settings_popup(
                    toolbar_left_inset,
                    TOOLBAR_HEIGHT,
                    window,
                    cx,
                ))
            })
            .when_some(popover_element, gpui::ParentElement::child)
            .when_some(context_menu_element, gpui::ParentElement::child)
            .when_some(file_context_menu_element, gpui::ParentElement::child)
            .when_some(self.image_viewer.as_ref(), |root, viewer| {
                root.child(viewer.clone())
            })
    }
}
