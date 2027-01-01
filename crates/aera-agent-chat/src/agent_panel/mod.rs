//! Shared agent session store and per-panel [`AgentPanel`] view.
//!
//! Multiple [`AgentPanel`] instances (for example, in different workspace slots)
//! can share one [`AgentSessionStore`], so each panel can independently view the
//! picker or a different running chat session side-by-side.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, CursorStyle, Entity, FocusHandle,
    Focusable, FontWeight, Hsla, Image, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, PathBuilder, Pixels, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Subscription, WeakEntity, Window, actions, canvas, div, prelude::*,
    px, svg,
};

actions!(agent_panel, [NextSession, PrevSession]);

const AGENT_PANEL_KEY_CONTEXT: &str = "AgentPanel";

pub fn bind_agent_panel_keys(cx: &mut App) {
    cx.bind_keys([
        aera_ui::key_binding(
            cx,
            "secondary-.",
            NextSession,
            Some(AGENT_PANEL_KEY_CONTEXT),
        ),
        aera_ui::key_binding(
            cx,
            "secondary->",
            PrevSession,
            Some(AGENT_PANEL_KEY_CONTEXT),
        ),
        aera_ui::key_binding(
            cx,
            "secondary-shift-.",
            PrevSession,
            Some(AGENT_PANEL_KEY_CONTEXT),
        ),
    ]);
}

use crate::acp_registry::InstalledAgent;
use crate::aura::render_agent_aura;
use crate::chat_view::ConfigMenuOpened;
use crate::theme::{CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, ChatTheme};
use aera_ui::{SubmitPrompt, TextInput};

pub(super) use crate::theme::{ALERT_SVG, ARROW_UP_SVG, CLOSE_SVG, SEARCH_ICON_SVG};
pub(super) const REFRESH_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.65"/><path d="M13.5 2.5v2.75h-2.75"/></svg>"#;
pub(super) const PERSON_CIRCLE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.25"/><circle cx="8" cy="6.2" r="2"/><path d="M4.5 12.6a4.2 4.2 0 0 1 7 0"/></svg>"#;
pub(super) const ROLE_SPARKLE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.2l1.35 3.65L13 7.2l-3.65 1.35L8 12.2l-1.35-3.65L3 7.2l3.65-1.35Z"/><path d="M12.5 11.2l.45 1.15 1.15.45-1.15.45-.45 1.15-.45-1.15-1.15-.45 1.15-.45Z"/></svg>"#;
pub(super) const FOLDER_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2 4.25A1.25 1.25 0 0 1 3.25 3h3l1.35 1.5h5.15A1.25 1.25 0 0 1 14 5.75v6A1.25 1.25 0 0 1 12.75 13H3.25A1.25 1.25 0 0 1 2 11.75z"/></svg>"#;
pub(super) const PLUS_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M8 3.25V12.75"/><path d="M3.25 8H12.75"/></svg>"#;
pub(super) const GIT_BRANCH_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M8 13.5V8.5L4 4.5"/><path d="M4 7.5V4.5H7"/><path d="M9.7 6.8L12 4.5"/><path d="M9 4.5H12V7.5"/></svg>"#;
pub(super) const TRASH_SVG: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" xmlns="http://www.w3.org/2000/svg"><path d="M2.75 4.25h10.5"/><path d="M6 4.25V2.75a.75.75 0 0 1 .75-.75h2.5a.75.75 0 0 1 .75.75v1.5"/><path d="M4.25 4.25l.6 8.25a1 1 0 0 0 1 .92h4.3a1 1 0 0 0 1-.92l.6-8.25"/><path d="M6.75 7v3.75M9.25 7v3.75"/></svg>"#;
pub(super) const BELL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M12.2 5.75a4.2 4.2 0 1 0-8.4 0c0 4-1.55 5.15-1.55 5.15h11.5c0 0-1.55-1.15-1.55-5.15"/><path d="M6.65 13.95a1.55 1.55 0 0 0 2.7 0"/></svg>"#;
pub(super) const BELL_OFF_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"><path d="M5.9 2.11A4.2 4.2 0 0 1 12.2 5.75c0 1.85.32 3.15.72 3.95"/><path d="M4.13 4.13A4.2 4.2 0 0 0 3.8 5.75c0 4-1.55 5.15-1.55 5.15h7.6"/><path d="M6.65 13.95a1.55 1.55 0 0 0 2.7 0"/><path d="M2.25 2.25l11.5 11.5"/></svg>"#;

pub(crate) struct HeaderTooltip {
    text: SharedString,
}

impl HeaderTooltip {
    #[allow(clippy::new_ret_no_self)]
    pub(crate) fn new(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
        let text = text.into();
        cx.new(|_| Self { text }).into()
    }
}

impl Render for HeaderTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ChatTheme::global(cx);
        div()
            .debug_selector(|| "header-tooltip".to_string())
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

