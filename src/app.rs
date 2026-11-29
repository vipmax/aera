//! The root view: toolbar, panels, dividers and global actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aera_agent_chat::{
    AgentPanel, AgentSessionStore, ChatTheme, OpenedTerminalInlineQuote, SavedAgentSession,
    SessionPersistenceCallbacks, TerminalInlineQuoteRequest, TerminalQuoteCallbacks,
    agent_panel::WorktreeOption,
    text_input::{PromptInput, SubmitPrompt},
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
use gpui::{
    App, AppContext as _, BorderStyle, Bounds, ClipboardItem, Context, Corners, CursorStyle, Edges,
    Entity, ExternalPaths, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding,
    KeyDownEvent, Menu, MenuItem, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, PathPromptOptions, Render, StatefulInteractiveElement as _, Styled, Window,
    actions, canvas, div, point, prelude::FluentBuilder as _, px, quad, size, uniform_list,
};

use crate::content::PanelContent;
use crate::files::{
    FileSearchRequest, FileTreeState, VisibleFileRow, load_clean_file_buffer,
    load_directories_batch, repo_relative_path, search_project_files,
};
use crate::git::{ComparisonTarget, GitBranchMetadata, GitChangeStatus, GitChangedFile};
use crate::global_search::GlobalSearchState;
use crate::history::{
    GitCommit, HISTORY_BATCH_SIZE, build_graph_layout, calculate_graph_rows_with_search,
    now_unix_seconds, read_commit_files, read_commits,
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
    AppSettings, MAX_FONT_SIZE, MAX_LINE_HEIGHT, MIN_FONT_SIZE, MIN_LINE_HEIGHT,
    TerminalModeSetting, YamlSettingsBundle, chat_theme_from, markdown_preview_theme_from,
    multibuffer_theme_from,
};
use crate::storage::{AgentSessionDb, Database, default_db_path};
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
    aera_agent_chat::init(cx);
    aera_multibuffer::init(cx);
    aera_markdown_preview::init(cx);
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

fn compute_vertical_thumb(vp_f: f32, max_f: f32, raw_cur: f32) -> Option<(f32, f32)> {
    if !vp_f.is_finite() || !max_f.is_finite() || max_f <= 0.5 || vp_f <= 16.0 {
        return None;
    }
    let cur_f = if raw_cur.is_finite() {
        raw_cur.clamp(0.0, max_f)
    } else {
        0.0
    };
    let min_thumb = 28.0_f32.min(vp_f);
    let thumb_h = (vp_f * (vp_f / (max_f + vp_f))).clamp(min_thumb, vp_f);
    let max_travel = (vp_f - thumb_h).max(0.0);
    let ratio = cur_f / max_f;
    let top_off = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    } * max_travel;
    Some((top_off, thumb_h))
}

pub(crate) fn render_scroll_overlay(
    handle: gpui::ScrollHandle,
    color: gpui::Hsla,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let max_f = f32::from(handle.max_offset().y);
            let vp_f = f32::from(bounds.size.height);
            let Some((top_off, thumb_h)) =
                compute_vertical_thumb(vp_f, max_f, -f32::from(handle.offset().y))
            else {
                return;
            };
            let thumb_bounds = Bounds::new(
                point(bounds.right() - px(8.0), bounds.top() + px(top_off)),
                size(px(6.0), px(thumb_h)),
            );
            window.paint_quad(quad(
                thumb_bounds,
                Corners::all(px(3.0)),
                color,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        },
    )
    .absolute()
    .inset_0()
}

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

#[derive(Clone, Copy)]
pub(crate) enum ScrollbarKind {
    Changes,
    Files,
    History,
    Settings,
    SettingsTheme,
    BranchPopover,
    ProjectPopover,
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

pub struct AeraApp {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) workspace: Workspace,
    pub(crate) theme: &'static Theme,
    pub(crate) settings: AppSettings,
    pub(crate) settings_search_open: bool,
    pub(crate) settings_search_input: Entity<PromptInput>,
    pub(crate) settings_shell_input: Entity<PromptInput>,
    pub(crate) settings_theme_picker_open: bool,
    pub(crate) settings_theme_scroll_handle: gpui::ScrollHandle,
    pub(crate) settings_theme_scrollbar_visible: bool,
    settings_theme_scrollbar_seq: usize,
    pub(crate) settings_scroll_handle: gpui::ScrollHandle,
    pub(crate) settings_scrollbar_visible: bool,
    settings_scrollbar_seq: usize,
    settings_return_state: Option<(PanelId, Option<PanelContent>, bool)>,
    pub(crate) settings_status: Option<SettingsStatusMessage>,
    pub(crate) agent_store: Entity<AgentSessionStore>,
    agent_panels: [Option<Entity<AgentPanel>>; 3],
    terminal_panels: [Option<Entity<TerminalPanel>>; 3],
    pub(crate) project_path: Option<PathBuf>,
    recent_projects: Vec<String>,
    project_popover_open: bool,
    project_path_input: Entity<PromptInput>,
    project_error: Option<String>,
    branch_metadata: GitBranchMetadata,
    comparison_target: ComparisonTarget,
    branch_popover_open: bool,
    branch_filter_input: Entity<PromptInput>,
    new_worktree_open: bool,
    new_worktree_branch_input: Entity<PromptInput>,
    new_worktree_base_input: Entity<PromptInput>,
    worktree_creating: bool,
    worktree_error: Option<String>,
    pub(crate) repo_root: Option<PathBuf>,
    repo_generation: u64,
    git_files: Vec<GitChangedFile>,
    multi_buffer: Arc<MultiBuffer>,
    display_map: Arc<DisplayMap>,
    pub(crate) multibuffer_theme: Arc<MultiBufferTheme>,
    pub(crate) markdown_preview_theme: Arc<MarkdownPreviewTheme>,
    pub(crate) editor_panels: [Option<Entity<MultiBufferView>>; 3],
    pub(crate) global_searches: [Option<GlobalSearchState>; 3],
    pub(crate) markdown_previews: [Option<ActiveMarkdownPreview>; 3],
    markdown_preview_generations: [u64; 3],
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
    changes_search_open: bool,
    changes_search_input: Entity<PromptInput>,
    changes_scrollbar_visible: bool,
    changes_scrollbar_seq: usize,
    files_tree: FileTreeState,
    files_search_open: bool,
    files_search_input: Entity<PromptInput>,
    files_search_task: Option<gpui::Task<()>>,
    files_scrollbar_visible: bool,
    files_scrollbar_seq: usize,
    manually_opened_files: HashSet<String>,
    branch_scroll_handle: gpui::ScrollHandle,
    branch_scrollbar_visible: bool,
    branch_scrollbar_seq: usize,
    recent_projects_scroll_handle: gpui::ScrollHandle,
    recent_projects_scrollbar_visible: bool,
    recent_projects_scrollbar_seq: usize,
    repo_watcher: Option<RepoWatcher>,
    watcher_task: Option<gpui::Task<()>>,
    #[cfg(test)]
    disable_live_file_watcher: bool,
    #[expect(dead_code, reason = "kept alive to hold window bounds subscription")]
    window_bounds_sub: gpui::Subscription,
    window_bounds_task: Option<gpui::Task<()>>,
    #[expect(dead_code, reason = "kept alive to hold app quit flush subscription")]
    quit_sub: gpui::Subscription,
}

impl AeraApp {
    pub fn new(window: &mut gpui::Window, cx: &mut Context<Self>) -> Self {
        let db = default_db_path().and_then(|path| Database::open(&path).ok());
        let initial_settings = db
            .as_ref()
            .and_then(|db| db.load_agent_settings().ok())
            .unwrap_or_default();
        let mut recent_projects = db
            .as_ref()
            .and_then(|db| db.load_recent_projects().ok())
            .unwrap_or_default();
        let settings = AppSettings::load_or_default();
        let saved_current = if settings.restore_last_project {
            db.as_ref()
                .and_then(|db| db.load_current_project().ok())
                .flatten()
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

        let session_db = default_db_path().and_then(|p| AgentSessionDb::open(&p).ok());
        let session_db_for_store = session_db.clone();
        let agent_store = cx.new(|cx| {
            let mut store = AgentSessionStore::new_with_settings(
                initial_settings,
                |key, value| {
                    if let Some(path) = default_db_path()
                        && let Ok(mut db) = Database::open(&path)
                    {
                        let _ = db.save_agent_setting(key, value);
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

        let repo_root = project_path.as_deref().and_then(crate::git::find_repo_root);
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
        agent_store.update(cx, |store, cx| {
            store.set_external_image_viewer(true, cx);
            store.set_theme(chat_theme, cx);
            store.set_layout_widths(layout_widths, cx);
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
                    app.branch_metadata = meta;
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

        let changes_search_input = cx.new(|cx| PromptInput::new("Filter changes...", cx));
        cx.observe(&changes_search_input, |_, _, cx| cx.notify())
            .detach();

        let history_search_input =
            cx.new(|cx| PromptInput::new("Filter commits (message, author, hash)...", cx));
        cx.observe(&history_search_input, |this, input, cx| {
            let query = input.read(cx).value().to_string();
            this.trigger_history_search(&query, cx);
        })
        .detach();

        let files_search_input = cx.new(|cx| PromptInput::new("Filter files...", cx));
        cx.observe(&files_search_input, |this, input, cx| {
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
                    app.files_tree.apply_loaded_dirs(root_gen, loaded);
                    cx.notify();
                });
            })
            .detach();
        }

        let project_path_input =
            cx.new(|cx| PromptInput::new("~/path/to/project or /Users/...", cx));
        cx.observe(&project_path_input, |_, _, cx| cx.notify())
            .detach();
        cx.subscribe(&project_path_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_project_path(cx);
        })
        .detach();

        let branch_filter_input = cx.new(|cx| PromptInput::new("Filter branches...", cx));
        cx.observe(&branch_filter_input, |_, _, cx| cx.notify())
            .detach();

        let new_worktree_branch_input = cx.new(|cx| PromptInput::new("New branch name...", cx));
        cx.observe(&new_worktree_branch_input, |_, _, cx| cx.notify())
            .detach();
        cx.subscribe(
            &new_worktree_branch_input,
            |this, _, _: &SubmitPrompt, cx| {
                this.create_new_worktree(cx);
            },
        )
        .detach();

        let new_worktree_base_input = cx.new(|cx| PromptInput::new("Base ref (optional)", cx));
        cx.observe(&new_worktree_base_input, |_, _, cx| cx.notify())
            .detach();
        cx.subscribe(&new_worktree_base_input, |this, _, _: &SubmitPrompt, cx| {
            this.create_new_worktree(cx);
        })
        .detach();

        let settings_search_input =
            cx.new(|cx| PromptInput::new("Search settings...", cx).with_compact(true));
        cx.observe(&settings_search_input, |_, _, cx| cx.notify())
            .detach();

        let settings_shell_input =
            cx.new(|cx| PromptInput::new("System default ($SHELL)", cx).with_compact(true));
        if !settings.terminal_shell.is_empty() {
            let initial_shell = settings.terminal_shell.clone();
            settings_shell_input.update(cx, |input, cx| input.set_value(initial_shell, cx));
        }
        cx.observe(&settings_shell_input, |_, _, cx| cx.notify())
            .detach();
        cx.subscribe(&settings_shell_input, |this, _, _: &SubmitPrompt, cx| {
            this.apply_terminal_shell_from_input(cx);
        })
        .detach();

        let window_bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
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
            this.window_bounds_task = Some(cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                if let Some(path) = default_db_path()
                    && let Ok(mut db) = Database::open(&path)
                {
                    let _ = db.save_window_bounds(saved);
                }
            }));
        });

        let mut history = HistoryState::new(history_search_input);
        history.graph_visible = settings.history_show_graph;

        let mut app = Self {
            focus_handle: cx.focus_handle(),
            workspace: Workspace::load_or_default(),
            theme,
            settings,
            settings_search_open: false,
            settings_search_input,
            settings_shell_input,
            settings_theme_picker_open: false,
            settings_theme_scroll_handle: gpui::ScrollHandle::new(),
            settings_theme_scrollbar_visible: false,
            settings_theme_scrollbar_seq: 0,
            settings_scroll_handle: gpui::ScrollHandle::new(),
            settings_scrollbar_visible: false,
            settings_scrollbar_seq: 0,
            settings_return_state: None,
            settings_status: None,
            agent_store,
            agent_panels: [None, None, None],
            terminal_panels: [None, None, None],
            project_path,
            recent_projects,
            project_popover_open: false,
            project_path_input,
            project_error: None,
            branch_metadata: GitBranchMetadata::default(),
            comparison_target: ComparisonTarget::WorkingTree,
            branch_popover_open: false,
            branch_filter_input,
            new_worktree_open: false,
            new_worktree_branch_input,
            new_worktree_base_input,
            worktree_creating: false,
            worktree_error: None,
            repo_root,
            repo_generation: 0,
            git_files: Vec::new(),
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            markdown_preview_theme,
            editor_panels: [None, None, None],
            global_searches: [None, None, None],
            markdown_previews: [None, None, None],
            markdown_preview_generations: [0; 3],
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
            changes_search_open: false,
            changes_search_input,
            changes_scrollbar_visible: false,
            changes_scrollbar_seq: 0,
            files_tree,
            files_search_open: false,
            files_search_input,
            files_search_task: None,
            files_scrollbar_visible: false,
            files_scrollbar_seq: 0,
            manually_opened_files: HashSet::new(),
            branch_scroll_handle: gpui::ScrollHandle::new(),
            branch_scrollbar_visible: false,
            branch_scrollbar_seq: 0,
            recent_projects_scroll_handle: gpui::ScrollHandle::new(),
            recent_projects_scrollbar_visible: false,
            recent_projects_scrollbar_seq: 0,
            repo_watcher,
            watcher_task,
            #[cfg(test)]
            disable_live_file_watcher: false,
            window_bounds_sub,
            window_bounds_task: None,
            quit_sub: cx.on_app_quit(move |this, cx| {
                if this.multi_buffer.has_dirty_buffers() {
                    let _ = Arc::make_mut(&mut this.multi_buffer).save_all_dirty_buffers();
                }
                this.agent_store.update(cx, |store, cx| {
                    store.persist_pending_sessions(cx);
                });
                let db = session_db.clone();
                cx.background_executor().spawn(async move {
                    if let Some(db) = db {
                        db.flush();
                    }
                })
            }),
        };
        if app.repo_root.is_some() {
            app.load_history_commits(true, cx);
        }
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

        let history_search_input = cx.new(|cx| PromptInput::new("Filter commits...", cx));
        let mut history = HistoryState::new(history_search_input);
        history.graph_visible = settings.history_show_graph;

        Self {
            focus_handle: cx.focus_handle(),
            workspace: Workspace::default(),
            theme,
            settings,
            settings_search_open: false,
            settings_search_input: cx.new(|cx| PromptInput::new("Search settings...", cx)),
            settings_shell_input: cx.new(|cx| PromptInput::new("Shell...", cx)),
            settings_theme_picker_open: false,
            settings_theme_scroll_handle: gpui::ScrollHandle::new(),
            settings_theme_scrollbar_visible: false,
            settings_theme_scrollbar_seq: 0,
            settings_scroll_handle: gpui::ScrollHandle::new(),
            settings_scrollbar_visible: false,
            settings_scrollbar_seq: 0,
            settings_return_state: None,
            settings_status: None,
            agent_store,
            agent_panels: [None, None, None],
            terminal_panels: [None, None, None],
            project_path: Some(project_dir.clone()),
            recent_projects: Vec::new(),
            project_popover_open: false,
            project_path_input: cx.new(|cx| PromptInput::new("Path...", cx)),
            project_error: None,
            branch_metadata: GitBranchMetadata::default(),
            comparison_target: ComparisonTarget::WorkingTree,
            branch_popover_open: false,
            branch_filter_input: cx.new(|cx| PromptInput::new("Branch...", cx)),
            new_worktree_open: false,
            new_worktree_branch_input: cx.new(|cx| PromptInput::new("New branch...", cx)),
            new_worktree_base_input: cx.new(|cx| PromptInput::new("Base...", cx)),
            worktree_creating: false,
            worktree_error: None,
            repo_root: Some(project_dir),
            repo_generation: 0,
            git_files: Vec::new(),
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            markdown_preview_theme,
            editor_panels: [None, None, None],
            global_searches: [None, None, None],
            markdown_previews: [None, None, None],
            markdown_preview_generations: [0; 3],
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
            changes_search_open: false,
            changes_search_input: cx.new(|cx| PromptInput::new("Filter changes...", cx)),
            changes_scrollbar_visible: false,
            changes_scrollbar_seq: 0,
            files_tree,
            files_search_open: false,
            files_search_input: cx.new(|cx| PromptInput::new("Filter files...", cx)),
            files_search_task: None,
            files_scrollbar_visible: false,
            files_scrollbar_seq: 0,
            manually_opened_files: HashSet::new(),
            branch_scroll_handle: gpui::ScrollHandle::new(),
            branch_scrollbar_visible: false,
            branch_scrollbar_seq: 0,
            recent_projects_scroll_handle: gpui::ScrollHandle::new(),
            recent_projects_scrollbar_visible: false,
            recent_projects_scrollbar_seq: 0,
            repo_watcher: None,
            watcher_task: None,
            disable_live_file_watcher: true,
            window_bounds_sub: cx.observe_window_bounds(window, |_, _, _| {}),
            window_bounds_task: None,
            quit_sub: cx.on_app_quit(|_, _| async {}),
        }
    }

