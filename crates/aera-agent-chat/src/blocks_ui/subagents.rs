use std::path::Path;

use gpui::{
    AnyElement, Context, CursorStyle, Entity, FontWeight, MouseButton, SharedString, div,
    pulsating_between, px, svg,
};

use super::*;
use crate::chat_view::{PendingPermission, SubagentNavigateRequested, SubagentRoleState};
use crate::model::{SessionMessageBlock, SubagentWorkState};

/// Minimalist outline robot SVG used for subagents in both `ChatView` and `ProjectsPanel`.
pub const SUBAGENT_ROBOT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.2v2.1"/><circle cx="8" cy="1.8" r="0.6" fill="currentColor" stroke="none"/><rect x="2.75" y="4.5" width="10.5" height="8.25" rx="2.4"/><path d="M6.2 8.2v1.3"/><path d="M9.8 8.2v1.3"/><path d="M1.5 8.5h1.25"/><path d="M13.25 8.5h1.25"/></svg>"#;

const ARROW_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 8H3.5"/><path d="M7.5 4L3.5 8l4 4"/></svg>"#;
const ARROW_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8h9"/><path d="M8.5 4l4 4-4 4"/></svg>"#;
const SPLIT_PANEL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M8.5 2.5v11"/></svg>"#;

fn short_cwd_label(raw: &str) -> String {
    let p = Path::new(raw);
    p.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map_or_else(|| raw.to_string(), ToString::to_string)
}

fn state_colors(
    state: &SubagentWorkState,
    has_pending_approval: bool,
    theme: &ChatTheme,
) -> (Hsla, &'static str) {
    if has_pending_approval || state.is_requires_action() {
        return (theme.accent, "Needs approval");
    }
    match state {
        SubagentWorkState::Running => (theme.accent, "Running"),
        SubagentWorkState::Idle {
            stop_reason: Some(r),
            ..
        } if r == "error" => (theme.danger, "Error"),
        SubagentWorkState::Idle {
            stop_reason: Some(r),
            ..
        } if r == "cancelled" => (theme.muted, "Cancelled"),
        SubagentWorkState::Idle { .. } => (theme.success, "Done"),
        SubagentWorkState::Unknown => (theme.muted, "Unknown"),
        SubagentWorkState::Disconnected => (theme.muted, "Disconnected"),
        SubagentWorkState::Unconfirmed => (theme.dim, "Inactive"),
        SubagentWorkState::Other { .. } => (theme.info, "Active"),
        SubagentWorkState::RequiresAction => (theme.accent, "Needs approval"),
    }
}