mod agents_picker;
mod menus;
mod registry;
mod sessions_view;
mod store;
#[cfg(test)]
mod tests;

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

    const fn remote_row_prefix(self) -> &'static str {
        match self {
            Self::Empty => "running-remote-session",
            Self::Popover => "popover-remote-session",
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

#[derive(Clone, Debug)]
pub(super) enum SessionContextTarget {
    Attached {
        session_id: usize,
        short_id: SharedString,
        remote_kill: Option<(String, String)>,
    },
    RemoteDetached(RemoteActiveSessionInfo),
}

pub(super) struct SessionContextMenu {
    target: SessionContextTarget,
    position: Point<Pixels>,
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
    KillRemote { host_id: String, session_id: String },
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
pub(super) struct RoleMenuState {
    pub(super) root_id: String,
    pub(super) anchor: Point<Pixels>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionsSearchKey {
    pub(super) query: String,
    pub(super) show_all: bool,
    pub(super) saved_len: usize,
    pub(super) top_id: Option<String>,
    pub(super) top_updated: i64,
}

#[derive(Clone, Debug)]
struct CachedSessionsSearch {
    key: SessionsSearchKey,
    snippets: Rc<HashMap<String, String>>,
}

/// Per-panel view that switches between the "Choose an Agent" picker and
/// whichever [`AgentSession`] is open in this panel.
pub struct AgentPanel {
    pub(super) store: Entity<AgentSessionStore>,
    self_handle: WeakEntity<Self>,
    focus_handle: FocusHandle,
    pub(super) active_session: Option<usize>,
    pub(super) active_subagent_id: Option<String>,
    pub(super) last_selected: Option<usize>,
    pub(super) context_menu: Option<SessionContextMenu>,
    pub(super) sessions_popover: Option<Point<Pixels>>,
    pub(super) sessions_popover_trigger: Option<Bounds<Pixels>>,
    pub(super) popover_scroll: ScrollHandle,
    empty_scroll: ScrollHandle,
    empty_picker_scroll: ScrollHandle,
    pub(super) saved_list_state: crate::chat_list::ChatListState,
    saved_list_filter: RefCell<(String, bool)>,
    pub(super) registry_scroll: ScrollHandle,
    pub(super) empty_tab: EmptyTab,
    pub(super) registry_search_open: bool,
    pub(super) registry_installed_only: bool,
    pub(super) registry_search: Entity<TextInput>,
    sessions_search_open: bool,
    sessions_search: Entity<TextInput>,
    sessions_search_cache: Option<CachedSessionsSearch>,
    sessions_search_pending: Option<SessionsSearchKey>,
    sessions_search_task: Option<gpui::Task<()>>,
    armed_session_action: Option<ArmedSessionAction>,
    pub(super) profile_menu: Option<ProfileMenuState>,
    pub(super) profile_name_input: Entity<TextInput>,
    pub(super) role_menu: Option<RoleMenuState>,
    pub(super) role_search_open: bool,
    pub(super) role_filter: Entity<TextInput>,
    pub(super) role_scroll: ScrollHandle,
    pub(super) work_in_menu: Option<Point<Pixels>>,
    pub(super) work_in_search_open: bool,
    pub(super) work_in_filter: Entity<TextInput>,
    pub(super) work_in_scroll: ScrollHandle,
    pub(super) project_menu: Option<Point<Pixels>>,
    pub(super) project_search_open: bool,
    pub(super) project_filter: Entity<TextInput>,
    pub(super) project_scroll: ScrollHandle,
    selector_bounds: Rc<Cell<Bounds<Pixels>>>,
    _search_sub: Subscription,
    _sessions_search_sub: Subscription,
    _profile_sub: Subscription,
    _role_sub: Subscription,
    _work_in_sub: Subscription,
    _project_sub: Subscription,
    _store_sub: Subscription,
    _store_menu_sub: Subscription,
    _store_nav_sub: Subscription,
}

impl std::fmt::Debug for AgentPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentPanel")
            .field("active_session", &self.active_session)
            .field("last_selected", &self.last_selected)
            .finish_non_exhaustive()
    }
}

impl Focusable for AgentPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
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
                this.active_subagent_id = None;
            } else if let Some(id) = this.active_session
                && let Some(ref sub_id) = this.active_subagent_id
                && let Some(sess) = store_ref.get(id)
                && sess.subagent_chat(sub_id, cx).is_none()
            {
                this.active_subagent_id = None;
            }
            if let Some(id) = this.last_selected
                && store_ref.get(id).is_none()
            {
                this.last_selected = store_ref.sessions().last().map(|s| s.id);
            }
            if let Some(menu) = &this.context_menu {
                let stale = match &menu.target {
                    SessionContextTarget::Attached { session_id, .. } => {
                        store_ref.get(*session_id).is_none()
                    }
                    SessionContextTarget::RemoteDetached(info) => {
                        store_ref.remote_active_session(&info.session_id).is_none()
                    }
                };
                if stale {
                    this.context_menu = None;
                }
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
                Some(ArmedSessionAction::KillRemote { session_id, .. })
                    if store_ref.remote_active_session(session_id).is_none() =>
                {
                    this.armed_session_action = None;
                }
                _ => {}
            }
            if this.sessions_search_open {
                this.schedule_sessions_search(false, cx);
            }
            cx.notify();
        });

        let store_menu_sub = cx.subscribe(&store, |this, _, _: &ConfigMenuOpened, cx| {
            this.close_sessions_popover(cx);
        });

        let store_nav_sub = cx.subscribe(&store, |this, _, ev: &SubagentPanelNavigation, cx| {
            if !ev.open_in_new_panel
                && this.active_session == Some(ev.root_session_id)
                && this.active_subagent_id == ev.source_subagent_id
            {
                this.sessions_popover = None;
                this.sessions_popover_trigger = None;
                this.context_menu = None;
                let (validated_target, target_chat, is_subagent) = {
                    let store_ref = this.store.read(cx);
                    if let Some(sess) = store_ref.get(ev.root_session_id) {
                        if let Some(ref tid) = ev.target_subagent_id
                            && let Some(child) = sess.subagent_chat(tid, cx)
                        {
                            (Some(tid.clone()), Some(child), true)
                        } else {
                            (None, Some(sess.chat.clone()), false)
                        }
                    } else {
                        (None, None, false)
                    }
                };
                this.active_subagent_id = validated_target;
                if let Some(chat) = target_chat {
                    let focus = if is_subagent {
                        chat.read(cx).focus_handle.clone()
                    } else {
                        chat.read(cx).input_focus_handle(cx)
                    };
                    chat.update(cx, |cv, cx| {
                        cv.scroll.pending_focus_handle = Some(focus);
                        cx.notify();
                    });
                }
                cx.notify();
            }
        });

        let registry_search = cx.new(|cx| TextInput::new("Search ACP agents…", cx));
        let mut last_registry_rev = registry_search.read(cx).content_revision();
        let search_sub = cx.observe(&registry_search, move |_, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev != last_registry_rev {
                last_registry_rev = rev;
                cx.notify();
            }
        });

        let sessions_search = cx.new(|cx| TextInput::new("Search sessions…", cx));
        let mut last_sessions_rev = sessions_search.read(cx).content_revision();
        let sessions_search_sub = cx.observe(&sessions_search, move |this, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev != last_sessions_rev {
                last_sessions_rev = rev;
                this.schedule_sessions_search(true, cx);
                cx.notify();
            }
        });

        let profile_name_input = cx.new(|cx| TextInput::new("Profile name (e.g. Work)…", cx));
        let profile_sub = cx.subscribe(&profile_name_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_new_profile(cx);
        });

        let work_in_filter = cx.new(|cx| TextInput::new("Filter worktrees…", cx));
        let mut last_work_in_rev = work_in_filter.read(cx).content_revision();
        let work_in_sub = cx.observe(&work_in_filter, move |_, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev != last_work_in_rev {
                last_work_in_rev = rev;
                cx.notify();
            }
        });

        let project_filter = cx.new(|cx| TextInput::new("Filter projects…", cx));
        let mut last_project_rev = project_filter.read(cx).content_revision();
        let project_sub = cx.observe(&project_filter, move |_, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev != last_project_rev {
                last_project_rev = rev;
                cx.notify();
            }
        });

        let role_filter = cx.new(|cx| TextInput::new("Filter roles…", cx));
        let mut last_role_rev = role_filter.read(cx).content_revision();
        let role_sub = cx.observe(&role_filter, move |_, input, cx| {
            let rev = input.read(cx).content_revision();
            if rev != last_role_rev {
                last_role_rev = rev;
                cx.notify();
            }
        });

        Self {
            store,
            self_handle: cx.weak_entity(),
            focus_handle: cx.focus_handle(),
            active_session: None,
            active_subagent_id: None,
            last_selected: None,
            context_menu: None,
            sessions_popover: None,
            sessions_popover_trigger: None,
            popover_scroll: ScrollHandle::new(),
            empty_scroll: ScrollHandle::new(),
            empty_picker_scroll: ScrollHandle::new(),
            saved_list_state: crate::chat_list::ChatListState::new(
                0,
                gpui::ListAlignment::Top,
                px(240.),
            )
            .with_uniform_item_height(px(66.)),
            saved_list_filter: RefCell::new((String::new(), false)),
            registry_scroll: ScrollHandle::new(),
            empty_tab: EmptyTab::Agents,
            registry_search_open: false,
            registry_installed_only: false,
            registry_search,
            sessions_search_open: false,
            sessions_search,
            sessions_search_cache: None,
            sessions_search_pending: None,
            sessions_search_task: None,
            armed_session_action: None,
            profile_menu: None,
            profile_name_input,
            role_menu: None,
            role_search_open: false,
            role_filter,
            role_scroll: ScrollHandle::new(),
            work_in_menu: None,
            work_in_search_open: false,
            work_in_filter,
            work_in_scroll: ScrollHandle::new(),
            project_menu: None,
            project_search_open: false,
            project_filter,
            project_scroll: ScrollHandle::new(),
            selector_bounds: Rc::new(Cell::new(Bounds::default())),
            _search_sub: search_sub,
            _sessions_search_sub: sessions_search_sub,
            _profile_sub: profile_sub,
            _role_sub: role_sub,
            _work_in_sub: work_in_sub,
            _project_sub: project_sub,
            _store_sub: sub,
            _store_menu_sub: store_menu_sub,
            _store_nav_sub: store_nav_sub,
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

    /// ACP session ID of the subagent currently open in this panel, if viewing a subagent.
    pub fn active_subagent_id(&self) -> Option<&str> {
        self.active_subagent_id.as_deref()
    }

    /// Returns `true` when this panel is currently displaying a child subagent view.
    pub fn is_viewing_subagent(&self, cx: &App) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        let Some(ref sub_id) = self.active_subagent_id else {
            return false;
        };
        self.store
            .read(cx)
            .get(id)
            .and_then(|session| session.subagent_chat(sub_id, cx))
            .is_some_and(|child| child.read(cx).is_subagent())
    }

    /// Active [`ChatView`] open in this panel (child subagent view if viewing one, else root).
    pub fn active_chat_view(&self, cx: &App) -> Option<Entity<crate::ChatView>> {
        let id = self.active_session?;
        let session = self.store.read(cx).get(id)?;
        if let Some(ref sub_id) = self.active_subagent_id
            && let Some(child) = session.subagent_chat(sub_id, cx)
        {
            return Some(child);
        }
        Some(session.chat.clone())
    }

    /// Root [`ChatView`] for the active session in this panel (always the interactive parent chat,
    /// even when this panel is currently inspecting a read-only subagent).
    pub fn root_chat_view(&self, cx: &App) -> Option<Entity<crate::ChatView>> {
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
        let root_chat = session.chat.clone();
        let viewing_subagent = self.active_subagent_id.as_deref().and_then(|sub_id| {
            session
                .subagent_chat(sub_id, cx)
                .map(|c| (sub_id.to_string(), c))
        });
        let chat = viewing_subagent
            .as_ref()
            .map_or_else(|| root_chat.clone(), |(_, c)| c.clone());
        let chat_ref = chat.read(cx);
        let subagent_role = chat_ref.subagent_role().cloned();
        let has_config_options = !chat_ref.model.config_options.is_empty();
        let label = chat_ref.model.selected_model_label().to_string();
        let is_streaming = chat_ref.model.is_streaming;
        let can_send = subagent_role.is_none() && chat_ref.can_send(cx);
        let notifications_enabled = root_chat.read(cx).notifications_enabled;
        let context_usage = chat_ref.model.context_usage;
        let context_pct = context_usage.map_or(0, |u| u.percentage());
        let context_tooltip: SharedString = context_usage
            .map_or_else(|| "Context usage: 0%".to_string(), |u| u.tooltip_text())
            .into();

        let icon_scale = aera_ui::icon_scale();
        let header_btn_w = px((24.0 * icon_scale).max(20.0));
        let header_btn_h = px((22.0 * icon_scale).max(18.0));

        let build_context_ring = || {
            div()
                .id(("header-context-ring", id))
                .w(header_btn_w)
                .h(header_btn_h)
                .rounded(aera_ui::rem_px(5.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .tooltip(move |_, cx| HeaderTooltip::new(context_tooltip.clone(), cx))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            let scale = aera_ui::icon_scale();
                            let center = Point::new(
                                bounds.origin.x + bounds.size.width * 0.5,
                                bounds.origin.y + bounds.size.height * 0.5,
                            );
                            let radius = 5.2_f32 * scale;
                            let stroke = px(1.4 * scale);

                            let mut track = PathBuilder::stroke(stroke);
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

                                let mut arc = PathBuilder::stroke(stroke);
                                for i in 0..=steps {
                                    let angle =
                                        start_angle + (i as f32 / steps as f32) * total_angle;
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
                    .size(aera_ui::icon_px(13.)),
                )
        };

        if let Some(role) = subagent_role {
            let has_pending_approval =
                chat_ref.has_pending_permission() || chat_ref.has_pending_elicitation();
            let can_cancel_subagent = role.can_cancel && role.state.is_active();
            let (status_color, status_label) =
                crate::blocks_ui::subagent_state_colors(&role.state, has_pending_approval, &theme);
            let panel_for_crumbs = self.self_handle.clone();
            let chat_for_crumb_split = root_chat.clone();
            let chat_for_cancel = root_chat.clone();
            let cancel_sid = role.session_id.clone();
            let source_sid = Some(role.session_id.clone());

            let has_nested_crumbs = role.breadcrumbs.len() > 2;
            let mut crumb_row = div()
                .min_w_0()
                .overflow_hidden()
                .h(aera_ui::rem_px(22.))
                .px(px(4.))
                .flex()
                .items_center()
                .gap(px(5.));
            if has_nested_crumbs {
                let last_ix = role.breadcrumbs.len().saturating_sub(1);
                for (ix, (crumb_target, crumb_label)) in role.breadcrumbs.iter().enumerate() {
                    let is_last = ix == last_ix;
                    if ix > 0 {
                        crumb_row = crumb_row.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.dim)
                                .child("/"),
                        );
                    }
                    if is_last {
                        crumb_row = crumb_row.child(
                            div()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.fg)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(crumb_label.clone()),
                        );
                    } else {
                        let target = crumb_target.clone();
                        let source = source_sid.clone();
                        let panel_nav = panel_for_crumbs.clone();
                        let root_nav = chat_for_crumb_split.clone();
                        crumb_row = crumb_row.child(
                            div()
                                .id(("header-subagent-crumb", ix))
                                .min_w_0()
                                .max_w(px(120.))
                                .px(px(4.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .hover(move |s| s.bg(hover_bg))
                                .cursor(CursorStyle::PointingHand)
                                .text_xs()
                                .text_color(theme.muted)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(crumb_label.clone())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |ev: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        if ev.modifiers.shift {
                                            root_nav.update(cx, |_, cx| {
                                                cx.emit(
                                                    super::chat_view::SubagentNavigateRequested {
                                                        source_subagent_id: source.clone(),
                                                        target_subagent_id: target.clone(),
                                                        open_in_new_panel: true,
                                                    },
                                                );
                                            });
                                        } else if let Some(panel) = panel_nav.upgrade() {
                                            panel.update(cx, |p, cx| {
                                                p.navigate_in_place_with_window(
                                                    target.as_deref(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                ),
                        );
                    }
                }
            } else {
                crumb_row = crumb_row
                    .child(
                        svg()
                            .data(crate::blocks_ui::SUBAGENT_ROBOT_SVG)
                            .size(aera_ui::icon_px(13.))
                            .flex_shrink_0()
                            .text_color(theme.purple),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(role.title),
                    );
            }

            let agent_name = session.agent_name.trim();
            let observed_model = chat_ref
                .model
                .observed_model_label()
                .or_else(|| role.model_label.clone());
            let subagent_meta_text: Option<String> = match (agent_name.is_empty(), observed_model) {
                (false, Some(model)) => Some(format!("{agent_name} · {model}")),
                (true, Some(model)) => Some(model),
                (false, None) => Some(agent_name.to_string()),
                (true, None) => None,
            };
            let subagent_meta_tooltip: Option<SharedString> =
                subagent_meta_text.as_ref().map(|meta| {
                    let desc = role
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    match desc {
                        Some(d) => SharedString::from(format!("{meta} — {d} (read-only)")),
                        None => SharedString::from(format!("{meta} (read-only)")),
                    }
                });
            let subagent_model =
                subagent_meta_text
                    .zip(subagent_meta_tooltip)
                    .map(|(meta_label, tip)| {
                        div()
                            .id(("header-subagent-model", id))
                            .h(aera_ui::rem_px(22.))
                            .max_w(px(220.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .tooltip(move |_, cx| HeaderTooltip::new(tip.clone(), cx))
                            .child(div().truncate().child(meta_label))
                    });

            let status_dot: AnyElement = if role.state.is_running() && !has_pending_approval {
                crate::aura::synced_pulse_element(
                    ("header-subagent-dot", id),
                    div().size(px(6.)).rounded_full().bg(status_color),
                    std::time::Duration::from_millis(crate::aura::AURA_BREATHE_DURATION_MS),
                    |el, delta| {
                        let v = gpui::pulsating_between(0.0, 1.0)(delta);
                        el.opacity(0.35 + 0.65 * v)
                    },
                )
                .into_any_element()
            } else {
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(status_color)
                    .flex_shrink_0()
                    .into_any_element()
            };

            let stop_btn = can_cancel_subagent.then(|| {
                div()
                    .id(("header-subagent-stop-btn", id))
                    .w(header_btn_w)
                    .h(header_btn_h)
                    .rounded(aera_ui::rem_px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(|_, cx| HeaderTooltip::new("Stop Subagent", cx))
                    .child(
                        div()
                            .size(aera_ui::icon_px(10.))
                            .rounded(aera_ui::icon_px(2.5))
                            .bg(theme.danger.opacity(0.9)),
                    )
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        chat_for_cancel.update(cx, |root, cx| {
                            root.cancel_subagent(&cancel_sid, cx);
                        });
                    })
            });

            return Some(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(crumb_row)
                    .when_some(subagent_model, gpui::ParentElement::child)
                    .when(context_usage.is_some(), |d| d.child(build_context_ring()))
                    .when_some(stop_btn, gpui::ParentElement::child)
                    .child(
                        div()
                            .px(px(6.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(status_dot)
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(
                                        if role.state.is_active()
                                            || role.state.is_error()
                                            || has_pending_approval
                                        {
                                            status_color
                                        } else {
                                            theme.dim
                                        },
                                    )
                                    .child(status_label),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let context_ring = build_context_ring();
        let bounds_for_canvas = Rc::clone(&self.selector_bounds);
        let bounds_for_click = Rc::clone(&self.selector_bounds);
        let chat_for_menu = root_chat.clone();
        let chat_for_bell = root_chat.clone();
        let chat_for_attach = root_chat.clone();
        let chat_for_action = root_chat.clone();
        let panel_for_new = self.self_handle.clone();

        let model_selector = if chat_ref.acp.is_connecting && !has_config_options {
            let dots = match chat_ref.acp.connecting_tick % 4 {
                0 => "",
                1 => ".",
                2 => "..",
                _ => "...",
            };
            Some(
                div()
                    .id(("header-model-loading", id))
                    .w(aera_ui::rem_px(80.))
                    .h(aera_ui::rem_px(22.))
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
                    .debug_selector(|| "header-model-selector".to_string())
                    .relative()
                    .h(aera_ui::rem_px(22.))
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
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(div().truncate().child(label))
                    .child(
                        svg()
                            .data(CHEVRON_DOWN_SVG)
                            .size(aera_ui::icon_px(11.))
                            .flex_shrink_0()
                            .text_color(icon_color),
                    )
                    .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let b = bounds_for_click.get();
                        let trigger_bounds =
                            (b.size.width > px(0.) && b.size.height > px(0.)).then_some(b);
                        let anchor = if trigger_bounds.is_some() {
                            Point::new(b.origin.x, b.bottom() + px(4.))
                        } else {
                            Point::new(ev.position.x, ev.position.y + px(12.))
                        };
                        chat_for_menu.update(cx, |chat, cx| {
                            chat.toggle_config_menu_with_trigger(anchor, trigger_bounds, cx);
                        });
                    })
                    .into_any_element()
            })
        };

        let bell_tooltip = if notifications_enabled {
            "Sound notifications enabled (Click to mute)"
        } else {
            "Sound notifications disabled (Click to enable)"
        };
        let bell_btn = div()
            .id(("header-bell-btn", id))
            .w(header_btn_w)
            .h(header_btn_h)
            .rounded(aera_ui::rem_px(5.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .hover(move |s| s.bg(hover_bg))
            .tooltip(move |_, cx| HeaderTooltip::new(bell_tooltip, cx))
            .child(
                svg()
                    .data(if notifications_enabled {
                        BELL_SVG
                    } else {
                        BELL_OFF_SVG
                    })
                    .size(aera_ui::icon_px(14.))
                    .flex_shrink_0()
                    .text_color(if notifications_enabled {
                        accent
                    } else {
                        icon_color.opacity(0.75)
                    }),
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                chat_for_bell.update(cx, super::chat_view::ChatView::toggle_notifications);
            });

        let attach_btn = div()
            .id(("header-attach-btn", id))
            .w(header_btn_w)
            .h(header_btn_h)
            .rounded(aera_ui::rem_px(5.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .hover(move |s| s.bg(hover_bg))
            .tooltip(|_, cx| HeaderTooltip::new("Attach Files", cx))
            .child(
                svg()
                    .data(crate::inline_file::PAPERCLIP_SVG)
                    .size(aera_ui::icon_px(13.))
                    .flex_shrink_0()
                    .text_color(icon_color.opacity(0.85)),
            )
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                chat_for_attach.update(cx, |chat, cx| {
                    chat.prompt_attach_files(window, cx);
                });
            });

        let send_or_stop = if is_streaming {
            Some(
                div()
                    .id(("header-stop-btn", id))
                    .w(header_btn_w)
                    .h(header_btn_h)
                    .rounded(aera_ui::rem_px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(|_, cx| HeaderTooltip::new("Stop Generation", cx))
                    .child(
                        div()
                            .size(aera_ui::icon_px(10.))
                            .rounded(aera_ui::icon_px(2.5))
                            .bg(theme.danger.opacity(0.9)),
                    )
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        chat_for_action.update(cx, super::chat_view::ChatView::cancel_turn);
                    })
                    .into_any_element(),
            )
        } else {
            let circle_bg = if can_send {
                accent
            } else {
                theme.muted.opacity(0.28)
            };
            let arrow_color = if can_send { theme.accent_fg } else { theme.dim };
            let arrow_opacity = if can_send { 1.0 } else { 0.45 };
            Some(
                div()
                    .id(("header-send-btn", id))
                    .w(header_btn_w)
                    .h(header_btn_h)
                    .rounded(aera_ui::rem_px(5.))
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
                            .size(aera_ui::icon_px(15.))
                            .rounded_full()
                            .bg(circle_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .data(ARROW_UP_SVG)
                                    .size(aera_ui::icon_px(10.))
                                    .flex_shrink_0()
                                    .text_color(arrow_color)
                                    .opacity(arrow_opacity),
                            ),
                    )
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        if can_send {
                            chat_for_action.update(cx, super::chat_view::ChatView::submit_input);
                        }
                    })
                    .into_any_element(),
            )
        };

        let new_session_btn = div()
            .id(("header-new-session-btn", id))
            .w(header_btn_w)
            .h(header_btn_h)
            .rounded(aera_ui::rem_px(5.))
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
                    .size(aera_ui::icon_px(12.))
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
                .when_some(model_selector, gpui::ParentElement::child)
                .child(context_ring)
                .child(bell_btn)
                .child(attach_btn)
                .when_some(send_or_stop, gpui::ParentElement::child)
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
        let info = self.store.read(cx).get(id).map(|session| {
            let role = session
                .role_id
                .as_deref()
                .and_then(|rid| self.store.read(cx).role_by_id(rid))
                .cloned();
            (
                session.agent.clone(),
                session.remote_host_id.clone(),
                session.remote_host_label.clone(),
                session.cwd.clone(),
                role,
            )
        });
        let Some((agent, remote_host_id, remote_host_label, sess_cwd, role)) = info else {
            return;
        };
        match agent {
            Some(installed) => {
                if let Some(host_id) = remote_host_id {
                    self.sessions_popover = None;
                    self.sessions_popover_trigger = None;
                    self.work_in_menu = None;
                    self.work_in_search_open = false;
                    self.project_menu = None;
                    self.project_search_open = false;
                    self.close_role_menu(cx);
                    let storage_key = sess_cwd.to_string_lossy().to_string();
                    let prefix = format!("remote://{host_id}");
                    let remote_cwd = storage_key
                        .strip_prefix(&prefix)
                        .unwrap_or(&storage_key)
                        .to_string();
                    let host_label =
                        remote_host_label.map_or_else(|| host_id.clone(), |s| s.to_string());
                    let new_id = self.store.update(cx, |store, cx| {
                        store.launch_remote_acp_agent_with_role(
                            &installed,
                            host_id,
                            host_label,
                            remote_cwd,
                            storage_key,
                            role.as_ref(),
                            window,
                            cx,
                        )
                    });
                    if let Some(session) = self.store.read(cx).get(new_id) {
                        let focus = session.chat.read(cx).input_focus_handle(cx);
                        window.focus(&focus, cx);
                    }
                    self.active_session = Some(new_id);
                    self.active_subagent_id = None;
                    self.last_selected = Some(new_id);
                    cx.notify();
                } else {
                    self.sessions_popover = None;
                    self.sessions_popover_trigger = None;
                    self.work_in_menu = None;
                    self.work_in_search_open = false;
                    self.project_menu = None;
                    self.project_search_open = false;
                    self.role_menu = None;
                    self.role_search_open = false;
                    let new_id = self.store.update(cx, |store, cx| {
                        let cwd = store.resolve_launch_cwd(cx);
                        store.launch_acp_agent_with_role(&installed, cwd, role.as_ref(), window, cx)
                    });
                    if let Some(session) = self.store.read(cx).get(new_id) {
                        let focus = session.chat.read(cx).input_focus_handle(cx);
                        window.focus(&focus, cx);
                    }
                    self.active_session = Some(new_id);
                    self.active_subagent_id = None;
                    self.last_selected = Some(new_id);
                    cx.notify();
                }
            }
            #[cfg(debug_assertions)]
            None => self.launch_mock_agent(window, cx),
            #[cfg(not(debug_assertions))]
            None => {}
        }
    }

    /// Steps back one level: from a child subagent to its parent session (or root),
    fn navigate_in_place_with_window(
        &mut self,
        target: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sessions_popover = None;
        self.sessions_popover_trigger = None;
        self.context_menu = None;
        let Some(id) = self.active_session else {
            self.active_subagent_id = None;
            cx.notify();
            return;
        };
        let (validated_target, focus) = {
            let store = self.store.read(cx);
            if let Some(session) = store.get(id) {
                if let Some(sub_id) = target
                    && let Some(child) = session.subagent_chat(sub_id, cx)
                {
                    (
                        Some(sub_id.to_string()),
                        Some(child.read(cx).focus_handle.clone()),
                    )
                } else {
                    (None, Some(session.chat.read(cx).input_focus_handle(cx)))
                }
            } else {
                (None, None)
            }
        };
        self.active_subagent_id = validated_target;
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// or from a root session back to the empty agent panel.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        crate::inline_video::pause_active_inline_video(cx);
        self.sessions_popover = None;
        self.sessions_popover_trigger = None;
        self.armed_session_action = None;
        if let Some(sub_id) = self.active_subagent_id.as_deref()
            && let Some(id) = self.active_session
        {
            let (parent_target, target_chat, is_subagent) = {
                let store = self.store.read(cx);
                if let Some(session) = store.get(id) {
                    let parent_id = session
                        .subagent_chat(sub_id, cx)
                        .and_then(|child| child.read(cx).subagent_role().cloned())
                        .and_then(|role| {
                            if role.parent_session_id.is_empty()
                                || role.parent_session_id == role.root_session_id
                            {
                                None
                            } else {
                                Some(role.parent_session_id)
                            }
                        });
                    if let Some(pid) = parent_id
                        && let Some(parent_child) = session.subagent_chat(&pid, cx)
                    {
                        (Some(pid), Some(parent_child), true)
                    } else {
                        (None, Some(session.chat.clone()), false)
                    }
                } else {
                    (None, None, false)
                }
            };
            self.active_subagent_id = parent_target;
            if let Some(chat) = target_chat {
                let focus = if is_subagent {
                    chat.read(cx).focus_handle.clone()
                } else {
                    chat.read(cx).input_focus_handle(cx)
                };
                chat.update(cx, |cv, cx| {
                    cv.scroll.pending_focus_handle = Some(focus);
                    cx.notify();
                });
            }
            cx.notify();
            return;
        }
        self.active_subagent_id = None;
        if self.active_session.take().is_some() {
            cx.notify();
        }
    }

    /// Returns directly to the empty agent picker, closing any active root or subagent view.
    pub fn return_to_picker(&mut self, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        self.armed_session_action = None;
        let changed =
            self.active_subagent_id.take().is_some() | self.active_session.take().is_some();
        if changed {
            cx.notify();
        }
    }

    /// Toggles the quick-switch sessions popover anchored at `anchor`.
    pub fn toggle_sessions_popover(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        self.toggle_sessions_popover_with_trigger(anchor, None, cx);
    }

    pub fn toggle_sessions_popover_with_trigger(
        &mut self,
        anchor: Point<Pixels>,
        trigger_bounds: Option<Bounds<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        if self.sessions_popover.is_some() {
            self.sessions_popover = None;
            self.sessions_popover_trigger = None;
        } else {
            if let Some(id) = self.active_session
                && let Some(session) = self.store.read(cx).get(id)
            {
                let chat = session.chat.clone();
                chat.update(cx, super::chat_view::ChatView::close_config_menu);
            }
            self.sessions_popover = Some(anchor);
            self.sessions_popover_trigger = trigger_bounds;
            self.store
                .update(cx, AgentSessionStore::request_remote_sessions_refresh);
        }
        cx.notify();
    }

    pub fn close_sessions_popover(&mut self, cx: &mut Context<Self>) {
        if self.sessions_popover.take().is_some() {
            self.sessions_popover_trigger = None;
            cx.notify();
        }
    }

    pub fn close_all_popovers(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.sessions_popover.take().is_some();
        self.sessions_popover_trigger = None;
        changed |= self.context_menu.take().is_some();
        if self.profile_menu.take().is_some() {
            self.profile_name_input
                .update(cx, |input, cx| input.set_value("", cx));
            changed = true;
        }
        if self.role_menu.take().is_some() {
            self.role_search_open = false;
            self.role_filter
                .update(cx, |input, cx| input.set_value("", cx));
            changed = true;
        }
        if self.work_in_menu.take().is_some() {
            self.work_in_search_open = false;
            self.work_in_filter
                .update(cx, |input, cx| input.set_value("", cx));
            changed = true;
        }
        if self.project_menu.take().is_some() {
            self.project_search_open = false;
            self.project_filter
                .update(cx, |input, cx| input.set_value("", cx));
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Starts a new Mock Agent session in the shared store and opens it here.
    #[cfg(debug_assertions)]
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        self.sessions_popover_trigger = None;
        let id = self
            .store
            .update(cx, |store, cx| store.launch_mock_agent(window, cx));
        let already_open = self.active_session == Some(id) && self.active_subagent_id.is_none();
        if let Some(session) = self.store.read(cx).get(id) {
            let chat = session.chat.clone();
            Self::focus_chat(&chat, false, already_open, window, cx);
        }
        self.active_session = Some(id);
        self.active_subagent_id = None;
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
        self.sessions_popover_trigger = None;
        self.work_in_menu = None;
        self.work_in_search_open = false;
        self.project_menu = None;
        self.project_search_open = false;
        self.role_menu = None;
        self.role_search_open = false;
        let id = self.store.update(cx, |store, cx| {
            let cwd = store.resolve_launch_cwd(cx);
            store.launch_acp_agent(agent, cwd, window, cx)
        });
        let already_open = self.active_session == Some(id) && self.active_subagent_id.is_none();
        if let Some(session) = self.store.read(cx).get(id) {
            let chat = session.chat.clone();
            Self::focus_chat(&chat, false, already_open, window, cx);
        }
        self.active_session = Some(id);
        self.active_subagent_id = None;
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
            self.work_in_menu = None;
            self.work_in_search_open = false;
            self.project_menu = None;
            self.project_search_open = false;
            self.close_role_menu(cx);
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

    pub fn open_role_menu(
        &mut self,
        root_id: String,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self
            .role_menu
            .as_ref()
            .is_some_and(|m| m.root_id == root_id)
        {
            self.close_role_menu(cx);
        } else {
            self.profile_menu = None;
            self.work_in_menu = None;
            self.work_in_search_open = false;
            self.project_menu = None;
            self.project_search_open = false;
            self.role_search_open = false;
            self.role_filter
                .update(cx, |input, cx| input.set_value("", cx));
            self.role_menu = Some(RoleMenuState { root_id, anchor });
            cx.notify();
        }
    }

    pub fn close_role_menu(&mut self, cx: &mut Context<Self>) {
        if self.role_menu.take().is_some() {
            self.role_search_open = false;
            self.role_filter
                .update(cx, |input, cx| input.set_value("", cx));
            cx.notify();
        }
    }

    pub(super) fn toggle_role_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.role_search_open = !self.role_search_open;
        if self.role_search_open {
            let focus = self.role_filter.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.role_filter
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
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

    #[allow(clippy::needless_pass_by_value)]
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

    /// Focuses a chat's input (or viewport for subagents), optionally scrolling to the bottom first.
    fn focus_chat(
        chat: &Entity<crate::ChatView>,
        is_subagent: bool,
        scroll_to_bottom: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = if scroll_to_bottom {
            chat.update(cx, |cv, cx| {
                cv.scroll_to_end();
                if !is_subagent {
                    cv.scroll.pending_reveal_composer = true;
                }
                cx.notify();
                if is_subagent {
                    cv.focus_handle.clone()
                } else {
                    cv.input_focus_handle(cx)
                }
            })
        } else {
            let cv = chat.read(cx);
            if is_subagent {
                cv.focus_handle.clone()
            } else {
                cv.input_focus_handle(cx)
            }
        };
        window.focus(&focus, cx);
    }

    /// Opens an existing running session in this panel.
    ///
    /// When the session is already the active view in this panel, scrolls it to the bottom
    /// before focusing the input.
    pub fn open_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        self.sessions_popover_trigger = None;
        let already_open = self.active_session == Some(id) && self.active_subagent_id.is_none();
        if !already_open {
            crate::inline_video::pause_active_inline_video(cx);
        }
        self.active_subagent_id = None;
        if let Some(session) = self.store.read(cx).get(id) {
            let chat = session.chat.clone();
            Self::focus_chat(&chat, false, already_open, window, cx);
            self.active_session = Some(id);
            self.last_selected = Some(id);
            cx.notify();
        }
    }

    /// Opens a specific child subagent session belonging to `root_session_id` in this panel.
    pub fn open_subagent(
        &mut self,
        root_session_id: usize,
        subagent_session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sessions_popover = None;
        self.sessions_popover_trigger = None;
        self.context_menu = None;
        let already_open_sub = self.active_session == Some(root_session_id)
            && self.active_subagent_id.as_deref() == Some(subagent_session_id.as_str());
        if !already_open_sub {
            crate::inline_video::pause_active_inline_video(cx);
        }
        let already_open_root =
            self.active_session == Some(root_session_id) && self.active_subagent_id.is_none();
        if let Some(session) = self.store.read(cx).get(root_session_id) {
            if let Some(child) = session.subagent_chat(&subagent_session_id, cx) {
                Self::focus_chat(&child, true, already_open_sub, window, cx);
                self.active_session = Some(root_session_id);
                self.last_selected = Some(root_session_id);
                self.active_subagent_id = Some(subagent_session_id);
            } else {
                let chat = session.chat.clone();
                Self::focus_chat(&chat, false, already_open_root, window, cx);
                self.active_session = Some(root_session_id);
                self.last_selected = Some(root_session_id);
                self.active_subagent_id = None;
            }
            cx.notify();
        }
    }

    fn cycle_session(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target_id = {
            let store = self.store.read(cx);
            let sessions = store.sessions();
            if sessions.is_empty() {
                return;
            }
            if let Some(active) = self.active_session
                && let Some(ix) = sessions.iter().position(|s| s.id == active)
            {
                let next_ix = if forward {
                    (ix + 1) % sessions.len()
                } else {
                    (ix + sessions.len() - 1) % sessions.len()
                };
                sessions[next_ix].id
            } else if forward {
                sessions[0].id
            } else {
                sessions[sessions.len() - 1].id
            }
        };
        if self.active_session != Some(target_id) {
            self.open_session(target_id, window, cx);
        }
    }

    /// Switches to the next open running session in order, wrapping around.
    pub fn next_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_session(true, window, cx);
    }

    /// Switches to the previous open running session in order, wrapping around.
    pub fn prev_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_session(false, window, cx);
    }

    /// Attaches to a live remote session running on a connected host and opens it here.
    pub fn open_remote_active_session(
        &mut self,
        info: &RemoteActiveSessionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sessions_popover = None;
        self.sessions_popover_trigger = None;
        self.context_menu = None;
        self.armed_session_action = None;
        let Some(id) = self.store.update(cx, |store, cx| {
            store.open_remote_active_session(info, window, cx)
        }) else {
            return;
        };
        let already_open = self.active_session == Some(id) && self.active_subagent_id.is_none();
        if let Some(session) = self.store.read(cx).get(id) {
            let chat = session.chat.clone();
            Self::focus_chat(&chat, false, already_open, window, cx);
        }
        self.active_session = Some(id);
        self.active_subagent_id = None;
        self.last_selected = Some(id);
        cx.notify();
    }

    /// Closes a running session in the shared store (detaching from remote sessions).
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        self.context_menu = None;
        if self.armed_session_action == Some(ArmedSessionAction::CloseRunning(id)) {
            self.armed_session_action = None;
        }
        self.store
            .update(cx, |store, cx| store.close_session(id, cx));
    }

    /// Stops (kills) an active remote session on its remote daemon.
    pub fn kill_remote_session(&mut self, host_id: &str, session_id: &str, cx: &mut Context<Self>) {
        self.context_menu = None;
        if matches!(
            &self.armed_session_action,
            Some(ArmedSessionAction::KillRemote {
                session_id: armed_sid,
                ..
            }) if armed_sid == session_id
        ) {
            self.armed_session_action = None;
        }
        self.store.update(cx, |store, cx| {
            store.kill_remote_session(host_id, session_id, cx);
        });
    }

    pub(super) fn handle_kill_remote_session_click(
        &mut self,
        host_id: &str,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            &self.armed_session_action,
            Some(ArmedSessionAction::KillRemote {
                host_id: h,
                session_id: s,
            }) if h == host_id && s == session_id
        ) {
            self.armed_session_action = None;
            self.kill_remote_session(host_id, session_id, cx);
        } else {
            self.armed_session_action = Some(ArmedSessionAction::KillRemote {
                host_id: host_id.to_string(),
                session_id: session_id.to_string(),
            });
            cx.notify();
        }
    }

    pub(super) fn clear_armed_session_action(&mut self, cx: &mut Context<Self>) {
        if self.armed_session_action.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn handle_close_running_session_click(
        &mut self,
        running_id: usize,
        cx: &mut Context<Self>,
    ) {
        if self.armed_session_action == Some(ArmedSessionAction::CloseRunning(running_id)) {
            self.armed_session_action = None;
            self.close_session(running_id, cx);
        } else {
            self.armed_session_action = Some(ArmedSessionAction::CloseRunning(running_id));
            cx.notify();
        }
    }

    pub(super) fn handle_delete_saved_session_click(
        &mut self,
        persistent_id: &str,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn open_context_menu(
        &mut self,
        session_id: usize,
        short_id: SharedString,
        remote_kill: Option<(String, String)>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(SessionContextMenu {
            target: SessionContextTarget::Attached {
                session_id,
                short_id,
                remote_kill,
            },
            position,
        });
        cx.notify();
    }

    pub(super) fn open_remote_context_menu(
        &mut self,
        info: RemoteActiveSessionInfo,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(SessionContextMenu {
            target: SessionContextTarget::RemoteDetached(info),
            position,
        });
        cx.notify();
    }

    pub(super) fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_avatar_with_status(
        avatar: Option<Arc<Image>>,
        session_id: impl std::fmt::Display,
        aura_prefix: &str,
        avatar_size: f32,
        dot_border: Hsla,
        active: bool,
        theme: &ChatTheme,
    ) -> impl IntoElement {
        let zoom = theme.zoom();
        let scaled_avatar_size = (avatar_size * zoom).round();
        let dot_color = if active { theme.accent } else { theme.success };
        let dot_size = (if avatar_size >= 44.0 { 12.0 } else { 9.5 }) * zoom;
        div()
            .relative()
            .w(px(scaled_avatar_size))
            .h(px(scaled_avatar_size))
            .flex_shrink_0()
            .when(active, |d| {
                d.child(render_agent_aura(
                    format!("{aura_prefix}-{session_id}"),
                    scaled_avatar_size,
                    theme,
                ))
            })
            .child(
                div()
                    .w(px(scaled_avatar_size))
                    .h(px(scaled_avatar_size))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(theme.surface)
                    .child(crate::avatar_settings::render_agent_avatar(
                        avatar,
                        scaled_avatar_size,
                        theme,
                    )),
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

    pub(super) fn render_session_role_badge(
        role_name: SharedString,
        theme: &ChatTheme,
    ) -> gpui::Div {
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(div().flex_shrink_0().text_color(theme.dim).child("·"))
            .child(
                div()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.accent)
                    .truncate()
                    .child(role_name),
            )
    }

    pub(super) fn render_sessions_box(
        &self,
        kind: SessionListKind,
        highlight_id: Option<usize>,
        scroll_handle: &ScrollHandle,
        border_color: Option<Hsla>,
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
                let streaming = session.is_streaming(cx) || session.has_running_subagents(cx);
                let connecting_tick = session.connecting_tick(cx);
                let reconnecting_attempt = session.reconnecting_attempt(cx);
                let needs_attention = session.needs_attention(cx);
                let short_id = session.display_short_id(cx);
                let short_id_for_menu = short_id.clone();
                let remote_kill = session.remote_host_id.as_ref().and_then(|hid| {
                    let sid = session
                        .persistent_id
                        .as_deref()
                        .or_else(|| {
                            let s = session.chat.read(cx).model.session_id.0.as_ref();
                            (!s.is_empty()).then_some(s)
                        })?
                        .to_string();
                    Some((hid.clone(), sid))
                });
                let avatar = session.chat.read(cx).avatars.agent_avatar.clone();
                let agent_name = session.agent_name.clone();
                let profile = session.profile.clone();
                let role_name = session.role_name.clone();
                let remote_badge = session.remote_host_id.as_deref().map(|hid| {
                    session
                        .remote_host_label
                        .as_ref()
                        .map(std::string::ToString::to_string)
                        .or_else(|| store.remote_host_label(hid).map(str::to_string))
                        .unwrap_or_else(|| hid.to_string())
                });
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
                            this.open_context_menu(
                                id,
                                short_id_for_menu.clone(),
                                remote_kill.clone(),
                                ev.position,
                                cx,
                            );
                        }),
                    )
                    .child(Self::render_avatar_with_status(
                        avatar,
                        id,
                        "session-aura",
                        48.0,
                        row_bg,
                        streaming,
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
                                    .text_size(aera_ui::rem_px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(aera_ui::rem_px(11.))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(theme.muted)
                                            .child(agent_name),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.accent)
                                            .child(profile),
                                    )
                                    .when_some(role_name, |d, rname| {
                                        d.child(Self::render_session_role_badge(rname, &theme))
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(aera_ui::rem_px(10.5))
                                    .text_color(theme.dim)
                                    .when_some(remote_badge, |d, host| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(5.))
                                                .py(px(0.5))
                                                .rounded(px(4.))
                                                .bg(theme.control)
                                                .text_size(aera_ui::rem_px(9.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.fg)
                                                .child(host),
                                        )
                                    })
                                    .when_some(location_label, |d, loc| {
                                        if let Some(branch) = loc.strip_prefix("⎇ ") {
                                            d.child(
                                                div()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(3.))
                                                    .text_color(theme.muted)
                                                    .child(
                                                        svg()
                                                            .data(GIT_BRANCH_SVG)
                                                            .size(aera_ui::icon_px(10.5))
                                                            .flex_shrink_0()
                                                            .text_color(theme.muted),
                                                    )
                                                    .child(
                                                        div().truncate().child(branch.to_string()),
                                                    ),
                                            )
                                        } else {
                                            d.child(
                                                div()
                                                    .min_w_0()
                                                    .text_color(theme.muted)
                                                    .truncate()
                                                    .child(loc),
                                            )
                                        }
                                    })
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font(aera_ui::monospace_font())
                                            .child(short_id),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .child(format!("{msgs} msgs {tools} tools")),
                                    )
                                    .when_some(connecting_tick, |d, tick| {
                                        let label = match tick % 3 {
                                            0 => "Connecting.",
                                            1 => "Connecting..",
                                            _ => "Connecting...",
                                        };
                                        d.child(div().text_color(theme.accent).child(label))
                                    })
                                    .when_some(reconnecting_attempt, |d, attempt| {
                                        d.child(
                                            div()
                                                .text_color(theme.danger)
                                                .child(format!("Reconnecting ({attempt})…")),
                                        )
                                    })
                                    .when(reconnecting_attempt.is_none() && needs_attention, |d| {
                                        d.child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.accent)
                                                .child("Needs approval"),
                                        )
                                    }),
                            ),
                    )
            })
            .collect();

        let remote_prefix = kind.remote_row_prefix();
        let remote_rows: Vec<_> = store
            .detached_remote_active_sessions(cx)
            .into_iter()
            .enumerate()
            .map(|(ix, info)| {
                let info_owned = info.clone();
                let info_for_click = info_owned.clone();
                let info_for_menu = info_owned;
                let debug_id = format!("{remote_prefix}-{ix}");
                let short_id: String = info.session_id.chars().take(8).collect();
                let saved_meta = store.saved_session_meta(&info.session_id);
                let (agent_name, profile_opt) = store.resolve_remote_agent_label(info);
                let profile = profile_opt.unwrap_or_else(|| "Default".to_string());
                let title = store
                    .custom_title_for(&info.session_id)
                    .map(str::to_string)
                    .or_else(|| {
                        saved_meta.and_then(|m| crate::model::clean_saved_session_title(&m.title))
                    })
                    .unwrap_or_else(|| format!("{agent_name} · {short_id}"));
                let role_name = saved_meta.and_then(|m| m.role_name.clone());
                let msg_count = saved_meta.map_or(0, |m| m.message_count);
                let location = std::path::Path::new(&info.remote_cwd)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| info.remote_cwd.clone(), str::to_string);
                let needs_attention = info.status == RemoteSessionLiveStatus::NeedsAttention
                    || info.pending_permissions > 0;
                let is_connecting = info.status == RemoteSessionLiveStatus::Connecting;
                let has_aura = info.status.has_aura();
                let host_label = if info.host_label.is_empty() {
                    info.host_id.clone()
                } else {
                    info.host_label.clone()
                };
                let row_bg = theme.surface;

                div()
                    .id((remote_prefix, ix))
                    .debug_selector(move || debug_id.clone())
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
                        this.open_remote_active_session(&info_for_click, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_remote_context_menu(info_for_menu.clone(), ev.position, cx);
                        }),
                    )
                    .child(Self::render_avatar_with_status(
                        store.agent_avatar(&info.agent_id),
                        &info.session_id,
                        "remote-session-aura",
                        48.0,
                        row_bg,
                        has_aura,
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
                                    .text_size(aera_ui::rem_px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(aera_ui::rem_px(11.))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(theme.muted)
                                            .child(agent_name),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.accent)
                                            .child(profile),
                                    )
                                    .when_some(role_name, |d, rname| {
                                        d.child(Self::render_session_role_badge(
                                            SharedString::from(rname),
                                            &theme,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(aera_ui::rem_px(10.5))
                                    .text_color(theme.dim)
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.))
                                            .py(px(0.5))
                                            .rounded(px(4.))
                                            .bg(theme.control)
                                            .text_size(aera_ui::rem_px(9.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.fg)
                                            .child(host_label),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_color(theme.muted)
                                            .truncate()
                                            .child(location),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font(aera_ui::monospace_font())
                                            .child(short_id),
                                    )
                                    .when(msg_count > 0, |d| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .child(format!("{msg_count} msgs")),
                                        )
                                    })
                                    .when(needs_attention, |d| {
                                        d.child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.accent)
                                                .child("Needs approval"),
                                        )
                                    })
                                    .when(!needs_attention && is_connecting, |d| {
                                        d.child(div().text_color(theme.accent).child("Connecting…"))
                                    })
                                    .when(!needs_attention && !is_connecting, |d| {
                                        d.child(
                                            div()
                                                .text_color(theme.success)
                                                .child("Live · Click to attach"),
                                        )
                                    }),
                            ),
                    )
            })
            .collect();

        let scroll_for_canvas = scroll_handle.clone();
        div()
            .relative()
            .w_full()
            .p(px(4.))
            .rounded(px(12.))
            .bg(theme.surface)
            .when_some(border_color, |d, color| d.border_1().border_color(color))
            .child(
                div()
                    .id(kind.scroll_id())
                    .w_full()
                    .max_h(aera_ui::rem_px(kind.max_height()))
                    .overflow_y_scroll()
                    .track_scroll(scroll_handle)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows)
                    .children(remote_rows),
            )
            .child(aera_ui::OverlayScrollbar::scroll(
                (kind.scroll_id(), 1u32),
                scroll_for_canvas,
                theme.scrollbar,
            ))
    }

    pub(super) fn render_running_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let count = store.sessions().len() + store.detached_remote_active_sessions(cx).len();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(aera_ui::rem_px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.dim)
                    .child(format!("RUNNING ({count})")),
            )
            .child(self.render_sessions_box(
                SessionListKind::Empty,
                self.last_selected,
                &self.empty_scroll,
                None,
                cx,
            ))
    }

    #[cfg(debug_assertions)]
    pub(super) fn render_agent_card(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let avatar = store.agent_avatar("mock");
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
            .child({
                let card_av = (46. * theme.zoom()).round();
                div()
                    .w(px(card_av))
                    .h(px(card_av))
                    .rounded_full()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .bg(theme.control)
                    .child(crate::avatar_settings::render_agent_avatar(
                        avatar, card_av, &theme,
                    ))
            })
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
                            .text_size(aera_ui::rem_px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .text_center()
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.muted)
                            .text_center()
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .w(aera_ui::rem_px(46.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(2.))
                    .child(
                        svg()
                            .data(CHEVRON_RIGHT_SVG)
                            .size(aera_ui::icon_px(13.))
                            .flex_shrink_0()
                            .text_color(theme.dim),
                    ),
            )
    }
}