    pub(crate) fn flash_scrollbar(&mut self, kind: ScrollbarKind, cx: &mut Context<Self>) {
        let (vis, seq_ref) = match kind {
            ScrollbarKind::Changes => (
                &mut self.changes_scrollbar_visible,
                &mut self.changes_scrollbar_seq,
            ),
            ScrollbarKind::Files => (
                &mut self.files_scrollbar_visible,
                &mut self.files_scrollbar_seq,
            ),
            ScrollbarKind::History => (
                &mut self.history.scrollbar_visible,
                &mut self.history.scrollbar_seq,
            ),
            ScrollbarKind::Settings => (
                &mut self.settings_scrollbar_visible,
                &mut self.settings_scrollbar_seq,
            ),
            ScrollbarKind::SettingsTheme => (
                &mut self.settings_theme_scrollbar_visible,
                &mut self.settings_theme_scrollbar_seq,
            ),
            ScrollbarKind::BranchPopover => (
                &mut self.branch_scrollbar_visible,
                &mut self.branch_scrollbar_seq,
            ),
            ScrollbarKind::ProjectPopover => (
                &mut self.recent_projects_scrollbar_visible,
                &mut self.recent_projects_scrollbar_seq,
            ),
        };
        *vis = true;
        *seq_ref = seq_ref.wrapping_add(1);
        let seq = *seq_ref;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let (vis, cur_seq) = match kind {
                    ScrollbarKind::Changes => (
                        &mut this.changes_scrollbar_visible,
                        this.changes_scrollbar_seq,
                    ),
                    ScrollbarKind::Files => {
                        (&mut this.files_scrollbar_visible, this.files_scrollbar_seq)
                    }
                    ScrollbarKind::History => (
                        &mut this.history.scrollbar_visible,
                        this.history.scrollbar_seq,
                    ),
                    ScrollbarKind::Settings => (
                        &mut this.settings_scrollbar_visible,
                        this.settings_scrollbar_seq,
                    ),
                    ScrollbarKind::SettingsTheme => (
                        &mut this.settings_theme_scrollbar_visible,
                        this.settings_theme_scrollbar_seq,
                    ),
                    ScrollbarKind::BranchPopover => (
                        &mut this.branch_scrollbar_visible,
                        this.branch_scrollbar_seq,
                    ),
                    ScrollbarKind::ProjectPopover => (
                        &mut this.recent_projects_scrollbar_visible,
                        this.recent_projects_scrollbar_seq,
                    ),
                };
                if cur_seq == seq {
                    *vis = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn reload_repo(&mut self, cx: &mut Context<Self>) {
        self.refresh_all_active_markdown_previews(cx);
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        let target = self.comparison_target.clone();
        cx.spawn(async move |this, cx| {
            let (snapshot, meta) = cx
                .background_executor()
                .spawn(async move {
                    (
                        crate::git::load_repo_snapshot_for_target(&root, &target),
                        crate::git::load_branch_metadata(&root),
                    )
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.repo_generation != generation {
                    return;
                }
                app.branch_metadata = meta;
                app.apply_repo_snapshot(snapshot, cx);
            });
        })
        .detach();
    }

    fn toggle_changes_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.changes_search_open = !self.changes_search_open;
        if self.changes_search_open {
            let focus = self.changes_search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.changes_search_input
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    fn toggle_files_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files_search_open = !self.files_search_open;
        if self.files_search_open {
            let focus = self.files_search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.files_search_task = None;
            self.files_search_input
                .update(cx, |input, cx| input.set_value("", cx));
            let _ = self.files_tree.set_search_query("");
        }
        cx.notify();
    }

    fn spawn_load_file_dirs(&self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            return;
        }
        let root_gen = self.files_tree.root_generation();
        let root_dir = self.files_tree.root_dir().map(Path::to_path_buf);
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_directories_batch(dirs, root_dir.as_deref()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.files_tree.apply_loaded_dirs(root_gen, loaded);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_files_root(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.files_search_task = None;
        if let Some(root_to_load) = self.files_tree.set_root(dir) {
            self.spawn_load_file_dirs(vec![root_to_load], cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_files_dir(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(dir_to_load) = self.files_tree.toggle_expand(path) {
            self.spawn_load_file_dirs(vec![dir_to_load], cx);
        }
        cx.notify();
    }

    fn reload_files_tree(&mut self, ensure_root_expanded: bool, cx: &mut Context<Self>) {
        let dirs = self.files_tree.prepare_reload(ensure_root_expanded);
        self.spawn_load_file_dirs(dirs, cx);

        let query = self.files_tree.search_query().to_string();
        if !query.trim().is_empty() {
            let _ = self.files_tree.set_search_query("");
            if let Some(req) = self.files_tree.set_search_query(&query) {
                let root_gen = self.files_tree.root_generation();
                self.spawn_files_search(root_gen, req, false, cx);
            }
        }
        cx.notify();
    }

    fn update_files_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(req) = self.files_tree.set_search_query(query) {
            let root_gen = self.files_tree.root_generation();
            cx.notify();
            self.spawn_files_search(root_gen, req, true, cx);
        } else {
            self.files_search_task = None;
            cx.notify();
        }
    }

    fn spawn_files_search(
        &mut self,
        root_gen: u64,
        req: FileSearchRequest,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        self.files_search_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
            let search_gen = req.search_gen;
            let result = cx
                .background_executor()
                .spawn(async move {
                    search_project_files(&req.root_dir, &req.query_lower, &req.cached_dirs)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.files_tree
                    .apply_search_result(root_gen, search_gen, result);
                cx.notify();
            });
        }));
    }

    fn reload_clean_files_async(&self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let Some(base) = self.repo_root.clone().or_else(|| self.project_path.clone()) else {
            return;
        };
        let root_gen = self.files_tree.root_generation();
        let collapsed: HashMap<String, bool> = paths
            .iter()
            .map(|p| (p.clone(), self.multi_buffer.is_file_collapsed(p)))
            .collect();

        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|rel_path| {
                            let full_path = base.join(&rel_path);
                            let buf = load_clean_file_buffer(&full_path, &rel_path);
                            (rel_path, buf)
                        })
                        .collect::<Vec<_>>()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.files_tree.root_generation() != root_gen {
                    return;
                }
                let mut changed = false;
                for (rel_path, loaded_opt) in loaded {
                    if !app.manually_opened_files.contains(&rel_path)
                        || app.multi_buffer.is_file_dirty(&rel_path)
                    {
                        continue;
                    }
                    let has_git_diff = app.git_files.iter().any(|f| f.path == rel_path);
                    if has_git_diff {
                        continue;
                    }
                    if let Some((buffer, mut excerpt)) = loaded_opt {
                        excerpt.is_collapsed = collapsed.get(&rel_path).copied().unwrap_or(false);
                        Arc::make_mut(&mut app.multi_buffer).replace_file(
                            &rel_path,
                            vec![buffer],
                            vec![excerpt],
                        );
                        changed = true;
                    } else {
                        Arc::make_mut(&mut app.multi_buffer).remove_file(&rel_path);
                        app.manually_opened_files.remove(&rel_path);
                        changed = true;
                    }
                }
                if changed {
                    app.refresh_display_map(cx);
                }
            });
        })
        .detach();
    }

    fn is_editing_allowed(&self) -> bool {
        !self.is_editing_locked && matches!(self.comparison_target, ComparisonTarget::WorkingTree)
    }

    fn sync_editor_editability(&self, cx: &mut Context<Self>) {
        let editable = self.is_editing_allowed();
        for editor in self.editor_panels.iter().flatten() {
            editor.update(cx, |view, cx| view.set_editable(editable, cx));
        }
    }

    fn toggle_editing_lock(&mut self, cx: &mut Context<Self>) {
        if !self.is_editing_locked {
            self.flush_dirty_saves(cx);
        }
        self.is_editing_locked = !self.is_editing_locked;
        self.sync_editor_editability(cx);
        cx.notify();
    }

    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |app, cx| {
                app.flush_dirty_saves(cx);
            });
        }));
    }

    fn flush_dirty_saves(&mut self, cx: &mut Context<Self>) {
        self.autosave_task = None;
        if !self.multi_buffer.has_dirty_buffers() {
            return;
        }
        let (saved_paths, _errors) = Arc::make_mut(&mut self.multi_buffer).save_all_dirty_buffers();
        if saved_paths.is_empty() {
            return;
        }
        self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
        for editor in self.editor_panels.iter().flatten() {
            let dm = self.display_map.clone();
            editor.update(cx, |view, cx| {
                view.update_display_map_preserving_state(dm, cx);
            });
        }
        self.refresh_markdown_preview_if_changed(&saved_paths, cx);
        self.refresh_git_files_for_saved_paths(&saved_paths, cx);
        cx.notify();
    }

    fn refresh_git_files_for_saved_paths(&self, saved_paths: &[String], cx: &mut Context<Self>) {
        if saved_paths.is_empty()
            || self.review_state.is_some()
            || !matches!(self.comparison_target, ComparisonTarget::WorkingTree)
        {
            return;
        }
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        if !root.join(".git").exists() {
            return;
        }
        let generation = self.repo_generation;
        let collapsed_flags: Vec<(String, bool)> = saved_paths
            .iter()
            .map(|p| (p.clone(), self.multi_buffer.is_file_collapsed(p)))
            .collect();

        cx.spawn(async move |this, cx| {
            let updates = cx
                .background_executor()
                .spawn(async move {
                    collapsed_flags
                        .into_iter()
                        .map(|(path, collapsed)| {
                            let diff = crate::git::load_file_diff(&root, &path, collapsed);
                            (path, diff)
                        })
                        .collect::<Vec<_>>()
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.repo_generation != generation
                    || app.review_state.is_some()
                    || !matches!(app.comparison_target, ComparisonTarget::WorkingTree)
                {
                    return;
                }
                app.apply_saved_git_file_updates(updates, cx);
            });
        })
        .detach();
    }

    fn apply_saved_git_file_updates(
        &mut self,
        updates: Vec<(String, crate::git::SingleFileDiff)>,
        cx: &mut Context<Self>,
    ) {
        let mut status_changed = false;
        for (path, diff) in updates {
            if let Some(mut changed_file) = diff.file {
                if self.multi_buffer.is_file_dirty(&path)
                    && let Some((adds, dels)) = self.multi_buffer.full_file_diff_counts(&path)
                {
                    changed_file.additions = adds;
                    changed_file.deletions = dels;
                }
                let target_status = diff
                    .excerpts
                    .first()
                    .map_or(FileDiffStatus::Modified, |e| e.file_status);
                if Arc::make_mut(&mut self.multi_buffer).set_file_status(&path, target_status) {
                    status_changed = true;
                }
                if let Some(existing) = self.git_files.iter_mut().find(|f| f.path == path) {
                    *existing = changed_file;
                } else {
                    let pos = self
                        .git_files
                        .iter()
                        .position(|f| f.path > path)
                        .unwrap_or(self.git_files.len());
                    self.git_files.insert(pos, changed_file);
                }
            } else if !self.multi_buffer.is_file_dirty(&path) {
                self.git_files.retain(|f| f.path != path);
                if Arc::make_mut(&mut self.multi_buffer)
                    .set_file_status(&path, FileDiffStatus::Unmodified)
                {
                    status_changed = true;
                }
            }
        }
        if status_changed {
            self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
            for editor in self.editor_panels.iter().flatten() {
                let dm = self.display_map.clone();
                editor.update(cx, |view, cx| {
                    view.update_display_map_preserving_state(dm, cx);
                });
            }
        }
        cx.notify();
    }

    fn handle_editor_edited(
        &mut self,
        source_editor: &Entity<MultiBufferView>,
        edited_paths: &[String],
        cx: &mut Context<Self>,
    ) {
        let source_dm = source_editor.read(cx).display_map.clone();
        self.multi_buffer = source_dm.multi_buffer.clone();
        if self.repo_root.is_some()
            && self.review_state.is_none()
            && matches!(self.comparison_target, ComparisonTarget::WorkingTree)
        {
            for edited_path in edited_paths {
                if let Some((adds, dels)) = self.multi_buffer.full_file_diff_counts(edited_path)
                    && let Some(file) = self.git_files.iter_mut().find(|f| f.path == *edited_path)
                {
                    file.additions = adds;
                    file.deletions = dels;
                }
            }
        }
        self.display_map = if source_dm.inline_blocks.is_empty() && source_dm.show_headers {
            source_dm
        } else {
            Arc::new(source_dm.with_inline_blocks(Vec::new()))
        };
        for editor in self.editor_panels.iter().flatten() {
            if editor != source_editor {
                let dm = self.display_map.clone();
                editor.update(cx, |view, cx| {
                    view.update_display_map_preserving_state(dm, cx);
                });
            }
        }
        if self.multi_buffer.has_dirty_buffers() {
            self.schedule_autosave(cx);
        } else {
            self.autosave_task = None;
        }
        cx.notify();
    }

    fn handle_editor_expanded(
        &mut self,
        source_editor: &Entity<MultiBufferView>,
        cx: &mut Context<Self>,
    ) {
        let source_dm = source_editor.read(cx).display_map.clone();
        self.multi_buffer = source_dm.multi_buffer.clone();
        self.display_map = if source_dm.inline_blocks.is_empty() && source_dm.show_headers {
            source_dm
        } else {
            Arc::new(source_dm.with_inline_blocks(Vec::new()))
        };
        for editor in self.editor_panels.iter().flatten() {
            if editor != source_editor {
                let dm = self.display_map.clone();
                editor.update(cx, |view, cx| {
                    view.update_display_map_preserving_state(dm, cx);
                });
            }
        }
        cx.notify();
    }

    fn apply_repo_snapshot(
        &mut self,
        snapshot: crate::git::GitRepoSnapshot,
        cx: &mut Context<Self>,
    ) {
        self.git_files = snapshot.files;
        let old_multi_buffer =
            std::mem::replace(&mut self.multi_buffer, Arc::new(snapshot.multi_buffer));
        let missing_manual = {
            let next_mb = Arc::make_mut(&mut self.multi_buffer);
            if next_mb.base_directory.is_none() {
                next_mb.base_directory =
                    self.repo_root.clone().or_else(|| self.project_path.clone());
            }
            let missing_manual = preserve_manual_files_on_snapshot(
                &old_multi_buffer,
                next_mb,
                &self.manually_opened_files,
            );
            preserve_dirty_files_on_snapshot(&old_multi_buffer, next_mb);
            missing_manual
        };

        self.refresh_display_map(cx);
        if !missing_manual.is_empty() {
            self.reload_clean_files_async(missing_manual, cx);
        }
    }

    fn refresh_display_map(&mut self, cx: &mut Context<Self>) {
        self.display_map = Arc::new(DisplayMap::from_shared(self.multi_buffer.clone()));
        for editor in self.editor_panels.iter().flatten() {
            let dm = self.display_map.clone();
            editor.update(cx, |view, cx| view.set_display_map(dm, cx));
        }
        cx.notify();
    }

    fn handle_repo_watch_event(&mut self, event: RepoWatchEvent, cx: &mut Context<Self>) {
        self.reload_files_tree(false, cx);

        match event {
            RepoWatchEvent::GitStateChanged => {
                self.refresh_all_active_markdown_previews(cx);
                for id in PanelId::ALL {
                    if self.global_searches[id.index()]
                        .as_ref()
                        .is_some_and(|gs| gs.active && !gs.query.is_empty())
                    {
                        self.refresh_global_search_full(id, cx);
                    }
                }
                let Some(root) = self.repo_root.clone() else {
                    return;
                };
                self.load_history_commits(false, cx);
                self.repo_generation = self.repo_generation.wrapping_add(1);
                let generation = self.repo_generation;
                let target = self.comparison_target.clone();
                cx.spawn(async move |this, cx| {
                    let (snapshot, meta) = cx
                        .background_executor()
                        .spawn(async move {
                            (
                                crate::git::load_repo_snapshot_for_target(&root, &target),
                                crate::git::load_branch_metadata(&root),
                            )
                        })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.branch_metadata = meta;
                        app.apply_repo_snapshot(snapshot, cx);
                    });
                })
                .detach();
            }
            RepoWatchEvent::FilesChanged(paths) => {
                let base_dir = self.repo_root.clone().or_else(|| self.project_path.clone());
                let paths: Vec<String> = paths
                    .into_iter()
                    .filter(|p| {
                        if self.multi_buffer.is_file_dirty(p) {
                            return false;
                        }
                        if let Some(ref base) = base_dir
                            && self.multi_buffer.should_ignore_self_saved(p, &base.join(p))
                        {
                            return false;
                        }
                        true
                    })
                    .collect();
                if paths.is_empty() {
                    return;
                }
                self.refresh_markdown_preview_if_changed(&paths, cx);
                for id in PanelId::ALL {
                    if self.global_searches[id.index()]
                        .as_ref()
                        .is_some_and(|gs| gs.active && !gs.query.is_empty())
                    {
                        self.refresh_global_search_files(id, paths.clone(), cx);
                    }
                }
                let Some(root) = self.repo_root.clone() else {
                    let clean_paths: Vec<String> = paths
                        .into_iter()
                        .filter(|p| self.manually_opened_files.contains(p))
                        .collect();
                    if !clean_paths.is_empty() {
                        self.reload_clean_files_async(clean_paths, cx);
                    }
                    return;
                };
                if !matches!(self.comparison_target, ComparisonTarget::WorkingTree) {
                    self.reload_repo(cx);
                    return;
                }
                let generation = self.repo_generation;
                let collapsed_flags: Vec<(String, bool)> = paths
                    .into_iter()
                    .map(|p| {
                        let collapsed = self.multi_buffer.is_file_collapsed(&p);
                        (p, collapsed)
                    })
                    .collect();

                cx.spawn(async move |this, cx| {
                    let updates = cx
                        .background_executor()
                        .spawn(async move {
                            collapsed_flags
                                .into_iter()
                                .map(|(path, collapsed)| {
                                    let diff = crate::git::load_file_diff(&root, &path, collapsed);
                                    (path, diff)
                                })
                                .collect::<Vec<_>>()
                        })
                        .await;

                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.apply_file_updates(updates, cx);
                    });
                })
                .detach();
            }
        }
    }

    fn apply_file_updates(
        &mut self,
        updates: Vec<(String, crate::git::SingleFileDiff)>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut clean_to_reload = Vec::new();
        for (path, diff) in updates {
            if self.multi_buffer.is_file_dirty(&path) {
                continue;
            }
            changed = true;
            if let Some(changed_file) = diff.file {
                Arc::make_mut(&mut self.multi_buffer).replace_file(
                    &path,
                    diff.buffers,
                    diff.excerpts,
                );
                if let Some(existing) = self.git_files.iter_mut().find(|f| f.path == path) {
                    *existing = changed_file;
                } else {
                    let pos = self
                        .git_files
                        .iter()
                        .position(|f| f.path > path)
                        .unwrap_or(self.git_files.len());
                    self.git_files.insert(pos, changed_file);
                }
            } else {
                self.git_files.retain(|f| f.path != path);
                if self.manually_opened_files.contains(&path) {
                    clean_to_reload.push(path);
                } else {
                    Arc::make_mut(&mut self.multi_buffer).remove_file(&path);
                }
            }
        }
        if changed {
            self.refresh_display_map(cx);
        }
        if !clean_to_reload.is_empty() {
            self.reload_clean_files_async(clean_to_reload, cx);
        }
    }

    fn scroll_editors_to_file(&self, file_path: &str, cx: &mut Context<Self>) {
        self.scroll_editors_to_file_at(file_path, None, cx);
    }

    fn scroll_editors_to_file_at(
        &self,
        file_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(line) = target_line {
            for editor in self.editor_panels.iter().flatten() {
                editor.update(cx, |view, cx| {
                    view.scroll_to_file_line(file_path, line, cx);
                });
            }
            return;
        }
        let Some(excerpt_idx) = self
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == file_path)
        else {
            return;
        };
        for editor in self.editor_panels.iter().flatten() {
            editor.update(cx, |view, cx| {
                view.scroll_to_excerpt(excerpt_idx, cx);
            });
        }
    }

    fn scroll_panel_editor_to_file_at(
        &self,
        panel_id: PanelId,
        file_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor_panels[panel_id.index()] else {
            return;
        };
        if let Some(line) = target_line {
            editor.update(cx, |view, cx| {
                view.scroll_to_file_line(file_path, line, cx);
            });
            return;
        }
        let Some(excerpt_idx) = self
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path.as_ref() == file_path)
        else {
            return;
        };
        editor.update(cx, |view, cx| {
            view.scroll_to_excerpt(excerpt_idx, cx);
        });
    }

    fn active_chat_view(&self, cx: &App) -> Option<Entity<aera_agent_chat::ChatView>> {
        PanelId::ALL
            .into_iter()
            .filter(|&id| {
                self.workspace.panel(id).visible
                    && self.workspace.panel(id).content == Some(PanelContent::Agent)
            })
            .chain(PanelId::ALL)
            .find_map(|id| {
                self.agent_panels[id.index()]
                    .as_ref()
                    .and_then(|panel| panel.read(cx).active_chat_view(cx))
            })
    }

    fn handle_multibuffer_inline_quote(
        &mut self,
        mb_view: &Entity<MultiBufferView>,
        ev: &MultiBufferEvent,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self.active_chat_view(cx) {
            chat.update(cx, |chat, cx| {
                let _ = chat.open_inline_quote_from_multibuffer_event(mb_view, None, ev, cx);
            });
        }
    }

    fn handle_multibuffer_slots_removed(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        if let Some(chat) = self.active_chat_view(cx) {
            chat.update(cx, |chat, cx| {
                for &id in ids {
                    chat.detach_or_dismiss_inline_quote(id, cx);
                }
            });
        }
    }

    fn handle_multibuffer_slots_remapped(
        &mut self,
        remapped: &[aera_multibuffer::RemappedInlineQuoteSlot],
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self.active_chat_view(cx) {
            chat.update(cx, |chat, cx| {
                chat.remap_inline_quotes(remapped, cx);
            });
        }
    }

    fn create_editor_entity(&self, cx: &mut Context<Self>) -> Entity<MultiBufferView> {
        let dm = self.display_map.clone();
        let theme = self.multibuffer_theme.clone();
        let editable = self.is_editing_allowed();
        let entity = cx.new(|cx| {
            MultiBufferView::new(dm, theme, cx)
                .with_editable(editable)
                .with_inline_quote_enabled(true)
                .with_file_icon_painter(Some(Arc::new(aera_file_icons::paint_file_icon)))
        });
        cx.observe(&entity, |_, _, cx| cx.notify()).detach();
        cx.subscribe(
            &entity,
            |this, mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::CloseFileRequested(path) => {
                    this.close_file_in_multibuffer(path, cx);
                }
                MultiBufferEvent::PreviewMarkdownRequested(path) => {
                    if let Some(panel_id) = this.panel_id_for_editor(&mb_ent) {
                        this.open_markdown_preview_by_rel_path_in_panel(panel_id, path, cx);
                    } else {
                        this.open_markdown_preview_by_rel_path(path, cx);
                    }
                }
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    this.handle_multibuffer_inline_quote(&mb_ent, ev, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_multibuffer_slots_removed(ids, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    this.handle_multibuffer_slots_remapped(remapped, cx);
                }
                MultiBufferEvent::Edited { edited_paths, .. } => {
                    this.handle_editor_edited(&mb_ent, edited_paths, cx);
                }
                MultiBufferEvent::ExcerptExpanded => {
                    this.handle_editor_expanded(&mb_ent, cx);
                }
                MultiBufferEvent::SaveRequested => {
                    this.flush_dirty_saves(cx);
                }
            },
        )
        .detach();
        entity
    }

    fn handle_terminal_inline_quote(
        &mut self,
        term_ent: &Entity<TerminalPanel>,
        ev: &TerminalPanelEvent,
        cx: &mut Context<Self>,
    ) {
        let TerminalPanelEvent::InlineQuoteRequested {
            tab_id,
            start_block_id,
            start_line_idx,
            start_col,
            end_block_id,
            end_line_idx,
            end_col,
            command,
            working_directory,
            selected_text,
            context_text,
            initial_char,
        } = ev
        else {
            return;
        };
        let Some(chat) = self.active_chat_view(cx) else {
            return;
        };

        if let Some(existing_slot_id) = term_ent.read(cx).find_inline_quote_slot(
            *tab_id,
            *start_block_id,
            *start_line_idx,
            *start_col,
            *end_block_id,
            *end_line_idx,
            *end_col,
        ) && let Some(focus) = chat.update(cx, |c, cx| {
            c.focus_inline_quote_slot(existing_slot_id, initial_char, cx)
        }) {
            term_ent.update(cx, |p, cx| p.set_pending_inline_focus(focus, cx));
            return;
        }

        let weak_for_height = term_ent.downgrade();
        let weak_for_remove = term_ent.downgrade();
        let weak_for_focus = term_ent.downgrade();
        let target_tab_id = *tab_id;
        let callbacks = TerminalQuoteCallbacks {
            set_height: Arc::new(move |slot_id, lines, cx| {
                let _ = weak_for_height.update(cx, |p, cx| {
                    p.set_inline_quote_height(slot_id, lines, cx);
                });
            }),
            remove_slot: Arc::new(move |slot_id, cx| {
                let _ = weak_for_remove.update(cx, |p, cx| {
                    p.remove_inline_quote_slot(slot_id, cx);
                });
            }),
            focus_source: Arc::new(move |window, cx| {
                if let Ok(focus) =
                    weak_for_focus.update(cx, |p, _cx| p.focus_handle_for_tab(target_tab_id))
                {
                    window.focus(&focus, cx);
                }
            }),
        };

        let req = TerminalInlineQuoteRequest {
            tab_id: *tab_id,
            start_block_id: *start_block_id,
            start_line_idx: *start_line_idx,
            start_col: *start_col,
            end_block_id: *end_block_id,
            end_line_idx: *end_line_idx,
            end_col: *end_col,
            command: command.clone(),
            working_directory: working_directory.clone(),
            selected_text: selected_text.clone(),
            context_text: context_text.clone(),
            initial_char: initial_char.clone(),
            line_height: TERMINAL_LINE_HEIGHT,
        };

        let opened: OpenedTerminalInlineQuote = chat.update(cx, |c, cx| {
            c.open_inline_quote_from_terminal(req, callbacks, cx)
        });

        let slot = TerminalInlineQuoteSlot {
            block: TerminalInlineQuoteBlock {
                id: opened.slot_id,
                tab_id: *tab_id,
                block_id: *end_block_id,
                after_line_idx: *end_line_idx,
                height_in_lines: initial_char.matches('\n').count() + 1,
            },
            highlight: TerminalQuoteHighlightRange {
                block_id: opened.slot_id,
                start_block_id: *start_block_id,
                start_line_idx: *start_line_idx,
                start_col: *start_col,
                end_block_id: *end_block_id,
                end_line_idx: *end_line_idx,
                end_col: *end_col,
            },
            render: opened.render,
        };

        term_ent.update(cx, |p, cx| {
            p.insert_inline_quote_slot(slot, cx);
            p.set_pending_inline_focus(opened.focus_handle, cx);
        });
    }

    fn handle_terminal_slots_removed(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        let mut seen = Vec::new();
        for panel in self.agent_panels.iter().flatten() {
            if let Some(chat) = panel.read(cx).active_chat_view(cx)
                && !seen
                    .iter()
                    .any(|c: &Entity<aera_agent_chat::ChatView>| c == &chat)
            {
                seen.push(chat);
            }
        }
        for chat in seen {
            chat.update(cx, |chat, cx| {
                for &id in ids {
                    chat.detach_or_dismiss_inline_quote(id, cx);
                }
            });
        }
    }

    fn terminal_options(&self) -> TerminalOptions {
        TerminalOptions {
            default_display_mode: self.settings.terminal_default_mode.into(),
            font_size: self.settings.terminal_font_size,
            shell: self.settings.terminal_shell_override(),
        }
    }

    fn create_terminal_entity(&self, cx: &mut Context<Self>) -> Entity<TerminalPanel> {
        let cwd = self.terminal_cwd();
        let term_theme = terminal_theme_from(self.theme);
        let term_options = self.terminal_options();
        let entity = cx.new(|cx| {
            TerminalPanel::new_with_options(cwd, term_theme, term_options, cx)
                .with_inline_quote_enabled(true)
        });
        cx.observe(&entity, |_, _, cx| cx.notify()).detach();
        cx.subscribe(
            &entity,
            |this, term_ent, ev: &TerminalPanelEvent, cx| match ev {
                TerminalPanelEvent::InlineQuoteRequested { .. } => {
                    this.handle_terminal_inline_quote(&term_ent, ev, cx);
                }
                TerminalPanelEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_terminal_slots_removed(ids, cx);
                }
            },
        )
        .detach();
        entity
    }

    pub(crate) fn ensure_editor_panel_visible(&mut self, cx: &mut Context<Self>) -> PanelId {
        let existing_editor = PanelId::ALL
            .into_iter()
            .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Editor));

        let target = if let Some(id) = existing_editor {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
            id
        } else {
            let slot = if self.workspace.panel(PanelId::Center).content.is_none() {
                PanelId::Center
            } else if self.workspace.panel(PanelId::Right).content.is_none() {
                PanelId::Right
            } else if self.workspace.panel(PanelId::Center).content != Some(PanelContent::Agent) {
                PanelId::Center
            } else {
                PanelId::Right
            };
            self.workspace.select_content(slot, PanelContent::Editor);
            if !self.workspace.panel(slot).visible {
                self.workspace.toggle(slot);
            }
            self.workspace.save();
            slot
        };

        if self.editor_panels[target.index()].is_none() {
            let entity = self.create_editor_entity(cx);
            self.editor_panels[target.index()] = Some(entity);
        }

        target
    }

    fn panel_id_for_editor(&self, editor: &Entity<MultiBufferView>) -> Option<PanelId> {
        PanelId::ALL
            .into_iter()
            .find(|&id| self.editor_panels[id.index()].as_ref() == Some(editor))
    }

    pub(crate) fn target_editor_panel(&mut self, cx: &mut Context<Self>) -> PanelId {
        if let Some(id) = self.last_focused_editor_panel
            && self.workspace.panel(id).visible
            && self.workspace.panel(id).content == Some(PanelContent::Editor)
        {
            if self.editor_panels[id.index()].is_none() {
                let entity = self.create_editor_entity(cx);
                self.editor_panels[id.index()] = Some(entity);
            }
            return id;
        }
        let visible_editor = PanelId::ALL.into_iter().find(|&id| {
            self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
        });
        if let Some(id) = visible_editor {
            if self.editor_panels[id.index()].is_none() {
                let entity = self.create_editor_entity(cx);
                self.editor_panels[id.index()] = Some(entity);
            }
            return id;
        }
        self.ensure_editor_panel_visible(cx)
    }

    fn open_file_in_multibuffer(
        &mut self,
        full_path: &Path,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        self.open_file_in_multibuffer_at(full_path, rel_path, None, cx);
    }

    fn open_file_in_multibuffer_at(
        &mut self,
        full_path: &Path,
        rel_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let panel_id = self.target_editor_panel(cx);
        self.open_file_in_multibuffer_in_panel(panel_id, full_path, rel_path, target_line, cx);
    }

    fn open_file_in_multibuffer_in_panel(
        &mut self,
        panel_id: PanelId,
        full_path: &Path,
        rel_path: &str,
        target_line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        let idx = panel_id.index();
        self.markdown_previews[idx] = None;
        self.markdown_preview_generations[idx] =
            self.markdown_preview_generations[idx].wrapping_add(1);
        self.files_tree.selected_file_path = Some(rel_path.to_string());
        self.review_state = None;
        self.last_focused_editor_panel = Some(panel_id);
        if self.workspace.panel(panel_id).content != Some(PanelContent::Editor) {
            self.workspace
                .select_content(panel_id, PanelContent::Editor);
        }
        if !self.workspace.panel(panel_id).visible {
            self.workspace.toggle(panel_id);
            self.workspace.save();
        }
        if self.editor_panels[idx].is_none() {
            let entity = self.create_editor_entity(cx);
            self.editor_panels[idx] = Some(entity);
        }

        let already_in_mb = self
            .multi_buffer
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == rel_path);

        if already_in_mb {
            self.scroll_panel_editor_to_file_at(panel_id, rel_path, target_line, cx);
            cx.notify();
            return;
        }

        let root_gen = self.files_tree.root_generation();
        let full_path_buf = full_path.to_path_buf();
        let rel_path_owned = rel_path.to_string();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    load_clean_file_buffer(&full_path_buf, &rel_path_owned)
                        .map(|res| (rel_path_owned, res))
                })
                .await;

            let Some((rel_path, (buffer, excerpt))) = loaded else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.files_tree.root_generation() != root_gen {
                    return;
                }
                let already = app
                    .multi_buffer
                    .excerpts
                    .iter()
                    .any(|ex| ex.file_path.as_ref() == rel_path.as_str());
                if !already {
                    Arc::make_mut(&mut app.multi_buffer).replace_file(
                        &rel_path,
                        vec![buffer],
                        vec![excerpt],
                    );
                    app.manually_opened_files.insert(rel_path.clone());
                    app.refresh_display_map(cx);
                }
                app.scroll_panel_editor_to_file_at(panel_id, &rel_path, target_line, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_file_context_menu(
        &mut self,
        full_path: PathBuf,
        rel_path: String,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.context_menu = None;
        self.file_context_menu = Some(FileContextMenuState {
            full_path,
            rel_path,
            position,
        });
        cx.notify();
    }

    fn close_file_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.file_context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn clear_all_markdown_previews(&mut self) {
        for idx in 0..3 {
            self.markdown_previews[idx] = None;
            self.markdown_preview_generations[idx] =
                self.markdown_preview_generations[idx].wrapping_add(1);
        }
    }

    fn resolve_file_for_preview(&self, rel_path: &str) -> Option<PathBuf> {
        resolve_project_file_path(
            rel_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files_tree.root_dir(),
        )
    }

    fn open_markdown_preview_by_rel_path(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let panel_id = self.target_editor_panel(cx);
        self.open_markdown_preview_by_rel_path_in_panel(panel_id, rel_path, cx);
    }

    fn open_markdown_preview_by_rel_path_in_panel(
        &mut self,
        panel_id: PanelId,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(full_path) = self.resolve_file_for_preview(rel_path) else {
            return;
        };
        self.open_markdown_preview_in_panel(panel_id, full_path, rel_path.to_string(), cx);
    }

    fn open_markdown_preview(
        &mut self,
        full_path: PathBuf,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        let panel_id = self.target_editor_panel(cx);
        self.open_markdown_preview_in_panel(panel_id, full_path, rel_path, cx);
    }

    fn open_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        full_path: PathBuf,
        rel_path: String,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        self.files_tree.selected_file_path = Some(rel_path.clone());
        let idx = panel_id.index();
        self.last_focused_editor_panel = Some(panel_id);
        if self.workspace.panel(panel_id).content != Some(PanelContent::Editor) {
            self.workspace
                .select_content(panel_id, PanelContent::Editor);
        }
        if !self.workspace.panel(panel_id).visible {
            self.workspace.toggle(panel_id);
            self.workspace.save();
        }
        if self.editor_panels[idx].is_none() {
            let entity = self.create_editor_entity(cx);
            self.editor_panels[idx] = Some(entity);
        }
        if let Some(gs) = self.global_searches[idx].as_mut() {
            gs.active = false;
        }

        if let Some(existing) = &self.markdown_previews[idx]
            && existing.full_path == full_path
        {
            self.pending_focus = Some(existing.view.read(cx).focus_handle(cx));
            self.refresh_active_markdown_preview_in_panel(panel_id, cx);
            cx.notify();
            return;
        }

        self.markdown_preview_generations[idx] =
            self.markdown_preview_generations[idx].wrapping_add(1);
        let preview_gen = self.markdown_preview_generations[idx];
        let root_gen = self.files_tree.root_generation();
        let fallback_text = extract_file_text_from_multibuffer(&self.multi_buffer, &rel_path)
            .or_else(|| {
                self.commit_diff
                    .as_ref()
                    .and_then(|cd| extract_file_text_from_multibuffer(&cd.multi_buffer, &rel_path))
            })
            .or_else(|| {
                self.review_state.as_ref().and_then(|rv| {
                    extract_file_text_from_multibuffer(
                        &rv.view.read(cx).display_map.multi_buffer,
                        &rel_path,
                    )
                })
            });

        let read_path = full_path.clone();
        cx.spawn(async move |this, cx| {
            let disk_content = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&read_path).ok() })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.markdown_preview_generations[idx] != preview_gen
                    || app.files_tree.root_generation() != root_gen
                {
                    return;
                }
                let Some(content) = disk_content.or(fallback_text) else {
                    return;
                };
                app.install_markdown_preview(panel_id, full_path, rel_path, content, cx);
            });
        })
        .detach();
    }

    fn install_markdown_preview(
        &mut self,
        panel_id: PanelId,
        full_path: PathBuf,
        rel_path: String,
        content: String,
        cx: &mut Context<Self>,
    ) {
        let workspace_root = self
            .repo_root
            .clone()
            .or_else(|| self.project_path.clone())
            .or_else(|| self.files_tree.root_dir().map(Path::to_path_buf));
        let theme = self.markdown_preview_theme.clone();
        let view = cx.new(|cx| {
            MarkdownPreviewView::new(
                full_path.clone(),
                rel_path.clone(),
                workspace_root,
                content,
                theme,
                cx,
            )
        });
        let sub = cx.subscribe(
            &view,
            move |this, _, ev: &MarkdownPreviewEvent, cx| match ev {
                MarkdownPreviewEvent::CloseRequested => {
                    this.close_markdown_preview_in_panel(panel_id, None, cx);
                }
                MarkdownPreviewEvent::OpenFileRequested { path, line } => {
                    this.handle_markdown_open_file_in_panel(panel_id, path, *line, cx);
                }
                MarkdownPreviewEvent::OpenExternalUrl(url) => {
                    cx.open_url(url);
                }
            },
        );
        let enable_file_watcher = {
            #[cfg(test)]
            {
                !self.disable_live_file_watcher
            }
            #[cfg(not(test))]
            {
                true
            }
        };
        let (file_watcher, file_watch_task) = if enable_file_watcher
            && let Some((watcher, rx)) = SingleFileWatcher::start(&full_path)
        {
            let task = cx.spawn(async move |this, cx| {
                while rx.recv().await.is_ok() {
                    let _ = this.update(cx, |app, cx| {
                        app.refresh_active_markdown_preview_in_panel(panel_id, cx);
                    });
                }
            });
            (Some(watcher), Some(task))
        } else {
            (None, None)
        };
        self.last_focused_editor_panel = Some(panel_id);
        self.pending_focus = Some(view.read(cx).focus_handle(cx));
        self.markdown_previews[panel_id.index()] = Some(ActiveMarkdownPreview {
            rel_path,
            full_path,
            view,
            _sub: sub,
            _file_watcher: file_watcher,
            _file_watch_task: file_watch_task,
        });
        cx.notify();
    }

    fn handle_markdown_open_file_in_panel(
        &mut self,
        panel_id: PanelId,
        path: &Path,
        line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let rel_path = relative_display_path(
            path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files_tree.root_dir(),
        );
        if is_markdown_path(&rel_path) || is_markdown_path(&path.to_string_lossy()) {
            self.open_markdown_preview_in_panel(panel_id, path.to_path_buf(), rel_path, cx);
        } else {
            self.open_file_in_multibuffer_in_panel(panel_id, path, &rel_path, line, cx);
        }
    }

    fn close_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let idx = panel_id.index();
        self.markdown_preview_generations[idx] =
            self.markdown_preview_generations[idx].wrapping_add(1);
        if self.markdown_previews[idx].take().is_some() {
            self.last_focused_editor_panel = Some(panel_id);
            let target = self
                .active_editor_focus_handle_in_panel(panel_id, cx)
                .unwrap_or_else(|| self.focus_handle.clone());
            if let Some(win) = window {
                win.focus(&target, cx);
            } else {
                self.pending_focus = Some(target);
            }
            cx.notify();
        }
    }

    fn view_markdown_source_in_panel(
        &mut self,
        panel_id: PanelId,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self.markdown_previews[panel_id.index()].as_ref() else {
            return;
        };
        let rel_path = preview.rel_path.clone();
        let full_path = preview.full_path.clone();
        let in_special_diff = self.review_state.is_some() || self.commit_diff.is_some();
        let already_in_mb = self
            .multi_buffer
            .excerpts
            .iter()
            .any(|ex| ex.file_path.as_ref() == rel_path.as_str());

        if in_special_diff || already_in_mb {
            self.close_markdown_preview_in_panel(panel_id, window, cx);
            if !in_special_diff {
                self.scroll_panel_editor_to_file_at(panel_id, &rel_path, None, cx);
            }
        } else {
            self.open_file_in_multibuffer_in_panel(panel_id, &full_path, &rel_path, None, cx);
            if let Some(target) = self.active_editor_focus_handle_in_panel(panel_id, cx) {
                if let Some(win) = window {
                    win.focus(&target, cx);
                } else {
                    self.pending_focus = Some(target);
                }
            }
        }
    }

    fn active_editor_focus_handle_in_panel(
        &self,
        panel_id: PanelId,
        cx: &App,
    ) -> Option<FocusHandle> {
        if let Some(review) = &self.review_state {
            return Some(review.view.read(cx).focus_handle(cx));
        }
        if let Some(commit_diff) = &self.commit_diff {
            return Some(commit_diff.view.read(cx).focus_handle(cx));
        }
        self.editor_panels[panel_id.index()]
            .as_ref()
            .map(|view| view.read(cx).focus_handle(cx))
            .or_else(|| {
                PanelId::ALL
                    .into_iter()
                    .filter(|&id| {
                        self.workspace.panel(id).visible
                            && self.workspace.panel(id).content == Some(PanelContent::Editor)
                    })
                    .chain(PanelId::ALL)
                    .find_map(|id| {
                        self.editor_panels[id.index()]
                            .as_ref()
                            .map(|view| view.read(cx).focus_handle(cx))
                    })
            })
    }

    fn active_markdown_candidate_in_panel(
        &self,
        panel_id: PanelId,
        cx: &App,
    ) -> Option<(String, PathBuf)> {
        let selected_tree = self.files_tree.selected_file_path.as_deref();
        if let Some(review) = &self.review_state
            && let Some(rel) =
                markdown_candidate_in_multibuffer(review.view.read(cx), selected_tree)
            && let Some(full) = self.resolve_file_for_preview(&rel)
        {
            return Some((rel, full));
        }
        if let Some(commit_diff) = &self.commit_diff
            && let Some(rel) =
                markdown_candidate_in_multibuffer(commit_diff.view.read(cx), selected_tree)
            && let Some(full) = self.resolve_file_for_preview(&rel)
        {
            return Some((rel, full));
        }
        if self.workspace.panel(panel_id).content == Some(PanelContent::Editor)
            && let Some(editor) = &self.editor_panels[panel_id.index()]
            && let Some(rel) = markdown_candidate_in_multibuffer(editor.read(cx), selected_tree)
            && let Some(full) = self.resolve_file_for_preview(&rel)
        {
            return Some((rel, full));
        }
        if let Some(rel) = selected_tree
            && is_markdown_path(rel)
            && let Some(full) = self.resolve_file_for_preview(rel)
        {
            return Some((rel.to_string(), full));
        }
        None
    }

    fn focused_markdown_preview_panel(&self, window: &Window, cx: &App) -> Option<PanelId> {
        for id in PanelId::ALL {
            if self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && let Some(preview) = &self.markdown_previews[id.index()]
                && preview.view.read(cx).is_focused(window)
            {
                return Some(id);
            }
        }
        if let Some(id) = self.last_focused_editor_panel
            && self.workspace.panel(id).visible
            && self.workspace.panel(id).content == Some(PanelContent::Editor)
            && self.markdown_previews[id.index()].is_some()
        {
            return Some(id);
        }
        PanelId::ALL.into_iter().find(|&id| {
            self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
                && self.markdown_previews[id.index()].is_some()
        })
    }

    fn toggle_markdown_preview(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let panel_id = if let Some(win) = window.as_ref() {
            self.focused_or_first_editor_panel(win, cx)
        } else {
            self.target_editor_panel(cx)
        };
        if self.markdown_previews[panel_id.index()].is_some() {
            self.view_markdown_source_in_panel(panel_id, window, cx);
        } else if let Some((rel_path, full_path)) =
            self.active_markdown_candidate_in_panel(panel_id, cx)
        {
            self.open_markdown_preview_in_panel(panel_id, full_path, rel_path, cx);
        }
    }

    fn refresh_markdown_preview_if_changed(
        &mut self,
        changed_paths: &[String],
        cx: &mut Context<Self>,
    ) {
        let roots = [
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files_tree.root_dir(),
        ];
        let mut to_refresh = [false; 3];
        for id in PanelId::ALL {
            let Some(preview) = &self.markdown_previews[id.index()] else {
                continue;
            };
            if changed_paths_match_preview(
                changed_paths,
                &preview.rel_path,
                &preview.full_path,
                &roots,
            ) {
                to_refresh[id.index()] = true;
            }
        }
        for id in PanelId::ALL {
            if to_refresh[id.index()] {
                self.refresh_active_markdown_preview_in_panel(id, cx);
            }
        }
    }

    fn refresh_all_active_markdown_previews(&mut self, cx: &mut Context<Self>) {
        for id in PanelId::ALL {
            if self.markdown_previews[id.index()].is_some() {
                self.refresh_active_markdown_preview_in_panel(id, cx);
            }
        }
    }

    fn refresh_active_markdown_preview_in_panel(
        &mut self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) {
        let idx = panel_id.index();
        let Some(preview) = &self.markdown_previews[idx] else {
            return;
        };
        let path = preview.full_path.clone();
        let preview_gen = self.markdown_preview_generations[idx];
        cx.spawn(async move |this, cx| {
            let retry_path = path.clone();
            let mut content = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path).ok() })
                .await;
            if content.is_none() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(30))
                    .await;
                content = cx
                    .background_executor()
                    .spawn(async move { std::fs::read_to_string(&retry_path).ok() })
                    .await;
            }
            let Some(content) = content else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.markdown_preview_generations[idx] != preview_gen {
                    return;
                }
                if let Some(active) = &app.markdown_previews[idx] {
                    active
                        .view
                        .update(cx, |view, cx| view.set_content(content, cx));
                }
            });
        })
        .detach();
    }

    fn close_file_in_multibuffer(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if self.multi_buffer.is_file_dirty(rel_path) {
            self.flush_dirty_saves(cx);
        }
        self.manually_opened_files.remove(rel_path);
        if self.files_tree.selected_file_path.as_deref() == Some(rel_path) {
            self.files_tree.selected_file_path = None;
        }
        if Arc::make_mut(&mut self.multi_buffer).remove_file(rel_path) {
            self.refresh_display_map(cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_panel(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.workspace.toggle(id);
        self.workspace.save();
        cx.notify();
    }

    fn show_all_panels(&mut self, cx: &mut Context<Self>) {
        self.workspace.show_all();
        self.workspace.save();
        cx.notify();
    }

    fn settings_panel_slot(&self) -> Option<PanelId> {
        PanelId::ALL
            .into_iter()
            .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Settings))
    }

    fn is_settings_panel_visible(&self) -> bool {
        self.settings_panel_slot()
            .is_some_and(|id| self.workspace.panel(id).visible)
    }

    fn focus_settings_search(&self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.settings_search_open
            && let Some(window) = window
        {
            let focus = self.settings_search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    fn open_or_focus_settings_panel(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.settings_panel_slot() {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
            self.focus_settings_search(window, cx);
            cx.notify();
            return;
        }
        self.open_settings_in_best_slot(window, cx);
    }

    fn toggle_settings_panel(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(id) = self.settings_panel_slot() {
            if self.workspace.panel(id).visible {
                if let Some((ret_id, prev_content, prev_visible)) =
                    self.settings_return_state.take()
                    && ret_id == id
                {
                    match prev_content {
                        Some(prev) => self.workspace.select_content(id, prev),
                        None => self.workspace.clear_content(id),
                    }
                    if self.workspace.panel(id).visible != prev_visible {
                        self.workspace.toggle(id);
                    }
                } else {
                    self.workspace.clear_content(id);
                }
                self.workspace.save();
                cx.notify();
                return;
            }
            self.workspace.toggle(id);
            self.workspace.save();
            self.focus_settings_search(window, cx);
            cx.notify();
            return;
        }
        self.open_settings_in_best_slot(window, cx);
    }

    fn open_settings_in_best_slot(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let slot = PanelId::ALL
            .into_iter()
            .filter(|&id| {
                self.workspace.panel(id).visible && self.workspace.panel(id).content.is_none()
            })
            .min_by_key(|id| match id {
                PanelId::Center => 0,
                PanelId::Right => 1,
                PanelId::Left => 2,
            })
            .or_else(|| {
                [PanelId::Center, PanelId::Right, PanelId::Left]
                    .into_iter()
                    .find(|&id| self.workspace.panel(id).content.is_none())
            })
            .unwrap_or(PanelId::Center);

        let prev_panel = self.workspace.panel(slot);
        self.settings_return_state = Some((slot, prev_panel.content, prev_panel.visible));
        self.workspace.select_content(slot, PanelContent::Settings);
        if !self.workspace.panel(slot).visible {
            self.workspace.toggle(slot);
        }
        self.workspace.save();
        self.focus_settings_search(window, cx);
        cx.notify();
    }

    pub(crate) fn update_settings(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut AppSettings),
    ) {
        mutate(&mut self.settings);
        self.settings = self.settings.clone().clamped();
        self.settings.save();
        self.apply_settings(cx);
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.theme = self.settings.resolved_theme();
        let mb_theme = Arc::new(multibuffer_theme_from(
            self.theme,
            self.settings.editor_font_size,
            self.settings.editor_line_height,
        ));
        self.multibuffer_theme = mb_theme.clone();
        let preview_theme = Arc::new(markdown_preview_theme_from(
            self.theme,
            self.settings.editor_font_size,
        ));
        self.markdown_preview_theme = preview_theme.clone();
        for preview in self.markdown_previews.iter().flatten() {
            preview
                .view
                .update(cx, |view, cx| view.set_theme(preview_theme.clone(), cx));
        }

        for editor in self.editor_panels.iter().flatten() {
            editor.update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        if let Some(review) = &self.review_state {
            review
                .view
                .update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        if let Some(commit_diff) = &self.commit_diff {
            commit_diff
                .view
                .update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        for gs in self.global_searches.iter().flatten() {
            gs.view
                .update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        let chat_theme = chat_theme_from(self.theme, mb_theme);
        ChatTheme::set_global(chat_theme.clone(), cx);
        let layout_widths = self.settings.chat_layout_widths();
        if let Some(viewer) = &self.image_viewer {
            let theme_for_viewer = chat_theme.clone();
            viewer.update(cx, |v, cx| v.set_theme(theme_for_viewer, cx));
        }
        self.agent_store.update(cx, |store, cx| {
            store.set_theme(chat_theme, cx);
            store.set_layout_widths(layout_widths, cx);
        });

        let term_theme = terminal_theme_from(self.theme);
        let term_font_size = self.settings.terminal_font_size;
        let term_mode: aera_terminal::TerminalDisplayMode =
            self.settings.terminal_default_mode.into();
        let term_shell = self.settings.terminal_shell_override();
        for terminal in self.terminal_panels.iter().flatten() {
            terminal.update(cx, |tp, cx| {
                tp.set_theme(term_theme, cx);
                tp.set_font_size(term_font_size, cx);
                tp.set_default_display_mode(term_mode);
                tp.set_shell(term_shell.clone());
            });
        }

        self.history.graph_visible = self.settings.history_show_graph;
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn toggle_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_search_open = !self.settings_search_open;
        if self.settings_search_open {
            let focus = self.settings_search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.settings_search_input
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub(crate) fn clear_settings_search(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.settings_search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.focus_settings_search(window, cx);
        cx.notify();
    }

    pub(crate) fn reset_all_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = AppSettings::default();
        self.settings.save();
        self.settings_status = None;
        self.settings_shell_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.agent_store.update(cx, |store, cx| {
            store.set_avatar_size(aera_agent_chat::avatar_settings::DEFAULT_AVATAR_SIZE, cx);
        });
        self.apply_settings(cx);
    }

    pub(crate) fn clear_settings_status(&mut self, cx: &mut Context<Self>) {
        self.settings_status = None;
        cx.notify();
    }

    fn default_yaml_dialog_dir(&self) -> PathBuf {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let desktop = home.join("Desktop");
            if desktop.is_dir() {
                return desktop;
            }
            if home.is_dir() {
                return home;
            }
        }
        self.project_path
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub(crate) fn export_settings_yaml(&mut self, cx: &mut Context<Self>) {
        let avatar_size = self.agent_store.read(cx).avatar_size();
        let yaml = self.settings.to_yaml(Some(avatar_size));
        let dir = self.default_yaml_dialog_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("aera-settings.yaml"));

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let write_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(&write_path, yaml) })
                .await;
            let file_label = path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| path.display().to_string(), ToString::to_string);
            let _ = this.update(cx, |app, cx| {
                app.settings_status = Some(match result {
                    Ok(()) => SettingsStatusMessage {
                        text: format!("Exported settings to {file_label}"),
                        is_error: false,
                    },
                    Err(err) => SettingsStatusMessage {
                        text: format!("Failed to export YAML: {err}"),
                        is_error: true,
                    },
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn import_settings_yaml(&mut self, cx: &mut Context<Self>) {
        self.settings_status = None;
        cx.notify();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Settings (YAML)".into()),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read_path = path.clone();
            let read_res = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&read_path) })
                .await;

            let _ = this.update(cx, |app, cx| match read_res {
                Ok(raw) => match AppSettings::from_yaml(&raw) {
                    Ok(bundle) => app.apply_imported_yaml_bundle(bundle, &path, cx),
                    Err(err) => {
                        app.settings_status = Some(SettingsStatusMessage {
                            text: format!("Invalid YAML: {err}"),
                            is_error: true,
                        });
                        cx.notify();
                    }
                },
                Err(err) => {
                    app.settings_status = Some(SettingsStatusMessage {
                        text: format!("Failed to read file: {err}"),
                        is_error: true,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_imported_yaml_bundle(
        &mut self,
        bundle: YamlSettingsBundle,
        source_path: &Path,
        cx: &mut Context<Self>,
    ) {
        self.settings = bundle.settings.clamped();
        self.settings.save();
        let shell = self.settings.terminal_shell.clone();
        self.settings_shell_input
            .update(cx, |input, cx| input.set_value(shell, cx));
        if let Some(avatar_size) = bundle.agent_avatar_size {
            self.agent_store.update(cx, |store, cx| {
                store.set_avatar_size(avatar_size, cx);
            });
        }
        let file_label = source_path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| source_path.display().to_string(), ToString::to_string);
        self.settings_status = Some(SettingsStatusMessage {
            text: format!("Imported settings from {file_label}"),
            is_error: false,
        });
        self.apply_settings(cx);
    }

    pub(crate) fn set_theme_id(&mut self, theme_id: &str, cx: &mut Context<Self>) {
        let id = theme_id.to_string();
        self.update_settings(cx, |s| s.theme_id = id);
    }

    pub(crate) fn step_editor_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.editor_font_size = (s.editor_font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            if s.editor_line_height < s.editor_font_size + 2.0 {
                s.editor_line_height =
                    (s.editor_font_size + 4.0).clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
            }
        });
    }

    pub(crate) fn step_editor_line_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            let min_lh = (s.editor_font_size + 2.0).max(MIN_LINE_HEIGHT);
            s.editor_line_height = (s.editor_line_height + delta).clamp(min_lh, MAX_LINE_HEIGHT);
        });
    }

    pub(crate) fn step_terminal_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.terminal_font_size =
                (s.terminal_font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        });
    }

    pub(crate) fn set_terminal_default_mode(
        &mut self,
        mode: TerminalModeSetting,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.terminal_default_mode = mode);
    }

    pub(crate) fn apply_terminal_shell_from_input(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .settings_shell_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.settings_shell_input
            .update(cx, |input, cx| input.set_value(raw.clone(), cx));
        self.update_settings(cx, |s| s.terminal_shell = raw);
    }

    pub(crate) fn reset_terminal_shell(&mut self, cx: &mut Context<Self>) {
        self.settings_shell_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.update_settings(cx, |s| s.terminal_shell.clear());
    }

    pub(crate) fn toggle_history_show_graph(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.history_show_graph = !s.history_show_graph);
    }

    pub(crate) fn step_agent_avatar_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let current = self.agent_store.read(cx).avatar_size();
        self.agent_store.update(cx, |store, cx| {
            store.set_avatar_size(current + delta, cx);
        });
        cx.notify();
    }

    pub(crate) fn step_agent_chat_text_width(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_text_width = Some(step_optional_chat_width(
                s.agent_chat_text_width,
                delta,
                aera_agent_chat::DEFAULT_CUSTOM_CHAT_TEXT_WIDTH,
            ));
        });
    }

    pub(crate) fn toggle_agent_chat_text_width_full(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_text_width = if s.agent_chat_text_width.is_some() {
                None
            } else {
                Some(aera_agent_chat::DEFAULT_CUSTOM_CHAT_TEXT_WIDTH)
            };
        });
    }

    pub(crate) fn step_agent_chat_tool_width(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_tool_width = Some(step_optional_chat_width(
                s.agent_chat_tool_width,
                delta,
                aera_agent_chat::DEFAULT_CUSTOM_CHAT_TOOL_WIDTH,
            ));
        });
    }

    pub(crate) fn toggle_agent_chat_tool_width_full(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_tool_width = if s.agent_chat_tool_width.is_some() {
                None
            } else {
                Some(aera_agent_chat::DEFAULT_CUSTOM_CHAT_TOOL_WIDTH)
            };
        });
    }

    pub(crate) fn toggle_restore_last_project(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.restore_last_project = !s.restore_last_project);
    }

    pub(crate) fn toggle_remember_window_bounds(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.remember_window_bounds = !s.remember_window_bounds);
    }

    fn handle_panel_event(&mut self, event: PanelEvent, cx: &mut Context<Self>) {
        match event {
            PanelEvent::SelectContent { panel, content } => {
                if content != PanelContent::Settings
                    && self
                        .settings_return_state
                        .is_some_and(|(id, _, _)| id == panel)
                {
                    self.settings_return_state = None;
                }
                if content != PanelContent::Editor {
                    let idx = panel.index();
                    self.markdown_previews[idx] = None;
                    self.markdown_preview_generations[idx] =
                        self.markdown_preview_generations[idx].wrapping_add(1);
                    if self.last_focused_editor_panel == Some(panel) {
                        self.last_focused_editor_panel = None;
                    }
                }
                self.workspace.select_content(panel, content);
                self.workspace.save();
            }
            PanelEvent::ClearContent(panel) => {
                if self
                    .settings_return_state
                    .is_some_and(|(id, _, _)| id == panel)
                {
                    self.settings_return_state = None;
                }
                let idx = panel.index();
                self.markdown_previews[idx] = None;
                self.markdown_preview_generations[idx] =
                    self.markdown_preview_generations[idx].wrapping_add(1);
                if self.last_focused_editor_panel == Some(panel) {
                    self.last_focused_editor_panel = None;
                }
                self.workspace.clear_content(panel);
                self.workspace.save();
            }
            PanelEvent::Back(panel) => {
                if self.workspace.panel(panel).content == Some(PanelContent::Agent)
                    && let Some(agent_panel) = &self.agent_panels[panel.index()]
                {
                    agent_panel.update(cx, AgentPanel::go_back);
                }
            }
            PanelEvent::TitleClick { panel, anchor } => {
                if self.workspace.panel(panel).content == Some(PanelContent::Agent)
                    && let Some(agent_panel) = &self.agent_panels[panel.index()]
                {
                    agent_panel.update(cx, |agent, cx| agent.toggle_sessions_popover(anchor, cx));
                }
            }
            PanelEvent::SelectItem { panel, index } => {
                self.workspace.select_item(panel, index);
                if self.workspace.panel(panel).content == Some(PanelContent::Changes) {
                    if self.review_state.is_none()
                        && let Some(commit_diff) = &self.commit_diff
                    {
                        if let Some(file) = commit_diff.files.get(index)
                            && let Some(excerpt_idx) = commit_diff
                                .multi_buffer
                                .excerpts
                                .iter()
                                .position(|ex| ex.file_path.as_ref() == file.path)
                        {
                            commit_diff.view.update(cx, |view, cx| {
                                view.scroll_to_excerpt(excerpt_idx, cx);
                            });
                        }
                    } else if let Some(file) = self.git_files.get(index) {
                        let path = file.path.clone();
                        self.scroll_editors_to_file(&path, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn start_drag(
        &mut self,
        divider: Divider,
        event: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let x = f32::from(event.position.x);
        self.workspace
            .begin_drag(divider, x, viewport_width(window));
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.is_dragging() {
            return;
        }
        // The button was released outside the window, so no mouse-up arrived.
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_drag(cx);
            return;
        }
        let x = f32::from(event.position.x);
        if self.workspace.update_drag(x, viewport_width(window)) {
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.workspace.end_drag() {
            self.workspace.save();
            cx.notify();
        }
    }

    fn sync_agent_store_worktrees(&self, cx: &mut Context<Self>) {
        let repo_name = self.current_project_name();
        let default_cwd = self.repo_root.clone().or_else(|| self.project_path.clone());
        let worktrees: Vec<WorktreeOption> = self
            .branch_metadata
            .worktrees
            .iter()
            .map(|w| WorktreeOption {
                path: w.path.clone(),
                branch: w.branch.clone(),
                is_main: w.is_main,
            })
            .collect();
        self.agent_store.update(cx, |store, cx| {
            store.set_project_worktrees(repo_name, default_cwd, worktrees, cx);
        });
    }

    fn terminal_cwd(&self) -> PathBuf {
        self.project_path
            .clone()
            .or_else(|| self.repo_root.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")))
    }

    fn current_project_name(&self) -> String {
        self.project_path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Open Project".to_string())
    }

    fn toggle_project_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_popover_open = false;
        self.project_popover_open = !self.project_popover_open;
        self.project_error = None;
        if self.project_popover_open {
            let focus = self.project_path_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn close_project_popover(&mut self, cx: &mut Context<Self>) {
        if self.project_popover_open {
            self.project_popover_open = false;
            self.project_error = None;
            cx.notify();
        }
    }

    fn browse_project_folder(&mut self, cx: &mut Context<Self>) {
        self.project_popover_open = false;
        self.project_error = None;
        cx.notify();

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.open_project(path, cx);
                });
            }
        })
        .detach();
    }

    fn submit_project_path(&mut self, cx: &mut Context<Self>) {
        let raw = self.project_path_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let expanded = if let Some(rest) = raw.strip_prefix("~/") {
            if let Some(home) = std::env::var_os("HOME") {
                PathBuf::from(home).join(rest)
            } else {
                PathBuf::from(&raw)
            }
        } else if raw == "~" {
            std::env::var_os("HOME").map_or_else(|| PathBuf::from(&raw), PathBuf::from)
        } else {
            PathBuf::from(&raw)
        };

        if !expanded.is_dir() {
            self.project_error = Some(format!("Folder not found: {}", expanded.display()));
            cx.notify();
            return;
        }

        self.project_path_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.open_project(expanded, cx);
    }

    fn open_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        if !resolved.is_dir() {
            self.project_error = Some(format!("Not a directory: {}", resolved.display()));
            cx.notify();
            return;
        }
        self.flush_dirty_saves(cx);
        self.autosave_task = None;

        let path_str = resolved.to_string_lossy().to_string();
        self.recent_projects.retain(|item| item != &path_str);
        self.recent_projects.insert(0, path_str);
        self.recent_projects.truncate(20);

        self.project_path = Some(resolved.clone());
        self.project_popover_open = false;
        self.branch_popover_open = false;
        self.project_error = None;
        self.comparison_target = ComparisonTarget::WorkingTree;
        self.changes_search_open = false;
        self.changes_search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files_search_open = false;
        self.files_search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.file_context_menu = None;
        self.clear_all_markdown_previews();
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.history.reset();
        self.history.search_open = false;
        self.history
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.manually_opened_files.clear();
        self.set_files_root(Some(resolved.clone()), cx);

        let new_repo_root = crate::git::find_repo_root(&resolved);
        self.repo_root.clone_from(&new_repo_root);
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        self.repo_watcher = None;
        self.watcher_task = None;

        let term_cwd = self.terminal_cwd();
        for terminal_panel in self.terminal_panels.iter().flatten() {
            let cwd = term_cwd.clone();
            terminal_panel.update(cx, |tp, _| tp.set_working_dir(cwd));
        }

        if let Some(root) = new_repo_root.clone() {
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
                    if app.repo_generation != generation {
                        return;
                    }
                    app.branch_metadata = meta;
                    app.sync_agent_store_worktrees(cx);
                    app.apply_repo_snapshot(snapshot, cx);
                });
            })
            .detach();

            self.load_history_commits(true, cx);
        } else {
            self.branch_metadata = GitBranchMetadata::default();
            self.sync_agent_store_worktrees(cx);
            self.git_files.clear();
            let mut next_mb = MultiBuffer::new();
            next_mb.base_directory = Some(resolved.clone());
            self.multi_buffer = Arc::new(next_mb);
            self.refresh_display_map(cx);
        }

        let watch_root = new_repo_root.unwrap_or(resolved);
        if let Some((watcher, rx)) = RepoWatcher::start(watch_root) {
            self.repo_watcher = Some(watcher);
            self.watcher_task = Some(cx.spawn(async move |this, cx| {
                while let Ok(event) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| {
                        app.handle_repo_watch_event(event, cx);
                    });
                }
            }));
        }

        self.persist_projects();
        cx.notify();
    }

    fn toggle_branch_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_popover_open = false;
        self.branch_popover_open = !self.branch_popover_open;
        self.worktree_error = None;
        if self.branch_popover_open {
            self.new_worktree_open = false;
            self.branch_filter_input
                .update(cx, |input, cx| input.set_value("", cx));
            let focus = self.branch_filter_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            if let Some(ref root) = self.repo_root {
                let root_clone = root.clone();
                let generation = self.repo_generation;
                cx.spawn(async move |this, cx| {
                    let meta = cx
                        .background_executor()
                        .spawn(async move { crate::git::load_branch_metadata(&root_clone) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        if app.repo_generation != generation {
                            return;
                        }
                        app.branch_metadata = meta;
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn close_branch_popover(&mut self, cx: &mut Context<Self>) {
        if self.branch_popover_open {
            self.branch_popover_open = false;
            self.new_worktree_open = false;
            self.worktree_error = None;
            cx.notify();
        }
    }

    fn select_comparison_target(&mut self, target: ComparisonTarget, cx: &mut Context<Self>) {
        self.flush_dirty_saves(cx);
        self.autosave_task = None;
        self.comparison_target = target;
        self.branch_popover_open = false;
        self.sync_editor_editability(cx);
        self.reload_repo(cx);
        cx.notify();
    }

    fn switch_to_worktree(&mut self, wt_path: PathBuf, cx: &mut Context<Self>) {
        let resolved = std::fs::canonicalize(&wt_path).unwrap_or(wt_path);
        if !resolved.is_dir() {
            return;
        }
        self.flush_dirty_saves(cx);
        self.autosave_task = None;
        self.branch_popover_open = false;
        self.new_worktree_open = false;
        self.worktree_error = None;
        self.comparison_target = ComparisonTarget::WorkingTree;
        self.sync_editor_editability(cx);
        self.changes_search_open = false;
        self.changes_search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files_search_open = false;
        self.files_search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.file_context_menu = None;
        self.clear_all_markdown_previews();
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.history.reset();
        self.history.search_open = false;
        self.history
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.manually_opened_files.clear();
        self.set_files_root(Some(resolved.clone()), cx);

        self.repo_root = Some(resolved.clone());
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        self.repo_watcher = None;
        self.watcher_task = None;

        for terminal_panel in self.terminal_panels.iter().flatten() {
            let cwd = resolved.clone();
            terminal_panel.update(cx, |tp, _| tp.set_working_dir(cwd));
        }

        let root_clone = resolved.clone();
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
                if app.repo_generation != generation {
                    return;
                }
                app.branch_metadata = meta;
                app.sync_agent_store_worktrees(cx);
                app.apply_repo_snapshot(snapshot, cx);
            });
        })
        .detach();

        self.load_history_commits(true, cx);

        if let Some((watcher, rx)) = RepoWatcher::start(resolved) {
            self.repo_watcher = Some(watcher);
            self.watcher_task = Some(cx.spawn(async move |this, cx| {
                while let Ok(event) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| {
                        app.handle_repo_watch_event(event, cx);
                    });
                }
            }));
        }

        cx.notify();
    }

    fn create_new_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let branch = self
            .new_worktree_branch_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if branch.is_empty() {
            self.worktree_error = Some("Enter a branch name".to_string());
            cx.notify();
            return;
        }
        let base_raw = self
            .new_worktree_base_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let base = if base_raw.is_empty() {
            None
        } else {
            Some(base_raw)
        };

        self.worktree_creating = true;
        self.worktree_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { crate::git::create_worktree(&root, &branch, base.as_deref()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.worktree_creating = false;
                match res {
                    Ok(wt_path) => {
                        app.new_worktree_branch_input
                            .update(cx, |input, cx| input.set_value("", cx));
                        app.new_worktree_base_input
                            .update(cx, |input, cx| input.set_value("", cx));
                        app.switch_to_worktree(wt_path, cx);
                    }
                    Err(err) => {
                        app.worktree_error = Some(err);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn remove_worktree(&mut self, wt_path: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        let switching_away = std::fs::canonicalize(&root).ok().as_ref()
            == std::fs::canonicalize(&wt_path).ok().as_ref();
        let main_wt = self
            .branch_metadata
            .worktrees
            .iter()
            .find(|w| w.is_main)
            .map(|w| w.path.clone());

        let cmd_root = if switching_away {
            main_wt.clone().unwrap_or_else(|| root.clone())
        } else {
            root
        };

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { crate::git::remove_worktree(&cmd_root, &wt_path, false) })
                .await;
            let _ = this.update(cx, |app, cx| match res {
                Ok(()) => {
                    if switching_away && let Some(main_path) = main_wt {
                        app.switch_to_worktree(main_path, cx);
                    } else if let Some(ref cur) = app.repo_root {
                        let cur_clone = cur.clone();
                        cx.spawn(async move |this, cx| {
                            let meta = cx
                                .background_executor()
                                .spawn(async move { crate::git::load_branch_metadata(&cur_clone) })
                                .await;
                            let _ = this.update(cx, |app, cx| {
                                app.branch_metadata = meta;
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                }
                Err(err) => {
                    app.worktree_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn remove_recent_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.recent_projects.retain(|item| item != path);
        self.persist_projects();
        cx.notify();
    }

    fn persist_projects(&self) {
        let Some(db_path) = default_db_path() else {
            return;
        };
        let Ok(mut db) = Database::open(&db_path) else {
            return;
        };
        let _ = db.save_recent_projects(&self.recent_projects);
        if let Some(ref current) = self.project_path {
            let _ = db.save_current_project(&current.to_string_lossy());
        }
    }

    fn render_panel_button(&self, id: PanelId, cx: &mut Context<Self>) -> IconButton {
        let theme = self.theme;
        let open = self.workspace.panel(id).visible;
        let color = if open {
            theme.foreground.alpha(0.85)
        } else {
            theme.gutter_active_foreground.alpha(0.65)
        };

        IconButton::new(
            ("toolbar-panel-button", id.index()),
            panel_icon(id, open),
            color,
            theme,
            cx.listener(move |this, _, _, cx| this.toggle_panel(id, cx)),
        )
        .icon_size(15.0)
        .frame(22.0, 22.0, 5.0)
    }

    fn render_settings_button(&self, cx: &mut Context<Self>) -> IconButton {
        let theme = self.theme;
        let open = self.is_settings_panel_visible();
        let color = if open {
            theme.accent
        } else {
            theme.gutter_active_foreground.alpha(0.65)
        };

        IconButton::new(
            "toolbar-settings-button",
            Icon::Settings,
            color,
            theme,
            cx.listener(|this, _, window, cx| this.toggle_settings_panel(Some(window), cx)),
        )
        .icon_size(14.5)
        .frame(22.0, 22.0, 5.0)
    }

    fn render_toolbar(&self, left_inset: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let buttons = PanelId::ALL.map(|id| self.render_panel_button(id, cx));
        let project_name = self.current_project_name();
        let has_branch =
            self.repo_root.is_some() && !self.branch_metadata.current_branch.is_empty();
        let branch_label = match &self.comparison_target {
            ComparisonTarget::WorkingTree => self.branch_metadata.current_branch.clone(),
            ComparisonTarget::Branch(target) => {
                format!("{} → {target}", self.branch_metadata.current_branch)
            }
        };

        div()
            .h(px(TOOLBAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_start()
            .gap_2()
            .pl(px(left_inset))
            .pr_3()
            .bg(theme.toolbar_bg())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_project_popover(cx);
                    this.close_branch_popover(cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.0))
                    .children(buttons)
                    .child(self.render_settings_button(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("toolbar-project-picker")
                            .h(px(26.0))
                            .px(px(6.0))
                            .rounded(px(7.0))
                            .when(self.project_popover_open, |s| s.bg(theme.button_hover_bg()))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_project_popover(window, cx);
                                }),
                            )
                            .child(crate::icons::render_icon(
                                Icon::Files,
                                13.0,
                                theme.gutter_active_foreground,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .max_w(px(220.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(project_name),
                            )
                            .child(crate::icons::render_icon(
                                Icon::ChevronDown,
                                10.0,
                                theme.gutter_foreground,
                            )),
                    )
                    .when(has_branch, |group| {
                        group.child(
                            div()
                                .id("toolbar-branch-picker")
                                .h(px(26.0))
                                .px(px(6.0))
                                .rounded(px(7.0))
                                .when(self.branch_popover_open, |s| s.bg(theme.button_hover_bg()))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_branch_popover(window, cx);
                                    }),
                                )
                                .child(crate::icons::render_icon(
                                    Icon::GitBranch,
                                    13.0,
                                    theme.gutter_active_foreground,
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.foreground)
                                        .max_w(px(220.0))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(branch_label),
                                )
                                .child(crate::icons::render_icon(
                                    Icon::ChevronDown,
                                    10.0,
                                    theme.gutter_foreground,
                                )),
                        )
                    }),
            )
    }

    fn render_divider(&self, divider: Divider, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let accent = theme.accent;
        let (id, group) = match divider {
            Divider::Left => ("divider-left", "divider-left-group"),
            Divider::Right => ("divider-right", "divider-right-group"),
        };
        let active = self.workspace.is_dragging_divider(divider);
        let line_color = if active { accent } else { theme.header_border };
        let line_width = if active { px(1.5) } else { px(1.0) };

        div()
            .id(id)
            .group(group)
            .w(px(DIVIDER_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.panel_bg())
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                div()
                    .w(line_width)
                    .h_full()
                    .bg(line_color)
                    .group_hover(group, move |style| style.w(px(1.5)).bg(accent)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.start_drag(divider, event, window, cx);
                }),
            )
    }

    fn render_panels(&self, layout: &Layout, cx: &mut Context<Self>) -> impl IntoElement {
        let on_event: EventHandler = Rc::new(cx.listener(|this, event: &PanelEvent, _, cx| {
            this.handle_panel_event(*event, cx);
        }));
        let occupancy = self.workspace.occupancy();
        let center_visible = self.workspace.is_center_visible();
        let visible: Vec<(PanelId, _)> = PanelId::ALL
            .into_iter()
            .filter_map(|id| layout.frame(id).map(|frame| (id, frame)))
            .collect();

        let mut row = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_row()
            .overflow_hidden();
        for (position, &(id, frame)) in visible.iter().enumerate() {
            let state = self.workspace.panel(id);
            let mut panel = PanelView::new(
                id,
                state,
                frame,
                self.theme,
                occupancy,
                Rc::clone(&on_event),
            );
            if state.content == Some(PanelContent::Agent)
                && let Some(agent_panel) = &self.agent_panels[id.index()]
            {
                let agent = agent_panel.read(cx);
                panel = panel
                    .hide_icon(true)
                    .body(agent_panel.clone())
                    .with_back(agent.is_in_session());
                if let Some(title) = agent.active_agent_title(cx) {
                    panel = panel.title(title);
                } else {
                    panel = panel.title("");
                }
                if let Some(selector) = agent.render_header_selector(
                    self.theme.accent.into(),
                    self.theme.fold_placeholder_foreground.into(),
                    cx,
                ) {
                    panel = panel.header_extra(selector);
                }
            } else if state.content == Some(PanelContent::Editor)
                && let Some(editor_panel) = &self.editor_panels[id.index()]
            {
                if self.global_searches[id.index()]
                    .as_ref()
                    .is_some_and(|gs| gs.active)
                {
                    panel = panel
                        .title("Search")
                        .hide_icon(true)
                        .header_extra(self.render_global_search_header_extra(id, cx))
                        .body(self.render_global_search_body(id, cx));
                } else if let Some(preview) = &self.markdown_previews[id.index()] {
                    let preview_rel = preview.rel_path.clone();
                    let preview_view = preview.view.clone();
                    let app_close = cx.entity().clone();
                    let app_source = cx.entity().clone();
                    panel = panel
                        .title("Preview")
                        .hide_icon(true)
                        .header_extra(render_markdown_preview_header_extra(
                            id,
                            &preview_rel,
                            &preview_view,
                            self.theme,
                            move |window, cx| {
                                app_close.update(cx, |this, cx| {
                                    this.close_markdown_preview_in_panel(id, Some(window), cx);
                                });
                            },
                            move |window, cx| {
                                app_source.update(cx, |this, cx| {
                                    this.view_markdown_source_in_panel(id, Some(window), cx);
                                });
                            },
                            cx,
                        ))
                        .body(preview.view.clone());
                } else if let Some(review) = &self.review_state {
                    panel = panel
                        .title("Review")
                        .hide_icon(true)
                        .header_extra(self.render_review_header_extra(id, review, cx))
                        .body(review.view.clone());
                } else if let Some(commit_diff) = &self.commit_diff {
                    panel = panel
                        .title(commit_diff.commit.short_hash.clone())
                        .hide_icon(true)
                        .header_extra(self.render_commit_header_extra(id, commit_diff, cx))
                        .body(commit_diff.view.clone());
                } else {
                    let editor_title =
                        if self.git_files.is_empty() && !self.manually_opened_files.is_empty() {
                            "Files"
                        } else {
                            "Uncommitted"
                        };
                    panel = panel
                        .title(editor_title)
                        .hide_icon(true)
                        .header_extra(self.render_editor_header_extra(id, editor_panel, cx))
                        .body(editor_panel.clone());
                }
            } else if state.content == Some(PanelContent::Changes) {
                panel = panel
                    .title("CHANGES")
                    .hide_icon(true)
                    .header_extra(self.render_changes_header_extra(id, cx))
                    .body(self.render_changes_list(
                        id,
                        state.selected_index,
                        &state.scroll_handle,
                        cx,
                    ));
            } else if state.content == Some(PanelContent::Files) {
                panel = panel
                    .title("FILES")
                    .hide_icon(true)
                    .header_extra(self.render_files_header_extra(id, cx))
                    .body(self.render_files_tree(id, &state.scroll_handle, cx));
            } else if state.content == Some(PanelContent::History) {
                panel = panel
                    .title("HISTORY")
                    .hide_icon(true)
                    .header_extra(self.render_history_header_extra(id, cx))
                    .body(self.render_history_panel(id, &state.scroll_handle, cx));
            } else if state.content == Some(PanelContent::Terminal)
                && let Some(terminal_panel) = &self.terminal_panels[id.index()]
            {
                let header_extra = terminal_panel.update(cx, |tp, cx| tp.render_header_extra(cx));
                panel = panel
                    .title("")
                    .hide_icon(true)
                    .header_extra(header_extra)
                    .body(terminal_panel.clone());
            } else if state.content == Some(PanelContent::Settings) {
                panel = panel
                    .title("SETTINGS")
                    .hide_icon(true)
                    .header_extra(self.render_settings_header_extra(id, cx))
                    .body(self.render_settings_panel(id, cx));
            }
            row = row.child(panel);
            if position + 1 < visible.len() {
                row = row.child(self.render_divider(Divider::after(id, center_visible), cx));
            }
        }
        row
    }

    fn open_image_viewer(
        &mut self,
        req: aera_agent_chat::OpenImageViewerRequested,
        cx: &mut Context<Self>,
    ) {
        let chat_theme = self.agent_store.read(cx).theme().clone();
        let viewer = cx.new(|cx| aera_agent_chat::ImageViewerModal::new(req, chat_theme, cx));
        let sub = cx.subscribe(
            &viewer,
            |this, _, _: &aera_agent_chat::ImageViewerClosed, cx| {
                this.image_viewer = None;
                this.image_viewer_sub = None;
                cx.notify();
            },
        );
        self.image_viewer = Some(viewer);
        self.image_viewer_sub = Some(sub);
        cx.notify();
    }

    fn close_image_viewer(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(viewer) = self.image_viewer.take() else {
            return;
        };
        self.image_viewer_sub = None;
        if let Some(win) = window {
            let prev = viewer.update(cx, |v, _| v.previous_focus.take());
            if let Some(prev) = prev {
                win.focus(&prev, cx);
            }
        }
        cx.notify();
    }

    fn open_review_diffs(
        &mut self,
        ev: &aera_agent_chat::ReviewDiffsRequested,
        cx: &mut Context<Self>,
    ) {
        if ev.is_live_update {
            let matches_open = self
                .review_state
                .as_ref()
                .is_some_and(|r| ev.turn_key.is_some() && r.turn_key == ev.turn_key);
            if !matches_open {
                return;
            }
            if ev.raw_patch.as_deref().is_none_or(|p| p.trim().is_empty()) && ev.diffs.is_empty() {
                self.review_state = None;
                cx.notify();
                return;
            }
        }

        if !ev.is_live_update {
            self.clear_all_markdown_previews();
        }
        let diffs = &ev.diffs;
        let raw_patch = ev.raw_patch.as_deref();
        let focus_path = ev.focus_path.as_deref();

        let (dm, file_count, additions, deletions) =
            if let Some(patch) = raw_patch.filter(|p| !p.trim().is_empty()) {
                let (mb, files) =
                    crate::git::parse_diff_bytes(patch.as_bytes(), &HashSet::new(), false);
                let count = files.len();
                if count > 0 {
                    let adds = files.iter().map(|f| f.additions).sum();
                    let dels = files.iter().map(|f| f.deletions).sum();
                    (Arc::new(DisplayMap::new(mb)), count, adds, dels)
                } else if !diffs.is_empty() {
                    let (dm, adds, dels) = aera_agent_chat::build_review_display_map(diffs);
                    let count = dm.multi_buffer.excerpts.len();
                    (dm, count, adds, dels)
                } else {
                    return;
                }
            } else if !diffs.is_empty() {
                let (dm, adds, dels) = aera_agent_chat::build_review_display_map(diffs);
                let count = dm.multi_buffer.excerpts.len();
                (dm, count, adds, dels)
            } else {
                return;
            };

        let target_excerpt = focus_path.and_then(|target| {
            let norm = target.trim().trim_start_matches("./");
            dm.multi_buffer
                .excerpts
                .iter()
                .position(|ex| ex.file_path.as_ref() == norm || ex.file_path.as_ref() == target)
                .or_else(|| {
                    dm.multi_buffer.excerpts.iter().position(|ex| {
                        norm.ends_with(&format!("/{}", ex.file_path))
                            || ex.file_path.ends_with(&format!("/{norm}"))
                    })
                })
        });

        let reuse_existing = self
            .review_state
            .as_ref()
            .is_some_and(|r| ev.turn_key.is_some() && r.turn_key == ev.turn_key);

        if reuse_existing && let Some(review) = self.review_state.as_mut() {
            review.view.update(cx, |v, cx| {
                v.set_display_map(dm, cx);
                if let Some(excerpt_idx) = target_excerpt {
                    v.scroll_to_excerpt(excerpt_idx, cx);
                }
            });
            review.file_count = file_count;
            review.additions = additions;
            review.deletions = deletions;
            if ev.turn_label.is_some() {
                review.turn_label.clone_from(&ev.turn_label);
            }
            if ev.is_live_update {
                cx.notify();
                return;
            }
        } else {
            let theme = self.multibuffer_theme.clone();
            let view = cx.new(|cx| {
                MultiBufferView::new(dm, theme, cx)
                    .with_inline_quote_enabled(true)
                    .with_file_icon_painter(Some(Arc::new(aera_file_icons::paint_file_icon)))
            });
            if let Some(excerpt_idx) = target_excerpt {
                view.update(cx, |v, cx| v.scroll_to_excerpt(excerpt_idx, cx));
            }
            cx.observe(&view, |_, _, cx| cx.notify()).detach();
            cx.subscribe(&view, |this, mb_ent, ev: &MultiBufferEvent, cx| match ev {
                MultiBufferEvent::InlineQuoteRequested { .. } => {
                    this.handle_multibuffer_inline_quote(&mb_ent, ev, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                    this.handle_multibuffer_slots_removed(ids, cx);
                }
                MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                    this.handle_multibuffer_slots_remapped(remapped, cx);
                }
                MultiBufferEvent::PreviewMarkdownRequested(path) => {
                    this.open_markdown_preview_by_rel_path(path, cx);
                }
                MultiBufferEvent::CloseFileRequested(_)
                | MultiBufferEvent::Edited { .. }
                | MultiBufferEvent::ExcerptExpanded
                | MultiBufferEvent::SaveRequested => {}
            })
            .detach();
            self.review_state = Some(ReviewState {
                view,
                file_count,
                additions,
                deletions,
                turn_key: ev.turn_key,
                turn_label: ev.turn_label.clone(),
            });
        }

        let existing_editor = PanelId::ALL
            .into_iter()
            .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Editor));

        if let Some(id) = existing_editor {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
        } else {
            let target = if self.workspace.panel(PanelId::Right).content.is_none() {
                PanelId::Right
            } else if self.workspace.panel(PanelId::Center).content.is_none() {
                PanelId::Center
            } else {
                PanelId::Right
            };
            self.workspace.select_content(target, PanelContent::Editor);
            if !self.workspace.panel(target).visible {
                self.workspace.toggle(target);
            }
            self.workspace.save();
        }
        cx.notify();
    }

    fn render_review_header_extra(
        &self,
        panel_id: PanelId,
        review: &ReviewState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all_collapsed = review.view.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            self.theme.accent
        } else {
            self.theme.gutter_foreground
        };
        let changes_label = if review.file_count == 1 {
            "1 change".to_string()
        } else {
            format!("{} changes", review.file_count)
        };
        let review_view = review.view.clone();
        let theme = self.theme;
        let additions = review.additions;
        let deletions = review.deletions;

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.gutter_foreground)
                            .whitespace_nowrap()
                            .child(changes_label),
                    )
                    .child(
                        div()
                            .id(("close-review-pill", panel_id.index()))
                            .flex_shrink_0()
                            .h(px(22.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(theme.foreground.alpha(0.08))
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.foreground.alpha(0.10)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.review_state = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.gutter_foreground)
                                    .child("Read-Only"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.gutter_foreground)
                                    .child("×"),
                            ),
                    )
                    .when_some(review.turn_label.as_ref(), |el, label| {
                        el.child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(theme.gutter_foreground.alpha(0.75))
                                        .whitespace_nowrap()
                                        .child("turn"),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_color(theme.foreground.alpha(0.78))
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(label.clone()),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        IconButton::new(
                            ("collapse-all-review", panel_id.index()),
                            Icon::ChevronsUpDown,
                            collapse_btn_color,
                            theme,
                            move |_, _, cx| {
                                review_view.update(cx, MultiBufferView::toggle_collapse_all);
                            },
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(additions > 0 || deletions > 0, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{additions}")),
                                    )
                                })
                                .when(deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }

    fn render_commit_header_extra(
        &self,
        panel_id: PanelId,
        commit_diff: &CommitDiffState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all_collapsed = commit_diff.view.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            self.theme.accent
        } else {
            self.theme.gutter_foreground
        };
        let file_count = commit_diff.files.len();
        let changes_label = if file_count == 1 {
            "1 change".to_string()
        } else {
            format!("{file_count} changes")
        };
        let commit_view = commit_diff.view.clone();
        let theme = self.theme;
        let additions = commit_diff.additions;
        let deletions = commit_diff.deletions;

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.gutter_foreground)
                            .whitespace_nowrap()
                            .child(changes_label),
                    )
                    .child(
                        div()
                            .id(("close-commit-diff-pill", panel_id.index()))
                            .h(px(22.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(theme.foreground.alpha(0.08))
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.foreground.alpha(0.10)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_working_changes(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.gutter_foreground)
                                    .child("Read-Only"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.gutter_foreground)
                                    .child("×"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        IconButton::new(
                            ("collapse-all-commit", panel_id.index()),
                            Icon::ChevronsUpDown,
                            collapse_btn_color,
                            theme,
                            move |_, _, cx| {
                                commit_view.update(cx, MultiBufferView::toggle_collapse_all);
                            },
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(additions > 0 || deletions > 0, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{additions}")),
                                    )
                                })
                                .when(deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }

    fn render_editor_header_extra(
        &self,
        panel_id: PanelId,
        editor_panel: &Entity<MultiBufferView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let all_collapsed = editor_panel.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let file_count = self.git_files.len();
        let open_clean_count = self.manually_opened_files.len();
        let changes_label = if file_count == 0 && open_clean_count > 0 {
            if open_clean_count == 1 {
                "1 file".to_string()
            } else {
                format!("{open_clean_count} files")
            }
        } else if file_count == 1 {
            "1 change".to_string()
        } else {
            format!("{file_count} changes")
        };

        let (total_additions, total_deletions) = self
            .git_files
            .iter()
            .fold((0usize, 0usize), |(adds, dels), f| {
                (adds + f.additions, dels + f.deletions)
            });

        let editor_handle = editor_panel.clone();
        let is_branch_target = !matches!(self.comparison_target, ComparisonTarget::WorkingTree);
        let is_locked = self.is_editing_locked || is_branch_target;
        let lock_icon = if is_locked {
            Icon::Lock
        } else {
            Icon::LockOpen
        };
        let lock_color = if self.is_editing_locked {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let lock_tooltip = if is_branch_target {
            "Read-only in branch comparison mode"
        } else if self.is_editing_locked {
            "Editing locked (⇧⌘L to unlock)"
        } else {
            "Editing unlocked (⇧⌘L to lock read-only)"
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(changes_label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("editor-lock-toggle", panel_id.index()),
                            lock_icon,
                            lock_color,
                            theme,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if matches!(this.comparison_target, ComparisonTarget::WorkingTree) {
                                    this.toggle_editing_lock(cx);
                                }
                            }),
                        )
                        .icon_size(12.5)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip(lock_tooltip, theme),
                    )
                    .child(
                        IconButton::new(
                            ("editor-global-search", panel_id.index()),
                            Icon::Search,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_global_search(panel_id, window, cx);
                            }),
                        )
                        .icon_size(12.5)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("collapse-all-files", panel_id.index()),
                            Icon::ChevronsUpDown,
                            collapse_btn_color,
                            theme,
                            move |_, _, cx| {
                                editor_handle.update(cx, MultiBufferView::toggle_collapse_all);
                            },
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(total_additions > 0 || total_deletions > 0, |el| {
                        el.child(
                            div()
                                .pr(px(4.0))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(total_additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{total_additions}")),
                                    )
                                })
                                .when(total_deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{total_deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }

    fn render_changes_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let active_files = if self.review_state.is_none()
            && let Some(commit_diff) = &self.commit_diff
        {
            &commit_diff.files
        } else {
            &self.git_files
        };
        let file_count = active_files.len();
        let (total_additions, total_deletions) = active_files
            .iter()
            .fold((0usize, 0usize), |(adds, dels), f| {
                (adds + f.additions, dels + f.deletions)
            });

        let search_color = if self.changes_search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child(file_count.to_string()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("changes-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| this.reload_repo(cx)),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("changes-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_changes_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .when(total_additions > 0 || total_deletions > 0, |el| {
                        el.child(
                            div()
                                .pl_1()
                                .pr(px(8.0))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(total_additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_added_gutter)
                                            .child(format!("+{total_additions}")),
                                    )
                                })
                                .when(total_deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child(format!("-{total_deletions}")),
                                    )
                                }),
                        )
                    }),
            )
    }

    fn render_changes_list(
        &self,
        panel_id: PanelId,
        selected: Option<usize>,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let query = self
            .changes_search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let is_commit_mode = self.review_state.is_none() && self.commit_diff.is_some();
        let active_files = if let Some(commit_diff) = self
            .commit_diff
            .as_ref()
            .filter(|_| self.review_state.is_none())
        {
            &commit_diff.files
        } else {
            &self.git_files
        };

        let filtered_files: Vec<(usize, GitChangedFile)> = active_files
            .iter()
            .enumerate()
            .filter(|(_, f)| query.is_empty() || f.path.to_ascii_lowercase().contains(&query))
            .map(|(idx, f)| (idx, f.clone()))
            .collect();

        let border_color = theme.gutter_foreground.alpha(0.22);
        let search_bar = self.changes_search_open.then(|| {
            div()
                .w_full()
                .px_2()
                .py_1p5()
                .border_b_1()
                .border_color(border_color)
                .child(
                    div()
                        .w_full()
                        .h(px(28.0))
                        .px_2()
                        .rounded(px(6.0))
                        .bg(theme.row_alt_bg())
                        .border_1()
                        .border_color(border_color)
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(crate::icons::render_icon(
                            Icon::Search,
                            12.0,
                            theme.gutter_foreground,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.changes_search_input.clone()),
                        )
                        .child(
                            IconButton::new(
                                ("changes-search-close", panel_id.index()),
                                Icon::Close,
                                theme.fold_placeholder_foreground,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_changes_search(window, cx);
                                }),
                            )
                            .icon_size(11.0)
                            .frame(18.0, 18.0, 4.0),
                        ),
                )
        });

        let list_body = if filtered_files.is_empty() {
            let msg = if self.repo_root.is_none() {
                "Not a git repository"
            } else if !query.is_empty() {
                "No matching files"
            } else if is_commit_mode {
                "No changed files in commit"
            } else {
                "Working tree clean"
            };
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.gutter_foreground)
                .child(msg)
                .into_any_element()
        } else {
            let count = filtered_files.len();
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.flash_scrollbar(ScrollbarKind::Changes, cx);
                }))
                .child(
                    uniform_list(
                        ("changes-list", panel_id.index()),
                        count,
                        move |range, _window, _cx| {
                            range
                                .map(|row_idx| {
                                    let (orig_idx, file) = &filtered_files[row_idx];
                                    let orig_idx = *orig_idx;
                                    let is_selected = selected == Some(orig_idx);
                                    let hover_bg = theme.row_hover_bg();
                                    let row_bg = if is_selected {
                                        theme.row_selected_bg()
                                    } else {
                                        theme.panel_bg()
                                    };
                                    let badge_color = git_status_color(file.status, theme);
                                    let (dir_name, file_name) = match file.path.rsplit_once('/') {
                                        Some((dir, name)) if !dir.is_empty() => {
                                            (Some(dir.to_string()), name.to_string())
                                        }
                                        _ => (None, file.path.clone()),
                                    };
                                    let additions = file.additions;
                                    let deletions = file.deletions;
                                    let app_handle = app_entity.clone();

                                    div().w_full().px(px(4.0)).py(px(0.5)).child(
                                        div()
                                            .id(("change-row", row_idx))
                                            .h(px(34.0))
                                            .w_full()
                                            .px(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(row_bg)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_1p5()
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(move |style| style.bg(hover_bg))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .child(
                                                        div()
                                                            .w(px(12.0))
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_xs()
                                                            .font_weight(gpui::FontWeight::BOLD)
                                                            .text_color(badge_color)
                                                            .child(file.status.badge()),
                                                    )
                                                    .child(aera_file_icons::render_file_icon(
                                                        &file.path,
                                                        14.0,
                                                        theme.gutter_foreground,
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .justify_center()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(
                                                                        gpui::FontWeight::SEMIBOLD,
                                                                    )
                                                                    .text_color(theme.foreground)
                                                                    .overflow_hidden()
                                                                    .text_ellipsis()
                                                                    .whitespace_nowrap()
                                                                    .child(file_name),
                                                            )
                                                            .when_some(dir_name, |col, dir| {
                                                                col.child(
                                                                    div()
                                                                        .text_size(px(10.5))
                                                                        .text_color(
                                                                            theme.gutter_foreground,
                                                                        )
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(dir),
                                                                )
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .pr(px(14.0))
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .when(additions > 0, |el| {
                                                        el.child(
                                                            div()
                                                                .text_color(theme.diff_added_gutter)
                                                                .child(format!("+{additions}")),
                                                        )
                                                    })
                                                    .when(deletions > 0, |el| {
                                                        el.child(
                                                            div()
                                                                .text_color(
                                                                    theme.diff_deleted_gutter,
                                                                )
                                                                .child(format!("-{deletions}")),
                                                        )
                                                    }),
                                            )
                                            .on_click(move |_, _, cx| {
                                                app_handle.update(cx, |this, cx| {
                                                    this.workspace.select_item(panel_id, orig_idx);
                                                    if this.review_state.is_none()
                                                        && let Some(commit_diff) = &this.commit_diff
                                                    {
                                                        if let Some(f) =
                                                            commit_diff.files.get(orig_idx)
                                                            && let Some(excerpt_idx) = commit_diff
                                                                .multi_buffer
                                                                .excerpts
                                                                .iter()
                                                                .position(|ex| {
                                                                    ex.file_path.as_ref() == f.path
                                                                })
                                                        {
                                                            commit_diff.view.update(
                                                                cx,
                                                                |view, cx| {
                                                                    view.scroll_to_excerpt(
                                                                        excerpt_idx,
                                                                        cx,
                                                                    );
                                                                },
                                                            );
                                                        }
                                                    } else if let Some(f) =
                                                        this.git_files.get(orig_idx)
                                                    {
                                                        let p = f.path.clone();
                                                        this.scroll_editors_to_file(&p, cx);
                                                    }
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                })
                                .collect()
                        },
                    )
                    .h_full()
                    .w_full()
                    .track_scroll(scroll_handle),
                )
                .when(self.changes_scrollbar_visible, |el| {
                    el.child(render_uniform_scrollbar_overlay(
                        scroll_for_canvas,
                        self.theme.foreground.alpha(0.30).into(),
                    ))
                })
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(search_bar, gpui::ParentElement::child)
            .child(list_body)
            .into_any_element()
    }

    fn render_files_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let root_label = self.files_tree.root_name().unwrap_or("").to_string();
        let can_collapse = self.files_tree.can_collapse_all();
        let search_color = if self.files_search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.0))
                    .text_color(theme.gutter_foreground.alpha(0.8))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(root_label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(can_collapse, |actions| {
                        actions.child(
                            IconButton::new(
                                ("files-collapse-all", panel_id.index()),
                                Icon::CollapseAll,
                                theme.gutter_foreground,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.files_tree.collapse_all();
                                    cx.notify();
                                }),
                            )
                            .icon_size(13.0)
                            .frame(22.0, 22.0, 5.0),
                        )
                    })
                    .child(
                        IconButton::new(
                            ("files-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.reload_files_tree(true, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("files-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_files_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    ),
            )
    }

    fn render_files_search_bar(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
        div()
            .w_full()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(6.0))
                    .bg(theme.row_alt_bg())
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(crate::icons::render_icon(
                        Icon::Search,
                        12.0,
                        theme.gutter_foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.files_search_input.clone()),
                    )
                    .child(
                        IconButton::new(
                            ("files-search-close", panel_id.index()),
                            Icon::Close,
                            theme.fold_placeholder_foreground,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_files_search(window, cx);
                            }),
                        )
                        .icon_size(11.0)
                        .frame(18.0, 18.0, 4.0),
                    ),
            )
            .into_any_element()
    }

    fn render_files_tree(
        &self,
        panel_id: PanelId,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let search_bar = self
            .files_search_open
            .then(|| self.render_files_search_bar(panel_id, cx));
        let visible_rows = self.files_tree.visible_rows().to_vec();
        let is_searching = !self.files_tree.search_query().trim().is_empty();

        let list_body = if visible_rows.is_empty() {
            render_files_empty_state(self.files_tree.root_dir().is_none(), is_searching, theme)
        } else {
            let count = visible_rows.len();
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();
            let git_status_map: HashMap<String, GitChangeStatus> = self
                .git_files
                .iter()
                .map(|f| (f.path.clone(), f.status))
                .collect();
            let open_file_paths: HashSet<Arc<str>> = self
                .multi_buffer
                .excerpts
                .iter()
                .map(|e| Arc::clone(&e.file_path))
                .collect();
            let previewed_file_paths: HashSet<String> = PanelId::ALL
                .into_iter()
                .filter(|&id| {
                    self.workspace.panel(id).visible
                        && self.workspace.panel(id).content == Some(PanelContent::Editor)
                })
                .filter_map(|id| self.markdown_previews[id.index()].as_ref())
                .map(|p| p.rel_path.clone())
                .collect();
            let selected_file_path = self.files_tree.selected_file_path.clone();
            let repo_root = self.repo_root.clone();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.flash_scrollbar(ScrollbarKind::Files, cx);
                }))
                .child(
                    uniform_list(
                        ("files-tree", panel_id.index()),
                        count,
                        move |range, _window, _cx| {
                            range
                                .map(|row_idx| {
                                    let row = &visible_rows[row_idx];
                                    let rel_path = repo_relative_path(
                                        &row.entry.full_path,
                                        &row.entry.relative_path,
                                        repo_root.as_deref(),
                                    );
                                    let git_status = if row.entry.is_directory {
                                        None
                                    } else {
                                        git_status_map.get(&rel_path).copied()
                                    };
                                    let is_open = !row.entry.is_directory
                                        && open_file_paths.contains(rel_path.as_str());
                                    let is_previewed = !row.entry.is_directory
                                        && previewed_file_paths.contains(&rel_path);
                                    let is_selected = !row.entry.is_directory
                                        && selected_file_path.as_deref() == Some(rel_path.as_str());
                                    render_file_tree_row(
                                        panel_id,
                                        row_idx,
                                        row,
                                        rel_path,
                                        FileRowVisuals {
                                            git_status,
                                            is_open,
                                            is_previewed,
                                            is_selected,
                                            is_searching,
                                        },
                                        theme,
                                        app_entity.clone(),
                                    )
                                })
                                .collect()
                        },
                    )
                    .h_full()
                    .w_full()
                    .track_scroll(scroll_handle),
                )
                .when(self.files_scrollbar_visible, |el| {
                    el.child(render_uniform_scrollbar_overlay(
                        scroll_for_canvas,
                        self.theme.foreground.alpha(0.30).into(),
                    ))
                })
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(search_bar, gpui::ParentElement::child)
            .child(list_body)
            .into_any_element()
    }

    fn load_history_commits(&mut self, clear_immediately: bool, cx: &mut Context<Self>) {
        self.history.load_generation = self.history.load_generation.wrapping_add(1);
        let load_gen = self.history.load_generation;

        if clear_immediately {
            self.history.commits.clear();
            self.history.graph_rows.clear();
            self.history.has_more = true;
        }

        let Some(root) = self.repo_root.clone() else {
            self.history.commits.clear();
            self.history.graph_rows.clear();
            self.history.is_loading = false;
            self.history.is_loading_more = false;
            self.history.has_more = false;
            cx.notify();
            return;
        };

        let query = self.history.search_input.read(cx).value().to_string();
        self.history.is_loading = clear_immediately || self.history.commits.is_empty();
        self.history.is_loading_more = false;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (commits, graph_rows) = cx
                .background_executor()
                .spawn(async move {
                    let commits = read_commits(&root, HISTORY_BATCH_SIZE, 0);
                    let rows = calculate_graph_rows_with_search(&commits, &query, Some(&root));
                    (commits, rows)
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.history.load_generation != load_gen {
                    return;
                }
                app.history.has_more = commits.len() >= HISTORY_BATCH_SIZE;
                app.history.commits = commits;
                app.history.graph_rows = graph_rows;
                app.history.is_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn load_more_history(&mut self, cx: &mut Context<Self>) {
        if self.history.is_loading || self.history.is_loading_more || !self.history.has_more {
            return;
        }
        let Some(root) = self.repo_root.clone() else {
            return;
        };

        self.history.is_loading_more = true;
        let load_gen = self.history.load_generation;
        let skip = self.history.commits.len();

        cx.spawn(async move |this, cx| {
            let new_commits = cx
                .background_executor()
                .spawn(async move { read_commits(&root, HISTORY_BATCH_SIZE, skip) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.history.load_generation != load_gen {
                    return;
                }
                app.history.is_loading_more = false;
                app.history.has_more = new_commits.len() >= HISTORY_BATCH_SIZE;

                let mut existing: HashSet<String> =
                    app.history.commits.iter().map(|c| c.hash.clone()).collect();
                for commit in new_commits {
                    if existing.insert(commit.hash.clone()) {
                        app.history.commits.push(commit);
                    }
                }

                let query = app.history.search_input.read(cx).value().to_string();
                if query.trim().is_empty() {
                    app.history.graph_rows = build_graph_layout(&app.history.commits, true);
                } else {
                    app.trigger_history_search(&query, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_history_search(&mut self, query: &str, cx: &mut Context<Self>) {
        if query.trim().is_empty() {
            self.history.search_task = None;
            self.history.graph_rows = build_graph_layout(&self.history.commits, true);
            cx.notify();
            return;
        }

        let commits = self.history.commits.clone();
        let root = self.repo_root.clone();
        let query_owned = query.to_string();
        let load_gen = self.history.load_generation;

        self.history.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let rows = cx
                .background_executor()
                .spawn(async move {
                    calculate_graph_rows_with_search(&commits, &query_owned, root.as_deref())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.history.load_generation != load_gen {
                    return;
                }
                app.history.graph_rows = rows;
                cx.notify();
            });
        }));
    }

    fn toggle_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.search_open = !self.history.search_open;
        if self.history.search_open {
            let focus = self.history.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.history.search_task = None;
            self.history
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            self.history.graph_rows = build_graph_layout(&self.history.commits, true);
        }
        cx.notify();
    }

    fn toggle_history_graph(&mut self, cx: &mut Context<Self>) {
        let next = !self.history.graph_visible;
        self.update_settings(cx, |s| s.history_show_graph = next);
    }

    fn select_working_changes(&mut self, cx: &mut Context<Self>) {
        self.clear_all_markdown_previews();
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.review_state = None;
        cx.notify();
    }

    fn select_history_commit(
        &mut self,
        commit: &GitCommit,
        target_file: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.clear_all_markdown_previews();
        self.review_state = None;
        self.ensure_editor_panel_visible(cx);

        if let Some(ref commit_diff) = self.commit_diff
            && commit_diff.commit.hash == commit.hash
        {
            if let Some(file_path) = target_file
                && let Some(excerpt_idx) = commit_diff
                    .multi_buffer
                    .excerpts
                    .iter()
                    .position(|ex| ex.file_path.as_ref() == file_path)
            {
                commit_diff.view.update(cx, |view, cx| {
                    view.scroll_to_excerpt(excerpt_idx, cx);
                });
            }
            cx.notify();
            return;
        }

        let Some(root) = self.repo_root.clone() else {
            return;
        };

        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        let diff_gen = self.commit_diff_generation;
        let commit_owned = commit.clone();
        let hash = commit.hash.clone();
        let target_file_owned = target_file.map(ToOwned::to_owned);

        cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { crate::git::load_commit_diff_snapshot(&root, &hash) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.commit_diff_generation != diff_gen {
                    return;
                }
                let (additions, deletions) = snapshot
                    .files
                    .iter()
                    .fold((0usize, 0usize), |(adds, dels), f| {
                        (adds + f.additions, dels + f.deletions)
                    });
                let dm = Arc::new(DisplayMap::new(snapshot.multi_buffer.clone()));
                let theme = app.multibuffer_theme.clone();
                let view = cx.new(|cx| {
                    MultiBufferView::new(dm, theme, cx)
                        .with_inline_quote_enabled(true)
                        .with_file_icon_painter(Some(Arc::new(aera_file_icons::paint_file_icon)))
                });
                cx.observe(&view, |_, _, cx| cx.notify()).detach();
                cx.subscribe(&view, |this, mb_ent, ev: &MultiBufferEvent, cx| match ev {
                    MultiBufferEvent::InlineQuoteRequested { .. } => {
                        this.handle_multibuffer_inline_quote(&mb_ent, ev, cx);
                    }
                    MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                        this.handle_multibuffer_slots_removed(ids, cx);
                    }
                    MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                        this.handle_multibuffer_slots_remapped(remapped, cx);
                    }
                    MultiBufferEvent::PreviewMarkdownRequested(path) => {
                        this.open_markdown_preview_by_rel_path(path, cx);
                    }
                    MultiBufferEvent::CloseFileRequested(_)
                    | MultiBufferEvent::Edited { .. }
                    | MultiBufferEvent::ExcerptExpanded
                    | MultiBufferEvent::SaveRequested => {}
                })
                .detach();

                if let Some(ref file_path) = target_file_owned
                    && let Some(excerpt_idx) = snapshot
                        .multi_buffer
                        .excerpts
                        .iter()
                        .position(|ex| ex.file_path.as_ref() == *file_path)
                {
                    view.update(cx, |v, cx| v.scroll_to_excerpt(excerpt_idx, cx));
                }

                app.commit_diff = Some(CommitDiffState {
                    commit: commit_owned,
                    files: snapshot.files,
                    multi_buffer: snapshot.multi_buffer,
                    view,
                    additions,
                    deletions,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn open_commit_detail_popover(
        &mut self,
        commit: &GitCommit,
        anchor: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.context_menu = None;
        let commit_owned = commit.clone();
        let hash = commit.hash.clone();
        let root = self.repo_root.clone();

        self.history.popover = Some(CommitDetailPopoverState {
            commit: commit_owned,
            anchor,
            files: Vec::new(),
            is_loading_files: root.is_some(),
            copied_hash: false,
            copied_message: false,
            scroll_handle: gpui::ScrollHandle::new(),
        });
        cx.notify();

        let Some(root) = root else {
            return;
        };

        cx.spawn(async move |this, cx| {
            let hash_for_bg = hash.clone();
            let files = cx
                .background_executor()
                .spawn(async move { read_commit_files(&root, &hash_for_bg) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut popover) = app.history.popover
                    && popover.commit.hash == hash
                {
                    popover.files = files;
                    popover.is_loading_files = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_commit_detail_popover(&mut self, cx: &mut Context<Self>) {
        if self.history.popover.take().is_some() {
            cx.notify();
        }
    }

    fn copy_popover_hash(&mut self, hash: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(hash.to_string()));
        let expected_hash = hash.to_string();
        if let Some(ref mut popover) = self.history.popover {
            popover.copied_hash = true;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut popover) = app.history.popover
                    && popover.commit.hash == expected_hash
                {
                    popover.copied_hash = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn copy_popover_message(&mut self, msg: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(msg.to_string()));
        if let Some(ref mut popover) = self.history.popover {
            popover.copied_message = true;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ref mut popover) = app.history.popover {
                    popover.copied_message = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_commit_context_menu(
        &mut self,
        commit: &GitCommit,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.popover = None;
        self.history.context_menu = Some(CommitContextMenuState {
            commit: commit.clone(),
            position,
        });
        cx.notify();
    }

    fn close_commit_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.history.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn render_history_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let commit_count = self.history.commits.len();
        let graph_color = if self.history.graph_visible {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let search_color = if self.history.search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.gutter_foreground.alpha(0.8))
                    .when(commit_count > 0, |el| el.child(commit_count.to_string())),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("history-graph-toggle", panel_id.index()),
                            Icon::GitGraph,
                            graph_color,
                            theme,
                            cx.listener(|this, _, _, cx| this.toggle_history_graph(cx)),
                        )
                        .icon_size(13.5)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("history-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.load_history_commits(false, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    )
                    .child(
                        IconButton::new(
                            ("history-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_history_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0),
                    ),
            )
    }

    fn render_history_search_bar(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
        div()
            .w_full()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(6.0))
                    .bg(theme.row_alt_bg())
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(crate::icons::render_icon(
                        Icon::Search,
                        12.0,
                        theme.gutter_foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.history.search_input.clone()),
                    )
                    .child(
                        IconButton::new(
                            ("history-search-close", panel_id.index()),
                            Icon::Close,
                            theme.fold_placeholder_foreground,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_history_search(window, cx);
                            }),
                        )
                        .icon_size(11.0)
                        .frame(18.0, 18.0, 4.0),
                    ),
            )
            .into_any_element()
    }

    fn render_history_panel(
        &self,
        panel_id: PanelId,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let search_bar = self
            .history
            .search_open
            .then(|| self.render_history_search_bar(panel_id, cx));
        let query_empty = self.history.search_input.read(cx).value().trim().is_empty();
        let rows = self.history.graph_rows.clone();

        let list_body = if self.history.is_loading && rows.is_empty() {
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.gutter_foreground)
                .child("Loading commits...")
                .into_any_element()
        } else if rows.is_empty() {
            let msg = if self.repo_root.is_none() {
                "Not a git repository"
            } else if !query_empty {
                "No matching commits"
            } else {
                "No commits found"
            };
            div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.gutter_foreground)
                .child(msg)
                .into_any_element()
        } else {
            let total_rows = rows.len();
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();
            let selected_commit_hash = self.commit_diff.as_ref().map(|cd| cd.commit.hash.clone());
            let working_changes_count = self.git_files.len();
            let graph_visible = self.history.graph_visible;
            let has_more = self.history.has_more;
            let is_loading = self.history.is_loading;
            let is_loading_more = self.history.is_loading_more;
            let now_secs = now_unix_seconds();

            let app_wc = app_entity.clone();
            let app_commit = app_entity.clone();
            let app_details = app_entity.clone();
            let app_menu = app_entity.clone();
            let callbacks = Rc::new(HistoryRowCallbacks {
                on_select_working_changes: Box::new(move |_, cx| {
                    app_wc.update(cx, AeraApp::select_working_changes);
                }),
                on_select_commit: Box::new(move |commit, _, cx| {
                    let commit_owned = commit.clone();
                    app_commit.update(cx, |this, cx| {
                        this.select_history_commit(&commit_owned, None, cx);
                    });
                }),
                on_show_details: Box::new(move |commit, anchor, _, cx| {
                    let commit_owned = commit.clone();
                    app_details.update(cx, |this, cx| {
                        this.open_commit_detail_popover(&commit_owned, anchor, cx);
                    });
                }),
                on_context_menu: Box::new(move |commit, pos, _, cx| {
                    let commit_owned = commit.clone();
                    app_menu.update(cx, |this, cx| {
                        this.open_commit_context_menu(&commit_owned, pos, cx);
                    });
                }),
            });

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .on_scroll(cx.listener(|this, _, _, cx| {
                    this.flash_scrollbar(ScrollbarKind::History, cx);
                    this.close_commit_detail_popover(cx);
                    this.close_commit_context_menu(cx);
                }))
                .child(
                    uniform_list(
                        ("history-list", panel_id.index()),
                        total_rows,
                        move |range, _window, cx| {
                            if let Some(last) = range.clone().next_back()
                                && has_more
                                && !is_loading
                                && !is_loading_more
                                && query_empty
                                && total_rows > 0
                                && last + 25 >= total_rows
                            {
                                let app_more = app_entity.clone();
                                cx.defer(move |cx| {
                                    app_more.update(cx, |this, cx| {
                                        this.load_more_history(cx);
                                    });
                                });
                            }

                            range
                                .map(|row_idx| {
                                    let row = rows[row_idx].clone();
                                    let is_selected = if row.is_working_changes {
                                        selected_commit_hash.is_none()
                                    } else {
                                        row.commit.as_ref().is_some_and(|c| {
                                            selected_commit_hash.as_deref() == Some(c.hash.as_str())
                                        })
                                    };
                                    render_history_row(
                                        row_idx,
                                        row,
                                        is_selected,
                                        working_changes_count,
                                        graph_visible,
                                        now_secs,
                                        theme,
                                        &callbacks,
                                    )
                                })
                                .collect()
                        },
                    )
                    .h_full()
                    .w_full()
                    .track_scroll(scroll_handle),
                )
                .when(self.history.scrollbar_visible, |el| {
                    el.child(render_uniform_scrollbar_overlay(
                        scroll_for_canvas,
                        self.theme.foreground.alpha(0.30).into(),
                    ))
                })
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(search_bar, gpui::ParentElement::child)
            .child(list_body)
            .into_any_element()
    }

    fn render_branch_popover(&self, left_inset: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let query = self
            .branch_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let current_repo_canon = self
            .repo_root
            .as_deref()
            .and_then(|p| std::fs::canonicalize(p).ok());

        let worktrees: Vec<_> = self
            .branch_metadata
            .worktrees
            .iter()
            .filter(|w| {
                query.is_empty()
                    || w.branch.to_ascii_lowercase().contains(&query)
                    || w.path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(&query)
            })
            .cloned()
            .collect();

        let branches: Vec<_> = self
            .branch_metadata
            .local_branches
            .iter()
            .filter(|b| query.is_empty() || b.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect();

        let is_working_tree_target =
            matches!(self.comparison_target, ComparisonTarget::WorkingTree);

        div()
            .id("branch-popover-backdrop")
            .absolute()
            .top(px(TOOLBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_branch_popover(cx)),
            )
            .child(
                div()
                    .id("branch-popover-card")
                    .absolute()
                    .top(px(2.0))
                    .left(px(left_inset + 170.0))
                    .w(px(360.0))
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.panel_header_bg())
                    .border_1()
                    .border_color(border_color)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(crate::icons::render_icon(
                                Icon::Search,
                                12.0,
                                theme.gutter_foreground,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.branch_filter_input.clone()),
                            ),
                    )
                    .child(
                        div()
                            .px(px(2.0))
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.gutter_foreground)
                            .child("COMPARISON TARGET"),
                    )
                    .child(
                        div()
                            .id("branch-target-working-tree")
                            .w_full()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(if is_working_tree_target {
                                theme.row_selected_bg()
                            } else {
                                theme.panel_header_bg()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.row_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_comparison_target(ComparisonTarget::WorkingTree, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(crate::icons::render_icon(
                                        Icon::History,
                                        14.0,
                                        theme.accent,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .child("Working Tree (Uncommitted)"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.gutter_foreground)
                                                    .child("staged + unstaged vs HEAD"),
                                            ),
                                    ),
                            )
                            .when(is_working_tree_target, |row| {
                                row.child(crate::icons::render_icon(
                                    Icon::Check,
                                    13.0,
                                    theme.accent,
                                ))
                            }),
                    )
                    .child(div().w_full().h(px(1.0)).bg(border_color))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .child(
                                div()
                                    .id("branch-popover-scroll")
                                    .w_full()
                                    .max_h(px(340.0))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.branch_scroll_handle)
                                    .on_scroll(cx.listener(|this, _, _, cx| {
                                        this.flash_scrollbar(ScrollbarKind::BranchPopover, cx);
                                    }))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(2.0))
                                    .py(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(theme.gutter_foreground)
                                            .child(format!("WORKTREES ({})", worktrees.len())),
                                    )
                                    .child(
                                        div()
                                            .id("new-worktree-toggle")
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.0))
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(|s| s.bg(theme.button_hover_bg()))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.new_worktree_open = !this.new_worktree_open;
                                                this.worktree_error = None;
                                                if this.new_worktree_open {
                                                    let focus = this
                                                        .new_worktree_branch_input
                                                        .read(cx)
                                                        .focus_handle(cx);
                                                    window.focus(&focus, cx);
                                                }
                                                cx.notify();
                                            }))
                                            .child(crate::icons::render_icon(
                                                Icon::Plus,
                                                10.0,
                                                theme.accent,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.accent)
                                                    .child("New"),
                                            ),
                                    ),
                            )
                            .when(self.new_worktree_open, |card| {
                                card.child(
                                    div()
                                        .w_full()
                                        .p(px(8.0))
                                        .my(px(2.0))
                                        .rounded(px(7.0))
                                        .bg(theme.row_alt_bg())
                                        .border_1()
                                        .border_color(border_color)
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .h(px(28.0))
                                                .px(px(8.0))
                                                .rounded(px(5.0))
                                                .bg(theme.panel_bg())
                                                .border_1()
                                                .border_color(border_color)
                                                .flex()
                                                .items_center()
                                                .child(self.new_worktree_branch_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .h(px(28.0))
                                                .px(px(8.0))
                                                .rounded(px(5.0))
                                                .bg(theme.panel_bg())
                                                .border_1()
                                                .border_color(border_color)
                                                .flex()
                                                .items_center()
                                                .child(self.new_worktree_base_input.clone()),
                                        )
                                        .when_some(self.worktree_error.clone(), |form, err| {
                                            form.child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.diff_deleted_gutter)
                                                    .child(err),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_end()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .id("new-worktree-cancel")
                                                        .px(px(8.0))
                                                        .py(px(3.0))
                                                        .rounded(px(5.0))
                                                        .text_xs()
                                                        .text_color(theme.gutter_foreground)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|s| s.bg(theme.button_hover_bg()))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.new_worktree_open = false;
                                                            this.worktree_error = None;
                                                            cx.notify();
                                                        }))
                                                        .child("Cancel"),
                                                )
                                                .child(
                                                    div()
                                                        .id("new-worktree-create")
                                                        .px(px(10.0))
                                                        .py(px(3.0))
                                                        .rounded(px(5.0))
                                                        .bg(theme.accent.alpha(0.22))
                                                        .border_1()
                                                        .border_color(theme.accent.alpha(0.45))
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(theme.foreground)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|s| s.bg(theme.accent.alpha(0.32)))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            if !this.worktree_creating {
                                                                this.create_new_worktree(cx);
                                                            }
                                                        }))
                                                        .child(if self.worktree_creating {
                                                            "Creating..."
                                                        } else {
                                                            "Create"
                                                        }),
                                                ),
                                        ),
                                )
                            })
                            .children(worktrees.into_iter().enumerate().map(|(ix, wt)| {
                                let wt_canon = std::fs::canonicalize(&wt.path).ok();
                                let is_active_wt =
                                    current_repo_canon.is_some() && current_repo_canon == wt_canon;
                                let title = if wt.is_main {
                                    format!("{} (main)", wt.branch)
                                } else {
                                    wt.branch.clone()
                                };
                                let subtitle = wt.path.to_string_lossy().to_string();
                                let path_for_switch = wt.path.clone();
                                let path_for_remove = wt.path.clone();

                                div()
                                    .id(("worktree-row", ix))
                                    .group("worktree-row")
                                    .w_full()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(if is_active_wt {
                                        theme.row_selected_bg()
                                    } else {
                                        theme.panel_header_bg()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.row_hover_bg()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.switch_to_worktree(path_for_switch.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(crate::icons::render_icon(
                                                if wt.is_main {
                                                    Icon::Files
                                                } else {
                                                    Icon::GitBranch
                                                },
                                                13.0,
                                                if is_active_wt {
                                                    theme.accent
                                                } else {
                                                    theme.gutter_foreground
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .whitespace_nowrap()
                                                            .child(title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(10.5))
                                                            .text_color(theme.gutter_foreground)
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .whitespace_nowrap()
                                                            .child(subtitle),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(is_active_wt, |el| {
                                                el.child(crate::icons::render_icon(
                                                    Icon::Check,
                                                    13.0,
                                                    theme.accent,
                                                ))
                                            })
                                            .when(!wt.is_main, |el| {
                                                el.child(
                                                    div()
                                                        .id(("remove-worktree", ix))
                                                        .w(px(18.0))
                                                        .h(px(18.0))
                                                        .rounded(px(4.0))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .opacity(0.0)
                                                        .group_hover("worktree-row", |s| {
                                                            s.opacity(0.8)
                                                        })
                                                        .hover(|s| {
                                                            s.bg(theme.button_hover_bg())
                                                                .opacity(1.0)
                                                        })
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.remove_worktree(
                                                                    path_for_remove.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(crate::icons::render_icon(
                                                            Icon::Close,
                                                            10.0,
                                                            theme.gutter_foreground,
                                                        )),
                                                )
                                            }),
                                    )
                            }))
                            .when(!branches.is_empty(), |col| {
                                col.child(div().w_full().h(px(1.0)).my(px(4.0)).bg(border_color))
                                    .child(
                                        div()
                                            .px(px(2.0))
                                            .py(px(2.0))
                                            .text_size(px(10.0))
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(theme.gutter_foreground)
                                            .child(format!("BRANCHES ({})", branches.len())),
                                    )
                                    .children(branches.into_iter().enumerate().map(
                                        |(ix, branch)| {
                                            let is_current =
                                                branch == self.branch_metadata.current_branch;
                                            let is_selected_target = matches!(
                                                &self.comparison_target,
                                                ComparisonTarget::Branch(b) if b == &branch
                                            );
                                            let subtitle = if is_current {
                                                "Active checkout".to_string()
                                            } else {
                                                format!("Compare against {branch}")
                                            };
                                            let target_branch = branch.clone();

                                            div()
                                                .id(("branch-row", ix))
                                                .w_full()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(px(6.0))
                                                .bg(if is_selected_target {
                                                    theme.row_selected_bg()
                                                } else {
                                                    theme.panel_header_bg()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .cursor(CursorStyle::PointingHand)
                                                .hover(|s| s.bg(theme.row_hover_bg()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if is_current {
                                                        this.select_comparison_target(
                                                            ComparisonTarget::WorkingTree,
                                                            cx,
                                                        );
                                                    } else {
                                                        this.select_comparison_target(
                                                            ComparisonTarget::Branch(
                                                                target_branch.clone(),
                                                            ),
                                                            cx,
                                                        );
                                                    }
                                                }))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(crate::icons::render_icon(
                                                            Icon::GitBranch,
                                                            13.0,
                                                            if is_selected_target || is_current {
                                                                theme.accent
                                                            } else {
                                                                theme.gutter_foreground
                                                            },
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_weight(
                                                                            gpui::FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(theme.foreground)
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(branch),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(10.5))
                                                                        .text_color(
                                                                            theme.gutter_foreground,
                                                                        )
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(subtitle),
                                                                ),
                                                        ),
                                                )
                                                .when(is_selected_target, |row| {
                                                    row.child(crate::icons::render_icon(
                                                        Icon::Check,
                                                        13.0,
                                                        theme.accent,
                                                    ))
                                                })
                                        },
                                    ))
                            }),
                            )
                            .when(self.branch_scrollbar_visible, |el| {
                                el.child(render_scroll_overlay(
                                    self.branch_scroll_handle.clone(),
                                    theme.foreground.alpha(0.30).into(),
                                ))
                            }),
                    ),
            )
    }

    fn render_project_popover(&self, left_inset: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let current_path_str = self
            .project_path
            .as_deref()
            .map(|p| p.to_string_lossy().to_string());
        let has_input = !self.project_path_input.read(cx).value().trim().is_empty();
        let recents_count = self.recent_projects.len();

        div()
            .id("project-popover-backdrop")
            .absolute()
            .top(px(TOOLBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_project_popover(cx)),
            )
            .child(
                div()
                    .id("project-popover-card")
                    .absolute()
                    .top(px(2.0))
                    .left(px(left_inset + 76.0))
                    .w(px(368.0))
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.panel_header_bg())
                    .border_1()
                    .border_color(border_color)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        if let Some(first) = paths.paths().first()
                            && first.is_dir()
                        {
                            this.open_project(first.clone(), cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(2.0))
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.gutter_foreground)
                                    .child("LOCAL PROJECT"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(theme.gutter_foreground.alpha(0.8))
                                    .child("Drag & drop folder anywhere"),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(32.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(if self.project_error.is_some() {
                                theme.diff_deleted_gutter.alpha(0.7)
                            } else {
                                border_color
                            })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(crate::icons::render_icon(
                                Icon::Files,
                                13.0,
                                theme.gutter_foreground,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.project_path_input.clone()),
                            )
                            .when(has_input, |row| {
                                row.child(
                                    div()
                                        .id("project-open-btn")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(theme.accent.alpha(0.2))
                                        .border_1()
                                        .border_color(theme.accent.alpha(0.4))
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(|s| s.bg(theme.accent.alpha(0.3)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.submit_project_path(cx);
                                        }))
                                        .child("Open"),
                                )
                            })
                            .child(
                                div()
                                    .id("project-browse-btn")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.browse_project_folder(cx);
                                    }))
                                    .child(crate::icons::render_icon(
                                        Icon::Files,
                                        11.0,
                                        theme.foreground,
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child("Browse..."),
                                    ),
                            ),
                    )
                    .when_some(self.project_error.clone(), |card, err| {
                        card.child(
                            div()
                                .px(px(4.0))
                                .text_size(px(11.0))
                                .text_color(theme.diff_deleted_gutter)
                                .child(err),
                        )
                    })
                    .when(recents_count > 0, |card| {
                        card.child(div().w_full().h(px(1.0)).bg(border_color))
                            .child(
                                div()
                                    .px(px(2.0))
                                    .text_size(px(10.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.gutter_foreground)
                                    .child(format!("RECENT PROJECTS ({recents_count})")),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .child(
                                        div()
                                            .id("recent-projects-scroll")
                                            .w_full()
                                            .max_h(px(240.0))
                                            .overflow_y_scroll()
                                            .track_scroll(&self.recent_projects_scroll_handle)
                                            .on_scroll(cx.listener(|this, _, _, cx| {
                                                this.flash_scrollbar(
                                                    ScrollbarKind::ProjectPopover,
                                                    cx,
                                                );
                                            }))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .children(self.recent_projects.iter().enumerate().map(
                                        |(ix, path_str)| {
                                            let is_current = current_path_str.as_deref()
                                                == Some(path_str.as_str());
                                            let path_buf = PathBuf::from(path_str);
                                            let name = path_buf
                                                .file_name()
                                                .map(|n| n.to_string_lossy().to_string())
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or_else(|| path_str.clone());
                                            let full_path = path_str.clone();
                                            let path_for_open = path_buf.clone();
                                            let path_for_remove = path_str.clone();
                                            let row_bg = if is_current {
                                                theme.row_selected_bg()
                                            } else {
                                                theme.panel_header_bg()
                                            };

                                            div()
                                                .id(("recent-project-row", ix))
                                                .group("recent-project-row")
                                                .w_full()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(px(6.0))
                                                .bg(row_bg)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .cursor(CursorStyle::PointingHand)
                                                .hover(|s| s.bg(theme.row_hover_bg()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_project(path_for_open.clone(), cx);
                                                }))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(crate::icons::render_icon(
                                                            Icon::Files,
                                                            14.0,
                                                            if is_current {
                                                                theme.accent
                                                            } else {
                                                                theme.gutter_foreground
                                                            },
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_weight(
                                                                            gpui::FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(theme.foreground)
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(name),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(10.5))
                                                                        .text_color(
                                                                            theme.gutter_foreground,
                                                                        )
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .whitespace_nowrap()
                                                                        .child(full_path),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.0))
                                                        .when(is_current, |el| {
                                                            el.child(crate::icons::render_icon(
                                                                Icon::Check,
                                                                13.0,
                                                                theme.accent,
                                                            ))
                                                        })
                                                        .child(
                                                            div()
                                                                .id(("remove-recent", ix))
                                                                .w(px(18.0))
                                                                .h(px(18.0))
                                                                .rounded(px(4.0))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .opacity(0.0)
                                                                .group_hover(
                                                                    "recent-project-row",
                                                                    |s| s.opacity(0.8),
                                                                )
                                                                .hover(|s| {
                                                                    s.bg(theme.button_hover_bg())
                                                                        .opacity(1.0)
                                                                })
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    |_, _, cx| {
                                                                        cx.stop_propagation();
                                                                    },
                                                                )
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.remove_recent_project(
                                                                            &path_for_remove,
                                                                            cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(crate::icons::render_icon(
                                                                    Icon::Close,
                                                                    10.0,
                                                                    theme.gutter_foreground,
                                                                )),
                                                        ),
                                                )
                                        },
                                    )),
                                    )
                                    .when(self.recent_projects_scrollbar_visible, |el| {
                                        el.child(render_scroll_overlay(
                                            self.recent_projects_scroll_handle.clone(),
                                            theme.foreground.alpha(0.30).into(),
                                        ))
                                    }),
                            )
                    }),
            )
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(theme.panel_bg())
            .child(
                div()
                    .text_base()
                    .text_color(theme.gutter_active_foreground)
                    .child("All panels are hidden"),
            )
            .child(ActionChip::new(
                "empty-show-all",
                "Show All Panels",
                theme,
                cx.listener(|this, _, _, cx| this.show_all_panels(cx)),
            ))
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
            let content = self.workspace.panel(id).content;
            if content == Some(PanelContent::Agent) && self.agent_panels[id.index()].is_none() {
                let store = self.agent_store.clone();
                let entity = cx.new(|cx| AgentPanel::new(store, cx));
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
                self.agent_panels[id.index()] = Some(entity);
            } else if content == Some(PanelContent::Editor)
                && self.editor_panels[id.index()].is_none()
            {
                let entity = self.create_editor_entity(cx);
                self.editor_panels[id.index()] = Some(entity);
            } else if content == Some(PanelContent::Terminal)
                && self.terminal_panels[id.index()].is_none()
            {
                let entity = self.create_terminal_entity(cx);
                self.terminal_panels[id.index()] = Some(entity);
            }
        }
        for id in PanelId::ALL {
            if self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Editor)
            {
                let preview_focused = self.markdown_previews[id.index()]
                    .as_ref()
                    .is_some_and(|p| p.view.read(cx).is_focused(window));
                let gs_focused = self.global_searches[id.index()].as_ref().is_some_and(|gs| {
                    gs.active
                        && (gs.query_input.focus_handle(cx).is_focused(window)
                            || gs.include_input.focus_handle(cx).is_focused(window)
                            || gs.exclude_input.focus_handle(cx).is_focused(window)
                            || gs.view.focus_handle(cx).is_focused(window))
                });
                let editor_focused = self.editor_panels[id.index()]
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
                    } else if this.project_popover_open {
                        let had_focus = this
                            .project_path_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window);
                        this.close_project_popover(cx);
                        if had_focus {
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.stop_propagation();
                    } else if this.branch_popover_open {
                        let had_focus = this
                            .branch_filter_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                            || this
                                .new_worktree_branch_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window)
                            || this
                                .new_worktree_base_input
                                .read(cx)
                                .focus_handle(cx)
                                .is_focused(window);
                        this.close_branch_popover(cx);
                        if had_focus {
                            window.focus(&this.focus_handle, cx);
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
                        this.history.graph_rows = build_graph_layout(&this.history.commits, true);
                        cx.notify();
                    } else if this.settings_search_open
                        && this
                            .settings_search_input
                            .read(cx)
                            .focus_handle(cx)
                            .is_focused(window)
                    {
                        if this.settings_search_input.read(cx).value().is_empty() {
                            this.toggle_settings_search(window, cx);
                        } else {
                            this.clear_settings_search(Some(window), cx);
                        }
                    } else if let Some(panel_id) = this.focused_markdown_preview_panel(window, cx)
                        && let Some(preview) = &this.markdown_previews[panel_id.index()]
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
                this.open_or_focus_settings_panel(Some(window), cx);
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
            .when(self.project_popover_open, |root| {
                root.child(self.render_project_popover(toolbar_left_inset, cx))
            })
            .when(self.branch_popover_open, |root| {
                root.child(self.render_branch_popover(toolbar_left_inset, cx))
            })
            .when_some(popover_element, gpui::ParentElement::child)
            .when_some(context_menu_element, gpui::ParentElement::child)
            .when_some(file_context_menu_element, gpui::ParentElement::child)
            .when_some(self.image_viewer.as_ref(), |root, viewer| {
                root.child(viewer.clone())
            })
    }
}

