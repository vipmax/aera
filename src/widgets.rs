//! Small reusable UI components.

use gpui::{
    App, ClickEvent, CursorStyle, ElementId, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
};

use crate::icons::{Icon, render_icon};
use crate::theme::Theme;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A compact text button.
#[derive(IntoElement)]
pub struct ActionChip {
    id: ElementId,
    label: SharedString,
    theme: &'static Theme,
    on_click: ClickHandler,
}

impl ActionChip {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        theme: &'static Theme,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            theme,
            on_click: Box::new(on_click),
        }
    }
}

impl RenderOnce for ActionChip {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let hover_bg = theme.button_hover_bg();
        let hover_text = theme.foreground;

        div()
            .id(self.id)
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
            .hover(move |style| style.bg(hover_bg).text_color(hover_text))
            .child(self.label)
            .on_click(self.on_click)
    }
}

/// A square button showing a single icon.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: Icon,
    color: Rgba,
    hover_bg: Rgba,
    icon_size: f32,
    width: f32,
    height: f32,
    radius: f32,
    on_click: ClickHandler,
}

impl IconButton {
    pub fn new(
        id: impl Into<ElementId>,
        icon: Icon,
        color: Rgba,
        theme: &Theme,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            color,
            hover_bg: theme.button_hover_bg(),
            icon_size: 16.0,
            width: 24.0,
            height: 24.0,
            radius: 6.0,
            on_click: Box::new(on_click),
        }
    }

    /// Size of the glyph inside the button.
    pub fn icon_size(mut self, size: f32) -> Self {
        self.icon_size = size;
        self
    }

    /// Size of the clickable area and its corner radius.
    pub fn frame(mut self, width: f32, height: f32, radius: f32) -> Self {
        self.width = width;
        self.height = height;
        self.radius = radius;
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let hover_bg = self.hover_bg;

        div()
            .id(self.id)
            .w(px(self.width))
            .h(px(self.height))
            .rounded(px(self.radius))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .child(render_icon(self.icon, self.icon_size, self.color))
            .on_click(self.on_click)
    }
}
