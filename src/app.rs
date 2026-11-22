//! The root view: toolbar, panels, dividers and global actions.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use aera_agent_chat::{AgentPanel, AgentSessionStore, text_input::PromptInput};
use aera_multibuffer::{DisplayMap, MultiBuffer, MultiBufferTheme, MultiBufferView};
use gpui::{
    App, AppContext as _, BorderStyle, Bounds, Context, Corners, CursorStyle, Edges, Entity,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding, Menu, MenuItem,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render,
    StatefulInteractiveElement as _, Styled, Window, actions, canvas, div, point,
    prelude::FluentBuilder as _, px, quad, size, uniform_list,
};

use crate::content::PanelContent;
use crate::git::{GitChangeStatus, GitChangedFile};
use crate::icons::Icon;
use crate::layout::{DIVIDER_WIDTH, Layout, PanelId};
use crate::panel::{EventHandler, PanelEvent, PanelView};
use crate::storage::{Database, default_db_path};
use crate::theme::Theme;
use crate::watcher::{RepoWatchEvent, RepoWatcher};
use crate::widgets::{ActionChip, IconButton};
use crate::workspace::{Divider, Workspace};

actions!(
    aera,
    [
        Quit,
        ToggleLeftPanel,
        ToggleCenterPanel,
        ToggleRightPanel,
        ResetPanels
    ]
);

/// Key context of the root view; scopes the panel shortcuts.
const KEY_CONTEXT: &str = "AeraApp";
const TOOLBAR_HEIGHT: f32 = 44.0;
/// Room reserved for the macOS traffic-light buttons.
const TRAFFIC_LIGHTS_INSET: f32 = 80.0;

/// Registers global key bindings, the menu bar and application-level actions.
pub fn init(cx: &mut App) {
    aera_agent_chat::init(cx);
    aera_multibuffer::init(cx);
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
        KeyBinding::new("cmd-1", ToggleLeftPanel, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-2", ToggleCenterPanel, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-3", ToggleRightPanel, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-0", ResetPanels, Some(KEY_CONTEXT)),
    ]);
}

fn set_menus(cx: &mut App) {
    cx.set_menus(vec![Menu {
        name: "aera".into(),
        items: vec![
            MenuItem::action("Toggle Left Panel", ToggleLeftPanel),
            MenuItem::action("Toggle Center Panel", ToggleCenterPanel),
            MenuItem::action("Toggle Right Panel", ToggleRightPanel),
            MenuItem::action("Show All Panels", ResetPanels),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ],
        disabled: false,
    }]);
}

