//! Shared agent session store and per-panel [`AgentPanel`] view.
//!
//! Multiple [`AgentPanel`] instances (for example, in different workspace slots)
//! can share one [`AgentSessionStore`], so each panel can independently view the
//! picker or a different running chat session side-by-side.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Anchor, AnyElement, App, AppContext as _, BorderStyle, Bounds, ClipboardItem, Context, Corners,
    CursorStyle, Edges, Entity, FontWeight, Hsla, Image, ImageFormat, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Subscription, Window, anchored, canvas, deferred,
    div, font, img, prelude::*, px, quad, size,
};

use crate::chat_view::ChatView;
use crate::model::AuthorRole;
use crate::theme_vesper as v;

const AGENT_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_agent.png");

/// A running mock agent session shared across panels.
pub struct AgentSession {
    pub id: usize,
    pub short_id: SharedString,
    pub agent_name: &'static str,
    pub profile: &'static str,
    pub chat: Entity<ChatView>,
}

impl AgentSession {
    fn title(&self, cx: &App) -> SharedString {
        let model = &self.chat.read(cx).model;
        if let Some(first_user) = model
            .items
            .iter()
            .find(|item| item.author == AuthorRole::User && !item.markdown.trim().is_empty())
        {
            let line = first_user.markdown.lines().next().unwrap_or("").trim();
            if !line.is_empty() {
                return SharedString::from(line.to_string());
            }
        }
        SharedString::from(format!("Mock session #{}", self.id))
    }

    fn message_count(&self, cx: &App) -> usize {
        self.chat.read(cx).model.items.len()
    }

    fn is_streaming(&self, cx: &App) -> bool {
        self.chat.read(cx).model.is_streaming
    }
}

/// Owns all running agent sessions so multiple panels can share them.
pub struct AgentSessionStore {
    sessions: Vec<AgentSession>,
    next_id: usize,
    _chat_subscriptions: Vec<(usize, Subscription)>,
}

impl AgentSessionStore {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            sessions: Vec::new(),
            next_id: 1,
            _chat_subscriptions: Vec::new(),
        }
    }

    pub fn sessions(&self) -> &[AgentSession] {
        &self.sessions
    }

    pub fn get(&self, id: usize) -> Option<&AgentSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    /// Starts a new Mock Agent session and returns its id.
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let id = self.next_id;
        self.next_id += 1;

        let short_id =
            SharedString::from(format!("{:08x}", 0xE3C0_E920u32.wrapping_add(id as u32)));
        let chat = cx.new(|cx| ChatView::new(window, cx).with_titlebar(false));
        let sub = cx.observe(&chat, |_, _, cx| cx.notify());

        self.sessions.push(AgentSession {
            id,
            short_id,
            agent_name: "Mock Agent",
            profile: "Default",
            chat,
        });
        self._chat_subscriptions.push((id, sub));
        cx.notify();
        id
    }

    /// Stops and removes a running session by id.
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        let before = self.sessions.len();
        self.sessions.retain(|s| s.id != id);
        self._chat_subscriptions.retain(|(sid, _)| *sid != id);
        if self.sessions.len() != before {
            cx.notify();
        }
    }
}

#[derive(Clone, Copy)]
enum SessionListKind {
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
            Self::Empty => 260.0,
            Self::Popover => 340.0,
        }
    }

    const fn show_new(self) -> bool {
        matches!(self, Self::Popover)
    }
}

struct SessionContextMenu {
    session_id: usize,
    short_id: SharedString,
    position: Point<Pixels>,
}

