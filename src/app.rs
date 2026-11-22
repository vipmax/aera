use gpui::{
    App, Context, CursorStyle, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding,
    Menu, MenuItem, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, actions, div, px,
};

use crate::empty_panel::PanelContent;
use crate::icons::{Icon, render_icon};
use crate::panel::{
    DEFAULT_SIDE_WIDTH, MIN_CENTER_WIDTH, MIN_SIDE_WIDTH, PanelCallbacks, PanelId, PanelLayout,
    PanelState, render_action_chip, render_panel,
};
use crate::theme::{ALL_THEMES, Theme, default_theme_index};

actions!(
    aera,
    [
        Quit,
        ToggleLeftPanel,
        ToggleCenterPanel,
        ToggleRightPanel,
        ResetPanels
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-1", ToggleLeftPanel, Some("AeraApp")),
        KeyBinding::new("cmd-2", ToggleCenterPanel, Some("AeraApp")),
        KeyBinding::new("cmd-3", ToggleRightPanel, Some("AeraApp")),
        KeyBinding::new("cmd-0", ResetPanels, Some("AeraApp")),
    ]);
}

pub fn set_menus(cx: &mut App) {
    cx.set_menus(vec![Menu {
        name: "aera".into(),
        items: vec![
            MenuItem::action("Toggle Left Panel", ToggleLeftPanel),
            MenuItem::action("Toggle Center Panel", ToggleCenterPanel),
            MenuItem::action("Toggle Right Panel", ToggleRightPanel),
            MenuItem::action("Show All Panels", ResetPanels),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ],
        disabled: false,
    }]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragTarget {
    LeftDivider,
    RightDivider,
}

struct DragState {
    target: DragTarget,
    start_x: f32,
    start_width: f32,
}

pub struct AeraApp {
    focus_handle: FocusHandle,
    left: PanelState,
    center: PanelState,
    right: PanelState,
    drag: Option<DragState>,
    viewport_width: f32,
    theme_index: usize,
}

impl AeraApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            left: PanelState::new(),
            center: PanelState::new(),
            right: PanelState::new(),
            drag: None,
            viewport_width: 1160.0,
            theme_index: default_theme_index(),
        }
    }

    fn theme(&self) -> &'static Theme {
        &ALL_THEMES[self.theme_index]
    }

    fn panel_mut(&mut self, id: PanelId) -> &mut PanelState {
        match id {
            PanelId::Left => &mut self.left,
            PanelId::Center => &mut self.center,
            PanelId::Right => &mut self.right,
        }
    }

    fn toggle_panel(&mut self, id: PanelId, cx: &mut Context<Self>) {
        let panel = self.panel_mut(id);
        panel.visible = !panel.visible;
        if id == PanelId::Center && self.center.visible {
            self.clamp_side_widths();
        }
        cx.notify();
    }

    fn select_panel_content(
        &mut self,
        id: PanelId,
        content: PanelContent,
        cx: &mut Context<Self>,
    ) {
        self.panel_mut(id).content = Some(content);
        cx.notify();
    }

    fn clear_panel_content(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.panel_mut(id).content = None;
        cx.notify();
    }

    fn occupant_of(&self, content: PanelContent) -> Option<PanelId> {
        if self.left.visible && self.left.content == Some(content) {
            Some(PanelId::Left)
        } else if self.center.visible && self.center.content == Some(content) {
            Some(PanelId::Center)
        } else if self.right.visible && self.right.content == Some(content) {
            Some(PanelId::Right)
        } else {
            None
        }
    }

    fn show_all_panels(&mut self, cx: &mut Context<Self>) {
        self.left.visible = true;
        self.center.visible = true;
        self.right.visible = true;
        self.left.width = DEFAULT_SIDE_WIDTH;
        self.right.width = DEFAULT_SIDE_WIDTH;
        cx.notify();
    }

    fn max_side_width_for(&self, id: PanelId) -> f32 {
        let divider_count = self.visible_count().saturating_sub(1) as f32;
        let dividers_w = divider_count * 5.0;
        let center_reserve = if self.center.visible {
            MIN_CENTER_WIDTH
        } else {
            0.0
        };
        let other_side_reserve = match id {
            PanelId::Left if self.right.visible => {
                if self.center.visible {
                    self.right.width
                } else {
                    MIN_SIDE_WIDTH
                }
            }
            PanelId::Right if self.left.visible => {
                if self.center.visible {
                    self.left.width
                } else {
                    MIN_SIDE_WIDTH
                }
            }
            _ => 0.0,
        };
        (self.viewport_width - dividers_w - center_reserve - other_side_reserve)
            .max(MIN_SIDE_WIDTH)
    }

    fn clamp_side_widths(&mut self) {
        let divider_count = self.visible_count().saturating_sub(1) as f32;
        let dividers_w = divider_count * 5.0;

        if !self.center.visible {
            if self.left.visible && self.right.visible {
                let max_right =
                    (self.viewport_width - dividers_w - MIN_SIDE_WIDTH).max(MIN_SIDE_WIDTH);
                self.right.width = self.right.width.clamp(MIN_SIDE_WIDTH, max_right);
            }
            return;
        }

        let max_combined = (self.viewport_width - dividers_w - MIN_CENTER_WIDTH).max(0.0);
        let left_w = if self.left.visible { self.left.width } else { 0.0 };
        let right_w = if self.right.visible { self.right.width } else { 0.0 };
        let excess = left_w + right_w - max_combined;
        if excess <= 0.0 {
            return;
        }
        let mut remaining = excess;
        if self.right.visible {
            let reducible = (self.right.width - MIN_SIDE_WIDTH).max(0.0);
            let cut = remaining.min(reducible);
            self.right.width -= cut;
            remaining -= cut;
        }
        if remaining > 0.0 && self.left.visible {
            let reducible = (self.left.width - MIN_SIDE_WIDTH).max(0.0);
            let cut = remaining.min(reducible);
            self.left.width -= cut;
        }
    }

    fn select_item(&mut self, id: PanelId, ix: usize, cx: &mut Context<Self>) {
        self.panel_mut(id).selected_index = Some(ix);
        cx.notify();
    }

    fn visible_count(&self) -> usize {
        [self.left.visible, self.center.visible, self.right.visible]
            .into_iter()
            .filter(|v| *v)
            .count()
    }

    fn start_drag(&mut self, target: DragTarget, x: f32, cx: &mut Context<Self>) {
        let start_width = match target {
            DragTarget::LeftDivider => self.left.width,
            DragTarget::RightDivider => self.right.width,
        };
        self.drag = Some(DragState {
            target,
            start_x: x,
            start_width,
        });
        cx.notify();
    }

    fn update_drag(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else {
            return;
        };
        let target = drag.target;
        let delta = x - drag.start_x;
        let start_width = drag.start_width;
        match target {
            DragTarget::LeftDivider => {
                let max_w = self.max_side_width_for(PanelId::Left);
                self.left.width = (start_width + delta).clamp(MIN_SIDE_WIDTH, max_w);
            }
            DragTarget::RightDivider => {
                let max_w = self.max_side_width_for(PanelId::Right);
                self.right.width = (start_width - delta).clamp(MIN_SIDE_WIDTH, max_w);
            }
        }
        cx.notify();
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    fn render_panel_icon_button(
        &self,
        panel_id: PanelId,
        active: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity().clone();
        let hover_bg = theme.button_hover_bg();
        let color = if active {
            theme.foreground.alpha(0.85)
        } else {
            theme.gutter_foreground.alpha(0.45)
        };
        let icon = match (panel_id, active) {
            (PanelId::Left, true) => Icon::PanelLeftOpen,
            (PanelId::Left, false) => Icon::PanelLeftClosed,
            (PanelId::Center, true) => Icon::PanelCenterOpen,
            (PanelId::Center, false) => Icon::PanelCenterClosed,
            (PanelId::Right, true) => Icon::PanelRightOpen,
            (PanelId::Right, false) => Icon::PanelRightClosed,
        };

        div()
            .id(("toolbar-panel-btn", panel_id as usize))
            .w(px(28.))
            .h(px(26.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .child(render_icon(icon, 18.0, color))
            .on_click(move |_, _, cx| {
                entity.update(cx, |this, cx| this.toggle_panel(panel_id, cx));
            })
    }

    fn render_toolbar(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(44.))
            .w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .pl(px(80.))
            .pr_3()
            .bg(theme.toolbar_bg())
            .border_b_1()
            .border_color(theme.header_border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(self.render_panel_icon_button(PanelId::Left, self.left.visible, theme, cx))
                    .child(self.render_panel_icon_button(
                        PanelId::Center,
                        self.center.visible,
                        theme,
                        cx,
                    ))
                    .child(self.render_panel_icon_button(
                        PanelId::Right,
                        self.right.visible,
                        theme,
                        cx,
                    )),
            )
    }

    fn render_divider(
        &self,
        target: DragTarget,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity().clone();
        let active = self.drag.as_ref().is_some_and(|d| d.target == target);
        let (id, group_name) = match target {
            DragTarget::LeftDivider => ("divider-left", "divider-left-group"),
            DragTarget::RightDivider => ("divider-right", "divider-right-group"),
        };
        let accent = theme.accent;
        let line_color = if active { accent } else { theme.header_border };
        let line_width = if active { px(2.) } else { px(1.) };

        div()
            .id(id)
            .group(group_name)
            .w(px(5.))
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
                    .group_hover(group_name, move |style| style.w(px(2.)).bg(accent)),
            )
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                let x = f32::from(event.position.x);
                entity.update(cx, |this, cx| this.start_drag(target, x, cx));
            })
    }

    fn render_empty_state(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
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
            .child(render_action_chip(
                "empty-show-all",
                "Show All Panels",
                theme,
                |this, _, cx| this.show_all_panels(cx),
                cx,
            ))
    }
}

