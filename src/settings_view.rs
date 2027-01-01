//! Settings UI: live search, theme picker, typography, terminal, history, agent & workspace controls.

use aera_agent_chat::AgentSystemPromptMode;
use gpui::{
    AnyElement, Context, CursorStyle, Div, Focusable as _, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Rgba, SharedString, StatefulInteractiveElement as _,
    Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::app::{AeraApp, OverlayScrollbar};
use crate::icons::{Icon, render_icon};
use crate::layout::PanelId;
use crate::settings::{
    AppSettings, CHAT_FONT_SIZE_STEP, DEFAULT_CHAT_FONT_SIZE, DEFAULT_FONT_SIZE, DEFAULT_ICON_SIZE,
    DEFAULT_LINE_HEIGHT, DEFAULT_PROJECTS_AVATAR_SIZE, DEFAULT_PROJECTS_FONT_SIZE,
    DEFAULT_PROJECTS_ROW_GAP, DEFAULT_PROJECTS_ROW_PADDING, DEFAULT_UI_FONT_SIZE, DEFAULT_UI_ZOOM,
    DockBounceMode, FontWeightSetting, MAX_CHAT_FONT_SIZE, MAX_FONT_SIZE, MAX_ICON_SIZE,
    MAX_LINE_HEIGHT, MAX_PROJECTS_AVATAR_SIZE, MAX_PROJECTS_FONT_SIZE, MAX_PROJECTS_ROW_GAP,
    MAX_PROJECTS_ROW_PADDING, MAX_UI_FONT_SIZE, MAX_UI_ZOOM, MIN_CHAT_FONT_SIZE, MIN_FONT_SIZE,
    MIN_ICON_SIZE, MIN_LINE_HEIGHT, MIN_PROJECTS_AVATAR_SIZE, MIN_PROJECTS_FONT_SIZE,
    MIN_PROJECTS_ROW_GAP, MIN_PROJECTS_ROW_PADDING, MIN_UI_FONT_SIZE, MIN_UI_ZOOM,
    PROJECTS_AVATAR_SIZE_STEP, PROJECTS_FONT_SIZE_STEP, PROJECTS_ROW_GAP_STEP,
    PROJECTS_ROW_PADDING_STEP, ProjectsAvatarPosition, ProjectsFolderIconStyle,
    ProjectsIdleIndicator, ProjectsIndicatorStyle, ProjectsPanelPreset, ProjectsRowLines,
    SettingCategory, SettingDescriptor, SettingId, TerminalModeSetting, UI_ZOOM_STEP,
    filter_settings, filter_shortcuts, filter_themes,
};
use crate::theme::Theme;
use crate::update::{CURRENT_VERSION, UpdateState};
use crate::widgets::IconButton;

const SETTINGS_POPUP_SCOPE_ID: usize = 99;

fn format_download_bytes(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        let kb = bytes / 1024;
        format!("{kb} KB")
    } else {
        let tenths_mb = bytes.saturating_mul(10) / (1024 * 1024);
        format!("{}.{} MB", tenths_mb / 10, tenths_mb % 10)
    }
}

fn format_download_metrics(
    progress: Option<f32>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) -> (String, Option<String>) {
    let size_text = match (downloaded_bytes, total_bytes) {
        (0, Some(total)) => format!("0 / {}", format_download_bytes(total)),
        (0, None) => "Preparing...".to_string(),
        (dl, Some(total)) => format!(
            "{} / {}",
            format_download_bytes(dl),
            format_download_bytes(total)
        ),
        (dl, None) => format_download_bytes(dl),
    };
    let pct_text = if let Some(total) = total_bytes.filter(|&t| t > 0) {
        let pct = (downloaded_bytes.saturating_mul(100) / total).min(100);
        Some(format!("{pct}%"))
    } else {
        progress.map(|p| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pct = (p.clamp(0.0, 1.0) * 100.0).round() as u64;
            format!("{pct}%")
        })
    };
    (size_text, pct_text)
}

impl AeraApp {
    pub(crate) fn render_settings_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_default = self.settings == AppSettings::default();
        let search_color = if self.settings_ui.search_open {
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

    pub(crate) fn render_settings_popup(
        &self,
        left_inset: f32,
        toolbar_height: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let scope_id = SETTINGS_POPUP_SCOPE_ID;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let is_default = self.settings == AppSettings::default();
        let query = self.settings_ui.search_input.read(cx).value().to_string();
        let trimmed_query = query.trim();
        let filtered = filter_settings(trimmed_query);

        let raw_width = f32::from(window.viewport_size().width);
        let raw_height = f32::from(window.viewport_size().height);
        let viewport_width = if raw_width.is_finite() {
            raw_width.max(320.0)
        } else {
            1280.0
        };
        let viewport_height = if raw_height.is_finite() {
            raw_height.max(240.0)
        } else {
            800.0
        };
        let popup_w = (viewport_width - 24.0).clamp(280.0, 460.0);
        let max_left = (viewport_width - popup_w - 12.0).max(8.0);
        let popup_left = (left_inset + 62.0).clamp(8.0, max_left);
        let search_open = self.settings_ui.search_open;
        let search_color = if search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let scroll_max_h =
            (viewport_height - toolbar_height - if search_open { 132.0 } else { 96.0 })
                .clamp(160.0, 560.0);

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(2.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(render_icon(Icon::Settings, 13.0, theme.accent))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.gutter_foreground)
                            .child("SETTINGS"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("settings-search", scope_id),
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
                                ("settings-reset-all", scope_id),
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
                    .child(
                        IconButton::new(
                            ("settings-popup-close", scope_id),
                            Icon::Close,
                            theme.fold_placeholder_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.close_settings_popup(cx);
                            }),
                        )
                        .icon_size(12.0)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Close (Esc)", theme),
                    ),
            );

