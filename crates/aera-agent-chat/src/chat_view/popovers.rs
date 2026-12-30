use gpui::{App, Bounds, Focusable as _, SharedString};

use super::{
    AcpCommand, Anchor, AnyElement, BTreeMap, CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, ChatView,
    ClearSelection, ConfigMenuOpened, ConfigMenuState, ConfigOptionSelected, Context, CursorStyle,
    Find, FluentBuilder, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MoveDown, MoveLeft, MoveRight, MoveUp, OpenConfigMenu, ParentElement, Pixels, Point,
    QuoteSelection, SEARCH_ICON_SVG, ScrollHandle, StatefulInteractiveElement, Styled, Window,
    anchored, deferred, div, px, svg,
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

    pub(super) fn clear_config_filter(&self, cx: &mut Context<Self>) {
        self.overlays
            .config_menu_filter
            .update(cx, |input, cx| input.set_value("", cx));
    }

    pub fn toggle_config_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        self.toggle_config_menu_with_trigger(anchor, None, cx);
    }

    pub fn toggle_config_menu_with_trigger(
        &mut self,
        anchor: Point<Pixels>,
        trigger_bounds: Option<Bounds<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        self.overlays.selection_menu = None;
        self.overlays.checkpoint_menu = None;
        self.overlays.link_menu = None;
        self.clear_config_filter(cx);
        if self.overlays.config_menu.is_some() {
            self.overlays.config_menu = None;
        } else {
            self.clear_hover_state();
            self.overlays.config_menu = Some(ConfigMenuState {
                anchor,
                trigger_bounds,
                active_option_id: None,
                scroll_handle: ScrollHandle::new(),
                search_open: false,
                selected_idx: 0,
                previous_focus: None,
            });
            self.scroll.pending_focus_handle = Some(self.overlays.config_menu_focus.clone());
            cx.emit(ConfigMenuOpened);
        }
        cx.notify();
    }

    pub(crate) fn open_config_menu_action(
        &mut self,
        _: &OpenConfigMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlays.image_viewer.is_some() {
            return;
        }
        if self.overlays.config_menu.is_some() {
            self.close_config_menu_with_focus(window, cx);
            return;
        }
        if self.model.config_options.is_empty() {
            return;
        }
        let replaced_prev_focus = self
            .overlays
            .checkpoint_menu
            .take()
            .and_then(|m| m.previous_focus)
            .or_else(|| self.avatars.popover.take().and_then(|p| p.previous_focus));
        let prev_focus = replaced_prev_focus.or_else(|| window.focused(cx));
        let vp = self.list_state.viewport_bounds();
        let anchor = if vp.size.width > px(1.) && vp.size.height > px(1.) {
            Point::new(vp.left() + px(16.), vp.top() + px(12.))
        } else {
            Point::new(px(16.), px(12.))
        };
        self.overlays.selection_menu = None;
        self.clear_hover_state();
        self.clear_config_filter(cx);
        self.overlays.config_menu = Some(ConfigMenuState {
            anchor,
            trigger_bounds: None,
            active_option_id: None,
            scroll_handle: ScrollHandle::new(),
            search_open: false,
            selected_idx: 0,
            previous_focus: prev_focus,
        });
        let focus = self.overlays.config_menu_focus.clone();
        window.focus(&focus, cx);
        cx.emit(ConfigMenuOpened);
        cx.notify();
    }

    pub(crate) fn dismiss_config_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.config_menu.take().is_some() {
            self.clear_config_filter(cx);
            if self.scroll.pending_focus_handle.as_ref() == Some(&self.overlays.config_menu_focus) {
                self.scroll.pending_focus_handle = None;
            }
            cx.notify();
        }
    }

    pub(crate) fn close_config_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.overlays.config_menu.take() {
            self.clear_config_filter(cx);
            if let Some(prev) = menu.previous_focus {
                self.scroll.pending_focus_handle = Some(prev);
            }
            cx.notify();
        }
    }

    pub(crate) fn close_config_menu_with_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = self.overlays.config_menu.take() {
            self.clear_config_filter(cx);
            let target = menu
                .previous_focus
                .unwrap_or_else(|| self.focus_handle.clone());
            window.focus(&target, cx);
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
            menu.selected_idx = selected_ix.unwrap_or(0);
            menu.scroll_handle = ScrollHandle::new();
            if let Some(ix) = selected_ix {
                menu.scroll_handle.scroll_to_item(ix);
            }
            cx.notify();
        }
    }

    pub(crate) fn back_to_config_root(&mut self, cx: &mut Context<Self>) {
        let prev_root_ix = self
            .overlays
            .config_menu
            .as_ref()
            .and_then(|menu| menu.active_option_id.as_deref())
            .and_then(|active_id| {
                self.model
                    .config_options
                    .iter()
                    .position(|opt| opt.id == active_id)
            })
            .unwrap_or(0);
        self.clear_config_filter(cx);
        if let Some(menu) = &mut self.overlays.config_menu {
            menu.active_option_id = None;
            menu.search_open = false;
            menu.selected_idx = prev_root_ix;
            menu.scroll_handle = ScrollHandle::new();
            menu.scroll_handle.scroll_to_item(prev_root_ix);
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
            menu.selected_idx = 0;
            let focus = self.overlays.config_menu_filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            menu.scroll_handle.set_offset(Point::new(px(0.), px(0.)));
            self.clear_config_filter(cx);
            let focus = self.overlays.config_menu_focus.clone();
            window.focus(&focus, cx);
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
            let focus = self.overlays.config_menu_focus.clone();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn config_menu_visible_item_count(&self, cx: &App) -> usize {
        let Some(menu) = &self.overlays.config_menu else {
            return 0;
        };
        if let Some(active_id) = menu.active_option_id.as_deref() {
            let Some(opt) = self
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == active_id)
            else {
                return 0;
            };
            if menu.search_open {
                let query = self.overlays.config_menu_filter.read(cx).value();
                opt.options
                    .iter()
                    .filter(|val| config_option_matches_query(&val.name, &val.value, query))
                    .count()
            } else {
                opt.options.len()
            }
        } else {
            self.model.config_options.len()
        }
    }

    pub(crate) fn step_config_menu_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.config_menu_visible_item_count(cx);
        if count == 0 {
            return;
        }
        let Some(menu) = &mut self.overlays.config_menu else {
            return;
        };
        let cur = menu.selected_idx.min(count - 1);
        let next = if delta >= 0 {
            (cur + delta.unsigned_abs()) % count
        } else {
            (cur + count - (delta.unsigned_abs() % count)) % count
        };
        menu.selected_idx = next;
        menu.scroll_handle.scroll_to_item(next);
        cx.notify();
    }

    pub(crate) fn confirm_config_menu_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.overlays.config_menu.as_ref() else {
            return;
        };
        let selected_idx = menu.selected_idx;
        if let Some(active_id) = menu.active_option_id.clone() {
            let query = if menu.search_open {
                self.overlays
                    .config_menu_filter
                    .read(cx)
                    .value()
                    .to_string()
            } else {
                String::new()
            };
            let matched = self
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == active_id)
                .and_then(|opt| {
                    let filtered: Vec<&str> = opt
                        .options
                        .iter()
                        .filter(|val| config_option_matches_query(&val.name, &val.value, &query))
                        .map(|val| val.value.as_str())
                        .collect();
                    filtered
                        .get(selected_idx.min(filtered.len().saturating_sub(1)))
                        .map(|s| (*s).to_string())
                });
            if let Some(value) = matched {
                self.select_config_option_with_focus(&active_id, value, Some(window), cx);
            }
        } else if let Some(opt_id) = self
            .model
            .config_options
            .get(selected_idx.min(self.model.config_options.len().saturating_sub(1)))
            .map(|opt| opt.id.clone())
        {
            self.open_config_submenu(opt_id, cx);
        }
    }

    pub(crate) fn select_highlighted_config_option(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = &self.overlays.config_menu else {
            return;
        };
        if !menu.search_open {
            return;
        }
        let Some(active_id) = menu.active_option_id.clone() else {
            return;
        };
        let selected_idx = menu.selected_idx;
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
                let filtered: Vec<&str> = opt
                    .options
                    .iter()
                    .filter(|val| config_option_matches_query(&val.name, &val.value, &query))
                    .map(|val| val.value.as_str())
                    .collect();
                filtered
                    .get(selected_idx.min(filtered.len().saturating_sub(1)))
                    .map(|s| (*s).to_string())
            });
        if let Some(value) = matched {
            self.select_config_option_with_focus(&active_id, value, None, cx);
        }
    }

    fn select_config_option_with_focus(
        &mut self,
        option_id: &str,
        value: String,
        window: Option<&mut Window>,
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
        let prev_focus = self
            .overlays
            .config_menu
            .take()
            .and_then(|menu| menu.previous_focus);
        self.clear_config_filter(cx);
        if let Some(window) = window {
            let target = prev_focus.unwrap_or_else(|| self.focus_handle.clone());
            window.focus(&target, cx);
        } else {
            self.scroll.pending_focus_handle =
                Some(prev_focus.unwrap_or_else(|| self.focus_handle.clone()));
        }
        cx.notify();
    }

    fn active_config_option_searchable(&self) -> bool {
        self.overlays
            .config_menu
            .as_ref()
            .and_then(|m| m.active_option_id.as_deref())
            .and_then(|id| self.model.config_options.iter().find(|o| o.id == id))
            .is_some_and(|opt| opt.options.len() > 1)
    }

    fn handle_config_popover_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &ev.keystroke;
        if ks.modifiers.platform || ks.modifiers.control || ks.modifiers.alt || ks.modifiers.shift {
            return;
        }
        let Some(menu) = self.overlays.config_menu.as_ref() else {
            return;
        };
        if menu.search_open {
            return;
        }
        let in_submenu = menu.active_option_id.is_some();
        match ks.key.as_str() {
            "backspace" if in_submenu => {
                self.back_to_config_root(cx);
                cx.stop_propagation();
            }
            "space" => {
                self.confirm_config_menu_selection(window, cx);
                cx.stop_propagation();
            }
            "/" if self.active_config_option_searchable() => {
                self.toggle_config_search(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn render_config_submenu_content(
        &self,
        menu: &ConfigMenuState,
        opt: &crate::model::SessionConfigOption,
        can_search: bool,
        search_open: bool,
        list_max_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let fg = t.fg;
        let scrollbar_color = t.scrollbar;
        let opt_id = SharedString::from(opt.id.clone());
        let opt_name = SharedString::from(opt.name.clone());
        let query = if search_open {
            self.overlays
                .config_menu_filter
                .read(cx)
                .value()
                .to_string()
        } else {
            String::new()
        };
        let filtered_count = opt
            .options
            .iter()
            .filter(|val| config_option_matches_query(&val.name, &val.value, &query))
            .count();
        let highlighted_ix =
            (filtered_count > 0).then(|| menu.selected_idx.min(filtered_count - 1));

        let filter_input = self.overlays.config_menu_filter.clone();
        let items_body: AnyElement = if filtered_count == 0 {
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
                        .children(
                            opt.options
                                .iter()
                                .enumerate()
                                .filter(|(_, val)| {
                                    config_option_matches_query(&val.name, &val.value, &query)
                                })
                                .enumerate()
                                .map(|(vis_ix, (ix, val))| {
                                    let is_selected = val.value == opt.current_value;
                                    let is_highlighted = highlighted_ix == Some(vis_ix);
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
                                        .when(is_highlighted, |d| d.bg(hover_bg))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .text_size(aera_ui::rem_px(12.))
                                        .text_color(if is_selected || is_highlighted {
                                            t.fg
                                        } else {
                                            t.text
                                        })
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
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.select_config_option_with_focus(
                                                &opt_id_click,
                                                val_str.clone(),
                                                Some(window),
                                                cx,
                                            );
                                        }))
                                }),
                        ),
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
                                        .text_color(if search_open { t.accent } else { t.muted }),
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
                        .capture_action(cx.listener(|this, _: &aera_ui::text_input::Up, _, cx| {
                            this.step_config_menu_selection(-1, cx);
                            cx.stop_propagation();
                        }))
                        .capture_action(cx.listener(
                            |this, _: &aera_ui::text_input::Down, _, cx| {
                                this.step_config_menu_selection(1, cx);
                                cx.stop_propagation();
                            },
                        ))
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            let ks = &ev.keystroke;
                            let no_mods = !ks.modifiers.platform
                                && !ks.modifiers.control
                                && !ks.modifiers.alt
                                && !ks.modifiers.shift;
                            if !no_mods {
                                return;
                            }
                            match ks.key.as_str() {
                                "escape" => {
                                    this.close_config_search(Some(window), cx);
                                    cx.stop_propagation();
                                }
                                "up" => {
                                    this.step_config_menu_selection(-1, cx);
                                    cx.stop_propagation();
                                }
                                "down" => {
                                    this.step_config_menu_selection(1, cx);
                                    cx.stop_propagation();
                                }
                                _ => {}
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
            .into_any_element()
    }

    fn render_config_root_content(
        &self,
        menu: &ConfigMenuState,
        list_max_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let scrollbar_color = t.scrollbar;
        let root_highlighted = (!self.model.config_options.is_empty())
            .then(|| menu.selected_idx.min(self.model.config_options.len() - 1));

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
                    .children(
                        self.model
                            .config_options
                            .iter()
                            .enumerate()
                            .map(|(ix, opt)| {
                                let opt_id = opt.id.clone();
                                let row_text = format!("{} — {}", opt.name, opt.current_label());
                                let is_highlighted = root_highlighted == Some(ix);

                                div()
                                    .id(("cfg-opt", ix))
                                    .debug_selector(move || format!("cfg-opt-{ix}"))
                                    .w_full()
                                    .px(px(10.))
                                    .py(px(7.))
                                    .rounded(px(6.))
                                    .when(is_highlighted, |d| d.bg(hover_bg))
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
                            }),
                    ),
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
            .into_any_element()
    }

    pub(super) fn render_config_popover(
        &self,
        menu: &ConfigMenuState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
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
        let content = match active_opt {
            Some(opt) => self.render_config_submenu_content(
                menu,
                opt,
                can_search,
                search_open,
                list_max_h,
                cx,
            ),
            None => self.render_config_root_content(menu, list_max_h, cx),
        };

        div()
            .id("config-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_config_menu_with_focus(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_config_menu_with_focus(window, cx);
                }),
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
                            .track_focus(&self.overlays.config_menu_focus)
                            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                                this.step_config_menu_selection(-1, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                this.step_config_menu_selection(1, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                                if this
                                    .overlays
                                    .config_menu
                                    .as_ref()
                                    .is_some_and(|m| m.active_option_id.is_some() && !m.search_open)
                                {
                                    this.back_to_config_root(cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &MoveRight, window, cx| {
                                if this
                                    .overlays
                                    .config_menu
                                    .as_ref()
                                    .is_some_and(|m| m.active_option_id.is_none())
                                {
                                    this.confirm_config_menu_selection(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_action(cx.listener(|this, _: &QuoteSelection, window, cx| {
                                this.confirm_config_menu_selection(window, cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                                if this
                                    .overlays
                                    .config_menu
                                    .as_ref()
                                    .is_some_and(|m| m.search_open)
                                {
                                    this.close_config_search(Some(window), cx);
                                } else {
                                    this.close_config_menu_with_focus(window, cx);
                                }
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &Find, window, cx| {
                                if this.active_config_option_searchable() {
                                    this.toggle_config_search(window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .capture_key_down(cx.listener(Self::handle_config_popover_key_down))
                            .w(px(264.))
                            .p(px(5.))
                            .rounded(px(10.))
                            .bg(t.surface_elevated)
                            .border_1()
                            .border_color(t.border_strong)
                            .shadow_md()
                            .occlude()
                            .on_mouse_down_out(cx.listener(
                                |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    if this
                                        .overlays
                                        .config_menu
                                        .as_ref()
                                        .and_then(|m| m.trigger_bounds)
                                        .is_some_and(|b| b.contains(&ev.position))
                                    {
                                        return;
                                    }
                                    let vp = this.list_state.viewport_bounds();
                                    if f32::from(vp.size.width) > 1.0
                                        && f32::from(vp.size.height) > 1.0
                                        && vp.contains(&ev.position)
                                    {
                                        return;
                                    }
                                    this.dismiss_config_menu(cx);
                                },
                            ))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(content),
                    ),
            ))
            .into_any_element()
    }
}
