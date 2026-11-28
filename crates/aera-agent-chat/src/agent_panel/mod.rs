//! Shared agent session store and per-panel [`AgentPanel`] view.
//!
//! Multiple [`AgentPanel`] instances (for example, in different workspace slots)
//! can share one [`AgentSessionStore`], so each panel can independently view the
//! picker or a different running chat session side-by-side.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, AppContext as _, BorderStyle, Bounds, Context, Corners, CursorStyle,
    Edges, Entity, Focusable as _, FontWeight, Hsla, Image, ImageFormat, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, PathBuilder, Pixels,
    Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Subscription,
    WeakEntity, Window, canvas, div, font, img, prelude::*, px, quad, size, svg,
};

use crate::acp_registry::InstalledAgent;
use crate::aura::render_agent_aura;
use crate::chat_view::ConfigMenuOpened;
use crate::text_input::{PromptInput, SubmitPrompt};
use crate::theme::{CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, ChatTheme};

const AGENT_AVATAR_PNG: &[u8] = include_bytes!("../../assets/avatar_agent.png");
pub(super) const SEARCH_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L13.5 13.5"/></svg>"##;
pub(super) const REFRESH_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.65"/><path d="M13.5 2.5v2.75h-2.75"/></svg>"##;
const PERSON_CIRCLE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.25"/><circle cx="8" cy="6.2" r="2"/><path d="M4.5 12.6a4.2 4.2 0 0 1 7 0"/></svg>"##;
const PLUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M8 3.25V12.75"/><path d="M3.25 8H12.75"/></svg>"##;
const ARROW_UP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M8 12.2V3.8"/><path d="M4.3 7.5L8 3.8L11.7 7.5"/></svg>"##;
const GIT_BRANCH_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M8 13.5V8.5L4 4.5"/><path d="M4 7.5V4.5H7"/><path d="M9.7 6.8L12 4.5"/><path d="M9 4.5H12V7.5"/></svg>"##;
const CLOSE_SVG: &[u8] = include_bytes!("../../../../assets/icons/close.svg");
const TRASH_SVG: &[u8] = br##"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.75 4.25h10.5"/><path d="M6 4.25V2.75a.75.75 0 0 1 .75-.75h2.5a.75.75 0 0 1 .75.75v1.5"/><path d="M4.25 4.25l.6 8.25a1 1 0 0 0 1 .92h4.3a1 1 0 0 0 1-.92l.6-8.25"/><path d="M6.75 7v3.75M9.25 7v3.75"/></svg>"##;

pub(super) struct HeaderTooltip {
    text: SharedString,
}

impl HeaderTooltip {
    #[allow(clippy::new_ret_no_self)]
    fn new(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
        let text = text.into();
        cx.new(|_| Self { text }).into()
    }
}

impl Render for HeaderTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ChatTheme::global(cx);
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(5.))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.text)
            .child(self.text.clone())
    }
}

mod menus;
mod registry;
mod store;

pub use store::*;

#[derive(Clone, Copy)]
pub(super) enum SessionListKind {
    Empty,
    Popover,
}

impl SessionListKind {
    const fn row_prefix(self) -> &'static str {
        match self {
            Self::Empty => "running-agent-session",
            Self::Popover => "popover-agent-session",
        }
    }

    const fn scroll_id(self) -> &'static str {
        match self {
            Self::Empty => "running-agent-session-scroll",
            Self::Popover => "popover-agent-session-scroll",
        }
    }

    const fn max_height(self) -> f32 {
        match self {
            Self::Empty => 360.0,
            Self::Popover => 340.0,
        }
    }
}

pub(super) struct SessionContextMenu {
    session_id: usize,
    short_id: SharedString,
    position: Point<Pixels>,
}

pub(super) struct AutoHideScrollbar {
    handle: ScrollHandle,
    visible: bool,
    seq: u64,
}

impl AutoHideScrollbar {
    fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            visible: false,
            seq: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EmptyTab {
    Agents,
    Sessions,
    Registry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ArmedSessionAction {
    CloseRunning(usize),
    DeleteSaved(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ProfileMenuMode {
    List,
    NewProfile,
    RenameProfile { target_id: String },
}

#[derive(Clone, Debug)]
pub(super) struct ProfileMenuState {
    root_id: String,
    anchor: Point<Pixels>,
    mode: ProfileMenuMode,
}

#[derive(Clone, Debug)]
struct CachedSessionsSearch {
    query: String,
    show_all: bool,
    saved_len: usize,
    top_id: Option<String>,
    top_updated: i64,
    snippets: HashMap<String, String>,
}

/// Per-panel view that switches between the "Choose an Agent" picker and
/// whichever [`AgentSession`] is open in this panel.
pub struct AgentPanel {
    pub(super) store: Entity<AgentSessionStore>,
    self_handle: WeakEntity<Self>,
    pub(super) active_session: Option<usize>,
    pub(super) last_selected: Option<usize>,
    pub(super) context_menu: Option<SessionContextMenu>,
    pub(super) sessions_popover: Option<Point<Pixels>>,
    pub(super) popover_scroll: AutoHideScrollbar,
    empty_scroll: AutoHideScrollbar,
    empty_picker_scroll: ScrollHandle,
    saved_scroll: AutoHideScrollbar,
    pub(super) registry_scroll: AutoHideScrollbar,
    pub(super) empty_tab: EmptyTab,
    pub(super) registry_search_open: bool,
    pub(super) registry_installed_only: bool,
    pub(super) registry_search: Entity<PromptInput>,
    sessions_search_open: bool,
    sessions_search: Entity<PromptInput>,
    sessions_search_cache: RefCell<Option<CachedSessionsSearch>>,
    armed_session_action: Option<ArmedSessionAction>,
    pub(super) profile_menu: Option<ProfileMenuState>,
    pub(super) profile_name_input: Entity<PromptInput>,
    pub(super) work_in_menu: Option<Point<Pixels>>,
    pub(super) work_in_filter: Entity<PromptInput>,
    pub(super) work_in_scroll: AutoHideScrollbar,
    selector_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) agent_avatar: Arc<Image>,
    _search_sub: Subscription,
    _sessions_search_sub: Subscription,
    _profile_sub: Subscription,
    _work_in_sub: Subscription,
    _store_sub: Subscription,
    _store_menu_sub: Subscription,
}

impl std::fmt::Debug for AgentPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentPanel")
            .field("active_session", &self.active_session)
            .field("last_selected", &self.last_selected)
            .finish_non_exhaustive()
    }
}

impl AgentPanel {
    /// Creates a panel backed by a shared [`AgentSessionStore`].
    pub fn new(store: Entity<AgentSessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&store, |this, store, cx| {
            let store_ref = store.read(cx);
            if let Some(id) = this.active_session
                && store_ref.get(id).is_none()
            {
                this.active_session = None;
            }
            if let Some(id) = this.last_selected
                && store_ref.get(id).is_none()
            {
                this.last_selected = store_ref.sessions().last().map(|s| s.id);
            }
            if let Some(menu) = &this.context_menu
                && store_ref.get(menu.session_id).is_none()
            {
                this.context_menu = None;
            }
            match &this.armed_session_action {
                Some(ArmedSessionAction::CloseRunning(id)) if store_ref.get(*id).is_none() => {
                    this.armed_session_action = None;
                }
                Some(ArmedSessionAction::DeleteSaved(pid))
                    if !store_ref.saved_sessions().iter().any(|s| &s.id == pid) =>
                {
                    this.armed_session_action = None;
                }
                _ => {}
            }
            cx.notify();
        });

        let store_menu_sub = cx.subscribe(&store, |this, _, _: &ConfigMenuOpened, cx| {
            this.close_sessions_popover(cx);
        });

        let registry_search = cx.new(|cx| PromptInput::new("Search ACP agents…", cx));
        let search_sub = cx.observe(&registry_search, |_, _, cx| cx.notify());

        let sessions_search = cx.new(|cx| PromptInput::new("Search sessions…", cx));
        let sessions_search_sub = cx.observe(&sessions_search, |_, _, cx| cx.notify());

        let profile_name_input = cx.new(|cx| PromptInput::new("Profile name (e.g. Work)…", cx));
        let profile_sub = cx.subscribe(&profile_name_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_new_profile(cx);
        });

        let work_in_filter = cx.new(|cx| PromptInput::new("Filter worktrees…", cx));
        let work_in_sub = cx.observe(&work_in_filter, |_, _, cx| cx.notify());