        let search_bar = search_open.then(|| {
            div()
                .w_full()
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(7.0))
                .bg(theme.row_alt_bg())
                .border_1()
                .border_color(border_color)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(render_icon(Icon::Search, 12.0, theme.gutter_foreground))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.settings_ui.search_input.clone()),
                )
                .child(
                    IconButton::new(
                        ("settings-search-close", scope_id),
                        Icon::Close,
                        theme.fold_placeholder_foreground,
                        theme,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_settings_search(window, cx);
                        }),
                    )
                    .icon_size(11.0)
                    .frame(18.0, 18.0, 4.0)
                    .tooltip("Close search", theme),
                )
        });

        let status_banner = self.render_settings_status_banner(scope_id, cx);

        let body: AnyElement = if filtered.is_empty() {
            self.render_settings_empty_state(scope_id, trimmed_query, cx)
        } else {
            let list = self
                .render_settings_list(scope_id, &filtered, trimmed_query, cx)
                .py_0p5();
            div()
                .relative()
                .w_full()
                .overflow_hidden()
                .child(
                    div()
                        .id(("settings-scroll", scope_id))
                        .w_full()
                        .max_h(px(scroll_max_h))
                        .overflow_y_scroll()
                        .track_scroll(&self.settings_ui.scroll_handle)
                        .child(list),
                )
                .child(OverlayScrollbar::scroll(
                    ("settings-scrollbar", scope_id),
                    self.settings_ui.scroll_handle.clone(),
                    theme.foreground.alpha(0.30).into(),
                ))
                .into_any_element()
        };

        div()
            .id("settings-popup-backdrop")
            .absolute()
            .top(px(toolbar_height))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_settings_popup(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_settings_popup(cx);
                }),
            )
            .child(
                div()
                    .id("settings-popup-card")
                    .absolute()
                    .top(px(2.0))
                    .left(px(popup_left))
                    .w(px(popup_w))
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.panel_header_bg())
                    .border_1()
                    .border_color(border_color)
                    .shadow_lg()
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .when_some(search_bar, gpui::ParentElement::child)
                    .when_some(status_banner, gpui::ParentElement::child)
                    .child(body),
            )
    }

    pub(crate) fn render_settings_panel(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let scope_id = panel_id.index();
        let query = self.settings_ui.search_input.read(cx).value().to_string();
        let trimmed_query = query.trim();
        let filtered = filter_settings(trimmed_query);

        let search_bar = self.settings_ui.search_open.then(|| {
            div().w_full().px_2().py_1p5().child(
                div()
                    .w_full()
                    .min_h(px(28.0))
                    .px_2()
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme.row_alt_bg())
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(render_icon(Icon::Search, 12.0, theme.gutter_foreground))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.settings_ui.search_input.clone()),
                    )
                    .child(
                        IconButton::new(
                            ("settings-search-close", scope_id),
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
            self.render_settings_empty_state(scope_id, trimmed_query, cx)
        } else {
            let list = self
                .render_settings_list(scope_id, &filtered, trimmed_query, cx)
                .px_2p5()
                .py_2p5();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    div()
                        .id(("settings-scroll", scope_id))
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.settings_ui.scroll_handle)
                        .child(list),
                )
                .child(OverlayScrollbar::scroll(
                    ("settings-scrollbar", scope_id),
                    self.settings_ui.scroll_handle.clone(),
                    theme.foreground.alpha(0.30).into(),
                ))
                .into_any_element()
        };

        let status_banner = self.render_settings_status_banner(scope_id, cx);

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

    fn render_settings_empty_state(
        &self,
        scope_id: usize,
        trimmed_query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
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
                    .id(("settings-empty-clear", scope_id))
                    .px_3()
                    .py_1()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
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
    }

    fn render_settings_status_banner(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let theme = self.theme;
        self.settings_ui.status.as_ref().map(|status| {
            let (bg, fg) = if status.is_error {
                (theme.diff_deleted_background, theme.diff_deleted_gutter)
            } else {
                (theme.diff_added_background, theme.diff_added_gutter)
            };
            div()
                .w_full()
                .px_2p5()
                .py_1p5()
                .rounded(px(6.0))
                .bg(bg)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(aera_ui::rem_px(11.0))
                        .text_color(fg)
                        .truncate()
                        .child(status.text.clone()),
                )
                .child(
                    IconButton::new(
                        ("settings-status-dismiss", scope_id),
                        Icon::Close,
                        fg,
                        theme,
                        cx.listener(|this, _, _, cx| this.clear_settings_status(cx)),
                    )
                    .icon_size(10.0)
                    .frame(16.0, 16.0, 4.0),
                )
        })
    }

    fn render_settings_list(
        &self,
        scope_id: usize,
        filtered: &[&'static SettingDescriptor],
        trimmed_query: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let mut list = div().w_full().flex().flex_col().gap_3();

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
                    .text_size(aera_ui::rem_px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.gutter_foreground)
                    .child(category.label().to_ascii_uppercase()),
            );
            for desc in items {
                section =
                    section.child(self.render_setting_card(scope_id, desc, trimmed_query, cx));
            }
            list = list.child(section);
        }

        list
    }

    fn render_setting_card(
        &self,
        scope_id: usize,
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
                    .text_size(aera_ui::rem_px(11.0))
                    .line_height(aera_ui::rem_px(15.0))
                    .text_color(theme.gutter_foreground)
                    .child(desc.description),
            );

        match desc.id {
            SettingId::Theme => card
                .child(header)
                .child(self.render_theme_setting(scope_id, query, cx))
                .into_any_element(),

            SettingId::UiZoom => self
                .render_stepper_card(
                    card,
                    header,
                    ("ui-zoom", scope_id),
                    format!("{:.0}%", self.settings.ui_zoom * 100.0),
                    self.settings.ui_zoom > MIN_UI_ZOOM + 0.005,
                    self.settings.ui_zoom < MAX_UI_ZOOM - 0.005,
                    (self.settings.ui_zoom - DEFAULT_UI_ZOOM).abs() > 0.005,
                    cx.listener(|this, _, window, cx| {
                        this.step_ui_zoom(-UI_ZOOM_STEP, Some(window), cx);
                    }),
                    cx.listener(|this, _, window, cx| {
                        this.step_ui_zoom(UI_ZOOM_STEP, Some(window), cx);
                    }),
                    cx.listener(|this, _, window, cx| {
                        this.reset_ui_zoom(Some(window), cx);
                    }),
                )
                .into_any_element(),

            SettingId::UiFontSize => self
                .render_stepper_card(
                    card,
                    header,
                    ("ui-font-size", scope_id),
                    format!("{:.0} px", self.settings.ui_font_size),
                    self.settings.ui_font_size > MIN_UI_FONT_SIZE,
                    self.settings.ui_font_size < MAX_UI_FONT_SIZE,
                    (self.settings.ui_font_size - DEFAULT_UI_FONT_SIZE).abs() > 0.1,
                    cx.listener(|this, _, window, cx| {
                        this.step_ui_font_size(-1.0, Some(window), cx);
                    }),
                    cx.listener(|this, _, window, cx| {
                        this.step_ui_font_size(1.0, Some(window), cx);
                    }),
                    cx.listener(|this, _, window, cx| {
                        this.reset_ui_font_size(Some(window), cx);
                    }),
                )
                .into_any_element(),

            SettingId::UiFontWeight => card
                .child(header)
                .child(self.render_font_weight_control(
                    "settings-ui-weight",
                    scope_id,
                    self.settings.ui_font_weight,
                    Self::set_ui_font_weight,
                    cx,
                ))
                .into_any_element(),

            SettingId::UiIconSize => self
                .render_stepper_card(
                    card,
                    header,
                    ("ui-icon-size", scope_id),
                    format!("{:.0} px", self.settings.ui_icon_size),
                    self.settings.ui_icon_size > MIN_ICON_SIZE,
                    self.settings.ui_icon_size < MAX_ICON_SIZE,
                    (self.settings.ui_icon_size - DEFAULT_ICON_SIZE).abs() > 0.1,
                    cx.listener(|this, _, _, cx| this.step_ui_icon_size(-1.0, cx)),
                    cx.listener(|this, _, _, cx| this.step_ui_icon_size(1.0, cx)),
                    cx.listener(|this, _, _, cx| this.reset_ui_icon_size(cx)),
                )
                .into_any_element(),

            SettingId::EditorFontSize => self
                .render_stepper_card(
                    card,
                    header,
                    ("editor-font-size", scope_id),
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
                    ("editor-line-height", scope_id),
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

            SettingId::EditorFontWeight => card
                .child(header)
                .child(self.render_font_weight_control(
                    "settings-editor-weight",
                    scope_id,
                    self.settings.editor_font_weight,
                    Self::set_editor_font_weight,
                    cx,
                ))
                .into_any_element(),

            SettingId::TerminalFontSize => self
                .render_stepper_card(
                    card,
                    header,
                    ("terminal-font-size", scope_id),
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

            SettingId::TerminalFontWeight => card
                .child(header)
                .child(self.render_font_weight_control(
                    "settings-terminal-weight",
                    scope_id,
                    self.settings.terminal_font_weight,
                    Self::set_terminal_font_weight,
                    cx,
                ))
                .into_any_element(),

            SettingId::TerminalDefaultMode => card
                .child(header)
                .child(self.render_terminal_mode_control(scope_id, cx))
                .into_any_element(),

            SettingId::TerminalShell => card
                .child(header)
                .child(self.render_terminal_shell_control(scope_id, cx))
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
                            ("toggle-history-graph", scope_id),
                            self.settings.history_show_graph,
                            cx.listener(|this, _, _, cx| this.toggle_history_show_graph(cx)),
                        )),
                )
                .into_any_element(),

            SettingId::AgentChatFontSize => {
                let fs = self.settings.agent_chat_font_size;
                let value_label = if (fs - fs.round()).abs() < 0.05 {
                    format!("{fs:.0} px")
                } else {
                    format!("{fs:.1} px")
                };
                self.render_stepper_card(
                    card,
                    header,
                    ("agent-chat-font-size", scope_id),
                    value_label,
                    fs > MIN_CHAT_FONT_SIZE + 0.05,
                    fs < MAX_CHAT_FONT_SIZE - 0.05,
                    (fs - DEFAULT_CHAT_FONT_SIZE).abs() > 0.05,
                    cx.listener(|this, _, _, cx| {
                        this.step_agent_chat_font_size(-CHAT_FONT_SIZE_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_agent_chat_font_size(CHAT_FONT_SIZE_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(cx, |s| {
                            s.agent_chat_font_size = DEFAULT_CHAT_FONT_SIZE;
                        });
                    }),
                )
                .into_any_element()
            }

            SettingId::AgentChatFontWeight => card
                .child(header)
                .child(self.render_font_weight_control(
                    "settings-chat-weight",
                    scope_id,
                    self.settings.agent_chat_font_weight,
                    Self::set_agent_chat_font_weight,
                    cx,
                ))
                .into_any_element(),

            SettingId::AgentAvatarSize => {
                let avatar_size = self.agent_store.read(cx).avatar_size();
                self.render_stepper_card(
                    card,
                    header,
                    ("agent-avatar-size", scope_id),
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
                    ("agent-chat-text-width", scope_id),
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
                    ("agent-chat-tool-width", scope_id),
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

            SettingId::AgentChatSmoothScroll => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-agent-chat-smooth-scroll", scope_id),
                            self.settings.agent_chat_smooth_scroll,
                            cx.listener(|this, _, _, cx| this.toggle_agent_chat_smooth_scroll(cx)),
                        )),
                )
                .into_any_element(),

            SettingId::AgentSystemPrompt => card
                .child(header)
                .child(self.render_agent_system_prompt_control(scope_id, cx))
                .into_any_element(),

            SettingId::AgentRoles => card
                .child(header)
                .child(self.render_agent_roles_control(scope_id, cx))
                .into_any_element(),

            SettingId::AgentDockBounce => card
                .child(header)
                .child(self.render_agent_dock_bounce_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsPreset => card
                .child(header)
                .child(self.render_projects_preset_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsIndicatorStyle => card
                .child(header)
                .child(self.render_projects_indicator_style_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsAuraStyle => card
                .child(header)
                .child(self.render_projects_aura_style_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsAuraTransition => card
                .child(header)
                .child(self.render_projects_aura_transition_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsAuraFps => card
                .child(header)
                .child(self.render_projects_aura_fps_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsIdleIndicator => card
                .child(header)
                .child(self.render_projects_idle_indicator_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsAvatarSize => {
                let avatar_size = self.settings.projects_avatar_size;
                self.render_stepper_card(
                    card,
                    header,
                    ("projects-avatar-size", scope_id),
                    format!("{avatar_size:.0} px"),
                    avatar_size > MIN_PROJECTS_AVATAR_SIZE,
                    avatar_size < MAX_PROJECTS_AVATAR_SIZE,
                    (avatar_size - DEFAULT_PROJECTS_AVATAR_SIZE).abs() > 0.1,
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_avatar_size(-PROJECTS_AVATAR_SIZE_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_avatar_size(PROJECTS_AVATAR_SIZE_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.reset_projects_avatar_size(cx);
                    }),
                )
                .into_any_element()
            }

            SettingId::ProjectsAvatarPosition => card
                .child(header)
                .child(self.render_projects_avatar_position_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsFolderIconStyle => card
                .child(header)
                .child(self.render_projects_folder_icon_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsFolderIconPosition => card
                .child(header)
                .child(self.render_projects_folder_icon_position_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsShowProjectPath => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-show-project-path", scope_id),
                            self.settings.projects_show_project_path,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_show_project_path(cx);
                            }),
                        )),
                )
                .into_any_element(),

            SettingId::ProjectsShowProjectCount => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-show-project-count", scope_id),
                            self.settings.projects_show_project_count,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_show_project_count(cx);
                            }),
                        )),
                )
                .into_any_element(),

            SettingId::ProjectsRowLines => card
                .child(header)
                .child(self.render_projects_row_lines_control(scope_id, cx))
                .into_any_element(),

            SettingId::ProjectsRowPadding => {
                let row_padding = self.settings.projects_row_padding;
                self.render_stepper_card(
                    card,
                    header,
                    ("projects-row-padding", scope_id),
                    format!("{row_padding:.0} px"),
                    row_padding > MIN_PROJECTS_ROW_PADDING,
                    row_padding < MAX_PROJECTS_ROW_PADDING,
                    (row_padding - DEFAULT_PROJECTS_ROW_PADDING).abs() > 0.1,
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_row_padding(-PROJECTS_ROW_PADDING_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_row_padding(PROJECTS_ROW_PADDING_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.reset_projects_row_padding(cx);
                    }),
                )
                .into_any_element()
            }

            SettingId::ProjectsRowGap => {
                let row_gap = self.settings.projects_row_gap;
                self.render_stepper_card(
                    card,
                    header,
                    ("projects-row-gap", scope_id),
                    format!("{row_gap:.0} px"),
                    row_gap > MIN_PROJECTS_ROW_GAP,
                    row_gap < MAX_PROJECTS_ROW_GAP,
                    (row_gap - DEFAULT_PROJECTS_ROW_GAP).abs() > 0.1,
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_row_gap(-PROJECTS_ROW_GAP_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_row_gap(PROJECTS_ROW_GAP_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.reset_projects_row_gap(cx);
                    }),
                )
                .into_any_element()
            }

            SettingId::ProjectsFontSize => {
                let font_size = self.settings.projects_font_size;
                self.render_stepper_card(
                    card,
                    header,
                    ("projects-font-size", scope_id),
                    format!("{font_size:.0} px"),
                    font_size > MIN_PROJECTS_FONT_SIZE,
                    font_size < MAX_PROJECTS_FONT_SIZE,
                    (font_size - DEFAULT_PROJECTS_FONT_SIZE).abs() > 0.1,
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_font_size(-PROJECTS_FONT_SIZE_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.step_projects_font_size(PROJECTS_FONT_SIZE_STEP, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.reset_projects_font_size(cx);
                    }),
                )
                .into_any_element()
            }

            SettingId::ProjectsShowStatusText => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-show-status-text", scope_id),
                            self.settings.projects_show_status_text,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_show_status_text(cx);
                            }),
                        )),
                )
                .into_any_element(),

            SettingId::ProjectsShowWorkingLabel => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-show-working-label", scope_id),
                            self.settings.projects_show_working_label,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_show_working_label(cx);
                            }),
                        )),
                )
                .into_any_element(),

            SettingId::ProjectsShowTime => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-show-time", scope_id),
                            self.settings.projects_show_time,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_show_time(cx);
                            }),
                        )),
                )
                .into_any_element(),

            SettingId::ProjectsShowTurnDiff => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-show-turn-diff", scope_id),
                            self.settings.projects_show_turn_diff,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_show_turn_diff(cx);
                            }),
                        )),
                )
                .into_any_element(),

            SettingId::ProjectsSortActiveFirst => card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(header))
                        .child(self.render_toggle_switch(
                            ("toggle-projects-sort-active-first", scope_id),
                            self.settings.projects_sort_active_first,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_projects_sort_active_first(cx);
                            }),
                        )),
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
                            ("toggle-restore-project", scope_id),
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
                            ("toggle-window-bounds", scope_id),
                            self.settings.remember_window_bounds,
                            cx.listener(|this, _, _, cx| this.toggle_remember_window_bounds(cx)),
                        )),
                )
                .into_any_element(),

            SettingId::YamlConfig => card
                .child(header)
                .child(self.render_yaml_actions(scope_id, cx))
                .into_any_element(),

            SettingId::AppUpdates => card
                .child(header)
                .child(self.render_app_updates_control(scope_id, cx))
                .into_any_element(),

            SettingId::KeyboardShortcuts => card
                .child(header)
                .child(self.render_shortcuts_list(query))
                .into_any_element(),
        }
    }

    fn render_app_updates_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        let version_badge = format!("v{CURRENT_VERSION} ({arch})");

        let (status_icon, status_color, status_text): (Icon, Rgba, SharedString) =
            match &self.update_state {
                UpdateState::Idle => (
                    Icon::Info,
                    theme.gutter_foreground,
                    "Not checked yet".into(),
                ),
                UpdateState::Checking => (
                    Icon::Refresh,
                    theme.accent,
                    "Checking GitHub Releases...".into(),
                ),
                UpdateState::UpToDate => (
                    Icon::Check,
                    theme.diff_added_gutter,
                    "You are on the latest version".into(),
                ),
                UpdateState::Available(update) => (
                    Icon::Tag,
                    theme.accent,
                    format!("Version v{} is available", update.version).into(),
                ),
                UpdateState::Installing { update, stage, .. } => (
                    Icon::Refresh,
                    theme.accent,
                    format!("v{}: {stage}", update.version).into(),
                ),
                UpdateState::ReadyToRestart { update, target_app } => (
                    Icon::Check,
                    theme.diff_added_gutter,
                    format!(
                        "Installed v{} to {} — restart to apply",
                        update.version,
                        target_app.display()
                    )
                    .into(),
                ),
                UpdateState::Failed { message, .. } => {
                    (Icon::Info, theme.diff_deleted_gutter, message.clone())
                }
            };

        let is_checking = matches!(self.update_state, UpdateState::Checking);
        let install_progress = match &self.update_state {
            UpdateState::Installing {
                progress,
                downloaded_bytes,
                total_bytes,
                ..
            } => Some((*progress, *downloaded_bytes, *total_bytes)),
            _ => None,
        };
        let is_installing = install_progress.is_some();
        let is_ready = matches!(self.update_state, UpdateState::ReadyToRestart { .. });
        let is_failed = matches!(self.update_state, UpdateState::Failed { .. });
        let available_update = self.current_available_update();
        let install_version = available_update.as_ref().and_then(|u| {
            (u.dmg_asset.is_some() && u.checksums_asset.is_some()).then(|| u.version.clone())
        });
        let missing_installer = available_update.is_some() && install_version.is_none();
        let release_url = match &self.update_state {
            UpdateState::Available(u)
            | UpdateState::Installing { update: u, .. }
            | UpdateState::ReadyToRestart { update: u, .. }
            | UpdateState::Failed {
                update: Some(u), ..
            } => Some(u.url.clone()),
            _ => None,
        };

        let mut actions = div().w_full().flex().flex_wrap().items_center().gap_1p5();

        if !is_installing && !is_ready {
            let check_label = if is_checking {
                "Checking..."
            } else {
                "Check for Updates"
            };
            actions = actions.child(
                div()
                    .id(("settings-updates-check", scope_id))
                    .debug_selector(|| "settings-updates-check".to_string())
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when(!is_checking, |el| {
                        el.cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.check_for_updates_manually(cx);
                            }))
                    })
                    .child(render_icon(
                        Icon::Refresh,
                        12.0,
                        if is_checking {
                            theme.gutter_foreground
                        } else {
                            theme.foreground
                        },
                    ))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_checking {
                                theme.gutter_foreground
                            } else {
                                theme.foreground
                            })
                            .child(check_label),
                    ),
            );
        }

        if let Some(version) = install_version {
            let label = if is_failed {
                format!("Retry Install v{version}")
            } else {
                format!("Install v{version}")
            };
            actions = actions.child(
                div()
                    .id(("settings-updates-install", scope_id))
                    .debug_selector(|| "settings-updates-install".to_string())
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.accent.alpha(0.18))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.accent.alpha(0.28)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.install_available_update(cx);
                    }))
                    .child(render_icon(Icon::Tag, 11.5, theme.accent))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.accent)
                            .child(label),
                    ),
            );
        } else if is_installing {
            actions = actions.child(
                div()
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.accent.alpha(0.14))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(render_icon(Icon::Refresh, 11.5, theme.accent))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.accent)
                            .child("Installing..."),
                    ),
            );
        } else if is_ready {
            actions = actions.child(
                div()
                    .id(("settings-updates-restart", scope_id))
                    .debug_selector(|| "settings-updates-restart".to_string())
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.diff_added_gutter.alpha(0.18))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.diff_added_gutter.alpha(0.28)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.restart_to_apply_update(cx);
                    }))
                    .child(render_icon(Icon::Refresh, 11.5, theme.diff_added_gutter))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.diff_added_gutter)
                            .child("Restart Now"),
                    ),
            );
        }

        if let Some(url) = release_url {
            actions = actions.child(
                div()
                    .id(("settings-updates-release-notes", scope_id))
                    .debug_selector(|| "settings-updates-release-notes".to_string())
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.button_hover_bg()))
                    .on_click(move |_, _, cx| {
                        cx.open_url(url.as_ref());
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("Release Notes"),
                    ),
            );
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.0))
                    .bg(theme.panel_bg())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.0))
                                    .text_color(theme.gutter_foreground)
                                    .child("Current Version"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(theme.button_bg())
                                    .text_size(aera_ui::rem_px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(version_badge),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap_1p5()
                            .child(div().pt(px(2.0)).child(render_icon(status_icon, 11.5, status_color)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(aera_ui::rem_px(11.0))
                                    .line_height(aera_ui::rem_px(15.0))
                                    .text_color(status_color)
                                    .child(status_text),
                            ),
                    )
                    .when_some(
                        install_progress,
                        |col, (progress, downloaded_bytes, total_bytes)| {
                            let (size_text, pct_text) =
                                format_download_metrics(progress, downloaded_bytes, total_bytes);
                            let fill_frac = progress.map_or(0.06, |p| p.clamp(0.02, 1.0));
                            col.child(
                                div()
                                    .w_full()
                                    .pt(px(2.0))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .text_color(theme.gutter_foreground)
                                                    .child(size_text),
                                            )
                                            .when_some(pct_text, |row, pct| {
                                                row.child(
                                                    div()
                                                        .text_size(aera_ui::rem_px(10.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.accent)
                                                        .child(pct),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id(("settings-updates-progress", scope_id))
                                            .debug_selector(|| "settings-updates-progress".to_string())
                                            .w_full()
                                            .h(px(5.0))
                                            .rounded_full()
                                            .overflow_hidden()
                                            .bg(theme.button_bg())
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(gpui::relative(fill_frac))
                                                    .rounded_full()
                                                    .bg(theme.accent),
                                            ),
                                    ),
                            )
                        },
                    )
                    .when(missing_installer, |col| {
                        col.child(
                            div()
                                .text_size(aera_ui::rem_px(10.5))
                                .text_color(theme.gutter_foreground)
                                .child("No matching installer or SHA256SUMS.txt asset in this release; open Release Notes to download manually."),
                        )
                    }),
            )
            .child(actions)
    }

    fn render_yaml_actions(&self, scope_id: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .id(("settings-card-export-yaml", scope_id))
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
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
                    .id(("settings-card-import-yaml", scope_id))
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(px(6.0))
                    .bg(theme.button_bg())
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
        scope_id: usize,
        query: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.resolved_theme();
        let filtered_themes = filter_themes(query);
        let narrowed_by_search = !query.is_empty() && filtered_themes.len() < Theme::ALL.len();
        let expanded = self.settings_ui.theme_picker_open || narrowed_by_search;

        let summary_row = div()
            .id(("settings-theme-toggle", scope_id))
            .w_full()
            .h(px(32.0))
            .px_2p5()
            .rounded(px(6.0))
            .bg(theme.row_alt_bg())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(theme.button_hover_bg()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_ui.theme_picker_open = !this.settings_ui.theme_picker_open;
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
                            .text_size(aera_ui::rem_px(10.5))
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
                .id(("settings-theme-list", scope_id))
                .w_full()
                .max_h(px(240.0))
                .overflow_y_scroll()
                .track_scroll(&self.settings_ui.theme_scroll_handle)
                .on_scroll(cx.listener(|this, _, _, cx| {
                    if f32::from(this.settings_ui.theme_scroll_handle.max_offset().y) > 0.5 {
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
                            "settings-theme-opt-{scope_id}-{candidate_id}",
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
            let theme_scroll_handle = self.settings_ui.theme_scroll_handle.clone();
            container = container.child(
                div()
                    .relative()
                    .w_full()
                    .rounded(px(6.0))
                    .bg(theme.panel_bg())
                    .overflow_hidden()
                    .child(list)
                    .child(OverlayScrollbar::scroll(
                        ("settings-theme-scrollbar", scope_id),
                        theme_scroll_handle,
                        theme.foreground.alpha(0.30).into(),
                    )),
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
                                .text_size(aera_ui::rem_px(10.5))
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
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!is_full, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(on_toggle_full)
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.5))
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
        scope_id: usize,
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
            .gap(px(2.0));

        for (idx, (mode, label)) in options.into_iter().enumerate() {
            let active = current == mode;
            row = row.child(
                div()
                    .id(("settings-term-mode", scope_id * 10 + idx))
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

    fn render_font_weight_control(
        &self,
        id_prefix: &'static str,
        scope_id: usize,
        current: FontWeightSetting,
        on_select: fn(&mut Self, FontWeightSetting, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, weight) in FontWeightSetting::ALL.into_iter().enumerate() {
            let active = current == weight;
            row = row.child(
                div()
                    .id((id_prefix, scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_select(this, weight, cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(weight.to_gpui())
                            .text_color(if active {
                                theme.accent
                            } else {
                                theme.foreground.alpha(0.75)
                            })
                            .child(weight.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_preset_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = ProjectsPanelPreset::matching(&self.settings);
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, preset) in ProjectsPanelPreset::ALL.into_iter().enumerate() {
            let active = current == Some(preset);
            row = row.child(
                div()
                    .id(("settings-projects-preset", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_projects_panel_preset(preset, cx);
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
                            .child(preset.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_aura_style_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_aura_style;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, style) in aera_agent_chat::AuraStyle::ALL.into_iter().enumerate() {
            let active = current == style;
            row = row.child(
                div()
                    .id(("settings-projects-aura-style", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_aura_style(style, cx);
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
                            .child(style.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_aura_transition_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_aura_transition;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, effect) in aera_agent_chat::AuraTransition::ALL.into_iter().enumerate() {
            let active = current == effect;
            row = row.child(
                div()
                    .id(("settings-projects-aura-transition", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_aura_transition(effect, cx);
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
                            .child(effect.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_aura_fps_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_aura_fps;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, fps) in aera_agent_chat::AuraFps::ALL.into_iter().enumerate() {
            let active = current == fps;
            row = row.child(
                div()
                    .id(("settings-projects-aura-fps", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_aura_fps(fps, cx);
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
                            .child(fps.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_indicator_style_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_indicator_style;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, style) in ProjectsIndicatorStyle::ALL.into_iter().enumerate() {
            let active = current == style;
            row = row.child(
                div()
                    .id(("settings-projects-indicator-style", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_indicator_style(style, cx);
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
                            .child(style.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_idle_indicator_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_idle_indicator;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, indicator) in ProjectsIdleIndicator::ALL.into_iter().enumerate() {
            let active = current == indicator;
            row = row.child(
                div()
                    .id(("settings-projects-idle-indicator", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_idle_indicator(indicator, cx);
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
                            .child(indicator.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_avatar_position_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_avatar_position;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, pos) in ProjectsAvatarPosition::ALL.into_iter().enumerate() {
            let active = current == pos;
            row = row.child(
                div()
                    .id(("settings-projects-avatar-position", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_avatar_position(pos, cx);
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
                            .child(pos.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_folder_icon_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_folder_icon;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, style) in ProjectsFolderIconStyle::ALL.into_iter().enumerate() {
            let active = current == style;
            row = row.child(
                div()
                    .id(("settings-projects-folder-icon", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_folder_icon(style, cx);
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
                            .child(style.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_folder_icon_position_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_folder_icon_position;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, pos) in ProjectsAvatarPosition::ALL.into_iter().enumerate() {
            let active = current == pos;
            row = row.child(
                div()
                    .id(("settings-projects-folder-icon-pos", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_folder_icon_position(pos, cx);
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
                            .child(pos.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_projects_row_lines_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.projects_row_lines;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, lines) in ProjectsRowLines::ALL.into_iter().enumerate() {
            let active = current == lines;
            row = row.child(
                div()
                    .id(("settings-projects-row-lines", scope_id * 10 + idx))
                    .h(aera_ui::rem_px(24.0))
                    .px(aera_ui::rem_px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_projects_row_lines(lines, cx);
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
                            .child(lines.label()),
                    ),
            );
        }

        div().w_full().flex().items_center().child(row)
    }

    fn render_agent_dock_bounce_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.agent_dock_bounce;
        let options = [
            (DockBounceMode::Off, "Off"),
            (DockBounceMode::Once, "Once"),
            (DockBounceMode::Continuous, "Continuous"),
        ];

        let mut row = div()
            .flex()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));

        for (idx, (mode, label)) in options.into_iter().enumerate() {
            let active = current == mode;
            row = row.child(
                div()
                    .id(("settings-agent-dock-bounce", scope_id * 10 + idx))
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_agent_dock_bounce(mode, cx);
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
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let pending_value = self
            .settings_ui
            .shell_input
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
                    .flex()
                    .items_center()
                    .child(self.settings_ui.shell_input.clone()),
            )
            .when(is_dirty, |row| {
                row.child(
                    div()
                        .id(("settings-shell-apply", scope_id))
                        .h(px(28.0))
                        .px_2p5()
                        .rounded(px(6.0))
                        .bg(theme.accent.alpha(0.18))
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
                        .id(("settings-shell-clear", scope_id))
                        .h(px(28.0))
                        .px_2()
                        .rounded(px(6.0))
                        .bg(theme.button_bg())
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

    fn render_agent_system_prompt_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let current_mode = self.settings.agent_system_prompt_mode;
        let pending_value = self
            .settings_ui
            .system_prompt_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let has_saved = !self.settings.agent_system_prompt.is_empty();
        let is_dirty = pending_value != self.settings.agent_system_prompt;

        let mode_options = [
            (AgentSystemPromptMode::Append, "Append"),
            (AgentSystemPromptMode::Override, "Override"),
        ];
        let mut mode_row = div()
            .flex()
            .items_center()
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .gap(px(2.0));
        for (idx, (mode, label)) in mode_options.into_iter().enumerate() {
            let active = current_mode == mode;
            mode_row = mode_row.child(
                div()
                    .id(("settings-system-prompt-mode", scope_id * 10 + idx))
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_agent_system_prompt_mode(mode, cx);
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

        let scroll_handle = self.settings_ui.system_prompt_scroll_handle.clone();
        let editor_box = div()
            .relative()
            .w_full()
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .overflow_hidden()
            .child(
                div()
                    .id(("settings-system-prompt-box", scope_id))
                    .w_full()
                    .min_h(px(76.0))
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .track_scroll(&scroll_handle)
                    .on_scroll(cx.listener(|this, _, _, cx| {
                        if f32::from(this.settings_ui.system_prompt_scroll_handle.max_offset().y)
                            > 0.5
                        {
                            cx.stop_propagation();
                        }
                    }))
                    .p_1p5()
                    .cursor(CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            let focus = this
                                .settings_ui
                                .system_prompt_input
                                .read(cx)
                                .focus_handle(cx);
                            window.focus(&focus, cx);
                        }),
                    )
                    .child(self.settings_ui.system_prompt_input.clone()),
            )
            .child(OverlayScrollbar::scroll(
                ("settings-system-prompt-scrollbar", scope_id),
                scroll_handle,
                theme.foreground.alpha(0.30).into(),
            ));

        let footer = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_1p5()
            .child(
                div()
                    .text_size(aera_ui::rem_px(10.5))
                    .text_color(theme.gutter_foreground)
                    .child("Shift+Enter for newline · Enter to apply · Applies to new sessions"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .when(is_dirty, |row| {
                        row.child(
                            div()
                                .id(("settings-system-prompt-apply", scope_id))
                                .h(px(26.0))
                                .px_2p5()
                                .rounded(px(6.0))
                                .bg(theme.accent.alpha(0.18))
                                .flex()
                                .items_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.accent.alpha(0.28)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_agent_system_prompt_from_input(cx);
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
                                .id(("settings-system-prompt-clear", scope_id))
                                .h(px(26.0))
                                .px_2()
                                .rounded(px(6.0))
                                .bg(theme.button_bg())
                                .flex()
                                .items_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clear_agent_system_prompt(cx);
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.gutter_foreground)
                                        .child("Clear"),
                                ),
                        )
                    }),
            );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(div().w_full().flex().items_center().child(mode_row))
            .child(editor_box)
            .child(footer)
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
            .flex()
            .items_center()
            .justify_end()
            .when(!enabled, gpui::Styled::justify_start)
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .on_click(on_click)
            .child(div().size(px(12.0)).rounded(px(999.0)).bg(knob_color))
    }

    fn render_agent_roles_control(
        &self,
        scope_id: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selected_id = self.settings_ui.selected_role_id.as_deref();
        let is_creating = self.settings_ui.creating_new_role;

        let mut role_chips = div().w_full().flex().flex_wrap().items_center().gap_1p5();
        for role in &self.settings.agent_roles {
            let active = !is_creating && selected_id == Some(role.id.as_str());
            let rid = role.id.clone();
            role_chips = role_chips.child(
                div()
                    .id(SharedString::from(format!(
                        "settings-role-chip-{scope_id}-{}",
                        role.id
                    )))
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(7.0))
                    .bg(if active {
                        theme.accent.alpha(0.18)
                    } else {
                        theme.panel_bg()
                    })
                    .border_1()
                    .border_color(if active {
                        theme.accent.alpha(0.55)
                    } else {
                        theme.card_border()
                    })
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor(CursorStyle::PointingHand)
                    .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_role_for_editing(&rid, cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                theme.accent
                            } else {
                                theme.foreground.alpha(0.88)
                            })
                            .child(role.name.clone()),
                    ),
            );
        }

        role_chips = role_chips
            .child(
                div()
                    .id(("settings-role-new", scope_id))
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(7.0))
                    .bg(if is_creating {
                        theme.accent.alpha(0.18)
                    } else {
                        theme.button_bg()
                    })
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.button_hover_bg()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_new_role_draft(cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.accent)
                            .child("+ New Role"),
                    ),
            )
            .child(
                div()
                    .id(("settings-role-reset", scope_id))
                    .h(px(28.0))
                    .px_2()
                    .rounded(px(7.0))
                    .bg(theme.button_bg())
                    .flex()
                    .items_center()
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(theme.button_hover_bg()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset_default_roles(cx);
                    }))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.gutter_foreground)
                            .child("Reset Defaults"),
                    ),
            );

        let editor = (is_creating || selected_id.is_some()).then(|| {
            let current_mode = self.settings_ui.role_draft_mode;

            let mode_options = [
                (aera_agent_chat::AgentSystemPromptMode::Append, "Append"),
                (aera_agent_chat::AgentSystemPromptMode::Override, "Override"),
            ];
            let mut mode_row = div()
                .flex()
                .items_center()
                .p(px(2.0))
                .rounded(px(6.0))
                .bg(theme.button_bg())
                .gap(px(2.0));
            for (idx, (mode, label)) in mode_options.into_iter().enumerate() {
                let active = current_mode == mode;
                mode_row = mode_row.child(
                    div()
                        .id(("settings-role-mode", scope_id * 10 + idx))
                        .h(px(22.0))
                        .px_2()
                        .rounded(px(4.0))
                        .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                        .flex()
                        .items_center()
                        .cursor(CursorStyle::PointingHand)
                        .when(!active, |el| el.hover(|s| s.bg(theme.button_hover_bg())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_role_draft_mode(mode, cx);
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

            let prompt_scroll = self.settings_ui.role_prompt_scroll_handle.clone();
            let prompt_box = div()
                .relative()
                .w_full()
                .rounded(px(6.0))
                .bg(theme.background)
                .overflow_hidden()
                .child(
                    div()
                        .id(("settings-role-prompt-box", scope_id))
                        .w_full()
                        .min_h(px(72.0))
                        .max_h(px(160.0))
                        .overflow_y_scroll()
                        .track_scroll(&prompt_scroll)
                        .on_scroll(cx.listener(|this, _, _, cx| {
                            if f32::from(this.settings_ui.role_prompt_scroll_handle.max_offset().y)
                                > 0.5
                            {
                                cx.stop_propagation();
                            }
                        }))
                        .p_1p5()
                        .cursor(CursorStyle::IBeam)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                let focus =
                                    this.settings_ui.role_prompt_input.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                            }),
                        )
                        .child(self.settings_ui.role_prompt_input.clone()),
                )
                .child(OverlayScrollbar::scroll(
                    ("settings-role-prompt-scrollbar", scope_id),
                    prompt_scroll,
                    theme.foreground.alpha(0.30).into(),
                ));

            div()
                .w_full()
                .p_2p5()
                .rounded(px(8.0))
                .bg(theme.panel_bg())
                .border_1()
                .border_color(theme.card_border())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py_1()
                                .rounded(px(6.0))
                                .bg(theme.background)
                                .cursor(CursorStyle::IBeam)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        let focus = this
                                            .settings_ui
                                            .role_name_input
                                            .read(cx)
                                            .focus_handle(cx);
                                        window.focus(&focus, cx);
                                    }),
                                )
                                .child(self.settings_ui.role_name_input.clone()),
                        )
                        .child(mode_row),
                )
                .child(
                    div()
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(theme.background)
                        .cursor(CursorStyle::IBeam)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                let focus =
                                    this.settings_ui.role_desc_input.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                            }),
                        )
                        .child(self.settings_ui.role_desc_input.clone()),
                )
                .child(prompt_box)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .id(("settings-role-save", scope_id))
                                        .h(px(26.0))
                                        .px_2p5()
                                        .rounded(px(6.0))
                                        .bg(theme.accent.alpha(0.18))
                                        .flex()
                                        .items_center()
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(|s| s.bg(theme.accent.alpha(0.28)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_role_draft(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.accent)
                                                .child(if is_creating {
                                                    "Create Role"
                                                } else {
                                                    "Save Role"
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("settings-role-cancel", scope_id))
                                        .h(px(26.0))
                                        .px_2()
                                        .rounded(px(6.0))
                                        .bg(theme.button_bg())
                                        .flex()
                                        .items_center()
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(|s| s.bg(theme.button_hover_bg()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_role_editor(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.gutter_foreground)
                                                .child("Close"),
                                        ),
                                ),
                        )
                        .when(!is_creating, |row| {
                            row.child(
                                div()
                                    .id(("settings-role-delete", scope_id))
                                    .h(px(26.0))
                                    .px_2()
                                    .rounded(px(6.0))
                                    .bg(theme.button_bg())
                                    .flex()
                                    .items_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.diff_deleted_gutter.alpha(0.18)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.delete_selected_role(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.diff_deleted_gutter)
                                            .child("Delete"),
                                    ),
                            )
                        }),
                )
        });

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(role_chips)
            .when_some(editor, gpui::ParentElement::child)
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
                            .text_size(aera_ui::rem_px(11.5))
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
                            .text_size(aera_ui::rem_px(10.5))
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
    div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .flex_shrink_0()
        .child(swatch_dot(candidate.background))
        .child(swatch_dot(candidate.accent))
        .child(swatch_dot(candidate.string))
        .child(swatch_dot(candidate.keyword))
}

fn swatch_dot(color: Rgba) -> impl IntoElement {
    div().size(px(9.0)).rounded(px(999.0)).bg(color)
}

fn render_theme_kind_badge(candidate: &Theme, ui_theme: &Theme) -> impl IntoElement {
    div()
        .px_1p5()
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(ui_theme.button_bg())
        .text_size(aera_ui::rem_px(9.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ui_theme.gutter_foreground)
        .child(if candidate.is_dark { "Dark" } else { "Light" })
}
