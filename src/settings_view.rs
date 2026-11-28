//! Settings panel UI: live search, theme picker, typography, terminal, history, agent & workspace controls.

use gpui::{
    AnyElement, Context, CursorStyle, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Rgba, SharedString, StatefulInteractiveElement as _, Styled, div,
    prelude::FluentBuilder as _, px,
};

use crate::app::{AeraApp, ScrollbarKind, render_scroll_overlay};
use crate::icons::{Icon, render_icon};
use crate::layout::PanelId;
use crate::settings::{
    AppSettings, DEFAULT_FONT_SIZE, DEFAULT_LINE_HEIGHT, MAX_FONT_SIZE, MAX_LINE_HEIGHT,
    MIN_FONT_SIZE, MIN_LINE_HEIGHT, SettingCategory, SettingDescriptor, SettingId,
    TerminalModeSetting, filter_settings, filter_shortcuts, filter_themes,
};
use crate::theme::Theme;
use crate::widgets::IconButton;

impl AeraApp {
    pub(crate) fn render_settings_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_default = self.settings == AppSettings::default();
        let search_color = if self.settings_search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .child(
                IconButton::new(
                    ("settings-search", panel_id.index()),
                    Icon::Search,
                    search_color,
                    theme,
                    cx.listener(|this, _, window, cx| {
                        this.toggle_settings_search(window, cx);
                    }),
                )
                .icon_size(13.0)
                .frame(22.0, 22.0, 5.0)
                .tooltip("Search settings", theme),
            )
            .when(!is_default, |row| {
                row.child(
                    IconButton::new(
                        ("settings-reset-all", panel_id.index()),
                        Icon::Reset,
                        theme.gutter_foreground,
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.reset_all_settings(cx);
                        }),
                    )
                    .icon_size(13.0)
                    .frame(22.0, 22.0, 5.0)
                    .tooltip("Reset all settings", theme),
                )
            })
    }

    pub(crate) fn render_settings_panel(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
        let query = self.settings_search_input.read(cx).value().to_string();
        let trimmed_query = query.trim();
        let filtered = filter_settings(trimmed_query);

        let search_bar = self.settings_search_open.then(|| {
            div()
                .w_full()
                .px_2()
                .py_1p5()
                .border_b_1()
                .border_color(border_color)
                .child(
                    div()
                        .w_full()
                        .min_h(px(28.0))
                        .px_2()
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(theme.row_alt_bg())
                        .border_1()
                        .border_color(border_color)
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(render_icon(Icon::Search, 12.0, theme.gutter_foreground))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.settings_search_input.clone()),
                        )
                        .child(
                            IconButton::new(
                                ("settings-search-close", panel_id.index()),
                                Icon::Close,
                                theme.fold_placeholder_foreground,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_settings_search(window, cx);
                                }),
                            )
                            .icon_size(11.0)
                            .frame(18.0, 18.0, 4.0),
                        ),
                )
        });

        let content_body: AnyElement = if filtered.is_empty() {
            div()
                .flex_1()
                .w_full()
                .px_4()
                .py_8()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2p5()
                .child(render_icon(
                    Icon::Search,
                    24.0,
                    theme.gutter_foreground.alpha(0.6),
                ))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.gutter_foreground)
                        .text_center()
                        .child(format!("No settings match \"{trimmed_query}\"")),
                )
                .child(
                    div()
                        .id(("settings-empty-clear", panel_id.index()))
                        .px_3()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(theme.button_bg())
                        .border_1()
                        .border_color(theme.card_border())
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.button_hover_bg()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_settings_search(Some(window), cx);
                        }))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("Clear search"),
                        ),
                )
                .into_any_element()
        } else {
            let mut list = div().w_full().px_2p5().py_2p5().flex().flex_col().gap_3();

            for category in SettingCategory::ALL {
                let items: Vec<&SettingDescriptor> = filtered
                    .iter()
                    .copied()
                    .filter(|d| d.category == category)
                    .collect();
                if items.is_empty() {
                    continue;
                }
                let mut section = div().w_full().flex().flex_col().gap_1p5().child(
                    div()
                        .px_1()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.gutter_foreground)
                        .child(category.label().to_ascii_uppercase()),
                );
                for desc in items {
                    section =
                        section.child(self.render_setting_card(panel_id, desc, trimmed_query, cx));
                }
                list = list.child(section);
            }

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    div()
                        .id(("settings-scroll", panel_id.index()))
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.settings_scroll_handle)
                        .on_scroll(cx.listener(|this, _, _, cx| {
                            this.flash_scrollbar(ScrollbarKind::Settings, cx);
                        }))
                        .child(list),
                )
                .when(self.settings_scrollbar_visible, |container| {
                    container.child(render_scroll_overlay(
                        self.settings_scroll_handle.clone(),
                        theme.foreground.alpha(0.30).into(),
                    ))
                })
                .into_any_element()
        };

        let status_banner = self.settings_status.as_ref().map(|status| {
            let (bg, border, fg) = if status.is_error {
                (
                    theme.diff_deleted_background,
                    theme.diff_deleted_gutter.alpha(0.35),
                    theme.diff_deleted_gutter,
                )
            } else {
                (
                    theme.diff_added_background,
                    theme.diff_added_gutter.alpha(0.35),
                    theme.diff_added_gutter,
                )
            };
            div()
                .w_full()
                .px_2p5()
                .py_1p5()
                .bg(bg)
                .border_b_1()
                .border_color(border)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.0))
                        .text_color(fg)
                        .truncate()
                        .child(status.text.clone()),
                )
                .child(
                    IconButton::new(
                        ("settings-status-dismiss", panel_id.index()),
                        Icon::Close,
                        fg,
                        theme,
                        cx.listener(|this, _, _, cx| this.clear_settings_status(cx)),
                    )
                    .icon_size(10.0)
                    .frame(16.0, 16.0, 4.0),
                )
        });

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.panel_bg())
            .when_some(search_bar, gpui::ParentElement::child)
            .when_some(status_banner, gpui::ParentElement::child)
            .child(content_body)
    }

    fn render_setting_card(
        &self,
        panel_id: PanelId,
        desc: &SettingDescriptor,
        query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let card = div()
            .w_full()
            .p_2p5()
            .rounded(px(8.0))
            .bg(theme.card_bg())
            .border_1()
            .border_color(theme.card_border())
            .flex()
            .flex_col()
            .gap_2();

        let header = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(desc.title),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .text_color(theme.gutter_foreground)
                    .child(desc.description),
            );

        match desc.id {
            SettingId::Theme => card
                .child(header)
                .child(self.render_theme_setting(panel_id, query, cx))
                .into_any_element(),

            SettingId::EditorFontSize => self
                .render_stepper_card(
                    card,
                    header,
                    ("editor-font-size", panel_id.index()),
                    format!("{:.0} px", self.settings.editor_font_size),
                    self.settings.editor_font_size > MIN_FONT_SIZE,
                    self.settings.editor_font_size < MAX_FONT_SIZE,
                    (self.settings.editor_font_size - DEFAULT_FONT_SIZE).abs() > 0.1,
                    cx.listener(|this, _, _, cx| this.step_editor_font_size(-1.0, cx)),
                    cx.listener(|this, _, _, cx| this.step_editor_font_size(1.0, cx)),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(cx, |s| s.editor_font_size = DEFAULT_FONT_SIZE);
                    }),
                )
                .into_any_element(),

            SettingId::EditorLineHeight => {
                let min_lh = (self.settings.editor_font_size + 2.0).max(MIN_LINE_HEIGHT);
                self.render_stepper_card(
                    card,
                    header,
                    ("editor-line-height", panel_id.index()),
                    format!("{:.0} px", self.settings.editor_line_height),
                    self.settings.editor_line_height > min_lh,
                    self.settings.editor_line_height < MAX_LINE_HEIGHT,
                    (self.settings.editor_line_height - DEFAULT_LINE_HEIGHT).abs() > 0.1,
                    cx.listener(|this, _, _, cx| this.step_editor_line_height(-1.0, cx)),
                    cx.listener(|this, _, _, cx| this.step_editor_line_height(1.0, cx)),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(cx, |s| s.editor_line_height = DEFAULT_LINE_HEIGHT);
                    }),
                )
                .into_any_element()
            }

            SettingId::TerminalFontSize => self
                .render_stepper_card(
                    card,
                    header,
                    ("terminal-font-size", panel_id.index()),
                    format!("{:.0} px", self.settings.terminal_font_size),
                    self.settings.terminal_font_size > MIN_FONT_SIZE,
                    self.settings.terminal_font_size < MAX_FONT_SIZE,
                    (self.settings.terminal_font_size - DEFAULT_FONT_SIZE).abs() > 0.1,
                    cx.listener(|this, _, _, cx| this.step_terminal_font_size(-1.0, cx)),
                    cx.listener(|this, _, _, cx| this.step_terminal_font_size(1.0, cx)),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(cx, |s| s.terminal_font_size = DEFAULT_FONT_SIZE);
                    }),
                )
                .into_any_element(),

            SettingId::TerminalDefaultMode => card
                .child(header)
                .child(self.render_terminal_mode_control(panel_id, cx))
                .into_any_element(),

            SettingId::TerminalShell => card
                .child(header)
                .child(self.render_terminal_shell_control(panel_id, cx))
                .into_any_element(),

            SettingId::HistoryShowGraph => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-history-graph", panel_id.index()),
                            self.settings.history_show_graph,
                            cx.listener(|this, _, _, cx| this.toggle_history_show_graph(cx)),
                        )),
                )
                .into_any_element(),

            SettingId::AgentAvatarSize => {
                let avatar_size = self.agent_store.read(cx).avatar_size();
                self.render_stepper_card(
                    card,
                    header,
                    ("agent-avatar-size", panel_id.index()),
                    format!("{avatar_size:.0} px"),
                    avatar_size > aera_agent_chat::avatar_settings::MIN_AVATAR_SIZE,
                    avatar_size < aera_agent_chat::avatar_settings::MAX_AVATAR_SIZE,
                    (avatar_size - aera_agent_chat::avatar_settings::DEFAULT_AVATAR_SIZE).abs()
                        > 0.1,
                    cx.listener(|this, _, _, cx| this.step_agent_avatar_size(-2.0, cx)),
                    cx.listener(|this, _, _, cx| this.step_agent_avatar_size(2.0, cx)),
                    cx.listener(|this, _, _, cx| {
                        this.agent_store.update(cx, |store, cx| {
                            store.set_avatar_size(
                                aera_agent_chat::avatar_settings::DEFAULT_AVATAR_SIZE,
                                cx,
                            );
                        });
                        cx.notify();
                    }),
                )
                .into_any_element()
            }

            SettingId::AgentChatTextWidth => self
                .render_width_card(
                    card,
                    header,
                    ("agent-chat-text-width", panel_id.index()),
                    self.settings.agent_chat_text_width,
                    cx.listener(|this, _, _, cx| {
                        this.step_agent_chat_text_width(
                            -aera_agent_chat::CHAT_CONTENT_WIDTH_STEP,
                            cx,
                        );
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_agent_chat_text_width(
                            aera_agent_chat::CHAT_CONTENT_WIDTH_STEP,
                            cx,
                        );
                    }),
                    cx.listener(|this, _, _, cx| this.toggle_agent_chat_text_width_full(cx)),
                )
                .into_any_element(),

            SettingId::AgentChatToolWidth => self
                .render_width_card(
                    card,
                    header,
                    ("agent-chat-tool-width", panel_id.index()),
                    self.settings.agent_chat_tool_width,
                    cx.listener(|this, _, _, cx| {
                        this.step_agent_chat_tool_width(
                            -aera_agent_chat::CHAT_CONTENT_WIDTH_STEP,
                            cx,
                        );
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_agent_chat_tool_width(
                            aera_agent_chat::CHAT_CONTENT_WIDTH_STEP,
                            cx,
                        );
                    }),
                    cx.listener(|this, _, _, cx| this.toggle_agent_chat_tool_width_full(cx)),
                )
                .into_any_element(),

            SettingId::RestoreLastProject => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-restore-project", panel_id.index()),
                            self.settings.restore_last_project,
                            cx.listener(|this, _, _, cx| this.toggle_restore_last_project(cx)),
                        )),
                )
                .into_any_element(),

            SettingId::RememberWindowBounds => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-window-bounds", panel_id.index()),
                            self.settings.remember_window_bounds,
                            cx.listener(|this, _, _, cx| this.toggle_remember_window_bounds(cx)),
                        )),
                )
                .into_any_element(),

            SettingId::YamlConfig => card
                .child(header)
                .child(self.render_yaml_actions(panel_id, cx))
                .into_any_element(),

            SettingId::KeyboardShortcuts => card
                .child(header)
                .child(self.render_shortcuts_list(query))
                .into_any_element(),
        }
    }

    fn render_yaml_actions(&self, panel_id: PanelId, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .id(("settings-card-export-yaml", panel_id.index()))
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
                    .border_1()
                    .border_color(theme.card_border())
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.button_hover_bg()))
                    .on_click(cx.listener(|this, _, _, cx| this.export_settings_yaml(cx)))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("Export YAML..."),
                    ),
            )
            .child(
                div()
                    .id(("settings-card-import-yaml", panel_id.index()))
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
                    .border_1()
                    .border_color(theme.card_border())
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.button_hover_bg()))
                    .on_click(cx.listener(|this, _, _, cx| this.import_settings_yaml(cx)))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("Import YAML..."),
                    ),
            )
    }

    fn render_theme_setting(
        &self,
        panel_id: PanelId,
        query: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.resolved_theme();
        let filtered_themes = filter_themes(query);
        let narrowed_by_search = !query.is_empty() && filtered_themes.len() < Theme::ALL.len();
        let expanded = self.settings_theme_picker_open || narrowed_by_search;

        let summary_row = div()
            .id(("settings-theme-toggle", panel_id.index()))
            .w_full()
            .h(px(32.0))
            .px_2p5()
            .rounded(px(6.0))
            .bg(theme.row_alt_bg())
            .border_1()
            .border_color(theme.card_border())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(theme.button_hover_bg()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_theme_picker_open = !this.settings_theme_picker_open;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(render_theme_swatch(current))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .truncate()
                            .child(current.name),
                    )
                    .child(render_theme_kind_badge(current, theme)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.gutter_foreground)
                            .child(format!("{} themes", filtered_themes.len())),
                    )
                    .child(render_icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        11.0,
                        theme.gutter_foreground,
                    )),
            );

        let mut container = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(summary_row);

        if expanded {
            let mut list = div()
                .id(("settings-theme-list", panel_id.index()))
                .w_full()
                .max_h(px(240.0))
                .overflow_y_scroll()
                .track_scroll(&self.settings_theme_scroll_handle)
                .on_scroll(cx.listener(|this, _, _, cx| {
                    if f32::from(this.settings_theme_scroll_handle.max_offset().y) > 0.5 {
                        this.flash_scrollbar(ScrollbarKind::SettingsTheme, cx);
                        cx.stop_propagation();
                    }
                }))
                .p_1()
                .flex()
                .flex_col()
                .gap_0p5();

            for candidate in filtered_themes {
                let is_selected = candidate.id == current.id;
                let candidate_id = candidate.id;
                list = list.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-theme-opt-{}-{}",
                            panel_id.index(),
                            candidate_id,
                        )))
                        .w_full()
                        .h(px(28.0))
                        .flex_shrink_0()
                        .px_2()
                        .rounded(px(5.0))
                        .when(is_selected, |row| row.bg(theme.accent.alpha(0.14)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.button_hover_bg()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_theme_id(candidate_id, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(render_theme_swatch(candidate))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(if is_selected {
                                            theme.foreground
                                        } else {
                                            theme.foreground.alpha(0.85)
                                        })
                                        .font_weight(if is_selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .truncate()
                                        .child(candidate.name),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .flex_shrink_0()
                                .when(is_selected, |row| {
                                    row.child(render_icon(Icon::Check, 12.0, theme.accent))
                                })
                                .child(render_theme_kind_badge(candidate, theme)),
                        ),
                );
            }
            let theme_scroll_handle = self.settings_theme_scroll_handle.clone();
            container = container.child(
                div()
                    .relative()
                    .w_full()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme.card_border())
                    .bg(theme.panel_bg())
                    .overflow_hidden()
                    .child(list)
                    .when(self.settings_theme_scrollbar_visible, |scroll_box| {
                        scroll_box.child(render_scroll_overlay(
                            theme_scroll_handle,
                            theme.foreground.alpha(0.30).into(),
                        ))
                    }),
            );
        }

        container
    }

    #[allow(clippy::too_many_arguments)]
    fn render_stepper_card(
        &self,
        card: Div,
        header: Div,
        id_prefix: (&'static str, usize),
        value_label: String,
        can_dec: bool,
        can_inc: bool,
        can_reset: bool,
        on_dec: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
        on_inc: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
        on_reset: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    ) -> Div {
        let theme = self.theme;
        let controls = div()
            .flex()
            .items_center()
            .gap_1p5()
            .flex_shrink_0()
            .when(can_reset, |row| {
                row.child(
                    div()
                        .id((id_prefix.0, id_prefix.1 * 10 + 3))
                        .h(px(24.0))
                        .px(px(6.0))
                        .rounded(px(5.0))
                        .bg(theme.button_bg())
                        .flex()
                        .items_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.button_hover_bg()))
                        .on_click(on_reset)
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.gutter_foreground)
                                .child("Default"),
                        ),
                )
            })
            .child(
                div()
                    .id((id_prefix.0, id_prefix.1 * 10 + 1))
                    .size(px(24.0))
                    .rounded(px(5.0))
                    .bg(theme.button_bg())
                    .border_1()
                    .border_color(theme.card_border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(if can_dec {
                        theme.foreground
                    } else {
                        theme.gutter_foreground.alpha(0.45)
                    })
                    .when(can_dec, |el| {
                        el.cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(on_dec)
                    })
                    .child("−"),
            )
            .child(
                div()
                    .min_w(px(46.0))
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(value_label),
            )
            .child(
                div()
                    .id((id_prefix.0, id_prefix.1 * 10 + 2))
                    .size(px(24.0))
                    .rounded(px(5.0))
                    .bg(theme.button_bg())
                    .border_1()
                    .border_color(theme.card_border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(if can_inc {
                        theme.foreground
                    } else {
                        theme.gutter_foreground.alpha(0.45)
                    })
                    .when(can_inc, |el| {
                        el.cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(on_inc)
                    })
                    .child("+"),
            );

        card.child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().flex_1().min_w(px(140.0)).child(header))
                .child(controls),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_width_card(
        &self,
        card: Div,
        header: Div,
        id_prefix: (&'static str, usize),
        width: Option<f32>,
        on_dec: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
        on_inc: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
        on_toggle_full: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    ) -> Div {
        let theme = self.theme;
        let is_full = width.is_none();
        let can_dec = width.is_none_or(|w| w > aera_agent_chat::MIN_CHAT_CONTENT_WIDTH);
        let can_inc = width.is_some_and(|w| w < aera_agent_chat::MAX_CHAT_CONTENT_WIDTH);
        let value_label = width.map_or_else(|| "Full".to_string(), |w| format!("{w:.0} px"));

        let controls = div()
            .flex()
            .items_center()
            .gap_1p5()
            .flex_shrink_0()
            .child(
                div()
                    .id((id_prefix.0, id_prefix.1 * 10 + 4))
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(if is_full {
                        theme.accent.alpha(0.18)
                    } else {
                        theme.button_bg()
                    })
                    .border_1()
                    .border_color(if is_full {
                        theme.accent.alpha(0.45)
                    } else {
                        theme.card_border()
                    })
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!is_full, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(on_toggle_full)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(if is_full {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_full {
                                theme.accent
                            } else {
                                theme.gutter_foreground
                            })
                            .child("Full"),
                    ),
            )
            .child(
                div()
                    .id((id_prefix.0, id_prefix.1 * 10 + 1))
                    .size(px(24.0))
                    .rounded(px(5.0))
                    .bg(theme.button_bg())
                    .border_1()
                    .border_color(theme.card_border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(if can_dec {
                        theme.foreground
                    } else {
                        theme.gutter_foreground.alpha(0.45)
                    })
                    .when(can_dec, |el| {
                        el.cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(on_dec)
                    })
                    .child("−"),
            )
            .child(
                div()
                    .min_w(px(52.0))
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(value_label),
            )
            .child(
                div()
                    .id((id_prefix.0, id_prefix.1 * 10 + 2))
                    .size(px(24.0))
                    .rounded(px(5.0))
                    .bg(theme.button_bg())
                    .border_1()
                    .border_color(theme.card_border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(if can_inc {
                        theme.foreground
                    } else {
                        theme.gutter_foreground.alpha(0.45)
                    })
                    .when(can_inc, |el| {
                        el.cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(on_inc)
                    })
                    .child("+"),
            );

        card.child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().flex_1().min_w(px(140.0)).child(header))
                .child(controls),
        )
    }

    fn render_terminal_mode_control(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.terminal_default_mode;
        let options = [
            (TerminalModeSetting::MultiBuffer, "Blocks"),
            (TerminalModeSetting::Interactive, "Interactive"),
        ];

        let mut row = div()
            .flex()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .border_1()
            .border_color(theme.card_border())
            .gap(px(2.0));

        for (idx, (mode, label)) in options.into_iter().enumerate() {
            let active = current == mode;
            row = row.child(
                div()
                    .id(("settings-term-mode", panel_id.index() * 10 + idx))
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_terminal_default_mode(mode, cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active {
                                theme.accent
                            } else {
                                theme.foreground.alpha(0.75)
                            })
                            .child(label),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_terminal_shell_control(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
        let pending_value = self
            .settings_shell_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let has_saved = !self.settings.terminal_shell.is_empty();
        let is_dirty = pending_value != self.settings.terminal_shell;

        div()
            .w_full()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(28.0))
                    .px_1p5()
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme.panel_bg())
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .child(self.settings_shell_input.clone()),
            )
            .when(is_dirty, |row| {
                row.child(
                    div()
                        .id(("settings-shell-apply", panel_id.index()))
                        .h(px(28.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .bg(theme.accent.alpha(0.18))
                        .border_1()
                        .border_color(theme.accent.alpha(0.4))
                        .flex()
                        .items_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.accent.alpha(0.28)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.apply_terminal_shell_from_input(cx);
                        }))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.accent)
                                .child("Apply"),
                        ),
                )
            })
            .when(has_saved || !pending_value.is_empty(), |row| {
                row.child(
                    div()
                        .id(("settings-shell-clear", panel_id.index()))
                        .h(px(28.0))
                        .px_2()
                        .rounded(px(6.0))
                        .bg(theme.button_bg())
                        .border_1()
                        .border_color(theme.card_border())
                        .flex()
                        .items_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.button_hover_bg()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reset_terminal_shell(cx);
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.gutter_foreground)
                                .child("System"),
                        ),
                )
            })
    }

    fn render_toggle_switch(
        &self,
        id: (&'static str, usize),
        enabled: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        let track_bg = if enabled {
            theme.accent
        } else {
            theme.button_bg()
        };
        let knob_color = if enabled {
            theme.background
        } else {
            theme.foreground.alpha(0.75)
        };

        div()
            .id(id)
            .w(px(34.0))
            .h(px(18.0))
            .p(px(2.0))
            .rounded(px(999.0))
            .bg(track_bg)
            .border_1()
            .border_color(if enabled {
                theme.accent
            } else {
                theme.card_border()
            })
            .flex()
            .items_center()
            .justify_end()
            .when(!enabled, gpui::Styled::justify_start)
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .on_click(on_click)
            .child(div().size(px(12.0)).rounded(px(999.0)).bg(knob_color))
    }

    fn render_shortcuts_list(&self, query: &str) -> impl IntoElement {
        let theme = self.theme;
        let entries = filter_shortcuts(query);
        let mut list = div().w_full().flex().flex_col().gap_1();
        for entry in entries {
            list = list.child(
                div()
                    .w_full()
                    .py_1()
                    .px_2()
                    .rounded(px(5.0))
                    .bg(theme.panel_bg())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.foreground.alpha(0.85))
                            .truncate()
                            .child(entry.label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(theme.button_bg())
                            .border_1()
                            .border_color(theme.card_border())
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.accent)
                            .child(entry.keys),
                    ),
            );
        }
        list
    }
}

fn render_theme_swatch(candidate: &Theme) -> impl IntoElement {
    let border = candidate.foreground.alpha(0.2);
    div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .flex_shrink_0()
        .child(swatch_dot(candidate.background, border))
        .child(swatch_dot(candidate.accent, border))
        .child(swatch_dot(candidate.string, border))
        .child(swatch_dot(candidate.keyword, border))
}

fn swatch_dot(color: Rgba, border: Rgba) -> impl IntoElement {
    div()
        .size(px(9.0))
        .rounded(px(999.0))
        .bg(color)
        .border_1()
        .border_color(border)
}

fn render_theme_kind_badge(candidate: &Theme, ui_theme: &Theme) -> impl IntoElement {
    div()
        .px_1p5()
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(ui_theme.button_bg())
        .text_size(px(9.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ui_theme.gutter_foreground)
        .child(if candidate.is_dark { "Dark" } else { "Light" })
}
