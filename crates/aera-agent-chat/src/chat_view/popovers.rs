use gpui::Focusable as _;

use super::{
    AcpCommand, Anchor, AnyElement, BTreeMap, CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, ChatView,
    ConfigMenuOpened, ConfigMenuState, ConfigOptionSelected, Context, CursorStyle, FluentBuilder,
    FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels,
    Point, SEARCH_ICON_SVG, ScrollHandle, StatefulInteractiveElement, Styled, Window, anchored,
    deferred, div, px, svg,
};

pub(crate) fn config_popover_list_max_height(
    viewport_h: f32,
    anchor_y: f32,
    has_submenu_header: bool,
    has_search_bar: bool,
) -> f32 {
    const DEFAULT_MAX_H: f32 = 360.0;
    const MIN_LIST_H: f32 = 80.0;
    const WINDOW_MARGIN: f32 = 8.0;
    const POPOVER_PADDING_Y: f32 = 10.0;
    const SUBMENU_HEADER_H: f32 = 34.0;
    const SEARCH_BAR_H: f32 = 34.0;

    let chrome = POPOVER_PADDING_Y
        + if has_submenu_header {
            SUBMENU_HEADER_H
        } else {
            0.0
        }
        + if has_search_bar { SEARCH_BAR_H } else { 0.0 };
    if !viewport_h.is_finite() || viewport_h <= 0.0 {
        return DEFAULT_MAX_H;
    }
    let max_in_viewport = (viewport_h - 2.0 * WINDOW_MARGIN - chrome).max(MIN_LIST_H);
    let below_anchor = if anchor_y.is_finite() && anchor_y >= WINDOW_MARGIN {
        viewport_h - anchor_y - WINDOW_MARGIN - chrome
    } else {
        max_in_viewport
    };
    let available = if below_anchor >= MIN_LIST_H {
        below_anchor
    } else {
        max_in_viewport
    };
    aera_text::clamp_finite_f32(available, MIN_LIST_H, DEFAULT_MAX_H)
}

pub(crate) fn config_option_matches_query(name: &str, value: &str, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.split_whitespace().all(|token| {
        let lower = token.to_lowercase();
        let chars: Vec<char> = lower.chars().collect();
        aera_text::has_case_insensitive_match(name, &lower, &chars)
            || aera_text::has_case_insensitive_match(value, &lower, &chars)
    })
}

impl ChatView {
    pub fn with_saved_config_options(mut self, saved: BTreeMap<String, String>) -> Self {
        for opt in &mut self.model.config_options {
            if let Some(val) = saved.get(&opt.id)
                && opt.options.iter().any(|choice| choice.value == *val)
            {
                opt.current_value = val.clone();
            }
        }
        self.overlays.saved_config_options = saved;
        self
    }

    fn clear_config_filter(&self, cx: &mut Context<Self>) {
        self.overlays
            .config_menu_filter
            .update(cx, |input, cx| input.set_value("", cx));
    }