fn viewport_width(window: &Window) -> f32 {
    f32::from(window.viewport_size().width).max(1.0)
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

pub struct AeraApp {
    focus_handle: FocusHandle,
    workspace: Workspace,
    theme: &'static Theme,
    agent_store: Entity<AgentSessionStore>,
    agent_panels: [Option<Entity<AgentPanel>>; 3],
    repo_root: Option<PathBuf>,
    git_files: Vec<GitChangedFile>,
    multi_buffer: MultiBuffer,
    display_map: Arc<DisplayMap>,
    multibuffer_theme: Arc<MultiBufferTheme>,
    editor_panels: [Option<Entity<MultiBufferView>>; 3],
    changes_search_open: bool,
    changes_search_input: Entity<PromptInput>,
    changes_scrollbar_visible: bool,
    changes_scrollbar_seq: usize,
    _repo_watcher: Option<RepoWatcher>,
}

impl AeraApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let initial_settings = default_db_path()
            .and_then(|path| Database::open(&path).ok())
            .and_then(|db| db.load_agent_settings().ok())
            .unwrap_or_default();

        let agent_store = cx.new(|cx| {
            AgentSessionStore::new_with_settings(
                initial_settings,
                |key, value| {
                    if let Some(path) = default_db_path()
                        && let Ok(mut db) = Database::open(&path)
                    {
                        let _ = db.save_agent_setting(key, value);
                    }
                },
                cx,
            )
        });

        let repo_root = std::env::current_dir()
            .ok()
            .and_then(|dir| crate::git::find_repo_root(&dir));
        let empty_mb = MultiBuffer::new();
        let display_map = Arc::new(DisplayMap::new(empty_mb.clone()));
        let theme = Theme::default_theme();
        let mut mb_theme = MultiBufferTheme::vesper();
        mb_theme.bg_editor = theme.panel_bg();
        mb_theme.bg_file_header = theme.panel_header_bg();
        let multibuffer_theme = Arc::new(mb_theme);

        let mut repo_watcher = None;
        if let Some(ref root) = repo_root {
            let root_clone = root.clone();
            cx.spawn(async move |this, cx| {
                let snapshot = cx
                    .background_executor()
                    .spawn(async move { crate::git::load_repo_snapshot(&root_clone) })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.apply_repo_snapshot(snapshot, cx);
                });
            })
            .detach();

            if let Some((watcher, rx)) = RepoWatcher::start(root.clone()) {
                repo_watcher = Some(watcher);
                cx.spawn(async move |this, cx| {
                    while let Ok(event) = rx.recv().await {
                        let _ = this.update(cx, |app, cx| {
                            app.handle_repo_watch_event(event, cx);
                        });
                    }
                })
                .detach();
            }
        }

        let changes_search_input = cx.new(|cx| PromptInput::new("Filter changes...", cx));
        cx.observe(&changes_search_input, |_, _, cx| cx.notify())
            .detach();

        Self {
            focus_handle: cx.focus_handle(),
            workspace: Workspace::load_or_default(),
            theme,
            agent_store,
            agent_panels: [None, None, None],
            repo_root,
            git_files: Vec::new(),
            multi_buffer: empty_mb,
            display_map,
            multibuffer_theme,
            editor_panels: [None, None, None],
            changes_search_open: false,
            changes_search_input,
            changes_scrollbar_visible: false,
            changes_scrollbar_seq: 0,
            _repo_watcher: repo_watcher,
        }
    }

    fn flash_changes_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.changes_scrollbar_visible = true;
        self.changes_scrollbar_seq = self.changes_scrollbar_seq.wrapping_add(1);
        let seq = self.changes_scrollbar_seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.changes_scrollbar_seq == seq {
                    this.changes_scrollbar_visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn reload_repo(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { crate::git::load_repo_snapshot(&root) })
                .await;
            let _ = this.update(cx, |app, cx| {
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

    fn apply_repo_snapshot(
        &mut self,
        snapshot: crate::git::GitRepoSnapshot,
        cx: &mut Context<Self>,
    ) {
        self.git_files = snapshot.files;
        self.multi_buffer = snapshot.multi_buffer;
        self.refresh_display_map(cx);
    }

    fn refresh_display_map(&mut self, cx: &mut Context<Self>) {
        self.display_map = Arc::new(DisplayMap::new(self.multi_buffer.clone()));
        for editor in self.editor_panels.iter().flatten() {
            let dm = self.display_map.clone();
            editor.update(cx, |view, cx| view.set_display_map(dm, cx));
        }
        cx.notify();
    }

    fn handle_repo_watch_event(&mut self, event: RepoWatchEvent, cx: &mut Context<Self>) {
        let Some(root) = self.repo_root.clone() else {
            return;
        };

        match event {
            RepoWatchEvent::GitStateChanged => {
                cx.spawn(async move |this, cx| {
                    let snapshot = cx
                        .background_executor()
                        .spawn(async move { crate::git::load_repo_snapshot(&root) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.apply_repo_snapshot(snapshot, cx);
                    });
                })
                .detach();
            }
            RepoWatchEvent::FilesChanged(paths) => {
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
        for (path, diff) in updates {
            if let Some(changed_file) = diff.file {
                self.multi_buffer
                    .replace_file(&path, diff.buffers, diff.excerpts);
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
                self.multi_buffer.remove_file(&path);
                self.git_files.retain(|f| f.path != path);
            }
        }
        self.refresh_display_map(cx);
    }

    fn scroll_editors_to_file(&self, file_path: &str, cx: &mut Context<Self>) {
        let Some(excerpt_idx) = self
            .multi_buffer
            .excerpts
            .iter()
            .position(|ex| ex.file_path == file_path)
        else {
            return;
        };
        for editor in self.editor_panels.iter().flatten() {
            editor.update(cx, |view, cx| {
                view.scroll_to_excerpt(excerpt_idx, cx);
            });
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

    fn handle_panel_event(&mut self, event: PanelEvent, cx: &mut Context<Self>) {
        match event {
            PanelEvent::SelectContent { panel, content } => {
                self.workspace.select_content(panel, content);
                self.workspace.save();
            }
            PanelEvent::ClearContent(panel) => {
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
                if self.workspace.panel(panel).content == Some(PanelContent::Changes)
                    && let Some(file) = self.git_files.get(index)
                {
                    let path = file.path.clone();
                    self.scroll_editors_to_file(&path, cx);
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

    fn render_panel_button(&self, id: PanelId, cx: &mut Context<Self>) -> IconButton {
        let theme = self.theme;
        let open = self.workspace.panel(id).visible;
        let color = if open {
            theme.foreground.alpha(0.85)
        } else {
            theme.gutter_foreground.alpha(0.45)
        };

        IconButton::new(
            ("toolbar-panel-button", id.index()),
            panel_icon(id, open),
            color,
            theme,
            cx.listener(move |this, _, _, cx| this.toggle_panel(id, cx)),
        )
        .icon_size(16.0)
        .frame(28.0, 26.0, 6.0)
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let buttons = PanelId::ALL.map(|id| self.render_panel_button(id, cx));

        div()
            .h(px(TOOLBAR_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .pl(px(TRAFFIC_LIGHTS_INSET))
            .pr_3()
            .bg(theme.toolbar_bg())
            .child(div().flex().items_center().gap_0p5().children(buttons))
    }

    fn render_divider(&self, divider: Divider, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let accent = theme.accent;
        let (id, group) = match divider {
            Divider::Left => ("divider-left", "divider-left-group"),
            Divider::Right => ("divider-right", "divider-right-group"),
        };
        let active = self.workspace.is_dragging_divider(divider);
        let line_color = if active { accent } else { theme.panel_bg() };
        let line_width = if active { px(1.5) } else { px(0.) };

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
                    .body(agent_panel.clone())
                    .with_back(agent.is_in_session());
                if let Some(title) = agent.active_agent_title(cx) {
                    panel = panel.title(title);
                }
                if let Some(selector) = agent.render_header_selector(self.theme.accent.into(), cx) {
                    panel = panel.header_extra(selector);
                }
            } else if state.content == Some(PanelContent::Editor)
                && let Some(editor_panel) = &self.editor_panels[id.index()]
            {
                panel = panel
                    .title("Uncommitted")
                    .hide_icon(true)
                    .header_extra(self.render_editor_header_extra(id, editor_panel, cx))
                    .body(editor_panel.clone());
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
            }
            row = row.child(panel);
            if position + 1 < visible.len() {
                row = row.child(self.render_divider(Divider::after(id, center_visible), cx));
            }
        }
        row
    }

    fn render_editor_header_extra(
        &self,
        panel_id: PanelId,
        editor_panel: &Entity<MultiBufferView>,
        cx: &App,
    ) -> impl IntoElement {
        let theme = self.theme;
        let all_collapsed = editor_panel.read(cx).are_all_collapsed();
        let collapse_btn_color = if all_collapsed {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let file_count = self.git_files.len();
        let changes_label = if file_count == 1 {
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
                    .gap_2()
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
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(total_additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(gpui::rgb(0x99ffe4))
                                            .child(format!("+{total_additions}")),
                                    )
                                })
                                .when(total_deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(gpui::rgb(0xff8080))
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
        let file_count = self.git_files.len();
        let (total_additions, total_deletions) = self
            .git_files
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
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(total_additions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(gpui::rgb(0x99ffe4))
                                            .child(format!("+{total_additions}")),
                                    )
                                })
                                .when(total_deletions > 0, |stats| {
                                    stats.child(
                                        div()
                                            .text_color(gpui::rgb(0xff8080))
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

        let filtered_files: Vec<(usize, GitChangedFile)> = self
            .git_files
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
                                theme.gutter_foreground,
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
                .on_scroll(cx.listener(|this, _, _, cx| this.flash_changes_scrollbar(cx)))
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
                                    let badge_color: gpui::Rgba = match file.status {
                                        GitChangeStatus::Added => gpui::rgb(0x99ffe4),
                                        GitChangeStatus::Deleted => gpui::rgb(0xff8080),
                                        GitChangeStatus::Modified | GitChangeStatus::Renamed => {
                                            gpui::rgb(0xffc799)
                                        }
                                    };
                                    let (dir_name, file_name) = match file.path.rsplit_once('/') {
                                        Some((dir, name)) if !dir.is_empty() => {
                                            (Some(dir.to_string()), name.to_string())
                                        }
                                        _ => (None, file.path.clone()),
                                    };
                                    let additions = file.additions;
                                    let deletions = file.deletions;
                                    let app_handle = app_entity.clone();

                                    div()
                                        .w_full()
                                        .px(px(4.0))
                                        .py(px(0.5))
                                        .child(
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
                                                        .gap_2()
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
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .when(additions > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .text_color(gpui::rgb(0x99ffe4))
                                                                    .child(format!("+{additions}")),
                                                            )
                                                        })
                                                        .when(deletions > 0, |el| {
                                                            el.child(
                                                                div()
                                                                    .text_color(gpui::rgb(0xff8080))
                                                                    .child(format!("-{deletions}")),
                                                            )
                                                        }),
                                                )
                                                .on_click(move |_, _, cx| {
                                                    app_handle.update(cx, |this, cx| {
                                                        this.workspace
                                                            .select_item(panel_id, orig_idx);
                                                        if let Some(f) =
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
                    el.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), window, _| {
                                let base = &scroll_for_canvas.0.borrow().base_handle;
                                let max_f = f32::from(base.max_offset().y);
                                let vp_f = f32::from(bounds.size.height);
                                if max_f <= 0.5 || vp_f <= 16.0 {
                                    return;
                                }
                                let cur_f = (-f32::from(base.offset().y)).clamp(0.0, max_f);
                                let track_h = (vp_f - 8.0).max(12.0);
                                let thumb_h =
                                    (track_h * (vp_f / (max_f + vp_f))).clamp(28.0, track_h);
                                let max_travel = (track_h - thumb_h).max(0.0);
                                let top_off = (cur_f / max_f).clamp(0.0, 1.0) * max_travel;
                                let thumb_bounds = Bounds::new(
                                    point(
                                        bounds.right() - px(8.0),
                                        bounds.top() + px(4.0 + top_off),
                                    ),
                                    size(px(6.0), px(thumb_h)),
                                );
                                window.paint_quad(quad(
                                    thumb_bounds,
                                    Corners::all(px(3.0)),
                                    gpui::hsla(0.0, 0.0, 0.75, 0.30),
                                    Edges::default(),
                                    gpui::transparent_black(),
                                    BorderStyle::default(),
                                ));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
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

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .size_full()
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
                let dm = self.display_map.clone();
                let theme = self.multibuffer_theme.clone();
                let entity = cx.new(|_| MultiBufferView::new(dm, theme));
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
                self.editor_panels[id.index()] = Some(entity);
            }
        }

        let layout = self.workspace.layout(viewport_width(window));
        let body = if layout.is_empty() {
            self.render_empty_state(cx).into_any_element()
        } else {
            self.render_panels(&layout, cx).into_any_element()
        };

        div()
            .id("aera-root")
            .relative()
            .track_focus(&self.focus_handle)
            .key_context(KEY_CONTEXT)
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
            .child(self.render_toolbar(cx))
            .child(body)
    }
}
