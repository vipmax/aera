//! Empty agent panel (running agents + agent picker) that switches into a
//! live [`ChatView`] session when an agent is started or selected.

use std::sync::Arc;

use gpui::{
    App, Context, CursorStyle, Entity, FontWeight, Hsla, Image, ImageFormat, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Window, div, font, img, prelude::*, px,
};

use crate::chat_view::ChatView;
use crate::model::AuthorRole;
use crate::theme_vesper as v;

const AGENT_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_agent.png");

/// A running mock agent session shown in the agent panel.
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
}

/// Manages running agent sessions and switches between the "Choose an Agent"
/// picker and the active [`ChatView`].
pub struct AgentPanel {
    sessions: Vec<AgentSession>,
    active_session: Option<usize>,
    last_selected: Option<usize>,
    next_id: usize,
    agent_avatar: Arc<Image>,
}

impl AgentPanel {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            sessions: Vec::new(),
            active_session: None,
            last_selected: None,
            next_id: 1,
            agent_avatar: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                AGENT_AVATAR_PNG.to_vec(),
            )),
        }
    }

    /// `true` when viewing a specific agent's chat session rather than the picker.
    pub fn is_in_session(&self) -> bool {
        self.active_session.is_some()
    }

    /// Name of the active session's agent, if a session is currently open.
    pub fn active_agent_title(&self) -> Option<&'static str> {
        let id = self.active_session?;
        self.sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| session.agent_name)
    }

    /// Returns from the active chat session back to the empty agent panel.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.active_session.take().is_some() {
            cx.notify();
        }
    }

    /// Starts a new Mock Agent session and navigates straight into it.
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;

        let short_id =
            SharedString::from(format!("{:08x}", 0xE3C0_E920u32.wrapping_add(id as u32)));
        let chat = cx.new(|cx| ChatView::new(window, cx).with_titlebar(false));
        let focus = chat.read(cx).input_focus_handle(cx);
        window.focus(&focus, cx);

        self.sessions.push(AgentSession {
            id,
            short_id,
            agent_name: "Mock Agent",
            profile: "Default",
            chat,
        });
        self.active_session = Some(id);
        self.last_selected = Some(id);
        cx.notify();
    }

    /// Opens an existing running session by id.
    pub fn open_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.iter().find(|s| s.id == id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
            self.active_session = Some(id);
            self.last_selected = Some(id);
            cx.notify();
        }
    }

    /// Stops and removes a running session.
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        self.sessions.retain(|s| s.id != id);
        if self.active_session == Some(id) {
            self.active_session = None;
        }
        if self.last_selected == Some(id) {
            self.last_selected = self.sessions.last().map(|s| s.id);
        }
        cx.notify();
    }

    fn render_avatar_with_status(&self, dot_border: Hsla) -> impl IntoElement {
        div()
            .relative()
            .w(px(36.))
            .h(px(36.))
            .flex_shrink_0()
            .child(
                div()
                    .w(px(36.))
                    .h(px(36.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(v::c(v::SURFACE))
                    .child(img(self.agent_avatar.clone()).w(px(36.)).h(px(36.))),
            )
            .child(
                div()
                    .absolute()
                    .right(px(-1.))
                    .bottom(px(-1.))
                    .w(px(10.))
                    .h(px(10.))
                    .rounded_full()
                    .bg(v::c(v::MINT))
                    .border_2()
                    .border_color(dot_border),
            )
    }

    fn render_running_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.sessions.len();
        let rows = self.sessions.iter().map(|session| {
            let id = session.id;
            let selected = self.last_selected == Some(id);
            let row_bg = if selected {
                v::c(0x1C2229)
            } else {
                v::c(v::SURFACE)
            };
            let title = session.title(cx);
            let msg_count = session.message_count(cx);

            div()
                .id(("running-agent-session", id))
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
                .child(self.render_avatar_with_status(row_bg))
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
                                .child(div().text_color(v::c(v::MUTED)).child(session.agent_name))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(v::c(v::PEACH))
                                        .child(session.profile),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(10.5))
                                .text_color(v::c(v::DIM))
                                .child(div().font(font("Menlo")).child(session.short_id.clone()))
                                .child(format!("{msg_count} blocks")),
                        ),
                )
                .child(
                    div()
                        .id(("close-agent-session", id))
                        .w(px(22.))
                        .h(px(22.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.))
                        .text_color(v::c(v::DIM))
                        .hover(|s| s.bg(v::c(v::CONTROL)).text_color(v::c(v::FG)))
                        .cursor(CursorStyle::PointingHand)
                        .child("×")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_session(id, cx);
                        })),
                )
        });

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
                    .text_color(v::c(v::DIM))
                    .child(format!("RUNNING ({count})")),
            )
            .child(
                div()
                    .w_full()
                    .p(px(4.))
                    .rounded(px(12.))
                    .bg(v::c(v::SURFACE))
                    .border_1()
                    .border_color(v::c(v::BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows),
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
                    .w(px(36.))
                    .h(px(36.))
                    .rounded_full()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .bg(v::c(v::CONTROL))
                    .child(img(self.agent_avatar.clone()).w(px(36.)).h(px(36.))),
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

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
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
                    .when(!self.sessions.is_empty(), |d| {
                        d.child(self.render_running_sessions(cx))
                    })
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
                                    .child("Select an AI agent to inspect diffs, write code, and run commands."),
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
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(id) = self.active_session
            && let Some(session) = self.sessions.iter().find(|s| s.id == id)
        {
            return session.chat.clone().into_any_element();
        }
        self.render_empty(cx).into_any_element()
    }
}
