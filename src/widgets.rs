//! Small reusable UI components.

use gpui::{
    AnyView, App, ClickEvent, Context, CursorStyle, ElementId, InteractiveElement, IntoElement,
    ParentElement, Render, Rgba, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::*, px,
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
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .h(aera_ui::rem_px(24.))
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

#[derive(Debug)]
pub(crate) struct IconTooltip {
    text: SharedString,
    theme: &'static Theme,
}

impl IconTooltip {
    #[expect(
        clippy::new_ret_no_self,
        reason = "GPUI tooltip closures expect an AnyView directly"
    )]
    pub(crate) fn new(text: SharedString, theme: &'static Theme, cx: &mut App) -> AnyView {
        cx.new(|_| Self { text, theme }).into()
    }
}

impl Render for IconTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(theme.card_bg())
            .border_1()
            .border_color(theme.card_border())
            .text_xs()
            .text_color(theme.foreground)
            .child(self.text.clone())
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
    tooltip: Option<(SharedString, &'static Theme)>,
    debug_selector: Option<SharedString>,
    disabled: bool,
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
            tooltip: None,
            debug_selector: None,
            disabled: false,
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

    /// Optional hover tooltip label.
    pub fn tooltip(mut self, text: impl Into<SharedString>, theme: &'static Theme) -> Self {
        self.tooltip = Some((text.into(), theme));
        self
    }

    /// Optional debug selector for UI tests.
    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(selector.into());
        self
    }

    /// Disables pointer interaction and dims the icon while keeping layout stable.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let hover_bg = self.hover_bg;
        let rem_scale = aera_ui::rem_scale(window);
        let glyph_px = self.icon_size * aera_ui::icon_scale();
        let min_frame = glyph_px + 6.0;
        let frame_w = px((self.width * rem_scale).max(min_frame));
        let frame_h = px((self.height * rem_scale).max(min_frame));

        div()
            .id(self.id)
            .when_some(self.debug_selector, |el, selector| {
                el.debug_selector(move || selector.to_string())
            })
            .w(frame_w)
            .h(frame_h)
            .rounded(aera_ui::rem_px(self.radius))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .when(self.disabled, |el| {
                el.opacity(0.35).on_click(|_, _, cx| cx.stop_propagation())
            })
            .when(!self.disabled, |el| {
                el.cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(self.on_click)
            })
            .when_some(self.tooltip, |el, (text, theme)| {
                el.tooltip(move |_, cx| IconTooltip::new(text.clone(), theme, cx))
            })
            .child(render_icon(self.icon, self.icon_size, self.color))
    }
}