#[derive(Clone, Copy)]
struct FileRowVisuals {
    git_status: Option<GitChangeStatus>,
    is_open: bool,
    is_previewed: bool,
    is_selected: bool,
    is_searching: bool,
}

fn render_files_empty_state(no_root: bool, is_searching: bool, theme: &Theme) -> gpui::AnyElement {
    let msg = if no_root {
        "No project open"
    } else if is_searching {
        "No matching files"
    } else {
        "Empty directory"
    };
    div()
        .flex_1()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(theme.gutter_foreground)
        .child(msg)
        .into_any_element()
}

fn git_status_color(status: GitChangeStatus, theme: &Theme) -> gpui::Rgba {
    match status {
        GitChangeStatus::Added => theme.diff_added_gutter,
        GitChangeStatus::Deleted => theme.diff_deleted_gutter,
        GitChangeStatus::Modified | GitChangeStatus::Renamed => theme.diff_modified_gutter,
    }
}

fn render_file_row_badges(visuals: FileRowVisuals, theme: &Theme) -> gpui::Div {
    div()
        .flex_shrink_0()
        .pr(px(4.0))
        .flex()
        .items_center()
        .gap_1p5()
        .when(visuals.is_open, |trailing| {
            trailing.child(div().size(px(5.0)).rounded_full().bg(theme.accent))
        })
        .when_some(visuals.git_status, |trailing, status| {
            let badge_color = git_status_color(status, theme);
            trailing.child(
                div()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .bg(badge_color.alpha(0.14))
                    .text_size(px(10.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(badge_color)
                    .child(status.badge()),
            )
        })
}

fn render_file_row_label(
    name: String,
    search_parent: Option<String>,
    name_weight: gpui::FontWeight,
    name_color: gpui::Rgba,
    theme: &Theme,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .font_weight(name_weight)
                .text_color(name_color)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name),
        )
        .when_some(search_parent, |el, parent| {
            el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(10.5))
                    .text_color(theme.gutter_foreground.alpha(0.75))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(parent),
            )
        })
}