impl ChatView {
    /// Renders an in-stream subagent card inside a parent chat.
    ///
    /// - While `Running`, `RequiresAction`, or `Error`: compact 2-line card showing
    ///   live status, latest child activity (or error), tool count, optional `Stop`, and `→`.
    /// - Once `Idle` / `Cancelled` / `Unknown`: collapses cleanly into a 1-line row aligned
    ///   with `CompactToolRow` pills.
    pub(super) fn render_subagent_card(
        &self,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(card) = item.as_subagent_card() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let is_active = card.state.is_active() || card.has_pending_approval;
        let is_error = card.state.is_error();
        let show_two_lines = is_active || is_error;
        let (status_color, status_label) = state_colors(&card.state, card.has_pending_approval, t);
        let sid_open = card.session_id.clone();
        let sid_cancel = card.session_id.clone();
        let can_cancel = card.can_cancel && card.state.is_active();
        let hover_bg = t.hover;
        let scale = t.text_scale();
        let cwd_chip = card.cwd.as_deref().map(short_cwd_label);
        let tool_count_text = (card.tool_count > 0).then(|| {
            if card.tool_count == 1 {
                "1 tool".to_string()
            } else {
                format!("{} tools", card.tool_count)
            }
        });

        let pill = div()
            .w(px(68. * scale))
            .h(px(19. * scale))
            .px(px(6.))
            .rounded(px(4.))
            .bg(t.purple_bg)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .flex_shrink_0()
            .child(
                svg()
                    .data(SUBAGENT_ROBOT_SVG)
                    .size(px(11. * scale))
                    .flex_shrink_0()
                    .text_color(t.purple),
            )
            .child(
                div()
                    .text_size(aera_ui::rem_px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.purple)
                    .child("Agent"),
            );

        let status_dot: AnyElement = if card.state.is_running() && !card.has_pending_approval {
            synced_pulse_element(
                ("subagent-card-dot", item.id),
                div().size(px(6.)).rounded_full().bg(status_color),
                Duration::from_millis(AURA_BREATHE_DURATION_MS),
                |el, delta| {
                    let v = pulsating_between(0.0, 1.0)(delta);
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

        let stop_btn = can_cancel.then(|| {
            let danger = t.danger;
            div()
                .id(("subagent-card-stop", item.id))
                .px(px(6.))
                .py(px(1.5))
                .rounded(px(4.))
                .bg(danger.opacity(0.14))
                .hover(move |s| s.bg(danger.opacity(0.24)))
                .cursor(CursorStyle::PointingHand)
                .text_size(aera_ui::rem_px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(danger)
                .child("Stop")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.cancel_subagent(&sid_cancel, cx);
                }))
        });

        let second_line: Option<AnyElement> = if is_error {
            let msg = card
                .state
                .error_message()
                .unwrap_or("Subagent failed")
                .to_string();
            Some(
                div()
                    .w_full()
                    .min_w_0()
                    .pl(px(76. * scale))
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(t.danger)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(msg)
                    .into_any_element(),
            )
        } else if show_two_lines {
            let preview = card
                .latest_activity
                .as_deref()
                .or(card.description.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            preview.map(|line| {
                div()
                    .w_full()
                    .min_w_0()
                    .pl(px(76. * scale))
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(t.muted)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(line)
                    .into_any_element()
            })
        } else {
            None
        };

        let top_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(pill)
                    .child(
                        div()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(if is_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active { t.fg } else { t.text })
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(card.title.clone()),
                    )
                    .when_some(cwd_chip, |d, cwd_name| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(t.control)
                                .text_size(aera_ui::rem_px(10.))
                                .text_color(t.dim)
                                .child(cwd_name),
                        )
                    })
                    .when(!show_two_lines, |d| {
                        d.when_some(tool_count_text.clone(), |d, tc| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(t.dim)
                                    .child(format!("· {tc}")),
                            )
                        })
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(status_dot)
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.))
                                    .font_weight(if is_active || is_error {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_active || is_error {
                                        status_color
                                    } else {
                                        t.dim
                                    })
                                    .child(if show_two_lines {
                                        if let Some(ref tc) = tool_count_text {
                                            format!("{status_label} · {tc}")
                                        } else {
                                            status_label.to_string()
                                        }
                                    } else {
                                        status_label.to_string()
                                    }),
                            ),
                    )
                    .when_some(stop_btn, gpui::ParentElement::child)
                    .child(
                        svg()
                            .data(ARROW_RIGHT_SVG)
                            .size(px(12.))
                            .flex_shrink_0()
                            .text_color(t.dim),
                    ),
            );

        let border_col = if card.has_pending_approval || card.state.is_requires_action() {
            t.accent.opacity(0.6)
        } else if is_error {
            t.danger.opacity(0.4)
        } else if card.state.is_running() {
            t.accent.opacity(0.35)
        } else {
            t.border.opacity(0.55)
        };

        div()
            .id(("subagent-card", item.id))
            .w_full()
            .min_w_0()
            .px(px(if show_two_lines { 8. } else { 4. }))
            .py(px(if show_two_lines { 6. } else { 3. }))
            .rounded(px(if show_two_lines { 7. } else { 5. }))
            .when(show_two_lines, |d| {
                d.bg(t.surface).border_1().border_color(border_col)
            })
            .hover(move |s| s.bg(hover_bg))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(top_row)
            .when_some(second_line, gpui::ParentElement::child)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, ev: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(SubagentNavigateRequested {
                    target_subagent_id: Some(sid_open.clone()),
                    open_in_new_panel: ev.modifiers().shift,
                });
            }))
            .into_any_element()
    }

    /// Renders an inter-session `session_message` block (e.g. instructions from a parent
    /// agent to a child subagent). Never rendered with the human user's avatar.
    pub(super) fn render_session_message(
        &self,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(msg) = item.as_session_message() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let header_label = session_message_header_label(msg);
        let nav_target: Option<Option<String>> = if msg.is_outgoing {
            msg.recipient_session_id
                .as_ref()
                .map(|sid| Some(sid.clone()))
        } else if let Some(ref role) = self.subagent_role {
            msg.sender_session_id.as_ref().map(|sid| {
                if sid == &role.root_session_id {
                    None
                } else {
                    Some(sid.clone())
                }
            })
        } else {
            msg.sender_session_id.as_ref().map(|sid| Some(sid.clone()))
        };

        let header = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                svg()
                    .data(SUBAGENT_ROBOT_SVG)
                    .size(px(12.))
                    .flex_shrink_0()
                    .text_color(t.accent),
            )
            .child(
                div()
                    .text_size(aera_ui::rem_px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.muted)
                    .child(header_label),
            );

        let header_el: AnyElement = if let Some(target) = nav_target {
            div()
                .id(("session-msg-nav", item.id))
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.opacity(0.85))
                .child(header)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, ev: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SubagentNavigateRequested {
                        target_subagent_id: target.clone(),
                        open_in_new_panel: ev.modifiers().shift,
                    });
                }))
                .into_any_element()
        } else {
            header.into_any_element()
        };

        let body_text = if msg.markdown.trim().is_empty() {
            "(empty message)".to_string()
        } else {
            msg.markdown.clone()
        };

        div()
            .id(("session-msg-block", item.id))
            .w_full()
            .min_w_0()
            .px(px(11.))
            .py(px(8.))
            .rounded(px(7.))
            .bg(t.surface)
            .border_l_2()
            .border_color(t.accent.opacity(0.55))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(header_el)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(13.))
                    .line_height(aera_ui::rem_px(19.5))
                    .text_color(t.text)
                    .child(body_text),
            )
            .into_any_element()
    }

    /// Renders the Delta-style `← 🤖 <Title>` header bar at the top of an open child subagent view.
    pub(crate) fn render_subagent_top_bar(
        &self,
        role: &SubagentRoleState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let back_target: Option<String> = if role.parent_session_id == role.root_session_id
            || role.parent_session_id.is_empty()
        {
            None
        } else {
            Some(role.parent_session_id.clone())
        };
        let split_sid = role.session_id.clone();
        let cancel_sid = role.session_id.clone();
        let root_for_cancel = role.root_chat.clone();
        let can_cancel = role.can_cancel && role.state.is_active();
        let (status_color, status_label) = state_colors(
            &role.state,
            self.queue.pending_permission.is_some() || self.queue.pending_elicitation.is_some(),
            t,
        );

        let has_nested_crumbs = role.breadcrumbs.len() > 2;
        let mut crumb_row = div().flex_1().min_w_0().flex().items_center().gap(px(5.));

        if has_nested_crumbs {
            let last_ix = role.breadcrumbs.len().saturating_sub(1);
            for (ix, (crumb_target, crumb_label)) in role.breadcrumbs.iter().enumerate() {
                let is_last = ix == last_ix;
                if ix > 0 {
                    crumb_row = crumb_row
                        .child(div().flex_shrink_0().text_xs().text_color(t.dim).child("/"));
                }
                if is_last {
                    crumb_row = crumb_row.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(crumb_label.clone()),
                    );
                } else {
                    let target = crumb_target.clone();
                    crumb_row = crumb_row.child(
                        div()
                            .id(("subagent-crumb", ix))
                            .max_w(px(120.))
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .text_color(t.muted)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(crumb_label.clone())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, ev: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SubagentNavigateRequested {
                                    target_subagent_id: target.clone(),
                                    open_in_new_panel: ev.modifiers().shift,
                                });
                            })),
                    );
                }
            }
        } else {
            crumb_row = crumb_row
                .child(
                    svg()
                        .data(SUBAGENT_ROBOT_SVG)
                        .size(px(13.))
                        .flex_shrink_0()
                        .text_color(t.purple),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.fg)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(role.title.clone()),
                );
        }

        div()
            .id("subagent-top-bar")
            .w_full()
            .h(px(32.))
            .px(px(12.))
            .bg(t.surface)
            .border_b_1()
            .border_color(t.border.opacity(0.6))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("subagent-back-btn")
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(5.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(hover_bg))
                            .child(svg().data(ARROW_LEFT_SVG).size(px(13.)).text_color(t.muted))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SubagentNavigateRequested {
                                    target_subagent_id: back_target.clone(),
                                    open_in_new_panel: false,
                                });
                            })),
                    )
                    .child(crumb_row),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(status_color)
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(
                                        if role.state.is_active() || role.state.is_error() {
                                            status_color
                                        } else {
                                            t.dim
                                        },
                                    )
                                    .child(status_label),
                            ),
                    )
                    .child(
                        div()
                            .id("subagent-split-btn")
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(hover_bg))
                            .child(
                                svg()
                                    .data(SPLIT_PANEL_SVG)
                                    .size(px(12.))
                                    .text_color(t.muted),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SubagentNavigateRequested {
                                    target_subagent_id: Some(split_sid.clone()),
                                    open_in_new_panel: true,
                                });
                            })),
                    )
                    .when(can_cancel, |d| {
                        let danger = t.danger;
                        d.child(
                            div()
                                .id("subagent-top-stop-btn")
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .bg(danger.opacity(0.14))
                                .hover(move |s| s.bg(danger.opacity(0.24)))
                                .cursor(CursorStyle::PointingHand)
                                .text_size(aera_ui::rem_px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(danger)
                                .child("Stop")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    let _ = root_for_cancel.update(cx, |root, cx| {
                                        root.cancel_subagent(&cancel_sid, cx);
                                    });
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Renders the read-only bottom footer that replaces the prompt composer in a child subagent view.
    pub(super) fn render_subagent_readonly_footer(
        &self,
        role: &SubagentRoleState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let av = self.effective_avatar_size();
        let text_pl = av + 14.0;
        let text_max_width = self.layout_widths.text_max_width;
        let has_approval =
            self.queue.pending_permission.is_some() || self.queue.pending_elicitation.is_some();
        let (status_color, status_label) = state_colors(&role.state, has_approval, t);

        let dir_detail = if role.differs_from_parent_cwd {
            role.effective_cwd.as_ref().map_or_else(
                || "separate directory".to_string(),
                |p| format!("worktree: {}", short_cwd_label(&p.to_string_lossy())),
            )
        } else {
            format!("same directory as \"{}\"", role.parent_title)
        };

        let summary_line = if let Some(err) = role.state.error_message() {
            format!("Error: {err} · Subagent of \"{}\"", role.parent_title)
        } else {
            format!(
                "{status_label} · Subagent of \"{}\" · {dir_detail}",
                role.parent_title
            )
        };

        let back_target: Option<String> = if role.parent_session_id == role.root_session_id
            || role.parent_session_id.is_empty()
        {
            None
        } else {
            Some(role.parent_session_id.clone())
        };
        let can_cancel = role.can_cancel && role.state.is_active();
        let cancel_sid = role.session_id.clone();
        let root_for_cancel = role.root_chat.clone();
        let hover_bg = t.hover;

        div()
            .id("subagent-readonly-footer")
            .w_full()
            .px(px(18.))
            .pb(px(18.))
            .pt(px(6.))
            .flex()
            .flex_col()
            .when_some(self.queue.pending_permission.as_ref(), |d, perm| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_permission_card(perm, cx)),
                        ),
                )
            })
            .when_some(self.queue.pending_elicitation.as_ref(), |d, elicit| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_elicitation_card(elicit, cx)),
                        ),
                )
            })
            .child(
                div().w_full().pl(px(text_pl)).pr(px(12.)).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .when_some(text_max_width, |d, w| d.max_w(px(w)))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(t.surface)
                        .border_1()
                        .border_color(if role.state.is_error() {
                            t.danger.opacity(0.45)
                        } else {
                            t.border.opacity(0.65)
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(
                                    div()
                                        .size(px(6.5))
                                        .rounded_full()
                                        .bg(status_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(if role.state.is_error() {
                                            t.danger
                                        } else {
                                            t.muted
                                        })
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(summary_line),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(can_cancel, |d| {
                                    let danger = t.danger;
                                    d.child(
                                        div()
                                            .id("subagent-footer-stop")
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(5.))
                                            .bg(danger.opacity(0.14))
                                            .hover(move |s| s.bg(danger.opacity(0.24)))
                                            .cursor(CursorStyle::PointingHand)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(danger)
                                            .child("Stop")
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.stop_propagation();
                                                let _ = root_for_cancel.update(cx, |root, cx| {
                                                    root.cancel_subagent(&cancel_sid, cx);
                                                });
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("subagent-footer-back")
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(5.))
                                        .bg(t.control)
                                        .hover(move |s| s.bg(hover_bg))
                                        .cursor(CursorStyle::PointingHand)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.fg)
                                        .child("← Parent")
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.emit(SubagentNavigateRequested {
                                                target_subagent_id: back_target.clone(),
                                                open_in_new_panel: false,
                                            });
                                        })),
                                ),
                        ),
                ),
            )
            .into_any_element()
    }

    /// Renders a compact 1-line strip of currently running / waiting subagents above the parent
    /// composer so background subagents remain visible even after the parent turn completes.
    pub(super) fn render_running_subagents_strip(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active = self.active_subagent_pills();
        if active.is_empty() {
            return None;
        }
        let t = &self.theme;
        let hover_bg = t.hover;

        let mut pills_row = div().flex().flex_wrap().items_center().gap(px(5.)).child(
            div()
                .text_size(aera_ui::rem_px(11.))
                .text_color(t.dim)
                .child("Active subagents:"),
        );

        for (ix, (sid, title, state, has_approval)) in active.into_iter().enumerate() {
            let (dot_color, _) = state_colors(&state, has_approval, t);
            let sid_click = sid.clone();
            pills_row = pills_row.child(
                div()
                    .id(("active-subagent-pill", ix))
                    .px(px(7.))
                    .py(px(2.5))
                    .rounded(px(5.))
                    .bg(t.surface)
                    .border_1()
                    .border_color(if has_approval || state.is_requires_action() {
                        t.accent.opacity(0.6)
                    } else {
                        t.border.opacity(0.65)
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .size(px(5.5))
                            .rounded_full()
                            .bg(dot_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        svg()
                            .data(SUBAGENT_ROBOT_SVG)
                            .size(px(11.))
                            .flex_shrink_0()
                            .text_color(t.purple),
                    )
                    .child(
                        div()
                            .max_w(px(180.))
                            .text_size(aera_ui::rem_px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, ev: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(SubagentNavigateRequested {
                            target_subagent_id: Some(sid_click.clone()),
                            open_in_new_panel: ev.modifiers().shift,
                        });
                    })),
            );
        }

        Some(pills_row.into_any_element())
    }

    /// Renders a mirrored permission approval card on the parent view when a subagent awaits
    /// user permission, forwarding decisions directly to the child so only one response is sent.
    pub(super) fn render_mirrored_subagent_permission_card(
        &self,
        child_session_id: String,
        child_title: &str,
        child_chat: Entity<ChatView>,
        perm: &PendingPermission,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let open_sid = child_session_id;

        let mut buttons = div().flex().flex_wrap().items_center().gap(px(6.));
        for (ix, opt) in perm.options.iter().enumerate() {
            let opt_id = opt.option_id.clone();
            let child_for_btn = child_chat.clone();
            let is_primary = matches!(
                opt.kind,
                crate::acp_client::PermissionKind::AllowOnce
                    | crate::acp_client::PermissionKind::AllowAlways
            );
            let is_reject = matches!(
                opt.kind,
                crate::acp_client::PermissionKind::RejectOnce
                    | crate::acp_client::PermissionKind::RejectAlways
            );
            let (bg, fg) = if is_primary {
                (t.accent, t.accent_fg)
            } else if is_reject {
                (t.danger.opacity(0.14), t.danger)
            } else {
                (t.control, t.fg)
            };
            buttons = buttons.child(
                div()
                    .id(("mirrored-perm-opt", ix))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .bg(bg)
                    .hover(|s| s.opacity(0.88))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(opt.name.clone())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        child_for_btn.update(cx, |cv, cx| {
                            cv.respond_permission(Some(opt_id.clone()), cx);
                        });
                    })),
            );
        }

        let child_for_cancel = child_chat;
        buttons = buttons.child(
            div()
                .id("mirrored-perm-cancel")
                .px(px(8.))
                .py(px(4.))
                .rounded(px(5.))
                .hover(move |s| s.bg(hover_bg))
                .cursor(CursorStyle::PointingHand)
                .text_xs()
                .text_color(t.muted)
                .child("Cancel")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    child_for_cancel.update(cx, |cv, cx| {
                        cv.respond_permission(None, cx);
                    });
                })),
        );

        div()
            .id("mirrored-subagent-permission-card")
            .w_full()
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.surface)
            .border_1()
            .border_color(t.accent.opacity(0.55))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                svg()
                                    .data(SUBAGENT_ROBOT_SVG)
                                    .size(px(12.))
                                    .text_color(t.accent),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.accent)
                                    .child(format!("Subagent: {child_title}")),
                            ),
                    )
                    .child(
                        div()
                            .id("mirrored-perm-open-subagent")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .text_color(t.muted)
                            .child("Open →")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, ev: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SubagentNavigateRequested {
                                    target_subagent_id: Some(open_sid.clone()),
                                    open_in_new_panel: ev.modifiers().shift,
                                });
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.fg)
                    .child(perm.title.clone()),
            )
            .when_some(perm.detail.clone(), |d, detail| {
                d.child(
                    div()
                        .text_size(aera_ui::rem_px(11.5))
                        .text_color(t.muted)
                        .child(detail),
                )
            })
            .child(buttons)
            .into_any_element()
    }

    /// Renders a compact attention card on the parent view when a subagent awaits elicitation input.
    pub(super) fn render_mirrored_subagent_elicitation_card(
        &self,
        child_session_id: String,
        child_title: &str,
        message: String,
        child_chat: Entity<ChatView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let open_sid = child_session_id;

        div()
            .id("mirrored-subagent-elicitation-card")
            .w_full()
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.surface)
            .border_1()
            .border_color(t.accent.opacity(0.55))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        svg()
                            .data(SUBAGENT_ROBOT_SVG)
                            .size(px(12.))
                            .text_color(t.accent),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent)
                            .child(format!("Subagent \"{child_title}\" needs input")),
                    ),
            )
            .child(div().text_xs().text_color(t.text).child(message))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("mirrored-elicit-respond")
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .bg(t.accent)
                            .hover(|s| s.opacity(0.88))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.accent_fg)
                            .child("Respond in subagent →")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, ev: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SubagentNavigateRequested {
                                    target_subagent_id: Some(open_sid.clone()),
                                    open_in_new_panel: ev.modifiers().shift,
                                });
                            })),
                    )
                    .child(
                        div()
                            .id("mirrored-elicit-cancel")
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .text_color(t.muted)
                            .child("Cancel")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                child_chat.update(cx, |cv, cx| {
                                    cv.respond_elicitation(
                                        crate::elicitation::ElicitationDecision::Cancel,
                                        cx,
                                    );
                                });
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn session_message_header_label(msg: &SessionMessageBlock) -> SharedString {
    if msg.is_outgoing {
        if let Some(ref lbl) = msg.recipient_label {
            SharedString::from(format!("To {lbl}"))
        } else if msg.recipient_session_id.is_some() {
            SharedString::from("To subagent")
        } else {
            SharedString::from("To another session")
        }
    } else if let Some(ref lbl) = msg.sender_label {
        SharedString::from(format!("From {lbl}"))
    } else if msg.sender_session_id.is_some() {
        SharedString::from("From parent session")
    } else {
        SharedString::from("From another session")
    }
}
