//! A single workspace panel: either the content picker or a content view.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, canvas, div, prelude::*,
    px, uniform_list,
};

use crate::content::PanelContent;
use crate::empty_panel::EmptyPanel;
use crate::icons::{Icon, render_icon};
use crate::layout::{Frame, PanelId};
use crate::theme::Theme;
use crate::widgets::IconButton;
use crate::workspace::{Occupancy, PanelState};

/// Number of demo rows in a content view (`0..=1000`).
const DEMO_ROW_COUNT: usize = 1001;
const HEADER_HEIGHT: f32 = 28.0;
const ROW_HEIGHT: f32 = 28.0;

/// Something the user did inside a panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEvent {
    SelectContent {
        panel: PanelId,
        content: PanelContent,
    },
    ClearContent(PanelId),
    Back(PanelId),
    TitleClick {
        panel: PanelId,
        anchor: Point<Pixels>,
    },
    SelectItem {
        panel: PanelId,
        index: usize,
    },
}

/// Receives [`PanelEvent`]s; shared by every element of a panel.
pub type EventHandler = Rc<dyn Fn(&PanelEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct PanelView {
    id: PanelId,
    frame: Frame,
    theme: &'static Theme,
    content: Option<PanelContent>,
    selected: Option<usize>,
    scroll_handle: UniformListScrollHandle,
    header_title_bounds: Rc<Cell<Bounds<Pixels>>>,
    occupancy: Occupancy,
    on_event: EventHandler,
    custom_body: Option<AnyElement>,
    header_extra: Option<AnyElement>,
    show_back: bool,
    show_icon: bool,
    title_override: Option<SharedString>,
}

impl PanelView {
    pub fn new(
        id: PanelId,
        state: &PanelState,
        frame: Frame,
        theme: &'static Theme,
        occupancy: Occupancy,
        on_event: EventHandler,
    ) -> Self {
        Self {
            id,
            frame,
            theme,
            content: state.content,
            selected: state.selected_index,
            scroll_handle: state.scroll_handle.clone(),
            header_title_bounds: Rc::clone(&state.header_title_bounds),
            occupancy,
            on_event,
            custom_body: None,
            header_extra: None,
            show_back: false,
            show_icon: true,
            title_override: None,
        }
    }

    /// Replaces the default placeholder list with a custom element.
    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.custom_body = Some(body.into_any_element());
        self
    }

    /// Appends an extra element after the panel header title.
    pub fn header_extra(mut self, extra: impl IntoElement) -> Self {
        self.header_extra = Some(extra.into_any_element());
        self
    }

    /// Shows a back button (`<`) next to the panel's close button.
    pub fn with_back(mut self, show: bool) -> Self {
        self.show_back = show;
        self
    }

    /// Hides the content icon next to the panel title.
    pub fn hide_icon(mut self, hide: bool) -> Self {
        self.show_icon = !hide;
        self
    }

    /// Overrides the panel header title.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title_override = Some(title.into());
        self
    }

    fn render_header(&mut self, content: PanelContent) -> impl IntoElement + use<> {
        let theme = self.theme;
        let id = self.id;
        let on_event = Rc::clone(&self.on_event);
        let on_back = Rc::clone(&self.on_event);
        let title = self
            .title_override
            .clone()
            .unwrap_or_else(|| content.title().into());
        let header_extra = self.header_extra.take();

        div()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap_1p5()
            .px_1p5()
            .bg(theme.panel_header_bg())
            .child(
                IconButton::new(
                    "close",
                    Icon::Close,
                    theme.fold_placeholder_foreground,
                    theme,
                    move |_, window, cx| on_event(&PanelEvent::ClearContent(id), window, cx),
                )
                .icon_size(13.0)
                .frame(22.0, 22.0, 5.0),
            )
            .when(self.show_back, |header| {
                header.child(
                    IconButton::new(
                        "back",
                        Icon::ChevronLeft,
                        theme.fold_placeholder_foreground,
                        theme,
                        move |_, window, cx| on_back(&PanelEvent::Back(id), window, cx),
                    )
                    .icon_size(14.0)
                    .frame(22.0, 22.0, 5.0),
                )
            })
            .when(!self.show_back && self.show_icon, |header| {
                header.child(render_icon(content.icon(), 14.0, content.accent_color()))
            })
            .child({
                let hover_bg = theme.button_hover_bg();
                let show_back = self.show_back;
                let bounds_for_canvas = Rc::clone(&self.header_title_bounds);
                let bounds_for_click = Rc::clone(&self.header_title_bounds);
                let on_title_click = Rc::clone(&self.on_event);
                div()
                    .id(("panel-title", id.index()))
                    .relative()
                    .h(px(22.))
                    .when(show_back, |el| el.px(px(6.)))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.foreground)
                    .flex_shrink_0()
                    .when(show_back, |el| {
                        el.cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(hover_bg))
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        bounds_for_canvas.set(bounds);
                                    },
                                    |_, (), _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                move |ev: &MouseDownEvent, window, cx| {
                                    let b = bounds_for_click.get();
                                    let anchor = if b.size.width > px(0.) {
                                        Point::new(b.origin.x, b.bottom() + px(4.))
                                    } else {
                                        Point::new(ev.position.x, ev.position.y + px(12.))
                                    };
                                    on_title_click(
                                        &PanelEvent::TitleClick { panel: id, anchor },
                                        window,
                                        cx,
                                    );
                                },
                            )
                    })
                    .child(title)
                    .when(show_back, |el| {
                        el.child(render_icon(
                            Icon::ChevronDown,
                            11.0,
                            theme.fold_placeholder_foreground,
                        ))
                    })
            })
            .when_some(header_extra, gpui::ParentElement::child)
    }

    fn render_list(&self) -> impl IntoElement {
        let theme = self.theme;
        let id = self.id;
        let selected = self.selected;
        let on_event = Rc::clone(&self.on_event);

        uniform_list("list", DEMO_ROW_COUNT, move |range, _window, _cx| {
            range
                .map(|index| {
                    let is_selected = selected == Some(index);
                    let background = if is_selected {
                        theme.row_selected_bg()
                    } else if index % 2 == 1 {
                        theme.row_alt_bg()
                    } else {
                        theme.panel_bg()
                    };
                    let text_color = if is_selected {
                        theme.foreground
                    } else {
                        theme.foreground.alpha(0.82)
                    };
                    let hover_bg = theme.row_hover_bg();
                    let hover_text = theme.foreground;
                    let on_event = Rc::clone(&on_event);

                    div()
                        .id(("row", index))
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .bg(background)
                        .text_sm()
                        .text_color(text_color)
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |style| style.bg(hover_bg).text_color(hover_text))
                        .child(index.to_string())
                        .when(is_selected, |row| {
                            row.child(div().text_xs().text_color(theme.accent).child("selected"))
                        })
                        .on_click(move |_, window, cx| {
                            on_event(&PanelEvent::SelectItem { panel: id, index }, window, cx);
                        })
                })
                .collect()
        })
        .h_full()
        .w_full()
        .track_scroll(&self.scroll_handle)
    }
}

impl RenderOnce for PanelView {
    fn render(mut self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let container = div()
            // Scopes the ids of everything inside to this panel.
            .id(("panel", self.id.index()))
            .h_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(self.theme.panel_bg());
        let container = if self.frame.fill {
            container.flex_1()
        } else {
            container.w(px(self.frame.width)).flex_shrink_0()
        };

        let Some(content) = self.content else {
            return container.child(EmptyPanel::new(
                self.id,
                self.frame.width,
                self.theme,
                self.occupancy,
                Rc::clone(&self.on_event),
            ));
        };

        let header = self.render_header(content);
        let body = match self.custom_body {
            Some(body) => body,
            None => self.render_list().into_any_element(),
        };

        container.child(header).child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(body),
        )
    }
}
