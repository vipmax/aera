use gpui::{
    Context, CursorStyle, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};

use crate::empty_panel::{PanelContent, render_empty_panel};
use crate::icons::{Icon, render_icon};
use crate::theme::Theme;

pub const LIST_ITEM_COUNT: usize = 1001; // 0..=1000
pub const DEFAULT_SIDE_WIDTH: f32 = 280.0;
pub const MIN_SIDE_WIDTH: f32 = 180.0;
pub const MIN_CENTER_WIDTH: f32 = 220.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelId {
    Left,
    Center,
    Right,
}

impl PanelId {
    pub fn in_slot_label(self) -> &'static str {
        match self {
            PanelId::Left => "In Left",
            PanelId::Center => "In Center",
            PanelId::Right => "In Right",
        }
    }

    pub fn list_element_id(self) -> &'static str {
        match self {
            PanelId::Left => "panel-list-left",
            PanelId::Center => "panel-list-center",
            PanelId::Right => "panel-list-right",
        }
    }
}

pub struct PanelState {
    pub visible: bool,
    pub width: f32,
    pub content: Option<PanelContent>,
    pub scroll_handle: UniformListScrollHandle,
    pub selected_index: Option<usize>,
}

impl PanelState {
    pub fn new() -> Self {
        Self {
            visible: true,
            width: DEFAULT_SIDE_WIDTH,
            content: None,
            scroll_handle: UniformListScrollHandle::new(),
            selected_index: None,
        }
    }
}

pub fn render_action_chip<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &Theme,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    cx: &mut Context<T>,
) -> impl IntoElement {
    let entity = cx.entity().clone();
    let hover_bg = theme.button_hover_bg();
    let hover_fg = theme.foreground;

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(24.))
        .px_2()
        .rounded_md()
        .bg(theme.button_bg())
        .border_1()
        .border_color(theme.header_border)
        .text_xs()
        .text_color(theme.gutter_active_foreground)
        .cursor(CursorStyle::PointingHand)
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .child(label.into())
        .on_click(move |_, window, cx| {
            entity.update(cx, |this, cx| on_click(this, window, cx));
        })
}

pub struct PanelCallbacks<T: 'static> {
    pub on_select_content: fn(&mut T, PanelId, PanelContent, &mut Context<T>),
    pub on_clear_content: fn(&mut T, PanelId, &mut Context<T>),
    pub on_select_item: fn(&mut T, PanelId, usize, &mut Context<T>),
}

impl<T: 'static> Clone for PanelCallbacks<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for PanelCallbacks<T> {}

#[derive(Clone, Copy, Debug)]
pub struct PanelLayout {
    pub fill_remaining: bool,
    pub available_width: f32,
}

pub fn render_panel<T: 'static>(
    id: PanelId,
    panel: &PanelState,
    layout: PanelLayout,
    theme: &Theme,
    occupant_lookup: impl Fn(PanelContent) -> Option<PanelId>,
    callbacks: PanelCallbacks<T>,
    cx: &mut Context<T>,
) -> Div {
    let fill_remaining = layout.fill_remaining;
    let available_width = layout.available_width;
    let container = div()
        .h_full()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .bg(theme.panel_bg());

    let container = if fill_remaining {
        container.flex_1()
    } else {
        container.w(px(panel.width)).flex_shrink_0()
    };

    let Some(content) = panel.content else {
        return container.child(render_empty_panel(
            id,
            available_width,
            theme,
            occupant_lookup,
            callbacks.on_select_content,
            cx,
        ));
    };

    let selected = panel.selected_index;
    let scroll_handle = panel.scroll_handle.clone();
    let entity_back = cx.entity().clone();
    let entity_list = cx.entity().clone();
    let theme_copy = *theme;

    let on_clear_content = callbacks.on_clear_content;
    let on_select_item = callbacks.on_select_item;

    let close_hover_bg = theme.button_hover_bg();

    let header = div()
        .h(px(28.))
        .w_full()
        .flex()
        .items_center()
        .gap_1p5()
        .px_1p5()
        .bg(theme.panel_header_bg())
        .border_b_1()
        .border_color(theme.header_border)
        .child(
            div()
                .id(("panel-back", id as usize))
                .size(px(22.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(close_hover_bg))
                .child(render_icon(Icon::Close, 12.0, theme.gutter_foreground))
                .on_click(move |_, _, cx| {
                    entity_back.update(cx, |this, cx| on_clear_content(this, id, cx));
                }),
        )
        .child(render_icon(content.icon(), 14.0, content.accent_color()))
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(theme.foreground)
                .child(content.title()),
        );

    let list = uniform_list(id.list_element_id(), LIST_ITEM_COUNT, move |range, _, _| {
        let hover_bg = theme_copy.row_hover_bg();
        let hover_fg = theme_copy.foreground;
        let selected_bg = theme_copy.row_selected_bg();
        let alt_bg = theme_copy.row_alt_bg();
        let base_bg = theme_copy.panel_bg();
        let accent = theme_copy.accent;
        let normal_fg = theme_copy.foreground.alpha(0.82);

        range
            .map(|i| {
                let is_selected = selected == Some(i);
                let row_bg = if is_selected {
                    selected_bg
                } else if i % 2 == 1 {
                    alt_bg
                } else {
                    base_bg
                };
                let text_color = if is_selected { hover_fg } else { normal_fg };
                let entity = entity_list.clone();

                div()
                    .id(("row", (id as usize) * 10_000 + i))
                    .h(px(28.))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .bg(row_bg)
                    .text_sm()
                    .text_color(text_color)
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                    .child(format!("{i}"))
                    .when(is_selected, |el| {
                        el.child(div().text_xs().text_color(accent).child("selected"))
                    })
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| on_select_item(this, id, i, cx));
                    })
            })
            .collect()
    })
    .h_full()
    .w_full()
    .track_scroll(&scroll_handle);

    container.child(header).child(
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(list),
    )
}