pub(super) fn render_tab_label(
    label: &'static str,
    active: bool,
    theme: &ChatTheme,
) -> impl IntoElement {
    div()
        .relative()
        .child(
            div()
                .text_size(aera_ui::rem_px(12.5))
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
                .text_size(aera_ui::rem_px(12.5))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { theme.fg } else { theme.dim })
                .child(label),
        )
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if let Some(id) = self.active_session
            && let Some(session) = self.store.read(cx).get(id)
        {
            let active_chat = self
                .active_subagent_id
                .as_deref()
                .and_then(|sub_id| session.subagent_chat(sub_id, cx))
                .unwrap_or_else(|| session.chat.clone());
            div()
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(active_chat)
                .when_some(self.sessions_popover, |d, anchor| {
                    d.child(self.render_sessions_popover(anchor, cx))
                })
                .when_some(self.context_menu.as_ref(), |d, menu| {
                    d.child(self.render_context_menu(menu, cx))
                })
                .into_any_element()
        } else {
            self.render_empty(window, cx).into_any_element()
        };

        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .track_focus(&self.focus_handle)
            .key_context(AGENT_PANEL_KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &NextSession, window, cx| {
                this.next_session(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevSession, window, cx| {
                this.prev_session(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.active_session.is_none() {
                        window.focus(&this.focus_handle, cx);
                    }
                }),
            )
            .child(content)
    }
}