/// Per-panel view that switches between the "Choose an Agent" picker and
/// whichever [`AgentSession`] is open in this panel.
pub struct AgentPanel {
    store: Entity<AgentSessionStore>,
    active_session: Option<usize>,
    last_selected: Option<usize>,
    context_menu: Option<SessionContextMenu>,
    sessions_popover: Option<Point<Pixels>>,
    popover_scroll: ScrollHandle,
    empty_scroll: ScrollHandle,
    selector_bounds: Rc<Cell<Bounds<Pixels>>>,
    agent_avatar: Arc<Image>,
    _store_sub: Subscription,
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
            cx.notify();
        });

        Self {
            store,
            active_session: None,
            last_selected: None,
            context_menu: None,
            sessions_popover: None,
            popover_scroll: ScrollHandle::new(),
            empty_scroll: ScrollHandle::new(),
            selector_bounds: Rc::new(Cell::new(Bounds::default())),
            agent_avatar: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                AGENT_AVATAR_PNG.to_vec(),
            )),
            _store_sub: sub,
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

    /// Name of the active session's agent, if a session is currently open.
    pub fn active_agent_title(&self, cx: &App) -> Option<&'static str> {
        let id = self.active_session?;
        self.store
            .read(cx)
            .get(id)
            .map(|session| session.agent_name)
    }

    /// Renders the compact model/config selector button for the panel header.
    pub fn render_header_selector(&self, cx: &App) -> Option<AnyElement> {
        let id = self.active_session?;
        let session = self.store.read(cx).get(id)?;
        let chat = session.chat.clone();
        let chat_ref = chat.read(cx);
        let label = chat_ref.model.selected_model_label().to_string();
        let chevron = chat_ref.chevron_down.clone();
        let bounds_for_canvas = Rc::clone(&self.selector_bounds);
        let bounds_for_click = Rc::clone(&self.selector_bounds);

        Some(
            div()
                .id(("header-model-selector", id))
                .relative()
                .h(px(22.))
                .px(px(6.))
                .rounded(px(5.))
                .hover(|s| s.bg(v::c(v::HOVER)).text_color(v::c(v::FG)))
                .cursor(CursorStyle::PointingHand)
                .flex()
                .items_center()
                .gap(px(4.))
                .text_xs()
                .text_color(v::c(v::MUTED))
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
                .child(img(chevron).w(px(11.)).h(px(11.)).flex_shrink_0())
                .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let b = bounds_for_click.get();
                    let anchor = if b.size.width > px(0.) {
                        Point::new(b.origin.x, b.bottom() + px(4.))
                    } else {
                        Point::new(ev.position.x, ev.position.y + px(12.))
                    };
                    chat.update(cx, |chat, cx| chat.toggle_config_menu(anchor, cx));
                })
                .into_any_element(),
        )
    }

    /// Returns from the active chat session back to the empty agent panel.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        self.sessions_popover = None;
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
        self.store
            .update(cx, |store, cx| store.close_session(id, cx));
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

    fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn render_avatar_with_status(&self, dot_border: Hsla, streaming: bool) -> impl IntoElement {
        let dot_color = if streaming {
            v::c(v::PEACH)
        } else {
            v::c(v::MINT)
        };
        div()
            .relative()
            .w(px(48.))
            .h(px(48.))
            .flex_shrink_0()
            .child(
                div()
                    .w(px(48.))
                    .h(px(48.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(v::c(v::SURFACE))
                    .child(img(self.agent_avatar.clone()).w(px(48.)).h(px(48.))),
            )
            .child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .w(px(12.))
                    .h(px(12.))
                    .rounded_full()
                    .bg(dot_color)
                    .border_2()
                    .border_color(dot_border),
            )
    }

    fn render_sessions_section(
        &self,
        kind: SessionListKind,
        highlight_id: Option<usize>,
        scroll_handle: &ScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let count = store.sessions().len();
        let row_prefix = kind.row_prefix();
        let rows: Vec<_> = store
            .sessions()
            .iter()
            .map(|session| {
                let id = session.id;
                let selected = highlight_id == Some(id);
                let row_bg = if selected {
                    v::c(0x1C2229)
                } else {
                    v::c(v::SURFACE)
                };
                let title = session.title(cx);
                let msg_count = session.message_count(cx);
                let streaming = session.is_streaming(cx);
                let short_id = session.short_id.clone();
                let short_id_for_menu = short_id.clone();
                let agent_name = session.agent_name;
                let profile = session.profile;

                div()
                    .id((row_prefix, id))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(row_bg)
                    .hover(|s| s.bg(v::c(v::HOVER)))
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
                    .child(self.render_avatar_with_status(row_bg, streaming))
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
                                    .text_color(v::c(v::FG))
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(11.))
                                    .child(div().text_color(v::c(v::MUTED)).child(agent_name))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(v::c(v::PEACH))
                                            .child(profile),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(10.5))
                                    .text_color(v::c(v::DIM))
                                    .child(div().font(font("Menlo")).child(short_id))
                                    .child(format!("{msg_count} blocks")),
                            ),
                    )
            })
            .collect();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::DIM))
                            .child(format!("RUNNING ({count})")),
                    )
                    .when(kind.show_new(), |d| {
                        d.child(
                            div()
                                .id("sessions-popover-new")
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(v::c(v::PEACH))
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .cursor(CursorStyle::PointingHand)
                                .child("+ New")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.launch_mock_agent(window, cx);
                                })),
                        )
                    }),
            )
            .child({
                let scroll_for_canvas = scroll_handle.clone();
                div()
                    .relative()
                    .w_full()
                    .p(px(4.))
                    .rounded(px(12.))
                    .bg(v::c(v::SURFACE))
                    .border_1()
                    .border_color(v::c(v::BORDER))
                    .child(
                        div()
                            .id(kind.scroll_id())
                            .w_full()
                            .max_h(px(kind.max_height()))
                            .overflow_y_scroll()
                            .track_scroll(scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(rows),
                    )
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), window, _| {
                                let max_f = f32::from(scroll_for_canvas.max_offset().y);
                                let vp_f = f32::from(bounds.size.height);
                                if max_f <= 0.5 || vp_f <= 16.0 {
                                    return;
                                }
                                let cur_f =
                                    (-f32::from(scroll_for_canvas.offset().y)).clamp(0.0, max_f);
                                let track_h = (vp_f - 12.0).max(12.0);
                                let thumb_h =
                                    (track_h * (vp_f / (max_f + vp_f))).clamp(20.0, track_h);
                                let max_travel = (track_h - thumb_h).max(0.0);
                                let top_off = (cur_f / max_f).clamp(0.0, 1.0) * max_travel;
                                let thumb_bounds = Bounds::new(
                                    gpui::point(
                                        bounds.right() - px(6.),
                                        bounds.top() + px(6. + top_off),
                                    ),
                                    size(px(3.5), px(thumb_h)),
                                );
                                window.paint_quad(quad(
                                    thumb_bounds,
                                    Corners::all(px(2.)),
                                    v::c(0x3A3A42),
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
    }

    fn render_running_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_sessions_section(
            SessionListKind::Empty,
            self.last_selected,
            &self.empty_scroll,
            cx,
        )
    }

    fn render_agent_card(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .w_full()
            .px(px(12.))
            .py(px(11.))
            .rounded(px(12.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
            .hover(|s| s.bg(v::c(v::HOVER)).border_color(v::c(0x363636)))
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
                    .bg(v::c(v::CONTROL))
                    .child(img(self.agent_avatar.clone()).w(px(46.)).h(px(46.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::FG))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(v::c(v::MUTED))
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(15.))
                    .text_color(v::c(v::DIM))
                    .child("›"),
            )
    }

    fn render_context_menu(
        &self,
        menu: &SessionContextMenu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let session_id = menu.session_id;
        let short_id = menu.short_id.clone();
        let position = menu.position;

        div()
            .id("agent-session-context-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)),
            )
            .child(deferred(
                anchored().position(position).child(
                    div()
                        .id("agent-session-context-menu")
                        .w(px(168.))
                        .p(px(4.))
                        .rounded(px(8.))
                        .bg(v::c(v::SURFACE))
                        .border_1()
                        .border_color(v::c(v::BORDER))
                        .shadow_md()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("ctx-copy-session-id")
                                .w_full()
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .text_size(px(12.))
                                .text_color(v::c(v::FG))
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .cursor(CursorStyle::PointingHand)
                                .child("Copy Session ID")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        short_id.to_string(),
                                    ));
                                    this.dismiss_context_menu(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("ctx-close-session")
                                .w_full()
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .text_size(px(12.))
                                .text_color(v::c(v::RED))
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .cursor(CursorStyle::PointingHand)
                                .child("Close Session")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_session(session_id, cx);
                                })),
                        ),
                ),
            ))
    }

    fn render_sessions_popover(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("sessions-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_sessions_popover(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_sessions_popover(cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("sessions-popover-card")
                            .w(px(340.))
                            .p(px(8.))
                            .rounded(px(12.))
                            .bg(v::c(v::BG))
                            .border_1()
                            .border_color(v::c(0x303030))
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(self.render_sessions_section(
                                SessionListKind::Popover,
                                self.active_session,
                                &self.popover_scroll,
                                cx,
                            )),
                    ),
            ))
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_sessions = !self.store.read(cx).sessions().is_empty();
        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(v::c(v::BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(16.))
            .py(px(20.))
            .child(
                div()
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
                                    .text_color(v::c(v::FG))
                                    .child("Choose an Agent"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(v::c(v::MUTED))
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
                            .child(self.render_agent_card(
                                "agent-card-mock",
                                "Mock Agent",
                                "Default · Mock ACP v1",
                                cx,
                            )),
                    ),
            )
            .when_some(self.context_menu.as_ref(), |d, menu| {
                d.child(self.render_context_menu(menu, cx))
            })
    }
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
}