    pub fn toggle_config_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        self.overlays.selection_menu = None;
        self.clear_config_filter(cx);
        if self.overlays.config_menu.is_some() {
            self.overlays.config_menu = None;
        } else {
            self.overlays.config_menu = Some(ConfigMenuState {
                anchor,
                active_option_id: None,
                scroll_handle: ScrollHandle::new(),
                search_open: false,
            });
            cx.emit(ConfigMenuOpened);
        }
        cx.notify();
    }

    pub(crate) fn close_config_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.config_menu.take().is_some() {
            self.clear_config_filter(cx);
            cx.notify();
        }
    }

    pub(crate) fn open_config_submenu(&mut self, option_id: String, cx: &mut Context<Self>) {
        let selected_ix = self
            .model
            .config_options
            .iter()
            .find(|opt| opt.id == option_id)
            .and_then(|opt| {
                opt.options
                    .iter()
                    .position(|val| val.value == opt.current_value)
            });
        self.clear_config_filter(cx);
        if let Some(menu) = &mut self.overlays.config_menu {
            menu.active_option_id = Some(option_id);
            menu.search_open = false;
            menu.scroll_handle = ScrollHandle::new();
            if let Some(ix) = selected_ix {
                menu.scroll_handle.scroll_to_item(ix);
            }
            cx.notify();
        }
    }

    pub(crate) fn back_to_config_root(&mut self, cx: &mut Context<Self>) {
        self.clear_config_filter(cx);
        if let Some(menu) = &mut self.overlays.config_menu {
            menu.active_option_id = None;
            menu.search_open = false;
            menu.scroll_handle = ScrollHandle::new();
            cx.notify();
        }
    }

    pub(crate) fn toggle_config_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.overlays.config_menu else {
            return;
        };
        let opening = !menu.search_open;
        menu.search_open = opening;
        if opening {
            let focus = self.overlays.config_menu_filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            menu.scroll_handle.set_offset(Point::new(px(0.), px(0.)));
            self.clear_config_filter(cx);
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_config_search(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = &mut self.overlays.config_menu else {
            return;
        };
        if !menu.search_open {
            return;
        }
        menu.search_open = false;
        menu.scroll_handle.set_offset(Point::new(px(0.), px(0.)));
        self.clear_config_filter(cx);
        if let Some(window) = window {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn select_first_matching_config_option(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = &self.overlays.config_menu else {
            return;
        };
        if !menu.search_open {
            return;
        }
        let Some(active_id) = menu.active_option_id.clone() else {
            return;
        };
        let query = self
            .overlays
            .config_menu_filter
            .read(cx)
            .value()
            .to_string();
        let matched = self
            .model
            .config_options
            .iter()
            .find(|opt| opt.id == active_id)
            .and_then(|opt| {
                opt.options
                    .iter()
                    .find(|val| config_option_matches_query(&val.name, &val.value, &query))
                    .map(|val| val.value.clone())
            });
        if let Some(value) = matched {
            self.select_config_option(&active_id, value, cx);
        }
    }

    pub(super) fn select_config_option(
        &mut self,
        option_id: &str,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.model.set_config_option(option_id, value.clone());
        self.overlays
            .saved_config_options
            .insert(option_id.to_string(), value.clone());
        if let Some(tx) = &self.acp.cmd_tx {
            let _ = tx.try_send(AcpCommand::SetConfigOption {
                config_id: option_id.to_string(),
                value: value.clone(),
            });
        }
        cx.emit(ConfigOptionSelected {
            option_id: option_id.to_string(),
            value,
        });
        self.overlays.config_menu = None;
        self.clear_config_filter(cx);
        cx.notify();
    }

    pub(super) fn render_config_popover(
        &self,
        menu: &ConfigMenuState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let fg = t.fg;
        let scrollbar_color = t.scrollbar;
        let anchor = menu.anchor;
        let viewport_h = f32::from(window.viewport_size().height);
        let active_opt = menu.active_option_id.as_deref().and_then(|active_id| {
            self.model
                .config_options
                .iter()
                .find(|opt| opt.id == active_id)
        });
        let can_search = active_opt.is_some_and(|opt| opt.options.len() > 1);
        let search_open = can_search && menu.search_open;
        let list_max_h = config_popover_list_max_height(
            viewport_h,
            f32::from(anchor.y),
            active_opt.is_some(),
            search_open,
        );
        let content = if let Some(opt) = active_opt {
            let opt_id = opt.id.clone();
            let opt_name = opt.name.clone();
            let current_val = opt.current_value.clone();
            let query = if search_open {
                self.overlays
                    .config_menu_filter
                    .read(cx)
                    .value()
                    .to_string()
            } else {
                String::new()
            };
            let items: Vec<_> = opt
                .options
                .iter()
                .enumerate()
                .filter(|(_, val)| config_option_matches_query(&val.name, &val.value, &query))
                .map(|(ix, val)| {
                    let is_selected = val.value == current_val;
                    let val_str = val.value.clone();
                    let label = val.name.clone();
                    let opt_id_click = opt_id.clone();

                    div()
                        .id(("cfg-val", ix))
                        .debug_selector(move || format!("cfg-val-{ix}"))
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(aera_ui::rem_px(12.))
                        .text_color(if is_selected { t.fg } else { t.text })
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            div()
                                .w(px(14.))
                                .text_size(aera_ui::rem_px(11.5))
                                .text_color(t.success)
                                .child(if is_selected { "✓" } else { "" }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_config_option(&opt_id_click, val_str.clone(), cx);
                        }))
                })
                .collect();

            let filter_input = self.overlays.config_menu_filter.clone();
            let items_body: AnyElement = if items.is_empty() {
                div()
                    .id("config-menu-empty")
                    .debug_selector(|| "config-menu-empty".to_string())
                    .w_full()
                    .py(px(12.))
                    .px(px(8.))
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(t.dim)
                    .text_center()
                    .child("No matching options")
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("config-menu-submenu-scroll")
                            .debug_selector(|| "config-menu-submenu-scroll".to_string())
                            .w_full()
                            .max_h(px(list_max_h))
                            .overflow_y_scroll()
                            .track_scroll(&menu.scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(items),
                    )
                    .child(
                        aera_ui::OverlayScrollbar::scroll(
                            "config-menu-submenu-scrollbar",
                            menu.scroll_handle.clone(),
                            scrollbar_color,
                        )
                        .thumb_width(3.5)
                        .inset_right(4.5)
                        .inset_vertical(4.0)
                        .min_thumb(24.0),
                    )
                    .into_any_element()
            };

            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .id("cfg-back-btn")
                                .flex_1()
                                .min_w_0()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(aera_ui::rem_px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.muted)
                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                                .cursor(CursorStyle::PointingHand)
                                .child(
                                    svg()
                                        .data(CHEVRON_LEFT_SVG)
                                        .size(aera_ui::icon_px(12.))
                                        .flex_shrink_0()
                                        .text_color(t.muted),
                                )
                                .child(div().flex_1().min_w_0().truncate().child(opt_name))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.back_to_config_root(cx);
                                })),
                        )
                        .when(can_search, |row| {
                            row.child(
                                div()
                                    .id("cfg-search-toggle")
                                    .debug_selector(|| "cfg-search-toggle".to_string())
                                    .w(px(22.))
                                    .h(px(22.))
                                    .flex_shrink_0()
                                    .rounded(px(5.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor(CursorStyle::PointingHand)
                                    .when(search_open, |d| d.bg(hover_bg))
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_config_search(window, cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(SEARCH_ICON_SVG)
                                            .size(aera_ui::icon_px(11.5))
                                            .flex_shrink_0()
                                            .text_color(if search_open {
                                                t.accent
                                            } else {
                                                t.muted
                                            }),
                                    ),
                            )
                        }),
                )
                .child(div().h(px(1.)).w_full().my(px(2.)).bg(t.border))
                .when(search_open, |d| {
                    d.child(
                        div()
                            .id("cfg-search-input-box")
                            .debug_selector(|| "cfg-search-input-box".to_string())
                            .w_full()
                            .h(px(28.))
                            .mb(px(2.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                let ks = &ev.keystroke;
                                let no_mods = !ks.modifiers.platform
                                    && !ks.modifiers.control
                                    && !ks.modifiers.alt
                                    && !ks.modifiers.shift;
                                if no_mods && ks.key == "escape" {
                                    this.close_config_search(Some(window), cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(
                                svg()
                                    .data(SEARCH_ICON_SVG)
                                    .size(aera_ui::icon_px(11.))
                                    .flex_shrink_0()
                                    .text_color(t.muted),
                            )
                            .child(div().flex_1().min_w_0().child(filter_input)),
                    )
                })
                .child(items_body)
        } else {
            let rows: Vec<_> = self
                .model
                .config_options
                .iter()
                .enumerate()
                .map(|(ix, opt)| {
                    let opt_id = opt.id.clone();
                    let row_text = format!("{} — {}", opt.name, opt.current_label());

                    div()
                        .id(("cfg-opt", ix))
                        .w_full()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .text_size(aera_ui::rem_px(12.5))
                        .text_color(t.fg)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .child(div().flex_1().min_w_0().truncate().child(row_text))
                        .child(
                            svg()
                                .data(CHEVRON_RIGHT_SVG)
                                .size(aera_ui::icon_px(12.))
                                .flex_shrink_0()
                                .text_color(t.muted),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_config_submenu(opt_id.clone(), cx);
                        }))
                })
                .collect();

            div()
                .relative()
                .w_full()
                .child(
                    div()
                        .id("config-menu-root-scroll")
                        .debug_selector(|| "config-menu-root-scroll".to_string())
                        .w_full()
                        .max_h(px(list_max_h))
                        .overflow_y_scroll()
                        .track_scroll(&menu.scroll_handle)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(rows),
                )
                .child(
                    aera_ui::OverlayScrollbar::scroll(
                        "config-menu-root-scrollbar",
                        menu.scroll_handle.clone(),
                        scrollbar_color,
                    )
                    .thumb_width(3.5)
                    .inset_right(4.5)
                    .inset_vertical(4.0)
                    .min_thumb(24.0),
                )
        };

        div()
            .id("config-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_config_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_config_menu(cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("config-menu-popover")
                            .debug_selector(|| "config-menu-popover".to_string())
                            .w(px(264.))
                            .p(px(5.))
                            .rounded(px(10.))
                            .bg(t.surface_elevated)
                            .border_1()
                            .border_color(t.border_strong)
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(content),
                    ),
            ))
            .into_any_element()
    }
}
