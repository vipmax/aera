use super::*;

impl AeraApp {
    pub(super) fn toggle_panel(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.workspace.toggle(id);
        self.workspace.save();
        cx.notify();
    }

    pub(super) fn show_all_panels(&mut self, cx: &mut Context<Self>) {
        self.workspace.show_all();
        self.workspace.save();
        cx.notify();
    }

    pub(super) fn start_drag(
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

    pub(super) fn handle_mouse_move(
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

    pub(super) fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.workspace.end_drag() {
            self.workspace.save();
            cx.notify();
        }
    }

    pub(super) fn render_panel_button(&self, id: PanelId, cx: &mut Context<Self>) -> IconButton {
        let theme = self.theme;
        let open = self.workspace.panel(id).visible;
        let color = if open {
            theme.foreground.alpha(0.85)
        } else {
            theme.gutter_active_foreground.alpha(0.65)
        };

        IconButton::new(
            ("toolbar-panel-button", id.index()),
            panel_icon(id, open),
            color,
            theme,
            cx.listener(move |this, _, _, cx| this.toggle_panel(id, cx)),
        )
        .icon_size(15.0)
        .frame(22.0, 22.0, 5.0)
    }

    pub(super) fn render_toolbar(
        &self,
        left_inset: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let buttons = PanelId::ALL.map(|id| self.render_panel_button(id, cx));
        let project_name = self.current_project_name();
        let has_branch =
            self.repo_root.is_some() && !self.branch_popover.metadata.current_branch.is_empty();
        let branch_label = match &self.branch_popover.comparison_target {
            ComparisonTarget::WorkingTree => self.branch_popover.metadata.current_branch.clone(),
            ComparisonTarget::Branch(target) => {
                format!("{} → {target}", self.branch_popover.metadata.current_branch)
            }
        };

        div()
            .h(px(TOOLBAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_start()
            .gap_2()
            .pl(px(left_inset))
            .pr_3()
            .bg(theme.toolbar_bg())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_project_popover(cx);
                    this.close_branch_popover(cx);
                    this.close_settings_popup(cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.0))
                    .children(buttons)
                    .child(
                        div()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.close_project_popover(cx);
                                    this.close_branch_popover(cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(self.render_settings_button(cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("toolbar-project-picker")
                            .h(px(26.0))
                            .px(px(6.0))
                            .rounded(px(7.0))
                            .when(self.project_popover.open, |s| s.bg(theme.button_hover_bg()))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_project_popover(window, cx);
                                }),
                            )
                            .child(crate::icons::render_icon(
                                Icon::Files,
                                13.0,
                                theme.gutter_active_foreground,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .max_w(px(220.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(project_name),
                            )
                            .child(crate::icons::render_icon(
                                Icon::ChevronDown,
                                10.0,
                                theme.gutter_foreground,
                            )),
                    )
                    .when(has_branch, |group| {
                        group.child(
                            div()
                                .id("toolbar-branch-picker")
                                .h(px(26.0))
                                .px(px(6.0))
                                .rounded(px(7.0))
                                .when(self.branch_popover.open, |s| s.bg(theme.button_hover_bg()))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_branch_popover(window, cx);
                                    }),
                                )
                                .child(crate::icons::render_icon(
                                    Icon::GitBranch,
                                    13.0,
                                    theme.gutter_active_foreground,
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.foreground)
                                        .max_w(px(220.0))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(branch_label),
                                )
                                .child(crate::icons::render_icon(
                                    Icon::ChevronDown,
                                    10.0,
                                    theme.gutter_foreground,
                                )),
                        )
                    }),
            )
    }

    pub(super) fn render_divider(
        &self,
        divider: Divider,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let accent = theme.accent;
        let (id, group) = match divider {
            Divider::Left => ("divider-left", "divider-left-group"),
            Divider::Right => ("divider-right", "divider-right-group"),
        };
        let active = self.workspace.is_dragging_divider(divider);
        let line_color = if active { accent } else { theme.header_border };
        let line_width = if active { px(1.5) } else { px(1.0) };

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

    pub(super) fn render_panels(
        &self,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                && let Some(agent_panel) = &self.slots[id.index()].agent
            {
                let agent = agent_panel.read(cx);
                panel = panel
                    .hide_icon(true)
                    .body(agent_panel.clone())
                    .with_back(agent.is_in_session());
                if let Some(title) = agent.active_agent_title(cx) {
                    panel = panel.title(title);
                } else {
                    panel = panel.title("");
                }
                if let Some(selector) = agent.render_header_selector(
                    self.theme.accent.into(),
                    self.theme.fold_placeholder_foreground.into(),
                    cx,
                ) {
                    panel = panel.header_extra(selector);
                }
            } else if state.content == Some(PanelContent::Editor)
                && let Some(editor_panel) = &self.slots[id.index()].editor
            {
                match self.slots[id.index()].editor_mode() {
                    super::EditorMode::GlobalSearch => {
                        panel = panel
                            .title("Search")
                            .hide_icon(true)
                            .header_extra(self.render_global_search_header_extra(id, cx))
                            .body(self.render_global_search_body(id, cx));
                    }
                    super::EditorMode::MarkdownPreview => {
                        if let Some(preview) = &self.slots[id.index()].markdown_preview {
                            let preview_rel = preview.rel_path.clone();
                            let preview_view = preview.view.clone();
                            let app_close = cx.entity().clone();
                            let app_source = cx.entity().clone();
                            panel = panel
                                .title("Preview")
                                .hide_icon(true)
                                .header_extra(render_markdown_preview_header_extra(
                                    id,
                                    &preview_rel,
                                    &preview_view,
                                    self.theme,
                                    move |window, cx| {
                                        app_close.update(cx, |this, cx| {
                                            this.close_markdown_preview_in_panel(
                                                id,
                                                Some(window),
                                                cx,
                                            );
                                        });
                                    },
                                    move |window, cx| {
                                        app_source.update(cx, |this, cx| {
                                            this.view_markdown_source_in_panel(
                                                id,
                                                Some(window),
                                                cx,
                                            );
                                        });
                                    },
                                    cx,
                                ))
                                .body(preview.view.clone());
                        }
                    }
                    super::EditorMode::Code => {
                        if let Some(review) = &self.review_state {
                            panel = panel
                                .title("Review")
                                .hide_icon(true)
                                .header_extra(self.render_review_header_extra(id, review, cx))
                                .body(review.view.clone());
                        } else if let Some(commit_diff) = &self.commit_diff {
                            panel = panel
                                .title(commit_diff.commit.short_hash.clone())
                                .hide_icon(true)
                                .header_extra(self.render_commit_header_extra(id, commit_diff, cx))
                                .body(commit_diff.view.clone());
                        } else {
                            let editor_title = if self.changes.git_files.is_empty()
                                && !self.files.manually_opened.is_empty()
                            {
                                "Files"
                            } else {
                                "Uncommitted"
                            };
                            panel = panel
                                .title(editor_title)
                                .hide_icon(true)
                                .header_extra(self.render_editor_header_extra(id, editor_panel, cx))
                                .body(editor_panel.clone());
                        }
                    }
                }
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
            } else if state.content == Some(PanelContent::Files) {
                panel = panel
                    .title("FILES")
                    .hide_icon(true)
                    .header_extra(self.render_files_header_extra(id, cx))
                    .body(self.render_files_tree(id, &state.scroll_handle, cx));
            } else if state.content == Some(PanelContent::History) {
                panel = panel
                    .title("HISTORY")
                    .hide_icon(true)
                    .header_extra(self.render_history_header_extra(id, cx))
                    .body(self.render_history_panel(id, &state.scroll_handle, cx));
            } else if state.content == Some(PanelContent::Terminal)
                && let Some(terminal_panel) = &self.slots[id.index()].terminal
            {
                let header_extra = terminal_panel.update(cx, |tp, cx| tp.render_header_extra(cx));
                panel = panel
                    .title("")
                    .hide_icon(true)
                    .header_extra(header_extra)
                    .body(terminal_panel.clone());
            } else if state.content == Some(PanelContent::Settings) {
                panel = panel
                    .title("SETTINGS")
                    .hide_icon(true)
                    .header_extra(self.render_settings_header_extra(id, cx))
                    .body(self.render_settings_panel(id, cx));
            }
            row = row.child(panel);
            if position + 1 < visible.len() {
                row = row.child(self.render_divider(Divider::after(id, center_visible), cx));
            }
        }
        row
    }

    pub(super) fn open_image_viewer(
        &mut self,
        req: aera_agent_chat::OpenImageViewerRequested,
        cx: &mut Context<Self>,
    ) {
        let chat_theme = self.agent_store.read(cx).theme().clone();
        let viewer = cx.new(|cx| aera_agent_chat::ImageViewerModal::new(req, chat_theme, cx));
        let sub = cx.subscribe(
            &viewer,
            |this, _, _: &aera_agent_chat::ImageViewerClosed, cx| {
                this.image_viewer = None;
                this.image_viewer_sub = None;
                cx.notify();
            },
        );
        self.image_viewer = Some(viewer);
        self.image_viewer_sub = Some(sub);
        cx.notify();
    }

    pub(super) fn close_image_viewer(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(viewer) = self.image_viewer.take() else {
            return;
        };
        self.image_viewer_sub = None;
        if let Some(win) = window {
            let prev = viewer.update(cx, |v, _| v.previous_focus.take());
            if let Some(prev) = prev {
                win.focus(&prev, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex_1()
            .min_h_0()
            .w_full()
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