fn render_file_tree_row(
    panel_id: PanelId,
    row_idx: usize,
    row: &VisibleFileRow,
    rel_path: String,
    visuals: FileRowVisuals,
    theme: &'static Theme,
    app_handle: Entity<AeraApp>,
) -> gpui::Div {
    let hover_bg = theme.row_hover_bg();
    let row_bg = if visuals.is_selected {
        theme.row_selected_bg()
    } else {
        theme.panel_bg()
    };
    let indent_px = f32::from(u16::try_from(row.level.min(32)).unwrap_or(32)) * 14.0;
    let is_dir = row.entry.is_directory;
    let row_icon: gpui::AnyElement = if is_dir {
        let icon = if row.is_expanded {
            Icon::FolderOpen
        } else {
            Icon::Folder
        };
        crate::icons::render_icon(icon, 14.0, theme.accent.alpha(0.85)).into_any_element()
    } else {
        aera_file_icons::render_file_icon(&row.entry.name, 14.0, theme.gutter_foreground)
    };
    let name_color = if !is_dir && let Some(status) = visuals.git_status {
        git_status_color(status, theme)
    } else {
        theme.foreground
    };
    let name_weight = if (is_dir && row.level == 0) || visuals.is_selected {
        gpui::FontWeight::SEMIBOLD
    } else {
        gpui::FontWeight::NORMAL
    };
    let search_parent = visuals
        .is_searching
        .then(|| {
            row.entry
                .relative_path
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_string())
                .filter(|dir| !dir.is_empty())
        })
        .flatten();
    let full_path = row.entry.full_path.clone();
    let name = row.entry.name.clone();
    let can_preview_md = !is_dir && is_markdown_path(&name);
    let ctx_app = app_handle.clone();
    let ctx_full_path = full_path.clone();
    let ctx_rel_path = rel_path.clone();
    let preview_app = app_handle.clone();
    let preview_full_path = full_path.clone();
    let preview_rel_path = rel_path.clone();
    let preview_selector = format!("file-tree-preview-{rel_path}");
    let eye_color = if visuals.is_previewed {
        theme.accent
    } else {
        theme.gutter_foreground.alpha(0.75)
    };
    let row_item_id = panel_id.index() * 100_000 + row_idx;

    div().w_full().px(px(4.0)).child(
        div()
            .id(("file-tree-row", row_item_id))
            .h(px(26.0))
            .w_full()
            .px(px(6.0))
            .rounded(px(5.0))
            .bg(row_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(indent_px > 0.0, |el| {
                        el.child(div().w(px(indent_px)).flex_shrink_0())
                    })
                    .child(row_icon)
                    .child(render_file_row_label(
                        name,
                        search_parent,
                        name_weight,
                        name_color,
                        theme,
                    )),
            )
            .when(
                can_preview_md || (!is_dir && (visuals.is_open || visuals.git_status.is_some())),
                |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(can_preview_md, |trailing| {
                                trailing.child(
                                    div()
                                        .flex_shrink_0()
                                        .debug_selector(move || preview_selector.clone())
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            IconButton::new(
                                                ("file-tree-preview", row_item_id),
                                                Icon::Eye,
                                                eye_color,
                                                theme,
                                                move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    preview_app.update(cx, |this, cx| {
                                                        this.close_file_context_menu(cx);
                                                        this.open_markdown_preview(
                                                            preview_full_path.clone(),
                                                            preview_rel_path.clone(),
                                                            cx,
                                                        );
                                                    });
                                                },
                                            )
                                            .icon_size(13.0)
                                            .frame(20.0, 20.0, 4.0)
                                            .tooltip("Preview Markdown", theme),
                                        ),
                                )
                            })
                            .when(
                                !is_dir && (visuals.is_open || visuals.git_status.is_some()),
                                |trailing| trailing.child(render_file_row_badges(visuals, theme)),
                            ),
                    )
                },
            )
            .when(can_preview_md, |el| {
                el.on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                    cx.stop_propagation();
                    ctx_app.update(cx, |this, cx| {
                        this.open_file_context_menu(
                            ctx_full_path.clone(),
                            ctx_rel_path.clone(),
                            ev.position,
                            cx,
                        );
                    });
                })
            })
            .on_click(move |_, _, cx| {
                app_handle.update(cx, |this, cx| {
                    this.close_file_context_menu(cx);
                    if is_dir {
                        this.toggle_files_dir(&full_path, cx);
                    } else {
                        this.open_file_in_multibuffer(&full_path, &rel_path, cx);
                    }
                });
            }),
    )
}

