use gpui::{
    Anchor, ClipboardItem, Context, CursorStyle, Entity, Focusable as _, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point,
    SharedString, StatefulInteractiveElement, Window, anchored, deferred, div, prelude::*, px, svg,
};

use super::{
    AgentPanel, AgentSessionStore, ProfileMenuMode, ProfileMenuState, ProjectOption, RoleMenuState,
    SEARCH_ICON_SVG, SessionContextMenu, SessionContextTarget, SessionListKind, WorkInTarget,
    WorktreeOption,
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
                    .w(aera_ui::rem_px(178.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md()
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("ctx-copy-session-id")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(theme.fg)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .child("Copy Session ID")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_string(short_id.to_string()),
                                );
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
                            .text_size(aera_ui::rem_px(12.))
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
                                .text_size(aera_ui::rem_px(12.))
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
                    .w(aera_ui::rem_px(178.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_md()
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("ctx-attach-remote-session")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .text_size(aera_ui::rem_px(12.))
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
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(theme.fg)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .child("Copy Session ID")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_string(full_id.clone()),
                                );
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
                            .text_size(aera_ui::rem_px(12.))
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
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_context_menu(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_context_menu(cx);
                }),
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
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_sessions_popover(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_sessions_popover(cx);
                }),
            )
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("sessions-popover-card")
                            .debug_selector(|| "sessions-popover-card".to_string())
                            .w(aera_ui::rem_px(368.))
                            .rounded(px(12.))
                            .shadow_md()
                            .occlude()
                            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                if this.context_menu.is_some()
                                    || this
                                        .sessions_popover_trigger
                                        .is_some_and(|b| b.contains(&ev.position))
                                {
                                    return;
                                }
                                this.close_sessions_popover(cx);
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(self.render_sessions_box(
                                SessionListKind::Popover,
                                self.active_session,
                                &self.popover_scroll,
                                Some(border_color),
                                cx,
                            )),
                    ),
            ))
    }

    pub(super) fn open_work_in_menu(
        &mut self,
        anchor: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.work_in_menu.is_some() {
            self.close_work_in_menu(cx);
            cx.notify();
            return;
        }
        self.profile_menu = None;
        self.close_role_menu(cx);
        self.close_project_menu(cx);
        self.context_menu = None;
        self.work_in_menu = Some(anchor);
        self.work_in_search_open = false;
        self.work_in_filter
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub(super) fn close_work_in_menu(&mut self, cx: &mut Context<Self>) {
        self.work_in_menu = None;
        self.work_in_search_open = false;
        self.work_in_filter
            .update(cx, |input, cx| input.set_value("", cx));
    }

    pub(super) fn toggle_work_in_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.work_in_search_open = !self.work_in_search_open;
        if self.work_in_search_open {
            let focus = self.work_in_filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.work_in_filter
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub(super) fn open_project_menu(
        &mut self,
        anchor: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_menu.is_some() {
            self.close_project_menu(cx);
            cx.notify();
            return;
        }
        self.profile_menu = None;
        self.close_role_menu(cx);
        self.close_work_in_menu(cx);
        self.context_menu = None;
        self.project_menu = Some(anchor);
        self.project_search_open = false;
        self.project_filter
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub(super) fn close_project_menu(&mut self, cx: &mut Context<Self>) {
        self.project_menu = None;
        self.project_search_open = false;
        self.project_filter
            .update(cx, |input, cx| input.set_value("", cx));
    }

    pub(super) fn toggle_project_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_search_open = !self.project_search_open;
        if self.project_search_open {
            let focus = self.project_filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.project_filter
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_anchored_filter_menu(
        &self,
        backdrop_id: &'static str,
        card_id: &'static str,
        search_toggle_id: &'static str,
        scroll_id: &'static str,
        scrollbar_id: &'static str,
        anchor: Point<Pixels>,
        title: String,
        subtitle: &'static str,
        can_search: bool,
        search_open: bool,
        filter_input: Entity<aera_ui::TextInput>,
        scroll_handle: gpui::ScrollHandle,
        rows: Vec<gpui::AnyElement>,
        empty_message: &'static str,
        footer: gpui::AnyElement,
        on_toggle_search: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        on_dismiss: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.store.read(cx).theme().clone();
        let hover_bg = theme.hover;
        let scrollbar_color = theme.scrollbar;
        let on_dismiss = std::rc::Rc::new(on_dismiss);
        let on_dismiss_left = std::rc::Rc::clone(&on_dismiss);
        let on_dismiss_right = std::rc::Rc::clone(&on_dismiss);
        let on_dismiss_out = on_dismiss;

        div()
            .id(backdrop_id)
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    on_dismiss_left(this, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    on_dismiss_right(this, cx);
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
                            .id(card_id)
                            .w(aera_ui::rem_px(276.))
                            .p(px(6.))
                            .rounded(px(10.))
                            .bg(theme.surface_elevated)
                            .border_1()
                            .border_color(theme.border_strong)
                            .shadow_lg()
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                                on_dismiss_out(this, cx);
                                cx.notify();
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .px(px(6.))
                                    .pt(px(2.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(aera_ui::rem_px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.muted)
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.dim)
                                                    .child(subtitle),
                                            )
                                            .when(can_search, |right| {
                                                right.child(
                                                    div()
                                                        .id(search_toggle_id)
                                                        .w(px(20.))
                                                        .h(px(20.))
                                                        .rounded(px(5.))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .cursor(CursorStyle::PointingHand)
                                                        .when(search_open, |d| d.bg(hover_bg))
                                                        .hover(move |s| s.bg(hover_bg))
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                on_toggle_search(this, window, cx);
                                                            },
                                                        ))
                                                        .child(
                                                            svg()
                                                                .data(SEARCH_ICON_SVG)
                                                                .size(aera_ui::icon_px(11.))
                                                                .flex_shrink_0()
                                                                .text_color(if search_open {
                                                                    theme.accent
                                                                } else {
                                                                    theme.muted
                                                                }),
                                                        ),
                                                )
                                            }),
                                    ),
                            )
                            .when(search_open, |card| {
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
                                                .size(aera_ui::icon_px(11.))
                                                .flex_shrink_0()
                                                .text_color(theme.muted),
                                        )
                                        .child(div().flex_1().min_w_0().child(filter_input)),
                                )
                            })
                            .child(if rows.is_empty() {
                                div()
                                    .w_full()
                                    .py(px(12.))
                                    .px(px(8.))
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(theme.dim)
                                    .text_center()
                                    .child(empty_message)
                                    .into_any_element()
                            } else {
                                div()
                                    .relative()
                                    .w_full()
                                    .child(
                                        div()
                                            .id(scroll_id)
                                            .w_full()
                                            .max_h(aera_ui::rem_px(176.))
                                            .overflow_y_scroll()
                                            .track_scroll(&scroll_handle)
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .children(rows),
                                    )
                                    .child(
                                        aera_ui::OverlayScrollbar::scroll(
                                            scrollbar_id,
                                            scroll_handle,
                                            scrollbar_color,
                                        )
                                        .thumb_width(3.5)
                                        .inset_right(5.0)
                                        .inset_vertical(4.0)
                                        .min_thumb(24.0),
                                    )
                                    .into_any_element()
                            })
                            .child(div().w_full().h(px(1.)).bg(theme.border))
                            .child(footer),
                    ),
            ))
    }

    pub(super) fn render_work_in_menu(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let repo_name = if store.repo_name().is_empty() {
            "Project".to_string()
        } else {
            store.repo_name().to_string()
        };
        let query = if self.work_in_search_open {
            self.work_in_filter
                .read(cx)
                .value()
                .trim()
                .to_ascii_lowercase()
        } else {
            String::new()
        };
        let all_worktrees = store.worktrees().to_vec();
        let can_search = all_worktrees.len() > 1;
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
        let home = aera_ui::home_dir_string();

        let rows: Vec<gpui::AnyElement> = filtered
            .into_iter()
            .enumerate()
            .map(|(ix, wt)| {
                let is_selected = matches!(
                    &current_target,
                    Some(WorkInTarget::Existing(p)) if *p == wt.path
                );
                let raw_path = wt.path.to_string_lossy().to_string();
                let display_path = aera_ui::abbreviate_home_path(&raw_path, home.as_deref());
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
                            store.set_work_in(Some(WorkInTarget::Existing(path)), cx);
                        });
                        this.close_work_in_menu(cx);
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
                                    .text_size(aera_ui::rem_px(12.))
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
                                    .text_size(aera_ui::rem_px(10.))
                                    .text_color(theme.dim)
                                    .truncate()
                                    .child(display_path),
                            ),
                    )
                    .when(is_selected, |row| {
                        row.child(
                            div()
                                .text_size(aera_ui::rem_px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("✓"),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        let footer = div()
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
                this.close_work_in_menu(cx);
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
                            .text_size(aera_ui::rem_px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child("Work in a New Worktree"),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.5))
                            .text_color(theme.muted)
                            .child("Keeps your checkout untouched"),
                    ),
            )
            .when(is_new_selected, |row| {
                row.child(
                    div()
                        .text_size(aera_ui::rem_px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.accent)
                        .child("✓"),
                )
            })
            .into_any_element();

        self.render_anchored_filter_menu(
            "work-in-menu-backdrop",
            "work-in-menu-card",
            "work-in-search-toggle",
            "work-in-scroll",
            "work-in-scrollbar",
            anchor,
            repo_name,
            "Work in",
            can_search,
            self.work_in_search_open,
            self.work_in_filter.clone(),
            self.work_in_scroll.clone(),
            rows,
            "No matching worktrees",
            footer,
            Self::toggle_work_in_search,
            Self::close_work_in_menu,
            cx,
        )
    }

    pub(super) fn render_project_menu(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let query = if self.project_search_open {
            self.project_filter
                .read(cx)
                .value()
                .trim()
                .to_ascii_lowercase()
        } else {
            String::new()
        };
        let all_projects = store.recent_projects().to_vec();
        let can_search = all_projects.len() > 1;
        let active_key = store.active_project_key().map(str::to_string);
        let filtered: Vec<ProjectOption> = all_projects
            .into_iter()
            .filter(|p| {
                query.is_empty()
                    || p.name.to_ascii_lowercase().contains(&query)
                    || p.subtitle.to_ascii_lowercase().contains(&query)
                    || p.remote_host_label
                        .as_deref()
                        .is_some_and(|h| h.to_ascii_lowercase().contains(&query))
            })
            .collect();

        let rows: Vec<gpui::AnyElement> = filtered
            .into_iter()
            .enumerate()
            .map(|(ix, proj)| {
                let is_selected = active_key.as_deref() == Some(proj.key.as_str());
                let key_for_click = proj.key.clone();

                div()
                    .id(("agent-project-row", ix))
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
                        let key = key_for_click.clone();
                        this.store.update(cx, |store, cx| {
                            store.request_select_project(key, cx);
                        });
                        this.close_project_menu(cx);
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
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(aera_ui::rem_px(12.))
                                            .font_weight(if is_selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(theme.fg)
                                            .truncate()
                                            .child(proj.name),
                                    )
                                    .when_some(proj.remote_host_label, |row, host| {
                                        row.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(theme.accent.opacity(0.14))
                                                .text_size(aera_ui::rem_px(9.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.accent)
                                                .child(host),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(10.))
                                    .text_color(theme.dim)
                                    .truncate()
                                    .child(proj.subtitle),
                            ),
                    )
                    .when(is_selected, |row| {
                        row.child(
                            div()
                                .text_size(aera_ui::rem_px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("✓"),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        let empty_message = if query.is_empty() {
            "No recent projects yet"
        } else {
            "No matching projects"
        };

        let footer = div()
            .id("agent-project-browse-local")
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .rounded(px(7.))
            .bg(theme.control)
            .hover(move |s| s.bg(hover_bg))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .flex_col()
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |store, cx| {
                    store.request_browse_local_project(cx);
                });
                this.close_project_menu(cx);
                cx.notify();
            }))
            .child(
                div()
                    .text_size(aera_ui::rem_px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child("Open Folder…"),
            )
            .child(
                div()
                    .text_size(aera_ui::rem_px(10.5))
                    .text_color(theme.muted)
                    .child("Choose a local project directory"),
            )
            .into_any_element();

        self.render_anchored_filter_menu(
            "project-menu-backdrop",
            "project-menu-card",
            "project-search-toggle",
            "project-menu-scroll",
            "project-menu-scrollbar",
            anchor,
            "Project".to_string(),
            "Start in",
            can_search,
            self.project_search_open,
            self.project_filter.clone(),
            self.project_scroll.clone(),
            rows,
            empty_message,
            footer,
            Self::toggle_project_search,
            Self::close_project_menu,
            cx,
        )
    }

    pub(super) fn render_role_menu(
        &self,
        menu: &RoleMenuState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let hover_bg = theme.hover;
        let root_id = menu.root_id.clone();
        let anchor = menu.anchor;
        let selected_role_id = store.selected_role_for(&root_id).map(|r| r.id.clone());
        let query = if self.role_search_open {
            self.role_filter.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        };
        let roles = store.roles();
        let can_search = roles.len() > 5;

        let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(roles.len() + 1);
        if query.is_empty() || "no role default none".contains(&query) {
            let is_none = selected_role_id.is_none();
            let root_for_none = root_id.clone();
            rows.push(
                div()
                    .id("agent-role-option-none")
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(is_none, |d| d.bg(theme.accent.opacity(0.14)))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |store, cx| {
                            store.select_role(&root_for_none, None, cx);
                        });
                        this.close_role_menu(cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(12.))
                                    .font_weight(if is_none {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_none { theme.accent } else { theme.fg })
                                    .child("No Role (Default)"),
                            )
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(10.))
                                    .text_color(theme.dim)
                                    .child("Use agent defaults and global prompt"),
                            ),
                    )
                    .when(is_none, |row| {
                        row.child(
                            div()
                                .text_size(aera_ui::rem_px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("✓"),
                        )
                    })
                    .into_any_element(),
            );
        }

        for (ix, role) in roles.iter().enumerate() {
            if !query.is_empty() {
                let hay_name = role.name.to_lowercase();
                let hay_desc = role.description.to_lowercase();
                if !hay_name.contains(&query) && !hay_desc.contains(&query) {
                    continue;
                }
            }
            let is_selected = selected_role_id.as_deref() == Some(role.id.as_str());
            let role_id = role.id.clone();
            let root_for_click = root_id.clone();
            let is_override = role.mode == crate::AgentSystemPromptMode::Override;

            rows.push(
                div()
                    .id(("agent-role-option", ix))
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .when(is_selected, |d| d.bg(theme.accent.opacity(0.14)))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |store, cx| {
                            store.select_role(&root_for_click, Some(&role_id), cx);
                        });
                        this.close_role_menu(cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(12.))
                                            .font_weight(if is_selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(if is_selected {
                                                theme.accent
                                            } else {
                                                theme.fg
                                            })
                                            .truncate()
                                            .child(role.name.clone()),
                                    )
                                    .when(is_override, |row| {
                                        row.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(4.))
                                                .py(px(0.5))
                                                .rounded(px(3.))
                                                .bg(theme.control)
                                                .text_size(aera_ui::rem_px(9.5))
                                                .text_color(theme.muted)
                                                .child("Override"),
                                        )
                                    }),
                            )
                            .when(!role.description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(aera_ui::rem_px(10.))
                                        .text_color(theme.dim)
                                        .truncate()
                                        .child(role.description.clone()),
                                )
                            }),
                    )
                    .when(is_selected, |row| {
                        row.child(
                            div()
                                .text_size(aera_ui::rem_px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("✓"),
                        )
                    })
                    .into_any_element(),
            );
        }

        let footer = div()
            .id("agent-role-manage")
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .rounded(px(7.))
            .bg(theme.control)
            .hover(move |s| s.bg(hover_bg))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .flex_col()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_role_menu(cx);
                this.store
                    .update(cx, AgentSessionStore::request_manage_roles);
            }))
            .child(
                div()
                    .text_size(aera_ui::rem_px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child("Manage Roles…"),
            )
            .child(
                div()
                    .text_size(aera_ui::rem_px(10.5))
                    .text_color(theme.muted)
                    .child("Create and edit role prompts"),
            )
            .into_any_element();

        self.render_anchored_filter_menu(
            "role-menu-backdrop",
            "role-menu-card",
            "role-search-toggle",
            "role-menu-scroll",
            "role-menu-scrollbar",
            anchor,
            "Agent Role".to_string(),
            "Preset",
            can_search,
            self.role_search_open,
            self.role_filter.clone(),
            self.role_scroll.clone(),
            rows,
            "No matching roles",
            footer,
            Self::toggle_role_search,
            Self::close_role_menu,
            cx,
        )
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
            .occlude()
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
                            .w(aera_ui::rem_px(230.))
                            .p(px(6.))
                            .rounded(px(10.))
                            .bg(theme.surface_elevated)
                            .border_1()
                            .border_color(theme.border_strong)
                            .shadow_md()
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.close_profile_menu(cx);
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .text_size(aera_ui::rem_px(11.))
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
                                                        .text_size(aera_ui::rem_px(11.5))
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
                                                        .text_size(aera_ui::rem_px(11.5))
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
                                            .text_size(aera_ui::rem_px(12.5))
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
                                                    .text_size(aera_ui::rem_px(11.5))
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
                                            .text_size(aera_ui::rem_px(12.5))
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
                                                .text_size(aera_ui::rem_px(12.5))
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
                                                .text_size(aera_ui::rem_px(12.5))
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