impl Focusable for AeraApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AeraApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w = f32::from(window.viewport_size().width).max(1.0);
        self.viewport_width = viewport_w;
        self.clamp_side_widths();

        let theme = *self.theme();
        let show_left = self.left.visible;
        let show_center = self.center.visible;
        let show_right = self.right.visible;

        let divider_count = [show_left, show_center, show_right]
            .into_iter()
            .filter(|v| *v)
            .count()
            .saturating_sub(1) as f32;
        let dividers_w = divider_count * 5.0;

        let left_fill = show_left && !show_center;
        let right_fill = show_right && !show_left && !show_center;

        let right_avail = if !show_right {
            0.0
        } else if right_fill {
            (viewport_w - dividers_w).max(0.0)
        } else {
            self.right.width
        };

        let left_avail = if !show_left {
            0.0
        } else if left_fill {
            (viewport_w - right_avail - dividers_w).max(0.0)
        } else {
            self.left.width
        };

        let center_avail = if show_center {
            (viewport_w - left_avail - right_avail - dividers_w).max(0.0)
        } else {
            0.0
        };

        let callbacks = PanelCallbacks {
            on_select_content: Self::select_panel_content,
            on_clear_content: Self::clear_panel_content,
            on_select_item: Self::select_item,
        };
        let left_occ = |c| self.occupant_of(c);
        let center_occ = |c| self.occupant_of(c);
        let right_occ = |c| self.occupant_of(c);

        let body = if !show_left && !show_center && !show_right {
            self.render_empty_state(&theme, cx).into_any_element()
        } else {
            let mut row = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_row()
                .overflow_hidden();

            if show_left {
                row = row.child(render_panel(
                    PanelId::Left,
                    &self.left,
                    PanelLayout {
                        fill_remaining: left_fill,
                        available_width: left_avail,
                    },
                    &theme,
                    left_occ,
                    callbacks,
                    cx,
                ));
                if show_center || show_right {
                    let divider_target = if show_center {
                        DragTarget::LeftDivider
                    } else {
                        DragTarget::RightDivider
                    };
                    row = row.child(self.render_divider(divider_target, &theme, cx));
                }
            }

            if show_center {
                row = row.child(render_panel(
                    PanelId::Center,
                    &self.center,
                    PanelLayout {
                        fill_remaining: true,
                        available_width: center_avail,
                    },
                    &theme,
                    center_occ,
                    callbacks,
                    cx,
                ));
                if show_right {
                    row = row.child(self.render_divider(DragTarget::RightDivider, &theme, cx));
                }
            }

            if show_right {
                row = row.child(render_panel(
                    PanelId::Right,
                    &self.right,
                    PanelLayout {
                        fill_remaining: right_fill,
                        available_width: right_avail,
                    },
                    &theme,
                    right_occ,
                    callbacks,
                    cx,
                ));
            }

            row.into_any_element()
        };

        let entity_move = cx.entity().clone();
        let entity_up = cx.entity().clone();

        div()
            .id("aera-root")
            .relative()
            .track_focus(&self.focus_handle)
            .key_context("AeraApp")
            .on_action(cx.listener(|this, _: &ToggleLeftPanel, _, cx| {
                this.toggle_panel(PanelId::Left, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCenterPanel, _, cx| {
                this.toggle_panel(PanelId::Center, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleRightPanel, _, cx| {
                this.toggle_panel(PanelId::Right, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetPanels, _, cx| {
                this.show_all_panels(cx);
            }))
            .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
                let x = f32::from(event.position.x);
                entity_move.update(cx, |this, cx| {
                    if this.drag.is_some() && event.pressed_button != Some(MouseButton::Left) {
                        this.end_drag(cx);
                    } else {
                        this.update_drag(x, cx);
                    }
                });
            })
            .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
                entity_up.update(cx, |this, cx| this.end_drag(cx));
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.panel_bg())
            .text_color(theme.foreground)
            .child(self.render_toolbar(&theme, cx))
            .child(body)
    }
}