fn render_uniform_scrollbar_overlay(
    scroll_for_canvas: gpui::UniformListScrollHandle,
    color: gpui::Hsla,
) -> gpui::AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let base = &scroll_for_canvas.0.borrow().base_handle;
            let max_f = f32::from(base.max_offset().y);
            let vp_f = f32::from(bounds.size.height);
            let Some((top_off, thumb_h)) =
                compute_vertical_thumb(vp_f, max_f, -f32::from(base.offset().y))
            else {
                return;
            };
            let thumb_bounds = Bounds::new(
                point(bounds.right() - px(8.0), bounds.top() + px(top_off)),
                size(px(6.0), px(thumb_h)),
            );
            window.paint_quad(quad(
                thumb_bounds,
                Corners::all(px(3.0)),
                color,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn preserve_manual_files_on_snapshot(
    old_multi_buffer: &MultiBuffer,
    next_multi_buffer: &mut MultiBuffer,
    manually_opened_files: &HashSet<String>,
) -> Vec<String> {
    let missing_manual: Vec<String> = manually_opened_files
        .iter()
        .filter(|rel_path| {
            !next_multi_buffer
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref() == **rel_path)
        })
        .cloned()
        .collect();

    for rel_path in &missing_manual {
        let carried_excerpts: Vec<aera_multibuffer::Excerpt> = old_multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.file_path.as_ref() == *rel_path)
            .cloned()
            .collect();
        if !carried_excerpts.is_empty() {
            let mut seen_bufs = HashSet::new();
            let carried_buffers: Vec<aera_multibuffer::Buffer> = carried_excerpts
                .iter()
                .filter(|ex| seen_bufs.insert(ex.buffer_id))
                .filter_map(|ex| old_multi_buffer.buffer(ex.buffer_id).cloned())
                .collect();
            next_multi_buffer.replace_file(rel_path, carried_buffers, carried_excerpts);
        }
    }

    missing_manual
}

