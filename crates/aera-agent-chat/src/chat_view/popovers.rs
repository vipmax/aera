use super::{
    AcpCommand, Anchor, AnyElement, BTreeMap, CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, ChatView,
    ConfigMenuOpened, ConfigMenuState, ConfigOptionSelected, Context, CursorStyle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, anchored, deferred, div, px, svg,
};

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

    pub fn toggle_config_menu(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        self.overlays.selection_menu = None;
        if self.overlays.config_menu.is_some() {
            self.overlays.config_menu = None;
        } else {
            self.overlays.config_menu = Some(ConfigMenuState {
                anchor,
                active_option_id: None,
            });
            cx.emit(ConfigMenuOpened);
        }
        cx.notify();
    }

    pub(crate) fn close_config_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.config_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn open_config_submenu(&mut self, option_id: String, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.overlays.config_menu {
            menu.active_option_id = Some(option_id);
            cx.notify();
        }
    }

    pub(super) fn back_to_config_root(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.overlays.config_menu {
            menu.active_option_id = None;
            cx.notify();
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
        cx.notify();
    }

    pub(super) fn render_config_popover(
        &self,
        menu: &ConfigMenuState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let fg = t.fg;
        let anchor = menu.anchor;
        let content = if let Some(active_id) = &menu.active_option_id
            && let Some(opt) = self
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == *active_id)
        {
            let opt_id = opt.id.clone();
            let opt_name = opt.name.clone();
            let current_val = opt.current_value.clone();
            let items: Vec<_> = opt
                .options
                .iter()
                .enumerate()
                .map(|(ix, val)| {
                    let is_selected = val.value == current_val;
                    let val_str = val.value.clone();
                    let label = val.name.clone();
                    let opt_id_click = opt_id.clone();

                    div()
                        .id(("cfg-val", ix))
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .text_color(if is_selected { t.fg } else { t.text })
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            div()
                                .w(px(14.))
                                .text_size(px(11.5))
                                .text_color(t.success)
                                .child(if is_selected { "✓" } else { "" }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_config_option(&opt_id_click, val_str.clone(), cx);
                        }))
                })
                .collect();

            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .id("cfg-back-btn")
                        .w_full()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.muted)
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                        .cursor(CursorStyle::PointingHand)
                        .child(
                            svg()
                                .data(CHEVRON_LEFT_SVG)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(t.muted),
                        )
                        .child(opt_name)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.back_to_config_root(cx);
                        })),
                )
                .child(div().h(px(1.)).w_full().my(px(2.)).bg(t.border))
                .children(items)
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
                        .text_size(px(12.5))
                        .text_color(t.fg)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor(CursorStyle::PointingHand)
                        .child(div().flex_1().min_w_0().truncate().child(row_text))
                        .child(
                            svg()
                                .data(CHEVRON_RIGHT_SVG)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(t.muted),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_config_submenu(opt_id.clone(), cx);
                        }))
                })
                .collect();

            div().flex().flex_col().gap(px(2.)).children(rows)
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
