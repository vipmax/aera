use super::*;
use crate::widgets::IconTooltip;

fn format_install_progress_pct(
    progress: Option<f32>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) -> Option<u64> {
    if let Some(total) = total_bytes.filter(|&t| t > 0) {
        return Some((downloaded_bytes.saturating_mul(100) / total).min(100));
    }
    let frac = progress?.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some((frac * 100.0).round() as u64)
}

impl AeraApp {
    pub(super) fn restore_root_focus_if_panel_focused(
        &self,
        id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel_focus_handles[id.index()].contains_focused(window, cx) {
            window.focus(&self.focus_handle, cx);
        }
    }

    pub(super) fn toggle_panel(
        &mut self,
        id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.workspace.panel(id).content;
        self.workspace.toggle(id);
        if !self.workspace.panel(id).visible {
            if content == Some(PanelContent::Projects) {
                self.projects_panel.settings_popup = None;
            } else if content == Some(PanelContent::Agent) {
                aera_agent_chat::pause_active_inline_video(cx);
            }
            self.restore_root_focus_if_panel_focused(id, window, cx);
        }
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
        let (left_inset, _) = csd::horizontal_insets(window.window_decorations());
        let x = f32::from(event.position.x) - left_inset;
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
        let (left_inset, _) = csd::horizontal_insets(window.window_decorations());
        let x = f32::from(event.position.x) - left_inset;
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
            cx.listener(move |this, _, window, cx| this.toggle_panel(id, window, cx)),
        )
        .icon_size(16.5)
        .frame(24.0, 24.0, 6.0)
    }

    pub(super) fn render_toolbar(
        &self,
        left_inset: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_maximized = window.is_maximized();
        let show_windows_controls = cfg!(target_os = "windows") && !window.is_fullscreen();
        let show_linux_csd = cfg!(target_os = "linux")
            && matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            )
            && !window.is_fullscreen();
        let (linux_left_controls, linux_right_controls) = if show_linux_csd {
            let layout = cx
                .button_layout()
                .unwrap_or(csd::DEFAULT_LINUX_BUTTON_LAYOUT);
            (
                csd::render_linux_window_controls(
                    "linux-window-controls-left",
                    layout.left,
                    theme,
                    window,
                ),
                csd::render_linux_window_controls(
                    "linux-window-controls-right",
                    layout.right,
                    theme,
                    window,
                ),
            )
        } else {
            (None, None)
        };
        let can_linux_double_click_zoom =
            show_linux_csd && window.window_controls().maximize && window.is_resizable();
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

        let toolbar_h = toolbar_height(window);

        div()
            .h(px(toolbar_h))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_start()
            .gap_2()
            .pl(px(left_inset))
            .when(!show_windows_controls, gpui::Styled::pr_3)
            .bg(theme.toolbar_bg())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_project_popover(cx);
                    this.close_branch_popover(cx);
                    this.close_settings_popup(cx);
                    this.close_all_agent_popovers(cx);
                }),
            )
            .when_some(linux_left_controls, gpui::ParentElement::child)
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
                                    this.close_all_agent_popovers(cx);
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
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .when_some(self.active_remote_project.as_ref(), |group, remote| {
                                let status = self.toolbar_remote_status(remote);
                                let host_id = remote.host_id.clone();
                                let can_reconnect = status.can_reconnect;
                                let highlight = status.highlight;
                                let status_color = status.status_color;
                                let tooltip = gpui::SharedString::from(status.tooltip);
                                group
                                    .child(
                                        div()
                                            .id("toolbar-remote-status")
                                            .debug_selector(|| "toolbar-remote-status".to_string())
                                            .h(aera_ui::rem_px(26.0))
                                            .px(px(6.0))
                                            .rounded(px(7.0))
                                            .when(highlight, |el| {
                                                el.bg(status_color.alpha(0.14))
                                                    .border_1()
                                                    .border_color(status_color.alpha(0.32))
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(move |s| {
                                                if highlight {
                                                    s.bg(status_color.alpha(0.22))
                                                } else {
                                                    s.bg(theme.button_hover_bg())
                                                }
                                            })
                                            .tooltip(move |_, cx| {
                                                IconTooltip::new(tooltip.clone(), theme, cx)
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if can_reconnect {
                                                    this.connect_remote_host(host_id.clone(), cx);
                                                } else {
                                                    this.open_remote_project_popover(window, cx);
                                                }
                                            }))
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .flex_shrink_0()
                                                    .bg(status_color),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.foreground.alpha(0.85))
                                                    .max_w(px(140.0))
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(remote.host_name.clone()),
                                            )
                                            .when_some(status.status_label, |el, label| {
                                                let label_color = if highlight {
                                                    status_color
                                                } else {
                                                    theme.gutter_foreground
                                                };
                                                el.child(
                                                    div()
                                                        .text_size(aera_ui::rem_px(11.0))
                                                        .text_color(
                                                            theme.gutter_foreground.alpha(0.55),
                                                        )
                                                        .flex_shrink_0()
                                                        .child("·"),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(aera_ui::rem_px(11.0))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(label_color)
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .child(label),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.gutter_foreground.alpha(0.45))
                                            .flex_shrink_0()
                                            .child("/"),
                                    )
                            })
                            .child(
                                div()
                                    .id("toolbar-project-picker")
                                    .debug_selector(|| "toolbar-project-picker".to_string())
                                    .h(aera_ui::rem_px(26.0))
                                    .px(px(6.0))
                                    .rounded(px(7.0))
                                    .when(self.project_popover.open, |s| {
                                        s.bg(theme.button_hover_bg())
                                    })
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
                                        Icon::FolderFilled,
                                        16.5,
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
                            ),
                    )
                    .when(has_branch, |group| {
                        group.child(
                            div()
                                .id("toolbar-branch-picker")
                                .debug_selector(|| "toolbar-branch-picker".to_string())
                                .h(aera_ui::rem_px(26.0))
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
                                    16.5,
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
            .when_some(self.render_update_badge(cx), gpui::ParentElement::child)
            .child(
                div()
                    .id("toolbar-window-drag-region")
                    .flex_1()
                    .h_full()
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .when(show_linux_csd, |drag| {
                        drag.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| {
                                this.toolbar_window_drag_armed = true;
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| {
                                this.toolbar_window_drag_armed = false;
                            }),
                        )
                        .on_mouse_down_out(cx.listener(|this, _, _, _| {
                            this.toolbar_window_drag_armed = false;
                        }))
                        .on_mouse_move(cx.listener(
                            |this, _, window, _| {
                                if this.toolbar_window_drag_armed {
                                    this.toolbar_window_drag_armed = false;
                                    window.start_window_move();
                                }
                            },
                        ))
                    })
                    .when(can_linux_double_click_zoom, |drag| {
                        drag.on_click(|event, window, _| {
                            if event.click_count() == 2 {
                                window.zoom_window();
                            }
                        })
                    }),
            )
            .when_some(linux_right_controls, gpui::ParentElement::child)
            .when(show_windows_controls, |bar| {
                bar.child(Self::render_windows_caption_buttons(
                    theme,
                    window,
                    is_maximized,
                ))
            })
    }

    fn windows_caption_font(window: &Window) -> &'static str {
        static FONT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        FONT.get_or_init(|| {
            if window
                .text_system()
                .all_font_names()
                .iter()
                .any(|name| name.eq_ignore_ascii_case("Segoe Fluent Icons"))
            {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            }
        })
    }

    fn render_windows_caption_buttons(
        theme: &Theme,
        window: &Window,
        is_maximized: bool,
    ) -> impl IntoElement {
        let icon_color = theme.foreground.alpha(0.85);
        let hover_bg = theme.button_hover_bg();
        let active_bg = theme.button_bg();
        let close_bg = gpui::rgb(0x00E8_1123);
        let close_active_bg = close_bg.alpha(0.8);
        let close_text = gpui::rgb(0x00FF_FFFF);
        let close_active_text = close_text.alpha(0.8);

        let caption_btn = |id: &'static str, area: gpui::WindowControlArea, glyph: &'static str| {
            let is_close = matches!(area, gpui::WindowControlArea::Close);
            div()
                .id(id)
                .w(px(46.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .text_size(px(10.0))
                .text_color(icon_color)
                .window_control_area(area)
                .hover(move |s| {
                    if is_close {
                        s.bg(close_bg).text_color(close_text)
                    } else {
                        s.bg(hover_bg)
                    }
                })
                .active(move |s| {
                    if is_close {
                        s.bg(close_active_bg).text_color(close_active_text)
                    } else {
                        s.bg(active_bg)
                    }
                })
                .child(glyph)
        };

        div()
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_stretch()
            .font_family(Self::windows_caption_font(window))
            .child(caption_btn(
                "win-caption-min",
                gpui::WindowControlArea::Min,
                "\u{e921}",
            ))
            .child(caption_btn(
                "win-caption-max",
                gpui::WindowControlArea::Max,
                if is_maximized { "\u{e923}" } else { "\u{e922}" },
            ))
            .child(caption_btn(
                "win-caption-close",
                gpui::WindowControlArea::Close,
                "\u{e8bb}",
            ))
    }

    fn render_update_badge(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = self.theme;
        match &self.update_state {
            crate::update::UpdateState::Available(update) if !self.update_badge_dismissed => {
                let label = format!("Update v{}", update.version);
                Some(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id("toolbar-update-open")
                                .debug_selector(|| "toolbar-update-open".to_string())
                                .h(aera_ui::rem_px(26.0))
                                .px(px(6.0))
                                .rounded(px(7.0))
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_settings_for_updates(Some(window), cx);
                                }))
                                .child(crate::icons::render_icon(Icon::Tag, 11.5, theme.accent))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.accent)
                                        .whitespace_nowrap()
                                        .child(label),
                                ),
                        )
                        .child(
                            div()
                                .id("toolbar-update-dismiss")
                                .debug_selector(|| "toolbar-update-dismiss".to_string())
                                .w(aera_ui::rem_px(20.0))
                                .h(aera_ui::rem_px(20.0))
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_available_update(cx);
                                }))
                                .child(crate::icons::render_icon(
                                    Icon::Close,
                                    10.0,
                                    theme.accent.alpha(0.8),
                                )),
                        )
                        .into_any_element(),
                )
            }
            crate::update::UpdateState::Installing {
                update,
                progress,
                downloaded_bytes,
                total_bytes,
                ..
            } => {
                let label =
                    match format_install_progress_pct(*progress, *downloaded_bytes, *total_bytes) {
                        Some(pct) => format!("Updating v{} ({pct}%)", update.version),
                        None => format!("Updating v{}…", update.version),
                    };
                Some(
                    div()
                        .id("toolbar-update-installing")
                        .debug_selector(|| "toolbar-update-installing".to_string())
                        .relative()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .h(px(26.0))
                        .px(px(6.0))
                        .gap_1p5()
                        .rounded(px(7.0))
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.button_hover_bg()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_settings_for_updates(Some(window), cx);
                        }))
                        .child(crate::icons::render_icon(Icon::Refresh, 11.5, theme.accent))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.accent)
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .when_some(*progress, |pill, frac| {
                            let fill = frac.clamp(0.03, 1.0);
                            pill.child(
                                div()
                                    .absolute()
                                    .left(px(4.0))
                                    .right(px(4.0))
                                    .bottom(px(1.0))
                                    .h(px(2.0))
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(theme.button_bg())
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(fill))
                                            .rounded_full()
                                            .bg(theme.accent),
                                    ),
                            )
                        })
                        .into_any_element(),
                )
            }
            crate::update::UpdateState::ReadyToRestart { update, .. } => {
                let label = format!("Restart to v{}", update.version);
                let ok_color = theme.diff_added_gutter;
                Some(
                    div()
                        .id("toolbar-update-restart")
                        .debug_selector(|| "toolbar-update-restart".to_string())
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .h(px(26.0))
                        .px(px(6.0))
                        .gap_1p5()
                        .rounded(px(7.0))
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.button_hover_bg()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.restart_to_apply_update(cx);
                        }))
                        .child(crate::icons::render_icon(Icon::Refresh, 11.5, ok_color))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ok_color)
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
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
            .debug_selector(move || id.to_string())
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
                    cx.stop_propagation();
                }),
            )
    }

    pub(super) fn render_panels(
        &self,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on_event: EventHandler =
            Rc::new(cx.listener(|this, event: &PanelEvent, window, cx| {
                if let PanelEvent::Close(panel) = *event {
                    this.restore_root_focus_if_panel_focused(panel, window, cx);
                }
                if let PanelEvent::TitleRightClick { panel, anchor } = *event {
                    if this.workspace.panel(panel).content == Some(PanelContent::Projects) {
                        this.open_projects_settings_popup(panel, anchor, window, cx);
                    }
                    return;
                }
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
            )
            .focus_handle(self.panel_focus_handles[id.index()].clone());
            if state.content == Some(PanelContent::Agent)
                && let Some(agent_panel) = &self.slots[id.index()].agent
            {
                let agent = agent_panel.read(cx);
                let viewing_subagent = agent.is_viewing_subagent(cx);
                panel = panel
                    .hide_icon(true)
                    .hide_title(viewing_subagent)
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
                                .body(
                                    preview
                                        .view
                                        .clone()
                                        .cached(gpui::StyleRefinement::default().size_full()),
                                );
                        }
                    }
                    super::EditorMode::Code => {
                        if let Some(review) = &self.review_state {
                            let is_empty = review
                                .view
                                .read(cx)
                                .display_map
                                .multi_buffer
                                .excerpts
                                .is_empty();
                            panel = panel
                                .title("Review")
                                .hide_icon(true)
                                .header_extra(self.render_review_header_extra(id, review, cx))
                                .body(self.render_editor_body_with_empty_state(
                                    id,
                                    review.view.clone(),
                                    is_empty,
                                    Icon::Changes,
                                    "No review changes",
                                    cx,
                                ));
                        } else if let Some(commit_diff) = &self.commit_diff {
                            let is_empty = commit_diff
                                .view
                                .read(cx)
                                .display_map
                                .multi_buffer
                                .excerpts
                                .is_empty();
                            panel = panel
                                .title(commit_diff.commit.short_hash.clone())
                                .hide_icon(true)
                                .header_extra(self.render_commit_header_extra(id, commit_diff, cx))
                                .body(self.render_editor_body_with_empty_state(
                                    id,
                                    commit_diff.view.clone(),
                                    is_empty,
                                    Icon::Changes,
                                    "No changed files in commit",
                                    cx,
                                ));
                        } else {
                            let is_empty = editor_panel
                                .read(cx)
                                .display_map
                                .multi_buffer
                                .excerpts
                                .is_empty();
                            let editor_title = if self.changes.git_files.is_empty()
                                && !self.files.manually_opened.is_empty()
                            {
                                "Files"
                            } else {
                                "Uncommitted"
                            };
                            let (icon, msg) = self.empty_editor_state();
                            panel = panel
                                .title(editor_title)
                                .hide_icon(true)
                                .header_extra(self.render_editor_header_extra(id, editor_panel, cx))
                                .body(self.render_editor_body_with_empty_state(
                                    id,
                                    editor_panel.clone(),
                                    is_empty,
                                    icon,
                                    msg,
                                    cx,
                                ));
                        }
                    }
                }
            } else if state.content == Some(PanelContent::Projects) {
                panel = panel
                    .title("PROJECTS")
                    .hide_icon(true)
                    .header_extra(self.render_projects_header_extra(id, cx))
                    .body(self.render_projects_panel(id, cx));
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
                    .body(
                        terminal_panel
                            .clone()
                            .cached(gpui::StyleRefinement::default().size_full()),
                    );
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

    pub(super) fn empty_editor_state(&self) -> (Icon, &'static str) {
        if self.repo_root.is_none()
            && self.project_path.is_none()
            && self.active_remote_project.is_none()
        {
            (Icon::Folder, "No project open")
        } else if self.repo_root.is_some() {
            match self.branch_popover.comparison_target {
                ComparisonTarget::WorkingTree => (Icon::Editor, "No uncommitted changes"),
                ComparisonTarget::Branch(_) => (Icon::GitBranch, "No branch differences"),
            }
        } else {
            (Icon::Editor, "No files open")
        }
    }

    fn render_editor_body_with_empty_state(
        &self,
        panel_id: PanelId,
        view: Entity<MultiBufferView>,
        is_empty: bool,
        icon: Icon,
        message: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let conflict_banner = self.render_remote_conflict_banner(cx);
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when_some(conflict_banner, gpui::ParentElement::child)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(view.cached(gpui::StyleRefinement::default().size_full()))
                    .when(is_empty, |d| {
                        d.child(self.render_editor_empty_state(panel_id, icon, message, cx))
                    }),
            )
    }

    fn render_editor_empty_state(
        &self,
        panel_id: PanelId,
        icon: Icon,
        message: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selector = match panel_id {
            PanelId::Left => "editor-empty-state-left",
            PanelId::Center => "editor-empty-state-center",
            PanelId::Right => "editor-empty-state-right",
        };
        div()
            .id(selector)
            .debug_selector(move || selector.to_string())
            .absolute()
            .inset_0()
            .bg(theme.panel_bg())
            .cursor(CursorStyle::Arrow)
            .occlude()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2p5()
            .px_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.last_focused_editor_panel = Some(panel_id);
                    window.focus(&this.focus_handle, cx);
                }),
            )
            .child(crate::icons::render_icon(
                icon,
                28.0,
                theme.gutter_foreground.alpha(0.55),
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.gutter_foreground)
                    .text_center()
                    .child(message),
            )
    }

    pub(super) fn open_image_viewer(
        &mut self,
        req: aera_agent_chat::OpenImageViewerRequested,
        cx: &mut Context<Self>,
    ) {
        self.close_all_agent_popovers(cx);
        self.close_video_viewer(None, cx);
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

    #[cfg(target_os = "macos")]
    pub(super) fn has_video_viewer(&self) -> bool {
        self.video_viewer.is_some()
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::unused_self)]
    pub(super) fn has_video_viewer(&self) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open_video_viewer(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        aera_agent_chat::pause_active_inline_video(cx);
        self.close_all_agent_popovers(cx);
        self.close_image_viewer(None, cx);
        self.close_video_viewer(None, cx);
        let Some(player) = crate::video_player::MacVideoPlayer::open(&path) else {
            cx.open_with_system(&path);
            return;
        };
        let chat_theme = self.agent_store.read(cx).theme().clone();
        let modal_entity =
            cx.new(|cx| crate::video_viewer::VideoViewerModal::new(path, player, chat_theme, cx));
        let sub = cx.subscribe(
            &modal_entity,
            |this, _, ev: &crate::video_viewer::VideoViewerEvent, cx| match ev {
                crate::video_viewer::VideoViewerEvent::Closed => {
                    this.video_viewer = None;
                    this.video_viewer_sub = None;
                    cx.notify();
                }
                crate::video_viewer::VideoViewerEvent::OpenWithSystem(fallback_path) => {
                    this.video_viewer = None;
                    this.video_viewer_sub = None;
                    cx.open_with_system(fallback_path);
                    cx.notify();
                }
                crate::video_viewer::VideoViewerEvent::RevealInFileManager(reveal_path) => {
                    if this.active_remote_project.is_none() && reveal_path.exists() {
                        cx.reveal_path(reveal_path);
                    }
                }
                crate::video_viewer::VideoViewerEvent::SendFrameToChat(png_bytes) => {
                    if let Some(chat) = this.active_chat_view(cx) {
                        let bytes = png_bytes.clone();
                        chat.update(cx, |cv, cx| {
                            cv.input_state.update(cx, |input, cx| {
                                input.insert_image_bytes_headless(
                                    bytes,
                                    "image/png",
                                    gpui::ImageFormat::PNG,
                                    cx,
                                );
                            });
                        });
                    }
                }
            },
        );
        self.video_viewer = Some(modal_entity);
        self.video_viewer_sub = Some(sub);
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub(super) fn close_video_viewer(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(viewer) = self.video_viewer.take() else {
            return;
        };
        self.video_viewer_sub = None;
        let prev = viewer.update(cx, |v, _| {
            v.pause_playback();
            v.previous_focus.take()
        });
        if let (Some(win), Some(prev)) = (window, prev) {
            win.focus(&prev, cx);
        }
        cx.notify();
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::unused_self)]
    pub(super) fn close_video_viewer(
        &mut self,
        _window: Option<&mut Window>,
        _cx: &mut Context<Self>,
    ) {
    }

    #[cfg(target_os = "macos")]
    pub(super) fn zoom_video_viewer_in(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(viewer) = &self.video_viewer {
            viewer.update(cx, crate::video_viewer::VideoViewerModal::zoom_in);
            true
        } else {
            false
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::unused_self)]
    pub(super) fn zoom_video_viewer_in(&mut self, _cx: &mut Context<Self>) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    pub(super) fn zoom_video_viewer_out(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(viewer) = &self.video_viewer {
            viewer.update(cx, crate::video_viewer::VideoViewerModal::zoom_out);
            true
        } else {
            false
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::unused_self)]
    pub(super) fn zoom_video_viewer_out(&mut self, _cx: &mut Context<Self>) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    pub(super) fn reset_video_viewer_zoom(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(viewer) = &self.video_viewer {
            viewer.update(cx, crate::video_viewer::VideoViewerModal::set_fit);
            true
        } else {
            false
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::unused_self)]
    pub(super) fn reset_video_viewer_zoom(&mut self, _cx: &mut Context<Self>) -> bool {
        false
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

/// Window-level mouse capture for panel divider drags.
///
/// Placed as the first child of the root view so its `DispatchPhase::Capture`
/// listeners run before all panel elements and continue tracking drags even when
/// the cursor rapidly crosses `.occlude()` overlays (such as the empty editor
/// state or inline images) or leaves the window bounds.
#[derive(Debug)]
pub(super) struct DividerDragTracker {
    app: Entity<AeraApp>,
    is_dragging: bool,
}

impl DividerDragTracker {
    pub(super) const fn new(app: Entity<AeraApp>, is_dragging: bool) -> Self {
        Self { app, is_dragging }
    }
}

impl gpui::Element for DividerDragTracker {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let style = gpui::Style {
            position: gpui::Position::Absolute,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        (): &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: gpui::Bounds<gpui::Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        if self.is_dragging {
            window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
        }

        let app_move = self.app.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != gpui::DispatchPhase::Capture {
                return;
            }
            if !app_move.read(cx).workspace.is_dragging() {
                return;
            }
            app_move.update(cx, |this, cx| {
                this.handle_mouse_move(event, window, cx);
            });
            if event.pressed_button == Some(MouseButton::Left) {
                cx.stop_propagation();
            }
        });

        let app_up = self.app.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase != gpui::DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            if !app_up.read(cx).workspace.is_dragging() {
                return;
            }
            app_up.update(cx, |this, cx| {
                this.end_drag(cx);
            });
            cx.stop_propagation();
        });
    }
}