fn preserve_dirty_files_on_snapshot(
    old_multi_buffer: &MultiBuffer,
    next_multi_buffer: &mut MultiBuffer,
) {
    for rel_path in old_multi_buffer.dirty_file_paths() {
        let carried_excerpts: Vec<aera_multibuffer::Excerpt> = old_multi_buffer
            .excerpts
            .iter()
            .filter(|ex| ex.file_path.as_ref() == rel_path.as_str())
            .cloned()
            .collect();
        if carried_excerpts.is_empty() {
            continue;
        }
        let mut seen_bufs = HashSet::new();
        let carried_buffers: Vec<aera_multibuffer::Buffer> = carried_excerpts
            .iter()
            .filter(|ex| seen_bufs.insert(ex.buffer_id))
            .filter_map(|ex| old_multi_buffer.buffer(ex.buffer_id).cloned())
            .collect();
        next_multi_buffer.replace_file(&rel_path, carried_buffers, carried_excerpts);
    }
}

fn step_optional_chat_width(current: Option<f32>, delta: f32, default_custom: f32) -> f32 {
    match current {
        Some(w) => (w + delta).round().clamp(
            aera_agent_chat::MIN_CHAT_CONTENT_WIDTH,
            aera_agent_chat::MAX_CHAT_CONTENT_WIDTH,
        ),
        None => default_custom,
    }
}