        Self {
            store,
            self_handle: cx.weak_entity(),
            active_session: None,
            last_selected: None,
            context_menu: None,
            sessions_popover: None,
            popover_scroll: AutoHideScrollbar::new(),
            empty_scroll: AutoHideScrollbar::new(),
            empty_picker_scroll: ScrollHandle::new(),
            saved_scroll: AutoHideScrollbar::new(),
            registry_scroll: AutoHideScrollbar::new(),
            empty_tab: EmptyTab::Agents,
            registry_search_open: false,
            registry_installed_only: false,
            registry_search,
            sessions_search_open: false,
            sessions_search,
            sessions_search_cache: RefCell::new(None),
            armed_session_action: None,
            profile_menu: None,
            profile_name_input,
            work_in_menu: None,
            work_in_filter,
            work_in_scroll: AutoHideScrollbar::new(),
            selector_bounds: Rc::new(Cell::new(Bounds::default())),
            agent_avatar: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                AGENT_AVATAR_PNG.to_vec(),
            )),
            _search_sub: search_sub,
            _sessions_search_sub: sessions_search_sub,
            _profile_sub: profile_sub,
            _work_in_sub: work_in_sub,
            _store_sub: sub,
            _store_menu_sub: store_menu_sub,
        }
    }

    /// Convenience constructor for embedders that only need a single panel.
    pub fn standalone(cx: &mut Context<Self>) -> Self {
        let store = cx.new(AgentSessionStore::new);
        Self::new(store, cx)
    }

    /// `true` when viewing a specific agent's chat session rather than the picker.
    pub fn is_in_session(&self) -> bool {
        self.active_session.is_some()
    }

    /// Id of the session currently open in this panel, if any.
    pub fn active_session_id(&self) -> Option<usize> {
        self.active_session
    }

    /// Active [`ChatView`] open in this panel, if any.
    pub fn active_chat_view(&self, cx: &App) -> Option<Entity<crate::ChatView>> {
        let id = self.active_session?;
        self.store
            .read(cx)
            .get(id)
            .map(|session| session.chat.clone())
    }

    /// Name of the active session's agent, if a session is currently open.
    pub fn active_agent_title(&self, cx: &App) -> Option<SharedString> {
        let id = self.active_session?;
        self.store
            .read(cx)
            .get(id)
            .map(|session| session.agent_name.clone())
    }

    /// Renders the compact model/config selector, context ring, stop/send, and `+` button
    /// for the panel header.
    pub fn render_header_selector(
        &self,
        accent: Hsla,
        icon_color: Hsla,
        cx: &App,
    ) -> Option<AnyElement> {
        let id = self.active_session?;
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let session = store.get(id)?;
        let chat = session.chat.clone();
        let chat_ref = chat.read(cx);
        let has_config_options = !chat_ref.model.config_options.is_empty();
        let label = chat_ref.model.selected_model_label().to_string();
        let is_streaming = chat_ref.model.is_streaming;
        let can_send = chat_ref.can_send(cx);
        let context_usage = chat_ref.model.context_usage;
        let context_pct = context_usage.map_or(0, |u| u.percentage());
        let context_tooltip: SharedString = context_usage
            .map_or_else(|| "Context usage: 0%".to_string(), |u| u.tooltip_text())
            .into();

        let bounds_for_canvas = Rc::clone(&self.selector_bounds);
        let bounds_for_click = Rc::clone(&self.selector_bounds);
        let chat_for_menu = chat.clone();
        let chat_for_action = chat.clone();
        let panel_for_new = self.self_handle.clone();

        let model_selector = if chat_ref.is_connecting && !has_config_options {
            let dots = match chat_ref.connecting_tick % 4 {
                0 => "",
                1 => ".",
                2 => "..",
                _ => "...",
            };
            Some(
                div()
                    .id(("header-model-loading", id))
                    .w(px(80.))
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.muted)
                    .child(format!("Loading{dots}"))
                    .into_any_element(),
            )
        } else {
            has_config_options.then(|| {
                div()
                    .id(("header-model-selector", id))
                    .relative()
                    .h(px(22.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.fg)
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_for_canvas.set(bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(div().truncate().child(label))
                    .child(
                        svg()
                            .data(CHEVRON_DOWN_SVG)
                            .size(px(11.))
                            .flex_shrink_0()
                            .text_color(icon_color),
                    )
                    .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let b = bounds_for_click.get();
                        let anchor = if b.size.width > px(0.) {
                            Point::new(b.origin.x, b.bottom() + px(4.))
                        } else {
                            Point::new(ev.position.x, ev.position.y + px(12.))
                        };
                        chat_for_menu.update(cx, |chat, cx| chat.toggle_config_menu(anchor, cx));
                    })
                    .into_any_element()
            })
        };

        let context_ring = div()
            .id(("header-context-ring", id))
            .w(px(24.))
            .h(px(22.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .tooltip(move |_, cx| HeaderTooltip::new(context_tooltip.clone(), cx))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let center = Point::new(
                            bounds.origin.x + bounds.size.width * 0.5,
                            bounds.origin.y + bounds.size.height * 0.5,
                        );
                        let radius = 5.2_f32;

                        let mut track = PathBuilder::stroke(px(1.4));
                        for i in 0..=32 {
                            let angle = (i as f32 / 32.0) * std::f32::consts::TAU;
                            let pt = Point::new(
                                center.x + px(radius * angle.cos()),
                                center.y + px(radius * angle.sin()),
                            );
                            if i == 0 {
                                track.move_to(pt);
                            } else {
                                track.line_to(pt);
                            }
                        }
                        if let Ok(path) = track.build() {
                            window.paint_path(path, icon_color.opacity(0.35));
                        }

                        if context_pct > 0 {
                            let fraction = (f32::from(context_pct) / 100.0).clamp(0.0, 1.0);
                            let steps = ((fraction * 32.0).ceil() as usize).max(2);
                            let total_angle = fraction * std::f32::consts::TAU;
                            let start_angle = -std::f32::consts::FRAC_PI_2;

                            let mut arc = PathBuilder::stroke(px(1.4));
                            for i in 0..=steps {
                                let angle = start_angle + (i as f32 / steps as f32) * total_angle;
                                let pt = Point::new(
                                    center.x + px(radius * angle.cos()),
                                    center.y + px(radius * angle.sin()),
                                );
                                if i == 0 {
                                    arc.move_to(pt);
                                } else {
                                    arc.line_to(pt);
                                }
                            }
                            if let Ok(path) = arc.build() {
                                window.paint_path(path, icon_color);
                            }
                        }
                    },
                )
                .w(px(13.))
                .h(px(13.)),
            );

        let send_or_stop = if is_streaming {
            div()
                .id(("header-stop-btn", id))
                .w(px(24.))
                .h(px(22.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover_bg))
                .tooltip(|_, cx| HeaderTooltip::new("Stop Generation", cx))
                .child(
                    div()
                        .w(px(10.))
                        .h(px(10.))
                        .rounded(px(2.5))
                        .bg(theme.danger.opacity(0.9)),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    chat_for_action.update(cx, |chat, cx| chat.cancel_turn(cx));
                })
        } else {
            let circle_bg = if can_send {
                accent
            } else {
                theme.muted.opacity(0.28)
            };
            let arrow_color = if can_send { theme.accent_fg } else { theme.dim };
            let arrow_opacity = if can_send { 1.0 } else { 0.45 };
            div()
                .id(("header-send-btn", id))
                .w(px(24.))
                .h(px(22.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .when(can_send, |d| {
                    d.cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(hover_bg))
                })
                .tooltip(|_, cx| HeaderTooltip::new("Send Message (Enter)", cx))
                .child(
                    div()
                        .w(px(15.))
                        .h(px(15.))
                        .rounded_full()
                        .bg(circle_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(ARROW_UP_SVG)
                                .size(px(10.))
                                .flex_shrink_0()
                                .text_color(arrow_color)
                                .opacity(arrow_opacity),
                        ),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    if can_send {
                        chat_for_action.update(cx, |chat, cx| chat.submit_input(cx));
                    }
                })
        };

        let new_session_btn = div()
            .id(("header-new-session-btn", id))
            .w(px(24.))
            .h(px(22.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .hover(move |s| s.bg(hover_bg))
            .tooltip(|_, cx| HeaderTooltip::new("New Agent Session", cx))
            .child(
                svg()
                    .data(PLUS_SVG)
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                if let Some(panel) = panel_for_new.upgrade() {
                    panel.update(cx, |panel, cx| {
                        panel.start_new_session_like(id, window, cx);
                    });
                }
            });

        Some(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .when_some(model_selector, |d, el| d.child(el))
                .child(context_ring)
                .child(send_or_stop)
                .child(new_session_btn)
                .into_any_element(),
        )
    }

    /// Starts a new session using the same agent (or Mock Agent) as `id` and opens it here.
    pub fn start_new_session_like(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = self
            .store
            .read(cx)
            .get(id)
            .and_then(|session| session.agent.clone());
        match agent {
            Some(installed) => self.launch_acp_agent(&installed, window, cx),
            None => self.launch_mock_agent(window, cx),
        }
    }

    /// Returns from the active chat session back to the empty agent panel.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        self.armed_session_action = None;
        if self.active_session.take().is_some() {
            cx.notify();
        }
    }

    /// Toggles the quick-switch sessions popover anchored at `anchor`.
    pub fn toggle_sessions_popover(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if self.sessions_popover.is_some() {
            self.sessions_popover = None;
        } else {
            if let Some(id) = self.active_session
                && let Some(session) = self.store.read(cx).get(id)
            {
                let chat = session.chat.clone();
                chat.update(cx, |chat, cx| chat.close_config_menu(cx));
            }
            self.sessions_popover = Some(anchor);
        }
        cx.notify();
    }

    pub fn close_sessions_popover(&mut self, cx: &mut Context<Self>) {
        if self.sessions_popover.take().is_some() {
            cx.notify();
        }
    }

    /// Starts a new Mock Agent session in the shared store and opens it here.
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        let id = self
            .store
            .update(cx, |store, cx| store.launch_mock_agent(window, cx));
        if let Some(session) = self.store.read(cx).get(id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
        }
        self.active_session = Some(id);
        self.last_selected = Some(id);
        cx.notify();
    }

    /// Starts a new real ACP agent session in the shared store and opens it here.
    pub fn launch_acp_agent(
        &mut self,
        agent: &InstalledAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sessions_popover = None;
        self.work_in_menu = None;
        let id = self.store.update(cx, |store, cx| {
            let cwd = store.resolve_launch_cwd(cx);
            store.launch_acp_agent(agent, cwd, window, cx)
        });
        if let Some(session) = self.store.read(cx).get(id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
        }
        self.active_session = Some(id);
        self.last_selected = Some(id);
        cx.notify();
    }

    pub fn open_profile_menu(
        &mut self,
        root_id: String,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self
            .profile_menu
            .as_ref()
            .is_some_and(|m| m.root_id == root_id)
        {
            self.profile_menu = None;
        } else {
            self.profile_menu = Some(ProfileMenuState {
                root_id,
                anchor,
                mode: ProfileMenuMode::List,
            });
        }
        cx.notify();
    }

    pub fn close_profile_menu(&mut self, cx: &mut Context<Self>) {
        if self.profile_menu.take().is_some() {
            self.profile_name_input
                .update(cx, |input, cx| input.set_value("", cx));
            cx.notify();
        }
    }

    pub fn enter_new_profile_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.profile_menu {
            menu.mode = ProfileMenuMode::NewProfile;
            self.profile_name_input
                .update(cx, |input, cx| input.set_value("", cx));
            let focus = self.profile_name_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub fn enter_rename_profile_mode(
        &mut self,
        target_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = &mut self.profile_menu {
            menu.mode = ProfileMenuMode::RenameProfile { target_id };
            self.profile_name_input
                .update(cx, |input, cx| input.set_value(&current_name, cx));
            let focus = self.profile_name_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub fn submit_new_profile(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.profile_menu.take() else {
            return;
        };
        let profile_name = self.profile_name_input.read(cx).value().trim().to_string();
        self.profile_name_input
            .update(cx, |input, cx| input.set_value("", cx));
        if profile_name.is_empty() {
            cx.notify();
            return;
        }
        match menu.mode {
            ProfileMenuMode::NewProfile => {
                let base = self
                    .store
                    .read(cx)
                    .agent_groups()
                    .into_iter()
                    .find(|g| g.root_id == menu.root_id)
                    .map(|g| g.base);
                if let Some(base_agent) = base {
                    self.store.update(cx, |store, cx| {
                        let _ = store.create_profile(&base_agent, &profile_name, cx);
                    });
                }
            }
            ProfileMenuMode::RenameProfile { target_id } => {
                self.store.update(cx, |store, cx| {
                    store.rename_profile(&target_id, &profile_name, cx);
                });
            }
            ProfileMenuMode::List => {}
        }
        cx.notify();
    }

    /// Opens an existing running session in this panel.
    pub fn open_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        if let Some(session) = self.store.read(cx).get(id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
            self.active_session = Some(id);
            self.last_selected = Some(id);
            cx.notify();
        }
    }

    /// Closes a running session in the shared store.
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        self.context_menu = None;
        if self.armed_session_action == Some(ArmedSessionAction::CloseRunning(id)) {
            self.armed_session_action = None;
        }
        self.store
            .update(cx, |store, cx| store.close_session(id, cx));
    }

    fn clear_armed_session_action(&mut self, cx: &mut Context<Self>) {
        if self.armed_session_action.take().is_some() {
            cx.notify();
        }
    }

    fn handle_close_running_session_click(&mut self, running_id: usize, cx: &mut Context<Self>) {
        if self.armed_session_action == Some(ArmedSessionAction::CloseRunning(running_id)) {
            self.armed_session_action = None;
            self.close_session(running_id, cx);
        } else {
            self.armed_session_action = Some(ArmedSessionAction::CloseRunning(running_id));
            cx.notify();
        }
    }

    fn handle_delete_saved_session_click(&mut self, persistent_id: &str, cx: &mut Context<Self>) {
        if matches!(
            &self.armed_session_action,
            Some(ArmedSessionAction::DeleteSaved(id)) if id == persistent_id
        ) {
            self.armed_session_action = None;
            self.store.update(cx, |store, cx| {
                store.delete_saved_session(persistent_id, cx);
            });
        } else {
            self.armed_session_action =
                Some(ArmedSessionAction::DeleteSaved(persistent_id.to_string()));
            cx.notify();
        }
    }

    fn open_context_menu(
        &mut self,
        session_id: usize,
        short_id: SharedString,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(SessionContextMenu {
            session_id,
            short_id,
            position,
        });
        cx.notify();
    }

    pub(super) fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn scrollbar_mut(&mut self, kind: SessionListKind) -> &mut AutoHideScrollbar {
        match kind {
            SessionListKind::Empty => &mut self.empty_scroll,
            SessionListKind::Popover => &mut self.popover_scroll,
        }
    }

    fn flash_saved_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.flash_auto_scrollbar(|this| &mut this.saved_scroll, cx);
    }

    pub(super) fn flash_registry_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.flash_auto_scrollbar(|this| &mut this.registry_scroll, cx);
    }

    fn flash_auto_scrollbar(
        &mut self,
        get_sb: fn(&mut Self) -> &mut AutoHideScrollbar,
        cx: &mut Context<Self>,
    ) {
        let sb = get_sb(self);
        sb.visible = true;
        sb.seq = sb.seq.wrapping_add(1);
        let seq = sb.seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let sb = get_sb(this);
                if sb.seq == seq {
                    sb.visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn flash_scrollbar(&mut self, kind: SessionListKind, cx: &mut Context<Self>) {
        let sb = self.scrollbar_mut(kind);
        sb.visible = true;
        sb.seq = sb.seq.wrapping_add(1);
        let seq = sb.seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let sb = this.scrollbar_mut(kind);
                if sb.seq == seq {
                    sb.visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_avatar_with_status(
        avatar: Arc<Image>,
        session_id: usize,
        aura_prefix: &str,
        avatar_size: f32,
        dot_border: Hsla,
        active: bool,
        theme: &ChatTheme,
    ) -> impl IntoElement {
        let dot_color = if active { theme.accent } else { theme.success };
        let dot_size = if avatar_size >= 44.0 { 12.0 } else { 9.5 };
        div()
            .relative()
            .w(px(avatar_size))
            .h(px(avatar_size))
            .flex_shrink_0()
            .when(active, |d| {
                d.child(render_agent_aura(
                    format!("{aura_prefix}-{session_id}"),
                    avatar_size,
                    theme,
                ))
            })
            .child(
                div()
                    .w(px(avatar_size))
                    .h(px(avatar_size))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(theme.surface)
                    .child(
                        img(avatar)
                            .w(px(avatar_size))
                            .h(px(avatar_size))
                            .rounded_full(),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .w(px(dot_size))
                    .h(px(dot_size))
                    .rounded_full()
                    .bg(dot_color)
                    .border_2()
                    .border_color(dot_border),
            )
    }

    pub(super) fn render_sessions_box(
        &self,
        kind: SessionListKind,
        highlight_id: Option<usize>,
        scrollbar: &AutoHideScrollbar,
        border_color: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let row_prefix = kind.row_prefix();
        let rows: Vec<_> = store
            .sessions_by_recent()
            .into_iter()
            .map(|session| {
                let id = session.id;
                let selected = highlight_id == Some(id);
                let row_bg = if selected {
                    theme.active_row_bg
                } else {
                    theme.surface
                };
                let title = session.title(cx);
                let (msgs, tools) = session.msg_and_tool_counts(cx);
                let streaming = session.is_streaming(cx);
                let connecting_tick = session.connecting_tick(cx);
                let is_connecting = connecting_tick.is_some();
                let short_id = session.display_short_id(cx);
                let short_id_for_menu = short_id.clone();
                let avatar = session.chat.read(cx).agent_avatar.clone();
                let agent_name = session.agent_name.clone();
                let profile = session.profile.clone();
                let location_label = store.session_location_label(session);

                div()
                    .id((row_prefix, id))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session(id, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_context_menu(id, short_id_for_menu.clone(), ev.position, cx);
                        }),
                    )
                    .child(Self::render_avatar_with_status(
                        avatar,
                        id,
                        "session-aura",
                        48.0,
                        row_bg,
                        streaming || is_connecting,
                        &theme,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(11.))
                                    .child(div().text_color(theme.muted).child(agent_name))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.accent)
                                            .child(profile),
                                    )
                                    .when_some(location_label, |d, loc| {
                                        if let Some(branch) = loc.strip_prefix("⎇ ") {
                                            d.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .text_color(theme.dim)
                                                    .child(
                                                        svg()
                                                            .data(GIT_BRANCH_SVG)
                                                            .size(px(11.))
                                                            .flex_shrink_0()
                                                            .text_color(theme.dim),
                                                    )
                                                    .child(
                                                        div().truncate().child(branch.to_string()),
                                                    ),
                                            )
                                        } else {
                                            d.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_color(theme.dim)
                                                    .truncate()
                                                    .child(loc),
                                            )
                                        }
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(10.5))
                                    .text_color(theme.dim)
                                    .child(div().font(font("Menlo")).child(short_id))
                                    .child(format!("{msgs} msgs {tools} tools"))
                                    .when_some(connecting_tick, |d, tick| {
                                        let label = match tick % 3 {
                                            0 => "Connecting.",
                                            1 => "Connecting..",
                                            _ => "Connecting...",
                                        };
                                        d.child(div().text_color(theme.accent).child(label))
                                    })
                                    .when(connecting_tick.is_none() && streaming, |d| {
                                        d.child(div().text_color(theme.accent).child("Working…"))
                                    }),
                            ),
                    )
            })
            .collect();

        let scroll_for_canvas = scrollbar.handle.clone();
        let show_scrollbar = scrollbar.visible;
        div()
            .relative()
            .w_full()
            .p(px(4.))
            .rounded(px(12.))
            .bg(theme.surface)
            .border_1()
            .border_color(border_color)
            .child(
                div()
                    .id(kind.scroll_id())
                    .w_full()
                    .max_h(px(kind.max_height()))
                    .overflow_y_scroll()
                    .track_scroll(&scrollbar.handle)
                    .on_scroll(cx.listener(move |this, _, _, cx| this.flash_scrollbar(kind, cx)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows),
            )
            .when(show_scrollbar, |el| {
                el.child(render_scrollbar_overlay(scroll_for_canvas, theme.scrollbar))
            })
    }

    fn render_running_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let count = store.sessions().len();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.dim)
                    .child(format!("RUNNING ({count})")),
            )
            .child(self.render_sessions_box(
                SessionListKind::Empty,
                self.last_selected,
                &self.empty_scroll,
                theme.border,
                cx,
            ))
    }

    fn render_agent_card(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.store.read(cx).theme().clone();
        div()
            .id(id)
            .w_full()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(theme.surface)
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(px(12.))
            .on_click(cx.listener(|this, _, window, cx| {
                this.launch_mock_agent(window, cx);
            }))
            .child(
                div()
                    .w(px(46.))
                    .h(px(46.))
                    .rounded_full()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .bg(theme.control)
                    .child(
                        img(self.agent_avatar.clone())
                            .w(px(46.))
                            .h(px(46.))
                            .rounded_full(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .text_center()
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .text_center()
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .w(px(46.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(2.))
                    .child(
                        svg()
                            .data(CHEVRON_RIGHT_SVG)
                            .size(px(13.))
                            .flex_shrink_0()
                            .text_color(theme.dim),
                    ),
            )
    }
}

impl AgentPanel {
    fn render_agent_group_card(
        &self,
        ix: usize,
        group: AgentGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = SharedString::from(group.base.name.clone());
        let profile_label = SharedString::from(group.selected.profile_display_name());
        let root_id_for_pill = group.root_id.clone();
        let selected_for_launch = group.selected.clone();
        let pill_bounds = Rc::new(Cell::new(Bounds::default()));
        let pill_bounds_canvas = Rc::clone(&pill_bounds);
        let pill_bounds_click = Rc::clone(&pill_bounds);
        let work_bounds = Rc::new(Cell::new(Bounds::default()));
        let work_bounds_canvas = Rc::clone(&work_bounds);
        let work_bounds_click = Rc::clone(&work_bounds);
        let store_ref = self.store.read(cx);
        let theme = store_ref.theme().clone();
        let hover_strong = theme.hover_strong;
        let fg_color = theme.fg;
        let has_worktrees = !store_ref.worktrees().is_empty();
        let is_new_worktree = matches!(store_ref.work_in_target(), Some(WorkInTarget::NewWorktree));
        let work_in_label = SharedString::from(format!("Work in: {}", store_ref.work_in_label()));

        div()
            .id(("installed-agent-card", ix))
            .w_full()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(theme.surface)
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(px(12.))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.launch_acp_agent(&selected_for_launch, window, cx);
            }))
            .child(
                div()
                    .w(px(46.))
                    .h(px(46.))
                    .rounded_full()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .bg(theme.control)
                    .child(
                        img(self.agent_avatar.clone())
                            .w(px(46.))
                            .h(px(46.))
                            .rounded_full(),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .text_center()
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_center()
                            .gap_x(px(4.))
                            .gap_y(px(2.))
                            .child(
                                div()
                                    .id(("agent-profile-pill", ix))
                                    .relative()
                                    .px(px(6.))
                                    .py(px(2.5))
                                    .rounded(px(6.))
                                    .hover(move |s| s.bg(hover_strong).text_color(fg_color))
                                    .cursor(CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted)
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                pill_bounds_canvas.set(bounds);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui::ClickEvent, _, cx| {
                                            cx.stop_propagation();
                                            let b = pill_bounds_click.get();
                                            let anchor = if b.size.width > px(0.) {
                                                Point::new(b.origin.x, b.bottom() + px(4.))
                                            } else {
                                                Point::new(
                                                    ev.position().x,
                                                    ev.position().y + px(10.),
                                                )
                                            };
                                            this.open_profile_menu(
                                                root_id_for_pill.clone(),
                                                anchor,
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(
                                        svg()
                                            .data(PERSON_CIRCLE_SVG)
                                            .size(px(12.))
                                            .flex_shrink_0()
                                            .text_color(theme.muted),
                                    )
                                    .child(profile_label)
                                    .child(
                                        svg()
                                            .data(CHEVRON_DOWN_SVG)
                                            .size(px(10.))
                                            .flex_shrink_0()
                                            .text_color(theme.muted),
                                    ),
                            )
                            .when(has_worktrees, |row| {
                                let work_in_icon_color = if is_new_worktree {
                                    theme.accent
                                } else {
                                    theme.muted
                                };
                                row.child(
                                    div()
                                        .id(("agent-work-in-pill", ix))
                                        .relative()
                                        .px(px(6.))
                                        .py(px(2.5))
                                        .rounded(px(6.))
                                        .when(is_new_worktree, |d| {
                                            d.bg(theme.accent.opacity(0.12))
                                        })
                                        .hover(move |s| s.bg(hover_strong).text_color(fg_color))
                                        .cursor(CursorStyle::PointingHand)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(work_in_icon_color)
                                        .child(
                                            canvas(
                                                move |bounds, _, _| {
                                                    work_bounds_canvas.set(bounds);
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .inset_0(),
                                        )
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(
                                            move |this, ev: &gpui::ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                let b = work_bounds_click.get();
                                                let anchor = if b.size.width > px(0.) {
                                                    Point::new(b.origin.x, b.bottom() + px(4.))
                                                } else {
                                                    Point::new(
                                                        ev.position().x,
                                                        ev.position().y + px(10.),
                                                    )
                                                };
                                                this.open_work_in_menu(anchor, window, cx);
                                            },
                                        ))
                                        .child(work_in_label)
                                        .child(
                                            svg()
                                                .data(CHEVRON_DOWN_SVG)
                                                .size(px(10.))
                                                .flex_shrink_0()
                                                .text_color(work_in_icon_color),
                                        ),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .w(px(46.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(2.))
                    .child(
                        svg()
                            .data(CHEVRON_RIGHT_SVG)
                            .size(px(13.))
                            .flex_shrink_0()
                            .text_color(theme.dim),
                    ),
            )
    }

    fn toggle_sessions_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_search_open = !self.sessions_search_open;
        if self.sessions_search_open {
            let focus = self.sessions_search.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.sessions_search
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    fn close_sessions_search(&mut self, cx: &mut Context<Self>) {
        if !self.sessions_search_open {
            return;
        }
        self.sessions_search_open = false;
        self.sessions_search
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    fn cached_session_snippets(&self, query: &str, cx: &App) -> HashMap<String, String> {
        let store_ref = self.store.read(cx);
        let show_all = store_ref.show_all_projects_sessions();
        let all_saved = store_ref.saved_sessions();
        let saved_len = all_saved.len();
        let top_id = all_saved.first().map(|s| s.id.clone());
        let top_updated = all_saved.first().map_or(0, |s| s.updated_at);

        if let Some(cached) = self.sessions_search_cache.borrow().as_ref()
            && cached.query == query
            && cached.show_all == show_all
            && cached.saved_len == saved_len
            && cached.top_id == top_id
            && cached.top_updated == top_updated
        {
            return cached.snippets.clone();
        }

        let snippets = store_ref.search_saved_session_snippets(query);
        *self.sessions_search_cache.borrow_mut() = Some(CachedSessionsSearch {
            query: query.to_string(),
            show_all,
            saved_len,
            top_id,
            top_updated,
            snippets: snippets.clone(),
        });
        snippets
    }

    fn render_saved_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = if self.sessions_search_open {
            self.sessions_search.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        };
        let snippet_matches = (!query.is_empty()).then(|| self.cached_session_snippets(&query, cx));
        let store_ref = self.store.read(cx);
        let theme = store_ref.theme().clone();
        let hover_bg = theme.hover;
        let hover_strong = theme.hover_strong;
        let danger_bg = theme.danger.opacity(0.18);
        let danger_hover_bg = theme.danger.opacity(0.28);
        let all_saved = store_ref.saved_sessions();
        let total_saved = all_saved.len();
        let saved: Vec<(SavedAgentSession, Option<String>)> = if query.is_empty() {
            all_saved.iter().cloned().map(|item| (item, None)).collect()
        } else {
            let snippets = snippet_matches.as_ref();
            all_saved
                .iter()
                .filter_map(|item| {
                    let meta_match = item.title.to_lowercase().contains(&query)
                        || item.agent_name.to_lowercase().contains(&query)
                        || item.profile.to_lowercase().contains(&query)
                        || item.id.to_lowercase().contains(&query);
                    let snippet = snippets.and_then(|map| map.get(&item.id).cloned());
                    if meta_match || snippet.is_some() {
                        Some((item.clone(), snippet))
                    } else {
                        None
                    }
                })
                .collect()
        };
        let show_all = store_ref.show_all_projects_sessions();
        let worktrees = store_ref.worktrees().to_vec();
        let active_running_by_persistent: Vec<(String, usize, Arc<Image>, bool, bool)> = store_ref
            .sessions()
            .iter()
            .filter_map(|s| {
                s.persistent_id.clone().map(|pid| {
                    let avatar = s.chat.read(cx).agent_avatar.clone();
                    let streaming = s.is_streaming(cx);
                    let connecting = s.connecting_tick(cx).is_some();
                    (pid, s.id, avatar, streaming, connecting)
                })
            })
            .collect();

        let mut list = div()
            .id("saved-sessions-list")
            .w_full()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.saved_scroll.handle)
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.flash_saved_scrollbar(cx);
            }))
            .flex()
            .flex_col()
            .gap(px(4.));

        let is_empty_saved = saved.is_empty();
        for (ix, (item, snippet)) in saved.into_iter().enumerate() {
            let running_info = active_running_by_persistent
                .iter()
                .find(|(pid, _, _, _, _)| pid == &item.id)
                .map(|(_, sid, avatar, streaming, connecting)| {
                    (*sid, avatar.clone(), *streaming, *connecting)
                });
            let running_session_id = running_info.as_ref().map(|(sid, _, _, _)| *sid);
            let short_id: String = item.id.chars().take(8).collect();
            let mut meta_line = if item.profile.is_empty() || item.profile == "Default" {
                item.agent_name.clone()
            } else {
                format!("{} ({})", item.agent_name, item.profile)
            };
            let mut wt_branch_label: Option<String> = None;
            if !item.cwd.is_empty() {
                let wt_branch = worktrees
                    .iter()
                    .find(|w| w.path == std::path::Path::new(&item.cwd) && !w.is_main)
                    .map(|w| w.branch.as_str())
                    .or_else(|| {
                        item.cwd
                            .contains("/worktrees/")
                            .then(|| {
                                std::path::Path::new(&item.cwd)
                                    .file_name()
                                    .and_then(|n| n.to_str())
                            })
                            .flatten()
                    });
                if let Some(branch) = wt_branch {
                    wt_branch_label = Some(branch.to_string());
                } else if show_all {
                    let project = std::path::Path::new(&item.cwd)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&item.cwd);
                    meta_line = format!("{meta_line} · {project}");
                }
            }
            let time_line = format!("{short_id} · {}", format_relative_time(item.updated_at));
            let item_for_click = item.clone();
            let id_for_delete = item.id.clone();
            let is_close_armed = running_session_id.is_some_and(|sid| {
                self.armed_session_action == Some(ArmedSessionAction::CloseRunning(sid))
            });
            let is_delete_armed = matches!(
                &self.armed_session_action,
                Some(ArmedSessionAction::DeleteSaved(pid)) if pid == &item.id
            );

            list = list.child(
                div()
                    .id(("saved-session-row", ix))
                    .group("saved-row")
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.armed_session_action = None;
                        let new_id = this.store.update(cx, |store, cx| {
                            store.restore_saved_session(&item_for_click, window, cx)
                        });
                        this.active_session = Some(new_id);
                        this.last_selected = Some(new_id);
                        cx.notify();
                    }))
                    .when_some(running_info, |d, (sid, avatar, streaming, connecting)| {
                        d.child(Self::render_avatar_with_status(
                            avatar,
                            sid,
                            "saved-session-aura",
                            36.0,
                            theme.bg,
                            streaming || connecting,
                            &theme,
                        ))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .truncate()
                                    .child(item.title),
                            )
                            .when_some(snippet, |d, snip| {
                                d.child(
                                    div()
                                        .w_full()
                                        .text_size(px(11.))
                                        .text_color(theme.accent)
                                        .truncate()
                                        .child(snip),
                                )
                            })
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_size(px(11.))
                                    .text_color(theme.muted)
                                    .child(div().truncate().child(meta_line))
                                    .when_some(wt_branch_label, |d, branch| {
                                        d.child(div().flex_shrink_0().child("·"))
                                            .child(
                                                svg()
                                                    .data(GIT_BRANCH_SVG)
                                                    .size(px(11.))
                                                    .flex_shrink_0()
                                                    .text_color(theme.muted),
                                            )
                                            .child(div().truncate().child(branch))
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(10.5))
                                    .text_color(theme.dim)
                                    .truncate()
                                    .child(time_line),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .when_some(running_session_id, |d, running_id| {
                                d.child(
                                    div()
                                        .id(("close-running-session", ix))
                                        .w(px(20.))
                                        .h(px(20.))
                                        .rounded(px(5.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor(CursorStyle::PointingHand)
                                        .tooltip(move |_, cx| {
                                            HeaderTooltip::new(
                                                if is_close_armed {
                                                    "Click again to close agent"
                                                } else {
                                                    "Close Running Agent"
                                                },
                                                cx,
                                            )
                                        })
                                        .when(!is_close_armed, |b| {
                                            b.opacity(0.0)
                                                .group_hover("saved-row", |s| s.opacity(1.0))
                                                .hover(move |s| s.bg(hover_strong))
                                        })
                                        .when(is_close_armed, |b| {
                                            b.opacity(1.0)
                                                .bg(danger_bg)
                                                .hover(move |s| s.bg(danger_hover_bg))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.handle_close_running_session_click(running_id, cx);
                                        }))
                                        .child(
                                            svg()
                                                .data(CLOSE_SVG)
                                                .size(px(12.))
                                                .flex_shrink_0()
                                                .text_color(if is_close_armed {
                                                    theme.danger
                                                } else {
                                                    theme.muted
                                                }),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .id(("delete-saved-session", ix))
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(5.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .tooltip(move |_, cx| {
                                        HeaderTooltip::new(
                                            if is_delete_armed {
                                                "Click again to delete"
                                            } else {
                                                "Delete Session"
                                            },
                                            cx,
                                        )
                                    })
                                    .when(!is_delete_armed, |b| {
                                        b.opacity(0.0)
                                            .group_hover("saved-row", |s| s.opacity(1.0))
                                            .hover(move |s| s.bg(hover_strong))
                                    })
                                    .when(is_delete_armed, |b| {
                                        b.opacity(1.0)
                                            .bg(danger_bg)
                                            .hover(move |s| s.bg(danger_hover_bg))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.handle_delete_saved_session_click(&id_for_delete, cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(TRASH_SVG)
                                            .size(px(12.))
                                            .flex_shrink_0()
                                            .text_color(if is_delete_armed {
                                                theme.danger
                                            } else {
                                                theme.muted
                                            }),
                                    ),
                            ),
                    ),
            );
        }

        if is_empty_saved {
            let msg = if total_saved == 0 {
                "No saved sessions yet"
            } else {
                "No matching sessions"
            };
            list = list.child(
                div()
                    .px(px(10.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(theme.dim)
                    .child(msg),
            );
        }

        div()
            .w_full()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.clear_armed_session_action(cx)),
            )
            .child(
                div()
                    .w_full()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child("Sessions"),
                            )
                            .when(total_saved > 0, |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(theme.control)
                                        .text_size(px(11.))
                                        .text_color(theme.muted)
                                        .child(total_saved.to_string()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .id("toggle-saved-sessions-scope")
                                    .h(px(22.))
                                    .px(px(7.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .when(show_all, |d| d.bg(theme.control))
                                    .hover(move |s| s.bg(hover_bg))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if show_all {
                                        theme.accent
                                    } else {
                                        theme.dim
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.armed_session_action = None;
                                        this.store.update(cx, |store, cx| {
                                            store.toggle_all_projects_sessions(cx);
                                        });
                                    }))
                                    .child(if show_all {
                                        "All projects"
                                    } else {
                                        "This project"
                                    }),
                            )
                            .child(
                                div()
                                    .id("toggle-saved-sessions-search")
                                    .w(px(22.))
                                    .h(px(22.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .when(self.sessions_search_open, |d| d.bg(hover_bg))
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_sessions_search(window, cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(SEARCH_ICON_SVG)
                                            .size(px(12.))
                                            .flex_shrink_0()
                                            .text_color(if self.sessions_search_open {
                                                theme.accent
                                            } else {
                                                theme.muted
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("refresh-saved-sessions")
                                    .w(px(22.))
                                    .h(px(22.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.armed_session_action = None;
                                        this.store.update(cx, |store, cx| {
                                            store.reload_saved_sessions(cx);
                                        });
                                    }))
                                    .child(
                                        svg()
                                            .data(REFRESH_ICON_SVG)
                                            .size(px(12.))
                                            .flex_shrink_0()
                                            .text_color(theme.muted),
                                    ),
                            ),
                    ),
            )
            .when(self.sessions_search_open, |d| {
                d.child(
                    div().w_full().px(px(10.)).child(
                        div()
                            .w_full()
                            .px(px(9.))
                            .py(px(5.))
                            .rounded(px(7.))
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "escape" {
                                    this.close_sessions_search(cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(self.sessions_search.clone()),
                    ),
                )
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .when(self.saved_scroll.visible, |el| {
                        el.child(render_scrollbar_overlay(
                            self.saved_scroll.handle.clone(),
                            theme.scrollbar,
                        ))
                    }),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let has_sessions = !store.sessions().is_empty();
        let groups = store.agent_groups();
        let mut installed_cards = Vec::with_capacity(groups.len());
        for (ix, group) in groups.into_iter().enumerate() {
            installed_cards.push(self.render_agent_group_card(ix, group, cx));
        }

        let picker_column = div()
            .w_full()
            .max_w(px(420.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(18.))
            .when(has_sessions, |d| d.child(self.render_running_sessions(cx)))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .child("Choose an Agent"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .text_center()
                            .child(
                                "Select an AI agent to inspect diffs, write code, and run commands.",
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(installed_cards)
                    .child(self.render_agent_card(
                        "agent-card-mock",
                        "Mock Agent",
                        "Default · Mock ACP v1",
                        cx,
                    )),
            );

        let is_agents_tab = self.empty_tab == EmptyTab::Agents;
        let is_sessions_tab = self.empty_tab == EmptyTab::Sessions;
        let is_registry_tab = self.empty_tab == EmptyTab::Registry;

        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.bg)
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(24.))
                    .child(
                        div()
                            .id("empty-tab-agents")
                            .relative()
                            .pt(px(10.))
                            .pb(px(9.))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.empty_tab = EmptyTab::Agents;
                                this.armed_session_action = None;
                                cx.notify();
                            }))
                            .child(render_tab_label("Agents", is_agents_tab, &theme)),
                    )
                    .child(
                        div()
                            .id("empty-tab-sessions")
                            .relative()
                            .pt(px(10.))
                            .pb(px(9.))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.empty_tab = EmptyTab::Sessions;
                                cx.notify();
                            }))
                            .child(render_tab_label("Sessions", is_sessions_tab, &theme)),
                    )
                    .child(
                        div()
                            .id("empty-tab-registry")
                            .relative()
                            .pt(px(10.))
                            .pb(px(9.))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.armed_session_action = None;
                                this.open_registry(cx);
                            }))
                            .child(render_tab_label("Registry", is_registry_tab, &theme)),
                    ),
            )
            .child(if is_agents_tab {
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .px(px(16.))
                    .py(px(20.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("empty-picker-scroll")
                            .w_full()
                            .max_w(px(420.))
                            .max_h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.empty_picker_scroll)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(picker_column),
                    )
                    .into_any_element()
            } else if is_sessions_tab {
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .px(px(16.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(460.))
                            .h_full()
                            .min_h_0()
                            .child(self.render_saved_sessions(cx)),
                    )
                    .into_any_element()
            } else {
                self.render_registry(cx).into_any_element()
            })
            .when_some(self.context_menu.as_ref(), |d, menu| {
                d.child(self.render_context_menu(menu, cx))
            })
            .when_some(self.profile_menu.as_ref(), |d, menu| {
                d.child(self.render_profile_menu(menu, cx))
            })
            .when_some(self.work_in_menu, |d, anchor| {
                d.child(self.render_work_in_menu(anchor, cx))
            })
    }
}

fn render_tab_label(label: &'static str, active: bool, theme: &ChatTheme) -> impl IntoElement {
    div()
        .relative()
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .opacity(0.0)
                .child(label),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { theme.fg } else { theme.dim })
                .child(label),
        )
}

pub(super) fn render_scrollbar_overlay(
    scroll_for_canvas: ScrollHandle,
    color: Hsla,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let max_f = f32::from(scroll_for_canvas.max_offset().y);
            let vp_f = f32::from(bounds.size.height);
            if !max_f.is_finite() || !vp_f.is_finite() || max_f <= 0.5 || vp_f <= 16.0 {
                return;
            }
            let raw_cur = -f32::from(scroll_for_canvas.offset().y);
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
            let thumb_bounds = Bounds::new(
                gpui::point(bounds.right() - px(8.), bounds.top() + px(top_off)),
                size(px(6.), px(thumb_h)),
            );
            window.paint_quad(quad(
                thumb_bounds,
                Corners::all(px(3.)),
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

impl Render for AgentPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(id) = self.active_session
            && let Some(session) = self.store.read(cx).get(id)
        {
            return div()
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(session.chat.clone())
                .when_some(self.sessions_popover, |d, anchor| {
                    d.child(self.render_sessions_popover(anchor, cx))
                })
                .when_some(self.context_menu.as_ref(), |d, menu| {
                    d.child(self.render_context_menu(menu, cx))
                })
                .into_any_element();
        }
        self.render_empty(cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn two_panels_on_one_store_can_open_different_sessions(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (left_panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
        let right_panel = window.update(|_, cx| cx.new(|cx| AgentPanel::new(store.clone(), cx)));

        window.update(|window, cx| {
            left_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            right_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        });

        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(store.read(cx).sessions().len(), 2);
            let left_id = left_panel.read(cx).active_session_id();
            let right_id = right_panel.read(cx).active_session_id();
            assert!(left_id.is_some());
            assert!(right_id.is_some());
            assert_ne!(left_id, right_id);

            // Closing the left session resets only the left panel back to the picker.
            let id_to_close = left_id.expect("left session id");
            left_panel.update(cx, |panel, cx| panel.close_session(id_to_close, cx));
        });

        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(store.read(cx).sessions().len(), 1);
            assert!(!left_panel.read(cx).is_in_session());
            assert!(right_panel.read(cx).is_in_session());
        });
    }

    #[gpui::test]
    fn header_controls_and_new_session_like_work(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        });

        let first_id = window.update(|window, cx| {
            let id = {
                let p = panel.read(cx);
                let t = ChatTheme::vesper();
                assert!(p.render_header_selector(t.accent, t.dim, cx).is_some());
                p.active_session_id().expect("active session")
            };
            let session = store.read(cx).get(id).expect("session");
            let chat = session.chat.clone();
            assert_eq!(
                chat.read(cx).model.context_usage.map(|u| u.percentage()),
                Some(72)
            );
            assert!(!chat.read(cx).can_send(cx));

            chat.update(cx, |chat, cx| {
                chat.input_state.update(cx, |input, cx| {
                    input.set_value("hello", cx);
                });
            });
            assert!(chat.read(cx).can_send(cx));

            chat.update(cx, |chat, cx| chat.submit_input(cx));
            assert!(chat.read(cx).model.is_streaming);
            assert_eq!(
                chat.read(cx).model.context_usage.map(|u| u.percentage()),
                Some(76)
            );

            chat.update(cx, |chat, cx| chat.cancel_turn(cx));
            assert!(!chat.read(cx).model.is_streaming);

            panel.update(cx, |panel, cx| panel.start_new_session_like(id, window, cx));
            id
        });
        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(store.read(cx).sessions().len(), 2);
            let second_id = panel.read(cx).active_session_id().expect("second session");
            assert_ne!(first_id, second_id);
        });
    }

    #[gpui::test]
    fn restores_and_persists_profile_and_mock_config_settings(cx: &mut TestAppContext) {
        use std::sync::{Arc, Mutex};

        cx.update(crate::init);

        let saved_writes = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
        let writes_handle = Arc::clone(&saved_writes);

        let mut initial = BTreeMap::new();
        initial.insert(
            "profile:claude-acp".to_string(),
            "claude-acp--work".to_string(),
        );
        initial.insert(
            "config:mock:model".to_string(),
            "claude-sonnet-5.5".to_string(),
        );
        initial.insert(
            "config:mock:reasoning_effort".to_string(),
            "medium".to_string(),
        );

        let store = cx.new(|cx| {
            AgentSessionStore::new_with_settings(
                initial,
                move |key, value| {
                    if let Ok(mut guard) = writes_handle.lock() {
                        guard.insert(key.to_string(), value.to_string());
                    }
                },
                cx,
            )
        });
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let session_id = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            panel.read(cx).active_session_id().expect("mock session")
        });

        cx.update(|cx| {
            let chat = store
                .read(cx)
                .get(session_id)
                .expect("session")
                .chat
                .clone();
            let model_opt = chat
                .read(cx)
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == "model")
                .expect("model option");
            assert_eq!(model_opt.current_value, "claude-sonnet-5.5");

            let effort_opt = chat
                .read(cx)
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == "reasoning_effort")
                .expect("reasoning_effort option");
            assert_eq!(effort_opt.current_value, "medium");

            store.update(cx, |store, cx| {
                store.select_profile("codex-acp", "codex-acp--personal", cx);
            });
        });

        cx.run_until_parked();

        let writes = saved_writes.lock().expect("lock writes");
        assert_eq!(
            writes.get("profile:codex-acp").map(String::as_str),
            Some("codex-acp--personal")
        );
    }

    #[gpui::test]
    fn running_sessions_list_scrolls_independently_of_empty_picker(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        window.update(|window, cx| {
            for _ in 0..5 {
                panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            }
            panel.update(cx, |panel, cx| {
                panel.active_session = None;
                cx.notify();
            });
        });

        window.run_until_parked();

        let (max_y, offset_y_after_scroll) = window.update(|window, cx| {
            window.refresh();
            let max_y = panel.read(cx).empty_scroll.handle.max_offset().y;
            panel
                .read(cx)
                .empty_scroll
                .handle
                .set_offset(gpui::point(px(0.), px(-40.)));
            window.refresh();
            let offset_y = panel.read(cx).empty_scroll.handle.offset().y;
            (max_y, offset_y)
        });

        assert!(
            max_y > px(0.),
            "expected running sessions list to overflow: {max_y:?}"
        );
        assert!(
            offset_y_after_scroll < px(0.),
            "expected running sessions scroll offset to persist: {offset_y_after_scroll:?}"
        );
    }

    #[gpui::test]
    fn sessions_sorted_by_recent_activity(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let (first_id, second_id) = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            let first_id = panel.read(cx).active_session_id().expect("first");
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            let second_id = panel.read(cx).active_session_id().expect("second");
            (first_id, second_id)
        });

        cx.run_until_parked();

        cx.update(|cx| {
            let ordered: Vec<usize> = store
                .read(cx)
                .sessions_by_recent()
                .iter()
                .map(|s| s.id)
                .collect();
            assert_eq!(ordered, vec![second_id, first_id]);

            // Send a new message in the first (older) session; it should move to the top.
            let chat = store
                .read(cx)
                .get(first_id)
                .expect("first session")
                .chat
                .clone();
            chat.update(cx, |chat, cx| {
                chat.input_state.update(cx, |input, cx| {
                    input.set_value("new prompt", cx);
                });
                chat.submit_input(cx);
            });
        });

        cx.run_until_parked();

        cx.update(|cx| {
            let ordered: Vec<usize> = store
                .read(cx)
                .sessions_by_recent()
                .iter()
                .map(|s| s.id)
                .collect();
            assert_eq!(ordered, vec![first_id, second_id]);
        });
    }

    #[gpui::test]
    fn saved_session_close_and_delete_require_two_clicks(cx: &mut TestAppContext) {
        use std::sync::{Arc, Mutex};

        cx.update(crate::init);

        let saved_store = Arc::new(Mutex::new(Vec::<SavedAgentSession>::new()));
        let saved_for_load = Arc::clone(&saved_store);
        let saved_for_items = Arc::clone(&saved_store);
        let saved_for_search = Arc::clone(&saved_store);
        let saved_for_save = Arc::clone(&saved_store);
        let saved_for_delete = Arc::clone(&saved_store);

        let store = cx.new(|cx| {
            let mut s = AgentSessionStore::new(cx);
            s.set_session_persistence(
                SessionPersistenceCallbacks {
                    load: Arc::new(move |_| {
                        saved_for_load
                            .lock()
                            .expect("load")
                            .iter()
                            .map(|rec| {
                                let mut meta = rec.clone();
                                meta.items_json = String::new();
                                meta
                            })
                            .collect()
                    }),
                    load_items: Arc::new(move |id| {
                        saved_for_items
                            .lock()
                            .expect("load_items")
                            .iter()
                            .find(|x| x.id == id)
                            .map(|x| x.items_json.clone())
                    }),
                    search_snippets: Arc::new(move |_, query| {
                        saved_for_search
                            .lock()
                            .expect("search_snippets")
                            .iter()
                            .filter_map(|x| {
                                crate::model::extract_search_snippet(&x.items_json, query)
                                    .map(|snip| (x.id.clone(), snip))
                            })
                            .collect()
                    }),
                    save: Arc::new(move |rec| {
                        let mut guard = saved_for_save.lock().expect("save");
                        guard.retain(|x| x.id != rec.id);
                        guard.insert(0, rec.clone());
                    }),
                    delete: Arc::new(move |id| {
                        saved_for_delete
                            .lock()
                            .expect("delete")
                            .retain(|x| x.id != id);
                    }),
                },
                cx,
            );
            s
        });
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        // Start a session and send a message so it is persisted as both running and saved.
        let (running_id, persistent_id) = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            let running_id = panel.read(cx).active_session_id().expect("running id");
            let chat = store.read(cx).get(running_id).expect("sess").chat.clone();
            chat.update(cx, |chat, cx| {
                chat.input_state
                    .update(cx, |input, cx| input.set_value("hello", cx));
                chat.submit_input(cx);
                chat.cancel_turn(cx);
            });
            let persistent_id = store
                .read(cx)
                .get(running_id)
                .and_then(|s| s.persistent_id.clone())
                .expect("persistent_id");
            panel.update(cx, |panel, cx| {
                panel.empty_tab = EmptyTab::Sessions;
                panel.go_back(cx);
            });
            (running_id, persistent_id)
        });
        window.run_until_parked();

        // First click on close (`x`) only arms CloseRunning, keeps running and saved sessions intact.
        window.update(|window, cx| {
            window.refresh();
            panel.update(cx, |panel, cx| {
                panel.handle_close_running_session_click(running_id, cx);
            });
            assert_eq!(
                panel.read(cx).armed_session_action,
                Some(ArmedSessionAction::CloseRunning(running_id))
            );
            assert_eq!(store.read(cx).sessions().len(), 1);
            assert_eq!(store.read(cx).saved_sessions().len(), 1);

            // Second click closes the running agent, while preserving the saved session.
            panel.update(cx, |panel, cx| {
                panel.handle_close_running_session_click(running_id, cx);
            });
            assert_eq!(panel.read(cx).armed_session_action, None);
            assert_eq!(store.read(cx).sessions().len(), 0);
            assert_eq!(store.read(cx).saved_sessions().len(), 1);

            // Re-open (restore) so it's running again, then test two-click trash deletion.
            let restored_id = store.update(cx, |store, cx| {
                let saved = store.saved_sessions()[0].clone();
                store.restore_saved_session(&saved, window, cx)
            });
            assert_eq!(store.read(cx).sessions().len(), 1);

            // First click on trash only arms DeleteSaved.
            panel.update(cx, |panel, cx| {
                panel.handle_delete_saved_session_click(&persistent_id, cx);
            });
            assert_eq!(
                panel.read(cx).armed_session_action,
                Some(ArmedSessionAction::DeleteSaved(persistent_id.clone()))
            );
            assert_eq!(store.read(cx).saved_sessions().len(), 1);

            // Clicking elsewhere clears armed state; clicking trash twice deletes both saved & running.
            panel.update(cx, |panel, cx| panel.clear_armed_session_action(cx));
            assert_eq!(panel.read(cx).armed_session_action, None);

            panel.update(cx, |panel, cx| {
                panel.handle_delete_saved_session_click(&persistent_id, cx);
            });
            assert_eq!(
                panel.read(cx).armed_session_action,
                Some(ArmedSessionAction::DeleteSaved(persistent_id.clone()))
            );
            panel.update(cx, |panel, cx| {
                panel.handle_delete_saved_session_click(&persistent_id, cx);
            });
            assert_eq!(panel.read(cx).armed_session_action, None);
            assert!(store.read(cx).saved_sessions().is_empty());
            assert!(store.read(cx).get(restored_id).is_none());
        });
    }

    #[gpui::test]
    fn sessions_search_closes_on_escape(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store, cx));

        window.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                panel.empty_tab = EmptyTab::Sessions;
                panel.toggle_sessions_search(window, cx);
                panel
                    .sessions_search
                    .update(cx, |input, cx| input.set_value("hello", cx));
            });
            window.refresh();
            assert!(panel.read(cx).sessions_search_open);
        });

        window.simulate_keystrokes("escape");

        window.update(|_, cx| {
            assert!(!panel.read(cx).sessions_search_open);
            assert_eq!(panel.read(cx).sessions_search.read(cx).value(), "");
        });
    }

    #[gpui::test]
    fn store_set_theme_propagates_to_open_sessions(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let session_id = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            panel.read(cx).active_session_id().expect("mock session")
        });

        cx.update(|cx| {
            let mut light = ChatTheme::vesper();
            light.is_dark = false;
            light.bg = gpui::rgb(0xFFFFFF).into();
            light.fg = gpui::rgb(0x1F2328).into();
            light.accent = gpui::rgb(0x0969DA).into();

            ChatTheme::set_global(light.clone(), cx);
            store.update(cx, |store, cx| store.set_theme(light.clone(), cx));

            assert_eq!(store.read(cx).theme().bg, light.bg);
            assert!(!store.read(cx).theme().is_dark);

            let chat = store
                .read(cx)
                .get(session_id)
                .expect("session")
                .chat
                .clone();
            assert_eq!(chat.read(cx).theme.bg, light.bg);
            assert_eq!(chat.read(cx).theme.accent, light.accent);
            assert!(!chat.read(cx).theme.is_dark);
        });
    }

    #[gpui::test]
    fn restore_saved_acp_session_preserves_turn_diff_backend(cx: &mut TestAppContext) {
        use crate::acp_registry::InstalledAgent;
        use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
        use std::sync::Arc;

        struct NoopBackend;
        impl TurnDiffBackend for NoopBackend {
            fn capture_snapshot(&self, _working_dir: &std::path::Path) -> Option<TurnDiffSnapshot> {
                None
            }
            fn compute_summary(
                &self,
                _working_dir: &std::path::Path,
                _snapshot: &TurnDiffSnapshot,
            ) -> Option<EditedFilesSummary> {
                None
            }
            fn revert_turn(
                &self,
                _working_dir: Option<&std::path::Path>,
                _summary: &mut EditedFilesSummary,
            ) -> bool {
                false
            }
            fn restore_turn(
                &self,
                _working_dir: Option<&std::path::Path>,
                _summary: &mut EditedFilesSummary,
            ) -> bool {
                false
            }
        }

        cx.update(crate::init);
        let store = cx.new(|cx| {
            let mut s = AgentSessionStore::new(cx);
            s.set_turn_diff_backend(Some(Arc::new(NoopBackend)), cx);
            s.push_installed_agent_for_test(InstalledAgent {
                id: "test-acp".to_string(),
                name: "Test ACP".to_string(),
                version: "1.0.0".to_string(),
                description: String::new(),
                provider: String::new(),
                command: "/nonexistent-acp-bin".to_string(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                is_npx: false,
                profile: None,
            });
            s
        });
        let (_, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let saved = SavedAgentSession {
            id: "acp-saved-1".to_string(),
            agent_id: "test-acp".to_string(),
            agent_name: "Test ACP".to_string(),
            profile: String::new(),
            cwd: "/tmp".to_string(),
            title: "Saved ACP".to_string(),
            created_at: 1,
            updated_at: 1,
            message_count: 1,
            prompt_count: 1,
            items_json: "[]".to_string(),
        };

        window.update(|window, cx| {
            let sid = store.update(cx, |store, cx| store.restore_saved_session(&saved, window, cx));
            let chat = store.read(cx).get(sid).expect("restored session").chat.clone();
            assert!(chat.read(cx).turn_diff_backend.is_some());
        });
    }

    #[gpui::test]
    fn store_set_layout_widths_propagates_to_open_and_new_sessions(cx: &mut TestAppContext) {
        use crate::chat_view::{ChatLayoutWidths, MIN_CHAT_CONTENT_WIDTH};

        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let first_id = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            panel.read(cx).active_session_id().expect("first session")
        });

        let expected = ChatLayoutWidths {
            text_max_width: Some(MIN_CHAT_CONTENT_WIDTH),
            tool_max_width: Some(900.0),
        };

        window.update(|window, cx| {
            store.update(cx, |store, cx| {
                store.set_layout_widths(
                    ChatLayoutWidths {
                        text_max_width: Some(120.0),
                        tool_max_width: Some(900.0),
                    },
                    cx,
                );
            });
            assert_eq!(store.read(cx).layout_widths(), expected);
            let first_chat = store
                .read(cx)
                .get(first_id)
                .expect("first session")
                .chat
                .clone();
            assert_eq!(first_chat.read(cx).layout_widths, expected);

            let second_id = store.update(cx, |store, cx| store.launch_mock_agent(window, cx));
            let saved = SavedAgentSession {
                id: "mock-restored-width-1".to_string(),
                agent_id: "mock".to_string(),
                agent_name: "Mock Agent".to_string(),
                profile: "Default".to_string(),
                cwd: String::new(),
                title: "Restored".to_string(),
                created_at: 1,
                updated_at: 1,
                message_count: 1,
                prompt_count: 1,
                items_json: "[]".to_string(),
            };
            let restored_id = store.update(cx, |store, cx| {
                store.restore_saved_session(&saved, window, cx)
            });

            let second_chat = store
                .read(cx)
                .get(second_id)
                .expect("second session")
                .chat
                .clone();
            let restored_chat = store
                .read(cx)
                .get(restored_id)
                .expect("restored session")
                .chat
                .clone();
            assert_eq!(second_chat.read(cx).layout_widths, expected);
            assert_eq!(restored_chat.read(cx).layout_widths, expected);
        });
    }

    #[gpui::test]
    fn store_external_image_viewer_propagates_and_forwards_requests(cx: &mut TestAppContext) {
        use crate::image_viewer::OpenImageViewerRequested;
        use std::sync::{Arc, Mutex};

        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let events: Arc<Mutex<Vec<OpenImageViewerRequested>>> = Arc::new(Mutex::new(Vec::new()));
        let events_ref = events.clone();
        let _sub = window.update(|_, cx| {
            cx.subscribe(&store, move |_, ev: &OpenImageViewerRequested, _| {
                events_ref.lock().expect("lock").push(ev.clone());
            })
        });

        let first_id = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            store.update(cx, |store, cx| store.set_external_image_viewer(true, cx));
            panel.read(cx).active_session_id().expect("first session")
        });

        window.update(|window, cx| {
            let chat = store
                .read(cx)
                .get(first_id)
                .expect("session")
                .chat
                .clone();
            let img = Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                vec![1, 2, 3, 4],
            ));
            chat.update(cx, |view, cx| {
                view.open_image_viewer(
                    OpenImageViewerRequested {
                        image: img,
                        width: 640,
                        height: 480,
                        title: Some("Test".to_string()),
                    },
                    Some(window),
                    cx,
                );
                assert!(view.image_viewer.is_none());
            });
        });
        cx.run_until_parked();
        let captured = events.lock().expect("lock");
        assert_eq!(captured.len(), 1);
        assert_eq!((captured[0].width, captured[0].height), (640, 480));
    }

}
