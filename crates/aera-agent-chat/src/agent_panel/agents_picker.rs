use super::*;

fn pill_menu_anchor(bounds: Bounds<Pixels>, ev: &gpui::ClickEvent) -> Point<Pixels> {
    if bounds.size.width > px(0.) {
        Point::new(bounds.origin.x, bounds.bottom() + px(4.))
    } else {
        Point::new(ev.position().x, ev.position().y + px(10.))
    }
}

impl AgentPanel {
    #[allow(clippy::needless_pass_by_value)]
    pub(super) fn render_agent_group_card(
        &self,
        ix: usize,
        group: AgentGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = SharedString::from(group.base.name.clone());
        let profile_label = SharedString::from(group.selected.profile_display_name());
        let root_id_for_pill = group.root_id.clone();
        let root_id_for_role = group.root_id.clone();
        let selected_for_launch = group.selected.clone();
        let pill_bounds = Rc::new(Cell::new(Bounds::default()));
        let pill_bounds_canvas = Rc::clone(&pill_bounds);
        let pill_bounds_click = Rc::clone(&pill_bounds);
        let role_bounds = Rc::new(Cell::new(Bounds::default()));
        let role_bounds_canvas = Rc::clone(&role_bounds);
        let role_bounds_click = Rc::clone(&role_bounds);
        let project_bounds = Rc::new(Cell::new(Bounds::default()));
        let project_bounds_canvas = Rc::clone(&project_bounds);
        let project_bounds_click = Rc::clone(&project_bounds);
        let work_bounds = Rc::new(Cell::new(Bounds::default()));
        let work_bounds_canvas = Rc::clone(&work_bounds);
        let work_bounds_click = Rc::clone(&work_bounds);
        let store_ref = self.store.read(cx);
        let theme = store_ref.theme().clone();
        let selected_role = store_ref.selected_role_for(&group.root_id);
        let has_selected_role = selected_role.is_some();
        let role_label = SharedString::from(
            selected_role.map_or_else(|| "Role".to_string(), |r| r.name.clone()),
        );
        let avatar = store_ref.agent_avatar(&group.selected.id);
        let hover_strong = theme.hover_strong;
        let fg_color = theme.fg;
        let show_project_pill = store_ref.project_picker_enabled();
        let project_label = SharedString::from(store_ref.project_label().into_owned());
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
                            .child(name),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(2.))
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
                                            .text_size(aera_ui::rem_px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted)
                                            .child(
                                                canvas(
                                                    move |bounds, _, _| {
                                                        pill_bounds_canvas.set(bounds);
                                                    },
                                                    |_, (), _, _| {},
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
                                                    let anchor = pill_menu_anchor(
                                                        pill_bounds_click.get(),
                                                        ev,
                                                    );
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
                                                    .size(aera_ui::icon_px(12.))
                                                    .flex_shrink_0()
                                                    .text_color(theme.muted),
                                            )
                                            .child(profile_label)
                                            .child(
                                                svg()
                                                    .data(CHEVRON_DOWN_SVG)
                                                    .size(aera_ui::icon_px(10.))
                                                    .flex_shrink_0()
                                                    .text_color(theme.muted),
                                            ),
                                    )
                                    .child({
                                        let role_fg = if has_selected_role {
                                            theme.accent
                                        } else {
                                            theme.muted
                                        };
                                        div()
                                            .id(("agent-role-pill", ix))
                                            .relative()
                                            .px(px(6.))
                                            .py(px(2.5))
                                            .rounded(px(6.))
                                            .hover(move |s| s.bg(hover_strong).text_color(fg_color))
                                            .cursor(CursorStyle::PointingHand)
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .text_size(aera_ui::rem_px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(role_fg)
                                            .child(
                                                canvas(
                                                    move |bounds, _, _| {
                                                        role_bounds_canvas.set(bounds);
                                                    },
                                                    |_, (), _, _| {},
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
                                                    let anchor = pill_menu_anchor(
                                                        role_bounds_click.get(),
                                                        ev,
                                                    );
                                                    this.open_role_menu(
                                                        root_id_for_role.clone(),
                                                        anchor,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(
                                                svg()
                                                    .data(ROLE_SPARKLE_SVG)
                                                    .size(aera_ui::icon_px(11.5))
                                                    .flex_shrink_0()
                                                    .text_color(role_fg),
                                            )
                                            .child(
                                                div()
                                                    .max_w(aera_ui::rem_px(130.))
                                                    .truncate()
                                                    .child(role_label),
                                            )
                                            .child(
                                                svg()
                                                    .data(CHEVRON_DOWN_SVG)
                                                    .size(aera_ui::icon_px(10.))
                                                    .flex_shrink_0()
                                                    .text_color(role_fg),
                                            )
                                    }),
                            )
                            .when(show_project_pill || has_worktrees, |col| {
                                col.child(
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
                                        .when(show_project_pill, |row| {
                                            row.child(
                                    div()
                                        .id(("agent-project-pill", ix))
                                        .relative()
                                        .px(px(6.))
                                        .py(px(2.5))
                                        .rounded(px(6.))
                                        .hover(move |s| s.bg(hover_strong).text_color(fg_color))
                                        .cursor(CursorStyle::PointingHand)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(aera_ui::rem_px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted)
                                        .child(
                                            canvas(
                                                move |bounds, _, _| {
                                                    project_bounds_canvas.set(bounds);
                                                },
                                                |_, (), _, _| {},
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
                                                let anchor = pill_menu_anchor(
                                                    project_bounds_click.get(),
                                                    ev,
                                                );
                                                this.open_project_menu(anchor, window, cx);
                                            },
                                        ))
                                        .child(
                                            svg()
                                                .data(FOLDER_SVG)
                                                .size(aera_ui::icon_px(12.))
                                                .flex_shrink_0()
                                                .text_color(theme.muted),
                                        )
                                        .child(
                                            div()
                                                .max_w(aera_ui::rem_px(140.))
                                                .truncate()
                                                .child(project_label),
                                        )
                                        .child(
                                            svg()
                                                .data(CHEVRON_DOWN_SVG)
                                                .size(aera_ui::icon_px(10.))
                                                .flex_shrink_0()
                                                .text_color(theme.muted),
                                        ),
                                )
                                        })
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
                                        .when(is_new_worktree, |d| d.bg(theme.accent.opacity(0.12)))
                                        .hover(move |s| s.bg(hover_strong).text_color(fg_color))
                                        .cursor(CursorStyle::PointingHand)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(aera_ui::rem_px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(work_in_icon_color)
                                        .child(
                                            canvas(
                                                move |bounds, _, _| {
                                                    work_bounds_canvas.set(bounds);
                                                },
                                                |_, (), _, _| {},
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
                                                let anchor =
                                                    pill_menu_anchor(work_bounds_click.get(), ev);
                                                this.open_work_in_menu(anchor, window, cx);
                                            },
                                        ))
                                        .child(work_in_label)
                                        .child(
                                            svg()
                                                .data(CHEVRON_DOWN_SVG)
                                                .size(aera_ui::icon_px(10.))
                                                .flex_shrink_0()
                                                .text_color(work_in_icon_color),
                                        ),
                                )
                                        }),
                                )
                            }),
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

    pub(super) fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let theme = store.theme().clone();
        let has_sessions =
            !store.sessions().is_empty() || !store.detached_remote_active_sessions(cx).is_empty();
        let groups = store.agent_groups();
        #[cfg(not(debug_assertions))]
        let groups_empty = groups.is_empty();
        let mut installed_cards = Vec::with_capacity(groups.len());
        for (ix, group) in groups.into_iter().enumerate() {
            installed_cards.push(self.render_agent_group_card(ix, group, cx));
        }

        let mut cards_list = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(installed_cards);

        #[cfg(not(debug_assertions))]
        if groups_empty {
            let hover_bg = theme.hover;
            cards_list = cards_list.child(
                div()
                    .w_full()
                    .px(px(16.))
                    .py(px(18.))
                    .rounded(px(14.))
                    .bg(theme.surface)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child("No agents installed yet"),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(theme.muted)
                            .text_center()
                            .child("Install an ACP agent from the Registry to start chatting."),
                    )
                    .child(
                        div()
                            .id("empty-browse-registry")
                            .px(px(12.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .bg(theme.control)
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(aera_ui::rem_px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.armed_session_action = None;
                                this.open_registry(cx);
                            }))
                            .child("Browse Registry"),
                    ),
            );
        }

        #[cfg(debug_assertions)]
        {
            cards_list = cards_list.child(self.render_agent_card(
                "agent-card-mock",
                "Mock Agent",
                "Default · Mock ACP v1",
                cx,
            ));
        }

        let picker_column = div()
            .w_full()
            .max_w(aera_ui::rem_px(420.))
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
                            .text_size(aera_ui::rem_px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.fg)
                            .child("Choose an Agent"),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(theme.muted)
                            .text_center()
                            .child(
                                "Select an AI agent to inspect diffs, write code, and run commands.",
                            ),
                    ),
            )
            .child(cards_list);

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
                                this.store
                                    .update(cx, AgentSessionStore::request_remote_sessions_refresh);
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
                            .max_w(aera_ui::rem_px(420.))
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
                            .max_w(aera_ui::rem_px(460.))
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
            .when_some(self.role_menu.as_ref(), |d, menu| {
                d.child(self.render_role_menu(menu, cx))
            })
            .when_some(self.work_in_menu, |d, anchor| {
                d.child(self.render_work_in_menu(anchor, cx))
            })
            .when_some(self.project_menu, |d, anchor| {
                d.child(self.render_project_menu(anchor, cx))
            })
    }
}