#[cfg(test)]
mod tests {
    use super::preserve_manual_files_on_snapshot;
    use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
    use std::collections::HashSet;

    #[test]
    fn preserve_manual_files_on_snapshot_keeps_clean_committed_file_excerpts() {
        let mut old_mb = MultiBuffer::new();
        let buf_manual = Buffer::new("src/manual.rs", vec!["fn kept() {}".into()], 1, 0, 0);
        let id_manual = old_mb.add_buffer(buf_manual);
        old_mb.add_excerpt(Excerpt::new(
            id_manual,
            "src/manual.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));
        let buf_diff = Buffer::new("src/diff.rs", vec!["fn d() {}".into()], 1, 0, 0);
        let id_diff = old_mb.add_buffer(buf_diff);
        old_mb.add_excerpt(Excerpt::new(
            id_diff,
            "src/diff.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));

        let mut next_mb = MultiBuffer::new();
        let buf_diff2 = Buffer::new("src/diff.rs", vec!["fn d2() {}".into()], 1, 0, 0);
        let id_diff2 = next_mb.add_buffer(buf_diff2);
        next_mb.add_excerpt(Excerpt::new(
            id_diff2,
            "src/diff.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));

        let mut manual = HashSet::new();
        manual.insert("src/manual.rs".to_string());

        let missing = preserve_manual_files_on_snapshot(&old_mb, &mut next_mb, &manual);
        assert_eq!(missing, vec!["src/manual.rs".to_string()]);
        assert!(
            next_mb
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref() == "src/manual.rs")
        );
        assert!(
            next_mb
                .excerpts
                .iter()
                .any(|ex| ex.file_path.as_ref() == "src/diff.rs")
        );
    }

    #[test]
    fn compute_vertical_thumb_handles_small_viewport_and_nan() {
        use super::compute_vertical_thumb;
        // Previously panicked with `min > max` when 16.0 < vp_f < 28.0.
        let (top, thumb) = compute_vertical_thumb(20.0, 100.0, 50.0).expect("visible");
        assert_eq!(thumb, 20.0);
        assert_eq!(top, 0.0);

        let (top, thumb) = compute_vertical_thumb(200.0, 100.0, f32::NAN).expect("sanitized");
        assert!(thumb.is_finite() && top == 0.0);

        assert!(compute_vertical_thumb(f32::NAN, 100.0, 0.0).is_none());
        assert!(compute_vertical_thumb(200.0, f32::NAN, 0.0).is_none());
    }

    #[gpui::test]
    fn markdown_preview_end_to_end_toggle_watcher_and_escape(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelContent, RepoWatchEvent, init};
        use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus};
        use gpui::Focusable as _;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-md-preview-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let md_file = dir.join("README.md");
        std::fs::write(&md_file, "# Initial Title\n\nBody text.\n").expect("write md");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);

            let buf = Buffer::new(
                "README.md",
                vec!["# Initial Title".into(), String::new(), "Body text.".into()],
                1,
                0,
                0,
            );
            let mb = std::sync::Arc::make_mut(&mut app.multi_buffer);
            let bid = mb.add_buffer(buf);
            mb.add_excerpt(Excerpt::new(
                bid,
                "README.md",
                FileDiffStatus::Modified,
                0..3,
                None,
                true,
            ));
            app.manually_opened_files.insert("README.md".to_string());
            app.refresh_display_map(cx);
            app.ensure_editor_panel_visible(cx);
            app
        });

        cx.run_until_parked();

        // Trigger preview request from the active MultiBufferView (as eye icon click does).
        let editor = app.read_with(cx, |app, _| {
            super::PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .and_then(|id| app.editor_panels[id.index()].clone())
                .expect("editor panel")
        });

        editor.update(cx, |mb, cx| {
            mb.request_preview_markdown("README.md".to_string(), cx);
        });
        cx.run_until_parked();

        let preview_panel = app.read_with(cx, |app, _| {
            super::PanelId::ALL
                .into_iter()
                .find(|&id| {
                    app.markdown_previews[id.index()]
                        .as_ref()
                        .is_some_and(|p| p.rel_path == "README.md")
                })
                .expect("active preview panel")
        });

        // Verify live file watcher reloads updated markdown content on disk.
        std::fs::write(&md_file, "# Updated Title\n\nFresh content.\n").expect("update md");
        app.update(cx, |app, cx| {
            app.handle_repo_watch_event(
                RepoWatchEvent::FilesChanged(vec!["README.md".to_string()]),
                cx,
            );
        });
        cx.run_until_parked();

        app.update(cx, |app, cx| {
            let pv = app.markdown_previews[preview_panel.index()]
                .as_ref()
                .expect("active preview")
                .view
                .clone();
            pv.update(cx, |v, cx| {
                v.set_search_query("Updated".to_string(), cx);
                assert_eq!(v.search_match_count(), 1);
                v.set_search_query(String::new(), cx);
            });
        });

        // Toggle back to editor via Cmd+E, then toggle back to preview via Cmd+E.
        cx.update(|window, cx| {
            let focus = app.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("cmd-e");
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[preview_panel.index()].is_none()
        }));

