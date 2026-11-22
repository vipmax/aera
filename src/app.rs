//! The root view: toolbar, panels, dividers and global actions.

use std::rc::Rc;

use aera_agent_chat::{AgentPanel, AgentSessionStore};
use gpui::{
    App, AppContext as _, Context, CursorStyle, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyBinding, Menu, MenuItem, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Render, Styled, Window, actions, div, px,
};

use crate::content::PanelContent;
use crate::icons::Icon;
use crate::layout::{DIVIDER_WIDTH, Layout, PanelId};
use crate::panel::{EventHandler, PanelEvent, PanelView};
use crate::storage::{Database, default_db_path};
use crate::theme::Theme;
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
        Self {
            focus_handle: cx.focus_handle(),
            workspace: Workspace::load_or_default(),
            theme: Theme::default_theme(),
            agent_store,
            agent_panels: [None, None, None],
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
            PanelEvent::SelectItem { panel, index } => self.workspace.select_item(panel, index),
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
            }
            row = row.child(panel);
            if position + 1 < visible.len() {
                row = row.child(self.render_divider(Divider::after(id, center_visible), cx));
            }
        }
        row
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
            if self.workspace.panel(id).content == Some(PanelContent::Agent)
                && self.agent_panels[id.index()].is_none()
            {
                let store = self.agent_store.clone();
                let entity = cx.new(|cx| AgentPanel::new(store, cx));
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
                self.agent_panels[id.index()] = Some(entity);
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
