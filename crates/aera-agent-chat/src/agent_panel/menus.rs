use gpui::{
    Anchor, ClipboardItem, Context, CursorStyle, Focusable as _, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, Window, anchored, deferred, div, prelude::*, px, svg,
};

use super::{
    AgentPanel, ProfileMenuMode, ProfileMenuState, SEARCH_ICON_SVG, SessionContextMenu,
    SessionContextTarget, SessionListKind, WorkInTarget, WorktreeOption,
};

impl AgentPanel {
    pub(super) fn render_context_menu(
        &self,
        menu: &SessionContextMenu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.store.read(cx).theme();
        let hover_bg = theme.hover;
        let position = menu.position;

        let card = match &menu.target {
            SessionContextTarget::Attached {
                session_id,
                short_id,
                remote_kill,
            } => {
                let session_id = *session_id;
                let short_id = short_id.clone();
                let remote_kill = remote_kill.clone();
                div()
                    .id("agent-session-context-menu")
                    .w(px(178.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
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
                            .text_color(theme.fg)
                            .hover(move |s| s.bg(hover_bg))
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
                            .text_color(theme.danger)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .child("Close Session")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_session(session_id, cx);
                            })),
                    )
                    .when_some(remote_kill, |d, (host_id, remote_sid)| {
                        d.child(
                            div()
                                .id("ctx-stop-remote-session")
                                .w_full()
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .text_size(px(12.))
                                .text_color(theme.danger)
                                .hover(move |s| s.bg(hover_bg))
                                .cursor(CursorStyle::PointingHand)
                                .child("Stop Remote Agent")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.kill_remote_session(&host_id, &remote_sid, cx);
                                })),
                        )
                    })
            }
            SessionContextTarget::RemoteDetached(info) => {
                let info_for_open = info.clone();
                let full_id = info.session_id.clone();
                let host_id = info.host_id.clone();
                let remote_sid = info.session_id.clone();
                div()
                    .id("agent-session-context-menu")
                    .w(px(178.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("ctx-attach-remote-session")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(theme.fg)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .child("Attach Session")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_remote_active_session(&info_for_open, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("ctx-copy-session-id")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(theme.fg)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .child("Copy Session ID")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(full_id.clone()));
                                this.dismiss_context_menu(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("ctx-stop-remote-session")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(theme.danger)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .child("Stop Remote Agent")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.kill_remote_session(&host_id, &remote_sid, cx);
                            })),
                    )
            }
        };

        div()
            .id("agent-session-context-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)),
            )
            .child(deferred(anchored().position(position).child(card)))
    }

    pub(super) fn render_sessions_popover(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let border_color = self.store.read(cx).theme().border_strong;

        div()
            .id("sessions-popover-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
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
                            .w(px(330.))
                            .rounded(px(12.))
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(self.render_sessions_box(
                                SessionListKind::Popover,
                                self.active_session,
                                &self.popover_scroll,
                                border_color,
                                cx,
                            )),
                    ),
            ))
    }

    pub(super) fn open_work_in_menu(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.work_in_menu.is_some() {
            self.work_in_menu = None;
            cx.notify();
            return;
        }
        self.profile_menu = None;
        self.context_menu = None;
        self.work_in_menu = Some(anchor);
        self.work_in_filter
            .update(cx, |input, cx| input.set_value("", cx));
        if self.store.read(cx).worktrees().len() > 5 {
            let focus = self.work_in_filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub(super) fn render_work_in_menu(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let scrollbar_color = theme.scrollbar;
        let repo_name = if store.repo_name().is_empty() {
            "Project".to_string()
        } else {
            store.repo_name().to_string()
        };
        let query = self
            .work_in_filter
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let all_worktrees = store.worktrees().to_vec();
        let show_filter = all_worktrees.len() > 5;
        let filtered: Vec<WorktreeOption> = all_worktrees
            .into_iter()
            .filter(|w| {
                query.is_empty()
                    || w.branch.to_ascii_lowercase().contains(&query)
                    || w.path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(&query)
            })
            .collect();
        let current_target = store.work_in_target().cloned();
        let is_new_selected = matches!(current_target, Some(WorkInTarget::NewWorktree));
        let home = std::env::var("HOME").ok();

        div()
            .id("work-in-menu-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.work_in_menu = None;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("work-in-menu-card")
                            .w(px(276.))
                            .p(px(6.))
                            .rounded(px(10.))
                            .bg(theme.surface_elevated)
                            .border_1()
                            .border_color(theme.border_strong)
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(6.))
                            .pt(px(2.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted)
                                    .truncate()
                                    .child(repo_name),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.dim)
                                    .child("Work in"),
                            ),
                    )
                    .when(show_filter, |card| {
                        card.child(
                            div()
                                .w_full()
                                .h(px(28.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .bg(theme.control)
                                .border_1()
                                .border_color(theme.border)
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    svg()
                                        .data(SEARCH_ICON_SVG)
                                        .size(px(11.))
                                        .flex_shrink_0()
                                        .text_color(theme.muted),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(self.work_in_filter.clone()),
                                ),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .child(
                                div()
                                    .id("work-in-scroll")
                                    .w_full()
                                    .max_h(px(176.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.work_in_scroll)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .children(filtered.into_iter().enumerate().map(|(ix, wt)| {
                                        let is_selected = matches!(
                                            &current_target,
                                            Some(WorkInTarget::Existing(p)) if *p == wt.path
                                        );
                                        let raw_path = wt.path.to_string_lossy().to_string();
                                        let display_path = if let Some(ref h) = home
                                            && let Some(rest) = raw_path.strip_prefix(h)
                                        {
                                            format!("~{rest}")
                                        } else {
                                            raw_path
                                        };
                                        let wt_path = wt.path.clone();

                                        div()
                                            .id(("work-in-row", ix))
                                            .w_full()
                                            .px(px(8.))
                                            .py(px(4.))
                                            .rounded(px(6.))
                                            .when(is_selected, |d| d.bg(theme.control))
                                            .hover(move |s| s.bg(hover_bg))
                                            .cursor(CursorStyle::PointingHand)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let path = wt_path.clone();
                                                this.store.update(cx, |store, cx| {
                                                    store.set_work_in(
                                                        Some(WorkInTarget::Existing(path)),
                                                        cx,
                                                    );
                                                });
                                                this.work_in_menu = None;
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.))
                                                            .font_weight(if is_selected {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(theme.fg)
                                                            .truncate()
                                                            .child(wt.branch),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(theme.dim)
                                                            .truncate()
                                                            .child(display_path),
                                                    ),
                                            )
                                            .when(is_selected, |row| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(theme.accent)
                                                        .child("✓"),
                                                )
                                            })
                                    })),
                            )
                            .child(
                                aera_ui::OverlayScrollbar::scroll(
                                    "work-in-scrollbar",
                                    self.work_in_scroll.clone(),
                                    scrollbar_color,
                                )
                                .thumb_width(3.5)
                                .inset_right(5.0)
                                .inset_vertical(4.0)
                                .min_thumb(24.0),
                            ),
                    )
                    .child(div().w_full().h(px(1.)).bg(theme.border))
                    .child(
                        div()
                            .id("work-in-new-worktree")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(7.))
                            .bg(if is_new_selected {
                                theme.accent.opacity(0.12)
                            } else {
                                theme.control
                            })
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| {
                                    store.set_work_in(Some(WorkInTarget::NewWorktree), cx);
                                });
                                this.work_in_menu = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.fg)
                                            .child("Work in a New Worktree"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.muted)
                                            .child("Keeps your checkout untouched"),
                                    ),
                            )
                            .when(is_new_selected, |row| {
                                row.child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.accent)
                                        .child("✓"),
                                )
                            }),
                    ),
                    ),
            ))
    }

    pub(super) fn render_profile_menu(
        &self,
        menu: &ProfileMenuState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let Some(group) = store
            .agent_groups()
            .into_iter()
            .find(|g| g.root_id == menu.root_id)
        else {
            return div().into_any_element();
        };

        let anchor = menu.anchor;
        let selected_id = group.selected.id.clone();
        let selected_profile_name = group.selected.profile_display_name();
        let selected_is_default = group.selected.is_default_profile();
        let root_id = group.root_id.clone();
        let is_editing = menu.mode != ProfileMenuMode::List;
        let edit_title = match &menu.mode {
            ProfileMenuMode::NewProfile => "New Profile",
            ProfileMenuMode::RenameProfile { .. } => "Rename Profile",
            ProfileMenuMode::List => "Account Profiles",
        };
        let profile_input = self.profile_name_input.clone();

        div()
            .id("profile-menu-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_profile_menu(cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.close_profile_menu(cx);
                    cx.stop_propagation();
                }),
            )
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("profile-menu-card")
                            .w(px(230.))
                            .p(px(6.))
                            .rounded(px(10.))
                            .bg(theme.surface_elevated)
                            .border_1()
                            .border_color(theme.border_strong)
                            .shadow_md()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.dim)
                                    .child(edit_title),
                            )
                            .when(is_editing, |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(4.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .px(px(8.))
                                                .py(px(5.))
                                                .rounded(px(6.))
                                                .bg(theme.surface)
                                                .border_1()
                                                .border_color(theme.border)
                                                .child(profile_input),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_end()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .id("profile-edit-cancel")
                                                        .px(px(8.))
                                                        .py(px(4.))
                                                        .rounded(px(5.))
                                                        .bg(theme.control)
                                                        .hover(move |s| s.bg(hover_bg))
                                                        .text_size(px(11.5))
                                                        .text_color(theme.muted)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.close_profile_menu(cx);
                                                        }))
                                                        .child("Cancel"),
                                                )
                                                .child(
                                                    div()
                                                        .id("profile-edit-save")
                                                        .px(px(9.))
                                                        .py(px(4.))
                                                        .rounded(px(5.))
                                                        .bg(theme.accent)
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.accent_fg)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.submit_new_profile(cx);
                                                        }))
                                                        .child("Save"),
                                                ),
                                        ),
                                )
                            })
                            .when(!is_editing, |d| {
                                let profile_rows =
                                    group.profiles.iter().enumerate().map(|(ix, p)| {
                                        let is_selected = p.id == selected_id;
                                        let label = SharedString::from(p.profile_display_name());
                                        let p_id = p.id.clone();
                                        let r_id = root_id.clone();
                                        div()
                                            .id(("profile-menu-item", ix))
                                            .w_full()
                                            .px(px(8.))
                                            .py(px(5.))
                                            .rounded(px(6.))
                                            .hover(move |s| s.bg(hover_bg))
                                            .cursor(CursorStyle::PointingHand)
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .text_size(px(12.5))
                                            .text_color(theme.fg)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.store.update(cx, |store, cx| {
                                                    store.select_profile(&r_id, &p_id, cx);
                                                });
                                                this.close_profile_menu(cx);
                                            }))
                                            .child(
                                                div()
                                                    .w(px(12.))
                                                    .text_size(px(11.5))
                                                    .text_color(theme.accent)
                                                    .child(if is_selected { "✓" } else { "" }),
                                            )
                                            .child(div().truncate().child(label))
                                    });

                                let target_id_rename = selected_id.clone();
                                let current_name_rename = selected_profile_name.clone();
                                let target_id_delete = selected_id.clone();
                                let delete_label = SharedString::from(format!(
                                    "Delete Profile \"{selected_profile_name}\"…"
                                ));

                                d.children(profile_rows)
                                    .child(div().my(px(4.)).h(px(1.)).bg(theme.border))
                                    .child(
                                        div()
                                            .id("profile-menu-new")
                                            .w_full()
                                            .px(px(8.))
                                            .py(px(4.))
                                            .rounded(px(6.))
                                            .hover(move |s| s.bg(hover_bg))
                                            .cursor(CursorStyle::PointingHand)
                                            .text_size(px(12.5))
                                            .text_color(theme.fg)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.enter_new_profile_mode(window, cx);
                                            }))
                                            .child("New Profile…"),
                                    )
                                    .when(!selected_is_default, |d| {
                                        d.child(
                                            div()
                                                .id("profile-menu-rename")
                                                .w_full()
                                                .px(px(8.))
                                                .py(px(5.))
                                                .rounded(px(6.))
                                                .hover(move |s| s.bg(hover_bg))
                                                .cursor(CursorStyle::PointingHand)
                                                .text_size(px(12.5))
                                                .text_color(theme.fg)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.enter_rename_profile_mode(
                                                            target_id_rename.clone(),
                                                            current_name_rename.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .child("Rename Profile…"),
                                        )
                                        .child(
                                            div()
                                                .id("profile-menu-delete")
                                                .w_full()
                                                .px(px(8.))
                                                .py(px(5.))
                                                .rounded(px(6.))
                                                .hover(move |s| s.bg(hover_bg))
                                                .cursor(CursorStyle::PointingHand)
                                                .text_size(px(12.5))
                                                .text_color(theme.danger)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.store.update(cx, |store, cx| {
                                                        store.remove_agent(&target_id_delete, cx);
                                                    });
                                                    this.close_profile_menu(cx);
                                                }))
                                                .child(delete_label),
                                        )
                                    })
                            }),
                    ),
            ))
            .into_any_element()
    }
}