        cx.simulate_keystrokes("cmd-e");
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[preview_panel.index()].is_some()
        }));

        // Escape dismisses preview when no search/selection is active.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[preview_panel.index()].is_none()
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn two_editor_panels_preview_and_act_independently(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus};
        use gpui::Focusable as _;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-two-md-panels-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("ONE.md"), "# First Document\n\nAlpha text.\n").expect("one");
        std::fs::write(dir.join("TWO.md"), "# Second Document\n\nBeta text.\n").expect("two");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);

            for (name, body) in [("ONE.md", "Alpha text."), ("TWO.md", "Beta text.")] {
                let buf = Buffer::new(name, vec![format!("# {name}"), body.into()], 1, 0, 0);
                let mb = std::sync::Arc::make_mut(&mut app.multi_buffer);
                let bid = mb.add_buffer(buf);
                mb.add_excerpt(Excerpt::new(
                    bid,
                    name,
                    FileDiffStatus::Modified,
                    0..2,
                    None,
                    true,
                ));
                app.manually_opened_files.insert(name.to_string());
            }
            app.refresh_display_map(cx);
            app.workspace
                .select_content(PanelId::Center, PanelContent::Editor);
            app.workspace
                .select_content(PanelId::Right, PanelContent::Editor);
            if !app.workspace.panel(PanelId::Center).visible {
                app.workspace.toggle(PanelId::Center);
            }
            if !app.workspace.panel(PanelId::Right).visible {
                app.workspace.toggle(PanelId::Right);
            }
            let center_editor = app.create_editor_entity(cx);
            let right_editor = app.create_editor_entity(cx);
            app.editor_panels[PanelId::Center.index()] = Some(center_editor);
            app.editor_panels[PanelId::Right.index()] = Some(right_editor);
            app
        });

        cx.run_until_parked();

        // Request different markdown previews from Center and Right editors independently.
        let (center_editor, right_editor) = app.read_with(cx, |app, _| {
            (
                app.editor_panels[PanelId::Center.index()]
                    .clone()
                    .expect("center editor"),
                app.editor_panels[PanelId::Right.index()]
                    .clone()
                    .expect("right editor"),
            )
        });

        center_editor.update(cx, |mb, cx| {
            mb.request_preview_markdown("ONE.md".to_string(), cx);
        });
        cx.run_until_parked();

        right_editor.update(cx, |mb, cx| {
            mb.request_preview_markdown("TWO.md".to_string(), cx);
        });
        cx.run_until_parked();

        let (center_pv, right_pv) = app.read_with(cx, |app, _| {
            let p1 = app.markdown_previews[PanelId::Center.index()]
                .as_ref()
                .expect("center preview");
            let p2 = app.markdown_previews[PanelId::Right.index()]
                .as_ref()
                .expect("right preview");
            assert_eq!(p1.rel_path, "ONE.md");
            assert_eq!(p2.rel_path, "TWO.md");
            assert_ne!(p1.view, p2.view);
            (p1.view.clone(), p2.view.clone())
        });

        // Focusing Right preview and opening search (Cmd+F) must not open search in Center.
        cx.update(|window, cx| {
            let focus = right_pv.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("cmd-f");
        cx.run_until_parked();
        assert!(right_pv.read_with(cx, |v, _| v.is_search_open()));
        assert!(!center_pv.read_with(cx, |v, _| v.is_search_open()));

        // Escape closes Right's search bar without closing either preview.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!right_pv.read_with(cx, |v, _| v.is_search_open()));
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Center.index()].is_some()
                && app.markdown_previews[PanelId::Right.index()].is_some()
        }));

        // Cmd+E while focused on Right closes only Right preview, keeping Center open.
        cx.simulate_keystrokes("cmd-e");
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Center.index()].is_some()
                && app.markdown_previews[PanelId::Right.index()].is_none()
        }));

        // Opening a non-markdown or another file in Right via target_editor_panel does not close Center preview.
        std::fs::write(dir.join("THREE.md"), "# Third Document\n").expect("three");
        app.update(cx, |app, cx| {
            app.open_file_in_multibuffer(&dir.join("THREE.md"), "THREE.md", cx);
        });
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Center.index()]
                .as_ref()
                .is_some_and(|p| p.rel_path == "ONE.md")
                && app.markdown_previews[PanelId::Right.index()].is_none()
        }));

        // Focusing Center preview and pressing Escape closes only Center preview.
        cx.update(|window, cx| {
            let focus = center_pv.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Center.index()].is_none()
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn files_tree_eye_button_opens_markdown_preview(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use crate::files::load_directories_batch;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-files-eye-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("README.md"), "# From Files\n\nPreview body.\n").expect("md");
        std::fs::write(dir.join("main.rs"), "fn main() {}\n").expect("rs");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let root_gen = app.files_tree.root_generation();
            let loaded = load_directories_batch(vec![dir.clone()], Some(&dir));
            app.files_tree.apply_loaded_dirs(root_gen, loaded);
            app.workspace
                .select_content(PanelId::Left, PanelContent::Files);
            app.workspace
                .select_content(PanelId::Center, PanelContent::Editor);
            if !app.workspace.panel(PanelId::Left).visible {
                app.workspace.toggle(PanelId::Left);
            }
            if !app.workspace.panel(PanelId::Center).visible {
                app.workspace.toggle(PanelId::Center);
            }
            app
        });

        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let eye_bounds = cx
            .debug_bounds("file-tree-preview-README.md")
            .expect("eye button bounds for README.md");
        assert!(cx.debug_bounds("file-tree-preview-main.rs").is_none());

        cx.simulate_click(eye_bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();

        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Center.index()]
                .as_ref()
                .is_some_and(|p| p.rel_path == "README.md")
                && app.multi_buffer.excerpts.is_empty()
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn markdown_preview_reloads_on_watch_and_working_tree_events(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelId, init};
        use crate::files::load_directories_batch;
        use crate::watcher::RepoWatchEvent;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-live-md-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let md_path = dir.join("LIVE.md");
        std::fs::write(&md_path, "# First Version\n\nAlpha body.\n").expect("write initial");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.repo_root = None;
            let root_gen = app.files_tree.root_generation();
            let batch = load_directories_batch(vec![dir.clone()], Some(&dir));
            app.files_tree.apply_loaded_dirs(root_gen, batch);
            app.ensure_editor_panel_visible(cx);
            app.open_markdown_preview(md_path.clone(), "LIVE.md".to_string(), cx);
            app
        });

        cx.run_until_parked();
        let pv = app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Center.index()]
                .as_ref()
                .expect("preview installed")
                .view
                .clone()
        });

        let preview_contains = |cx: &mut gpui::VisualTestContext, needle: &str| -> bool {
            let mut found = false;
            pv.update(cx, |v, cx| {
                v.set_search_query(needle.to_string(), cx);
                found = v.search_match_count() == 1;
                v.set_search_query(String::new(), cx);
            });
            found
        };

        assert!(preview_contains(cx, "Alpha"));

        // 1. Non-git project: RepoWatchEvent::FilesChanged must refresh preview.
        std::fs::write(&md_path, "# Second Version\n\nBravo body.\n").expect("write bravo");
        app.update(cx, |app, cx| {
            app.handle_repo_watch_event(RepoWatchEvent::FilesChanged(vec!["LIVE.md".into()]), cx);
        });
        cx.run_until_parked();
        assert!(
            preview_contains(cx, "Bravo"),
            "expected preview to reload on FilesChanged in non-git workspace"
        );

        // 2. Normalized relative path (`./LIVE.md`) must match too.
        std::fs::write(&md_path, "# Third Version\n\nCharlie body.\n").expect("write charlie");
        app.update(cx, |app, cx| {
            app.handle_repo_watch_event(RepoWatchEvent::FilesChanged(vec!["./LIVE.md".into()]), cx);
        });
        cx.run_until_parked();
        assert!(
            preview_contains(cx, "Charlie"),
            "expected preview to reload on normalized ./LIVE.md FilesChanged"
        );

        // 3. Atomic write + rename followed by WorkingTreeChanged (agent edit).
        let tmp_path = dir.join(".LIVE.md.tmp");
        std::fs::write(&tmp_path, "# Fourth Version\n\nDelta body.\n").expect("write tmp");
        std::fs::rename(&tmp_path, &md_path).expect("atomic rename");
        app.update(cx, |app, cx| {
            app.agent_store
                .update(cx, |_, cx| cx.emit(aera_agent_chat::WorkingTreeChanged));
        });
        cx.run_until_parked();
        assert!(
            preview_contains(cx, "Delta"),
            "expected preview to reload on WorkingTreeChanged"
        );

        // 4. Re-opening the same previewed file refreshes content from disk.
        std::fs::write(&md_path, "# Fifth Version\n\nEcho body.\n").expect("write echo");
        app.update(cx, |app, cx| {
            app.open_markdown_preview(md_path.clone(), "LIVE.md".to_string(), cx);
        });
        cx.run_until_parked();
        assert!(
            preview_contains(cx, "Echo"),
            "expected re-opening preview to refresh disk content"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
    #[gpui::test]
    fn editor_lock_save_self_save_suppression_and_dirty_preservation(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{AeraApp, PanelContent, PanelId, RepoWatchEvent, init};
        use crate::files::load_clean_file_buffer;
        use aera_multibuffer::{DisplayPoint, Selection};
        use gpui::Focusable as _;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-edit-lock-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let rs_file = dir.join("main.rs");
        std::fs::write(&rs_file, "fn main() {}\n").expect("write main.rs");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let (buf, ex) = load_clean_file_buffer(&rs_file, "main.rs").expect("load clean");
            std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
                "main.rs",
                vec![buf],
                vec![ex],
            );
            app.manually_opened_files.insert("main.rs".to_string());
            app.refresh_display_map(cx);
            app.ensure_editor_panel_visible(cx);
            app
        });

        cx.run_until_parked();

        let editor = app.read_with(cx, |app, _| {
            PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .and_then(|id| app.editor_panels[id.index()].clone())
                .expect("editor panel")
        });

        assert!(editor.read_with(cx, |v, _| v.is_editing_enabled()));

        // Place cursor at end of line 1 ("fn main() {}") and type " // ok".
        cx.update(|window, cx| {
            editor.update(cx, |v, cx| {
                let row = v.first_code_line().expect("first code line");
                v.selection = Some(Selection::caret(DisplayPoint::new(row, 12)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("space / /");
        cx.run_until_parked();

        // Buffer is dirty and synced into AeraApp::multi_buffer.
        assert!(app.read_with(cx, |app, _| app.multi_buffer.is_file_dirty("main.rs")));

        // While buffer is dirty, a FilesChanged watcher event must NOT overwrite in-memory edits.
        app.update(cx, |app, cx| {
            app.handle_repo_watch_event(
                RepoWatchEvent::FilesChanged(vec!["main.rs".to_string()]),
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |v, _| {
                let del_row = v.first_code_line().expect("deleted line");
                let add_row = v.last_code_line().expect("added line");
                (
                    v.code_line_text(del_row).map(str::to_string),
                    v.code_line_text(add_row).map(str::to_string),
                )
            }),
            (
                Some("fn main() {}".to_string()),
                Some("fn main() {} //".to_string()),
            )
        );

        // Save explicitly via Cmd+S and confirm disk content + trailing newline + cleared dirty flag.
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
        assert_eq!(
            std::fs::read_to_string(&rs_file).expect("read saved"),
            "fn main() {} //\n"
        );

        // Immediately receiving FilesChanged for our own save must be suppressed by FileDiskState
        // so cursor/selection and undo stack remain intact.
        app.update(cx, |app, cx| {
            app.handle_repo_watch_event(
                RepoWatchEvent::FilesChanged(vec!["main.rs".to_string()]),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(editor.read_with(cx, |v, _| {
            v.display_map.multi_buffer.undo_manager.can_undo()
        }));

        // Undo via Cmd+Z restores original text cleanly, then Cmd+Shift+L locks read-only
        // after flushing pending dirty saves.
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |v, _| {
                let row = v.first_code_line().expect("line");
                v.code_line_text(row).map(str::to_string)
            }),
            Some("fn main() {}".to_string())
        );
        assert!(app.read_with(cx, |app, _| app.multi_buffer.is_file_dirty("main.rs")));

        cx.update(|window, cx| {
            let focus = app.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("cmd-shift-l");
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| app.is_editing_locked));
        assert!(!editor.read_with(cx, |v, _| v.is_editing_enabled()));
        assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
        assert_eq!(
            std::fs::read_to_string(&rs_file).expect("read flushed"),
            "fn main() {}\n"
        );

        // Toggle back unlocked.
        cx.simulate_keystrokes("cmd-shift-l");
        cx.run_until_parked();
        assert!(!app.read_with(cx, |app, _| app.is_editing_locked));
        assert!(editor.read_with(cx, |v, _| v.is_editing_enabled()));

        let _ = std::fs::remove_dir_all(&dir);
    }
    #[gpui::test]
    fn git_diff_lazy_file_promotion_multi_hunk_edit_undo_and_save(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use aera_multibuffer::{DisplayPoint, Selection};
        use std::process::Command;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-lazy-git-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert!(
            Command::new("git")
                .args(["init"])
                .current_dir(&dir)
                .status()
                .expect("git init")
                .success()
        );
        assert!(
            Command::new("git")
                .args(["config", "user.email", "test@example.com"])
                .current_dir(&dir)
                .status()
                .expect("git config email")
                .success()
        );
        assert!(
            Command::new("git")
                .args(["config", "user.name", "Test"])
                .current_dir(&dir)
                .status()
                .expect("git config name")
                .success()
        );

        let file = dir.join("sample.rs");
        let original = (1..=12)
            .map(|i| format!("let line_{i} = {i};"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, &original).expect("write original");
        assert!(
            Command::new("git")
                .args(["add", "sample.rs"])
                .current_dir(&dir)
                .status()
                .expect("git add")
                .success()
        );
        assert!(
            Command::new("git")
                .args(["commit", "-m", "initial"])
                .current_dir(&dir)
                .status()
                .expect("git commit")
                .success()
        );

        // Modify lines 2 and 11 (2 separate hunks).
        let modified = (1..=12)
            .map(|i| match i {
                2 => "let line_2 = 200;".to_string(),
                11 => "let line_11 = 1100;".to_string(),
                _ => format!("let line_{i} = {i};"),
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, &modified).expect("write modified");

        let snapshot = crate::git::load_repo_snapshot(&dir);
        assert_eq!(snapshot.multi_buffer.excerpts.len(), 2);
        let lazy_buf_id = snapshot.multi_buffer.excerpts[0].buffer_id;
        assert!(
            !snapshot
                .multi_buffer
                .buffer(lazy_buf_id)
                .expect("lazy buffer")
                .is_full_file
        );

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            app.apply_repo_snapshot(snapshot, cx);
            app.ensure_editor_panel_visible(cx);
            app
        });

        cx.run_until_parked();

        let editor = app.read_with(cx, |app, _| {
            PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .and_then(|id| app.editor_panels[id.index()].clone())
                .expect("editor panel")
        });

        // Locate the Added line in hunk 2 ("let line_11 = 1100;") before promotion.
        let target_row = editor.read_with(cx, |v, _| {
            let total = v.display_map.total_display_lines();
            (0..total)
                .find(|&r| v.code_line_text(r) == Some("let line_11 = 1100;"))
                .expect("hunk 2 added line")
        });

        cx.update(|window, cx| {
            editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(
                    target_row,
                    "let line_11 = 1100;".len(),
                )));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        // First keystroke promotes the lazy diff slice from disk and edits line 11.
        cx.simulate_keystrokes("space / /");
        cx.run_until_parked();

        app.read_with(cx, |app, _| {
            let buf = app.multi_buffer.buffer(lazy_buf_id).expect("promoted buf");
            assert!(buf.is_full_file);
            assert!(buf.is_dirty);
            assert_eq!(buf.line_count(), 12);
            assert_eq!(buf.line(10), Some("let line_11 = 1100; //"));
            assert_eq!(buf.baseline_line(10), Some("let line_11 = 11;"));
        });

        // Save via Cmd+S and verify untouched lines 1..10 & 12 stayed intact on disk.
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        let saved = std::fs::read_to_string(&file).expect("read saved");
        assert!(saved.contains("let line_6 = 6;\n"));
        assert!(saved.contains("let line_11 = 1100; //\n"));
        assert!(saved.ends_with("let line_12 = 12;\n"));

        // Undo restores "let line_11 = 1100;" on line 11.
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        assert_eq!(
            app.read_with(cx, |app, _| app
                .multi_buffer
                .buffer(lazy_buf_id)
                .and_then(|b| b.line(10).map(str::to_string))),
            Some("let line_11 = 1100;".to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn clean_file_edit_renders_live_diff_and_promotes_to_git_changes_on_save(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use crate::files::load_clean_file_buffer;
        use aera_multibuffer::{
            DiffLineKind, DisplayPoint, FileDiffStatus, ResolvedDisplayLine, Selection,
        };
        use std::process::Command;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-clean-edit-git-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert!(
            Command::new("git")
                .args(["init"])
                .current_dir(&dir)
                .status()
                .expect("git init")
                .success()
        );
        assert!(
            Command::new("git")
                .args(["config", "user.email", "test@example.com"])
                .current_dir(&dir)
                .status()
                .expect("git config email")
                .success()
        );
        assert!(
            Command::new("git")
                .args(["config", "user.name", "Test"])
                .current_dir(&dir)
                .status()
                .expect("git config name")
                .success()
        );

        let file = dir.join("clean.rs");
        std::fs::write(&file, "let a = 1;\nlet b = 2;\n").expect("write clean.rs");
        assert!(
            Command::new("git")
                .args(["add", "clean.rs"])
                .current_dir(&dir)
                .status()
                .expect("git add")
                .success()
        );
        assert!(
            Command::new("git")
                .args(["commit", "-m", "initial"])
                .current_dir(&dir)
                .status()
                .expect("git commit")
                .success()
        );

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let (buf, ex) = load_clean_file_buffer(&file, "clean.rs").expect("load clean");
            std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
                "clean.rs",
                vec![buf],
                vec![ex],
            );
            app.manually_opened_files.insert("clean.rs".to_string());
            app.refresh_display_map(cx);
            app.ensure_editor_panel_visible(cx);
            app
        });
        cx.run_until_parked();

        let editor = app.read_with(cx, |app, _| {
            PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .and_then(|id| app.editor_panels[id.index()].clone())
                .expect("editor panel")
        });

        let line2_row = editor.read_with(cx, |v, _| {
            let total = v.display_map.total_display_lines();
            (0..total)
                .find(|&r| v.code_line_text(r) == Some("let b = 2;"))
                .expect("line 2")
        });

        cx.update(|window, cx| {
            editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(line2_row, 10)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        // Edit line 2 -> +/- diff lines render immediately before save.
        cx.simulate_keystrokes("space / /");
        cx.run_until_parked();

        editor.read_with(cx, |v, _| {
            assert!(matches!(
                v.display_map.resolve_display_line(line2_row),
                Some(ResolvedDisplayLine::Code {
                    diff_kind: DiffLineKind::Deleted,
                    text: "let b = 2;",
                    ..
                })
            ));
            assert!(matches!(
                v.display_map.resolve_display_line(line2_row + 1),
                Some(ResolvedDisplayLine::Code {
                    diff_kind: DiffLineKind::Added,
                    text: "let b = 2; //",
                    ..
                })
            ));
            let buf = v
                .display_map
                .multi_buffer
                .buffer_for_path("clean.rs")
                .expect("buf");
            assert_eq!(buf.total_additions, 1);
            assert_eq!(buf.total_deletions, 1);
        });

        // Save via Cmd+S -> background git check promotes clean.rs into git_files + Modified status
        // while keeping full-file buffer and undo stack intact.
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();

        app.read_with(cx, |app, _| {
            assert_eq!(app.git_files.len(), 1);
            assert_eq!(app.git_files[0].path, "clean.rs");
            assert_eq!(app.git_files[0].additions, 1);
            assert_eq!(app.git_files[0].deletions, 1);
            assert_eq!(
                app.multi_buffer.excerpts[0].file_status,
                FileDiffStatus::Modified
            );
            assert!(
                app.multi_buffer
                    .buffer_for_path("clean.rs")
                    .expect("buf")
                    .is_full_file
            );
            assert!(app.multi_buffer.undo_manager.can_undo());
        });

        // Undo clears the live diff hunk immediately (even before save), and save reverts git_files.
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert!(app.multi_buffer.excerpts[0].hunk.is_none());
            assert_eq!(app.git_files[0].additions, 0);
            assert_eq!(app.git_files[0].deletions, 0);
        });
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();

        app.read_with(cx, |app, _| {
            assert_eq!(app.git_files.len(), 0);
            assert_eq!(
                app.multi_buffer.excerpts[0].file_status,
                FileDiffStatus::Unmodified
            );
            assert!(app.multi_buffer.excerpts[0].hunk.is_none());
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn autosave_timer_flushes_dirty_buffer_after_600ms_and_updates_markdown_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use crate::files::load_clean_file_buffer;
        use aera_multibuffer::{DisplayPoint, Selection};
        use std::time::Duration;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-autosave-md-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let md_file = dir.join("README.md");
        std::fs::write(&md_file, "# Title\n\nInitial paragraph.\n").expect("write README.md");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let (buf, ex) = load_clean_file_buffer(&md_file, "README.md").expect("load md");
            std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
                "README.md",
                vec![buf],
                vec![ex],
            );
            app.manually_opened_files.insert("README.md".to_string());
            app.refresh_display_map(cx);
            app.ensure_editor_panel_visible(cx);
            app
        });
        cx.run_until_parked();

        let editor_panel_id = app.read_with(cx, |app, _| {
            PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .expect("editor panel id")
        });
        let editor = app.read_with(cx, |app, _| {
            app.editor_panels[editor_panel_id.index()]
                .clone()
                .expect("editor")
        });

        // Open Markdown Preview in Right panel side-by-side while editing README.md in Center.
        app.update(cx, |app, cx| {
            app.workspace
                .select_content(PanelId::Right, PanelContent::Editor);
            if !app.workspace.panel(PanelId::Right).visible {
                app.workspace.toggle(PanelId::Right);
            }
            app.open_markdown_preview_in_panel(
                PanelId::Right,
                md_file.clone(),
                "README.md".to_string(),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Right.index()].is_some()
        }));

        let body_row = editor.read_with(cx, |v, _| {
            let total = v.display_map.total_display_lines();
            (0..total)
                .find(|&r| v.code_line_text(r) == Some("Initial paragraph."))
                .expect("body row")
        });
        cx.update(|window, cx| {
            editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(
                    body_row,
                    "Initial paragraph.".len(),
                )));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("space o k");
        cx.run_until_parked();

        // Dirty right after typing, not yet flushed to disk before 600ms debounce expires.
        assert!(app.read_with(cx, |app, _| app.multi_buffer.is_file_dirty("README.md")));
        assert_eq!(
            std::fs::read_to_string(&md_file).expect("disk before autosave"),
            "# Title\n\nInitial paragraph.\n"
        );

        // Advance clock past 600ms autosave debounce -> disk updated, dirty cleared, undo kept.
        cx.executor().advance_clock(Duration::from_millis(650));
        cx.run_until_parked();

        assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
        assert_eq!(
            std::fs::read_to_string(&md_file).expect("disk after autosave"),
            "# Title\n\nInitial paragraph. ok\n"
        );
        assert!(app.read_with(cx, |app, _| app.multi_buffer.undo_manager.can_undo()));

        let preview_view = app.read_with(cx, |app, _| {
            app.markdown_previews[PanelId::Right.index()]
                .as_ref()
                .expect("preview")
                .view
                .clone()
        });
        let mut preview_updated = false;
        preview_view.update(cx, |pv, cx| {
            pv.set_search_query("Initial paragraph. ok".to_string(), cx);
            preview_updated = pv.search_match_count() == 1;
            pv.set_search_query(String::new(), cx);
        });
        assert!(preview_updated);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn two_editor_panels_sync_edits_undo_and_selection_across_panels(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use crate::files::load_clean_file_buffer;
        use aera_multibuffer::{DisplayPoint, Selection};

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-two-editors-sync-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let rs_file = dir.join("shared.rs");
        std::fs::write(&rs_file, "fn first() {}\nfn second() {}\n").expect("write shared.rs");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let (buf, ex) = load_clean_file_buffer(&rs_file, "shared.rs").expect("load shared");
            std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
                "shared.rs",
                vec![buf],
                vec![ex],
            );
            app.manually_opened_files.insert("shared.rs".to_string());
            app.refresh_display_map(cx);
            app.workspace
                .select_content(PanelId::Center, PanelContent::Editor);
            app.workspace
                .select_content(PanelId::Right, PanelContent::Editor);
            if !app.workspace.panel(PanelId::Center).visible {
                app.workspace.toggle(PanelId::Center);
            }
            if !app.workspace.panel(PanelId::Right).visible {
                app.workspace.toggle(PanelId::Right);
            }
            let center_editor = app.create_editor_entity(cx);
            let right_editor = app.create_editor_entity(cx);
            app.editor_panels[PanelId::Center.index()] = Some(center_editor);
            app.editor_panels[PanelId::Right.index()] = Some(right_editor);
            app
        });
        cx.run_until_parked();

        let (center_editor, right_editor) = app.read_with(cx, |app, _| {
            (
                app.editor_panels[PanelId::Center.index()]
                    .clone()
                    .expect("center editor"),
                app.editor_panels[PanelId::Right.index()]
                    .clone()
                    .expect("right editor"),
            )
        });

        // Place caret in Center on line 1, and in Right on line 2.
        cx.update(|window, cx| {
            center_editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 13)));
                window.focus(&v.focus_handle, cx);
            });
            right_editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(2, 5)));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        // Typing in Center immediately propagates the live diff and text into Right editor,
        // while remapping Right editor's cursor to keep pointing at line 2 ("fn second() {}").
        cx.simulate_keystrokes("space / /");
        cx.run_until_parked();

        right_editor.read_with(cx, |v, _| {
            assert_eq!(
                v.display_map
                    .multi_buffer
                    .buffer_for_path("shared.rs")
                    .and_then(|b| b.line(0)),
                Some("fn first() {} //")
            );
            assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_some());
            let right_row = v.selection.map(|s| s.head.row).expect("right selection");
            assert_eq!(v.code_line_text(right_row), Some("fn second() {}"));
        });

        // Undo in Center also clears hunk in Right editor.
        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        right_editor.read_with(cx, |v, _| {
            assert!(v.display_map.multi_buffer.excerpts[0].hunk.is_none());
            assert_eq!(
                v.display_map
                    .multi_buffer
                    .buffer_for_path("shared.rs")
                    .and_then(|b| b.line(0)),
                Some("fn first() {}")
            );
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn branch_comparison_mode_blocks_editing_and_ignores_save(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, ComparisonTarget, PanelContent, PanelId, init};
        use crate::files::load_clean_file_buffer;
        use aera_multibuffer::{DisplayPoint, Selection};

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-branch-ro-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("branch.rs");
        std::fs::write(&file, "let stable = 1;\n").expect("write branch.rs");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let (buf, ex) = load_clean_file_buffer(&file, "branch.rs").expect("load branch");
            std::sync::Arc::make_mut(&mut app.multi_buffer).replace_file(
                "branch.rs",
                vec![buf],
                vec![ex],
            );
            app.manually_opened_files.insert("branch.rs".to_string());
            app.refresh_display_map(cx);
            app.ensure_editor_panel_visible(cx);
            app.comparison_target = ComparisonTarget::Branch("main".to_string());
            app.sync_editor_editability(cx);
            app
        });
        cx.run_until_parked();

        let editor = app.read_with(cx, |app, _| {
            PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .and_then(|id| app.editor_panels[id.index()].clone())
                .expect("editor panel")
        });

        assert!(app.read_with(cx, |app, _| !app.is_editing_allowed()));
        assert!(editor.read_with(cx, |v, _| !v.is_editing_enabled()));

        cx.update(|window, cx| {
            editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(1, 5)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });

        cx.simulate_keystrokes("x backspace enter tab cmd-s");
        cx.run_until_parked();

        assert!(!app.read_with(cx, |app, _| app.multi_buffer.has_dirty_buffers()));
        assert_eq!(
            std::fs::read_to_string(&file).expect("read branch.rs"),
            "let stable = 1;\n"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    #[ignore = "reproduces edit latency on local /Users/max/dev/tmp/bun repo"]
    fn bun_repo_typing_at_first_file_latency_repro(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use aera_multibuffer::{DisplayPoint, Selection};
        use std::path::PathBuf;
        use std::time::{Duration, Instant};

        let bun_root = PathBuf::from("/Users/max/dev/tmp/bun");
        assert!(
            bun_root.exists(),
            "expected local repo at {}",
            bun_root.display()
        );

        cx.update(init);

        let t_load = Instant::now();
        let snapshot = crate::git::load_repo_snapshot(&bun_root);
        let load_elapsed = t_load.elapsed();
        let file_count = snapshot.files.len();
        let excerpt_count = snapshot.multi_buffer.excerpts.len();
        let buffer_count = snapshot.multi_buffer.buffers.len();

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(bun_root.clone(), window, cx);
            app.apply_repo_snapshot(snapshot, cx);
            app.ensure_editor_panel_visible(cx);
            app
        });
        cx.run_until_parked();

        let editor = app.read_with(cx, |app, _| {
            PanelId::ALL
                .into_iter()
                .find(|&id| app.workspace.panel(id).content == Some(PanelContent::Editor))
                .and_then(|id| app.editor_panels[id.index()].clone())
                .expect("editor panel")
        });

        let total_display_lines = editor.read_with(cx, |v, _| v.display_map.total_display_lines());
        // Find an editable code row near the very top of the MultiBuffer (first non-deleted code line).
        let (target_row, target_file, target_text) = editor.read_with(cx, |v, _| {
            for r in 0..total_display_lines.min(200) {
                if let Some(loc) = v.display_map.display_point_to_buffer(r, 0)
                    && !loc.is_deleted
                {
                    let text = v.code_line_text(r).unwrap_or("").to_string();
                    return (r, loc.file_path, text);
                }
            }
            panic!("expected editable code line near top of bun MultiBuffer");
        });

        let t_first_draw = Instant::now();
        cx.update(|window, cx| {
            editor.update(cx, |v, cx| {
                v.selection = Some(Selection::caret(DisplayPoint::new(target_row, 0)));
                window.focus(&v.focus_handle, cx);
            });
            window.draw(cx).clear(cx);
        });
        let first_draw_elapsed = t_first_draw.elapsed();

        eprintln!(
            "[bun-repro] loaded files={file_count} buffers={buffer_count} excerpts={excerpt_count} display_lines={total_display_lines} in {load_elapsed:?}; first_draw={first_draw_elapsed:?}; editing row={target_row} file={target_file} ({target_text:?})",
        );

        let mut key_latencies = Vec::new();
        for ch in ["a", "b", "c", "backspace", "enter", "d", "cmd-z"] {
            let t_key = Instant::now();
            cx.simulate_keystrokes(ch);
            cx.run_until_parked();
            let input_elapsed = t_key.elapsed();
            let t_draw = Instant::now();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            let draw_elapsed = t_draw.elapsed();
            let elapsed = t_key.elapsed();
            eprintln!(
                "[bun-repro] keystroke {ch:?} -> total={elapsed:?} (input+state={input_elapsed:?}, draw={draw_elapsed:?})",
            );
            key_latencies.push((ch, elapsed));
        }

        // Verify edits ("abc" -> backspace -> enter -> "d" -> cmd-z) updated lines in memory.
        assert_eq!(
            editor.read_with(cx, |v, _| (
                v.code_line_text(target_row).map(str::to_string),
                v.code_line_text(target_row + 1).map(str::to_string),
            )),
            (Some("ab".to_string()), Some(target_text))
        );

        // Prevent autosave or quit_sub from mutating /Users/max/dev/tmp/bun on disk.
        app.update(cx, |app, cx| {
            app.autosave_task = None;
            let mb = std::sync::Arc::make_mut(&mut app.multi_buffer);
            while mb.undo().is_some() {}
            mb.mark_all_clean();
            app.refresh_display_map(cx);
        });
        cx.run_until_parked();

        let (worst_key, max_key) = key_latencies
            .iter()
            .copied()
            .max_by_key(|(_, d)| *d)
            .unwrap_or(("", Duration::ZERO));
        assert!(
            max_key < Duration::from_millis(10),
            "keystroke {worst_key:?} at start of bun MultiBuffer exceeded 10ms budget: {max_key:?} (note: run with --release for <10ms budget)"
        );
    }

    #[gpui::test]
    fn two_editor_panels_sync_lazy_excerpt_expansion_across_panels(cx: &mut gpui::TestAppContext) {
        use super::{AeraApp, PanelContent, PanelId, init};
        use aera_multibuffer::{Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus};
        use std::sync::Arc;

        cx.update(init);

        let dir = std::env::temp_dir().join(format!(
            "aera-app-expand-sync-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("lazy_sync.rs");
        let content = (1..=20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, content).expect("write lazy_sync.rs");

        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = AeraApp::new_for_test(dir.clone(), window, cx);
            let mb = Arc::make_mut(&mut app.multi_buffer);
            mb.base_directory = Some(dir.clone());
            let hunk = Arc::new(DiffHunk::new(
                10..11,
                10..11,
                vec![DiffLine {
                    kind: DiffLineKind::Added,
                    text: "line 10".to_string(),
                    old_lineno: None,
                    new_lineno: Some(10),
                    word_diff_ranges: None,
                }],
            ));
            let mut buf = Buffer::new_lazy_diff("lazy_sync.rs", 1, 1, 1, 0);
            buf.is_full_file = false;
            let id = mb.add_buffer(buf);
            mb.add_excerpt(Excerpt::new(
                id,
                "lazy_sync.rs",
                FileDiffStatus::Modified,
                0..1,
                Some(hunk),
                true,
            ));
            app.refresh_display_map(cx);
            app.workspace
                .select_content(PanelId::Center, PanelContent::Editor);
            app.workspace
                .select_content(PanelId::Right, PanelContent::Editor);
            if !app.workspace.panel(PanelId::Center).visible {
                app.workspace.toggle(PanelId::Center);
            }
            if !app.workspace.panel(PanelId::Right).visible {
                app.workspace.toggle(PanelId::Right);
            }
            let center_editor = app.create_editor_entity(cx);
            let right_editor = app.create_editor_entity(cx);
            app.editor_panels[PanelId::Center.index()] = Some(center_editor);
            app.editor_panels[PanelId::Right.index()] = Some(right_editor);
            app
        });
        cx.run_until_parked();

        let (center_editor, right_editor) = app.read_with(cx, |app, _| {
            (
                app.editor_panels[PanelId::Center.index()]
                    .clone()
                    .expect("center"),
                app.editor_panels[PanelId::Right.index()]
                    .clone()
                    .expect("right"),
            )
        });

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let expand_info = match center_editor.read(cx).display_map.resolve_display_line(2) {
                Some(aera_multibuffer::ResolvedDisplayLine::Code {
                    expand_info: Some(info),
                    ..
                }) => info,
                other => panic!("expected UpAndDown expand_info on row 2, got {other:?}"),
            };
            assert!(center_editor.update(cx, |v, cx| {
                v.expand_from_gutter(2, expand_info, true, false, cx)
            }));
        });
        cx.run_until_parked();

        app.read_with(cx, |app, _| {
            assert_eq!(app.multi_buffer.excerpts[0].buffer_range, 4..10);
            assert_eq!(app.display_map.excerpt_locations[0].top_hidden, 4);
        });
        right_editor.read_with(cx, |v, _| {
            assert_eq!(v.display_map.multi_buffer.excerpts[0].buffer_range, 4..10);
            assert_eq!(v.code_line_text(2), Some("line 5"));
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}
