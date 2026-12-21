//! The content picker shown in a panel that has nothing assigned yet.

use std::rc::Rc;

use gpui::{
    App, CursorStyle, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Rgba, Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::*,
};

use crate::content::PanelContent;
use crate::icons::{Icon, render_icon};
use crate::layout::PanelId;
use crate::panel::{EventHandler, PanelEvent};
use crate::theme::Theme;
use crate::workspace::Occupancy;

/// Below this width the cards collapse into a vertical list.
const MEDIUM_BREAKPOINT: f32 = 336.0;
/// From this width on the cards form a three-column grid.
const WIDE_BREAKPOINT: f32 = 488.0;
const CARD_WIDTH: f32 = 144.0;
const LIST_MAX_WIDTH: f32 = 320.0;

/// A grid of equally sized cards.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    columns: usize,
    card_height: f32,
    icon_size: f32,
    gap: f32,
}

const WIDE_GRID: Grid = Grid {
    columns: 3,
    card_height: 156.0,
    icon_size: 52.0,
    gap: 12.0,
};

const MEDIUM_GRID: Grid = Grid {
    columns: 2,
    card_height: 134.0,
    icon_size: 44.0,
    gap: 10.0,
};

/// How the content cards are arranged for a given panel width.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CardLayout {
    Grid(Grid),
    List,
}

impl CardLayout {
    fn for_width(available_width: f32) -> Self {
        if available_width >= WIDE_BREAKPOINT {
            Self::Grid(WIDE_GRID)
        } else if available_width >= MEDIUM_BREAKPOINT {
            Self::Grid(MEDIUM_GRID)
        } else {
            Self::List
        }
    }

    fn for_scaled_width(available_width: f32, scale: f32) -> Self {
        let effective_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        Self::for_width(available_width / effective_scale)
    }
}

fn slot_label(slot: PanelId) -> &'static str {
    match slot {
        PanelId::Left => "In Left",
        PanelId::Center => "In Center",
        PanelId::Right => "In Right",
    }
}

fn slot_badge(slot: PanelId, accent: Rgba) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px_1p5()
        .py(aera_ui::rem_px(1.5))
        .rounded_sm()
        .bg(accent.alpha(0.14))
        .text_color(accent)
        .text_size(aera_ui::rem_px(9.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(slot_label(slot))
}

fn icon_badge(content: PanelContent, box_size: f32) -> impl IntoElement {
    let color = content.accent_color();
    let radius = if box_size >= 48.0 {
        12.0
    } else if box_size >= 40.0 {
        10.0
    } else {
        8.0
    };
    div()
        .size(aera_ui::icon_px(box_size))
        .flex_shrink_0()
        .rounded(aera_ui::icon_px(radius))
        .bg(color.alpha(0.14))
        .flex()
        .items_center()
        .justify_center()
        .child(render_icon(content.icon(), box_size * 0.58, color))
}

/// Everything a card needs to know about the panel it is rendered in.
struct CardContext<'a> {
    slot: PanelId,
    theme: &'static Theme,
    occupancy: Occupancy,
    on_event: &'a EventHandler,
}

impl CardContext<'_> {
    /// The other panel already showing `content`, if there is one.
    fn shown_elsewhere(&self, content: PanelContent) -> Option<PanelId> {
        self.occupancy
            .of(content)
            .filter(|other| *other != self.slot)
    }

    /// Styling and behaviour shared by every card variant.
    fn card(&self, content: PanelContent) -> Stateful<Div> {
        let theme = self.theme;
        let hover_bg = content.accent_color().alpha(0.14);
        let on_event = Rc::clone(self.on_event);
        let event = PanelEvent::SelectContent {
            panel: self.slot,
            content,
        };

        div()
            .id(("card", content.index()))
            .rounded_lg()
            .bg(theme.card_bg())
            .flex()
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .on_click(move |_, window, cx| on_event(&event, window, cx))
    }

    fn grid_card(&self, content: PanelContent, grid: Grid) -> impl IntoElement {
        let theme = self.theme;
        self.card(content)
            .w(aera_ui::rem_px(CARD_WIDTH))
            .min_h(aera_ui::rem_px(grid.card_height))
            .flex_shrink_0()
            .overflow_hidden()
            .px_3()
            .py_2p5()
            .flex_col()
            .items_center()
            .justify_between()
            .gap_1()
            .child(
                // Reserve badge height so cards with and without a badge stay aligned.
                div()
                    .min_h(aera_ui::rem_px(16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(self.shown_elsewhere(content), |row, other| {
                        row.child(slot_badge(other, theme.accent))
                    }),
            )
            .child(icon_badge(content, grid.icon_size))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .max_w_full()
                            .text_size(aera_ui::rem_px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(content.title()),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(aera_ui::rem_px(10.5))
                            .text_color(theme.gutter_foreground)
                            .text_center()
                            .line_height(aera_ui::rem_px(13.))
                            .child(content.description()),
                    ),
            )
    }

    fn list_row(&self, content: PanelContent) -> impl IntoElement {
        let theme = self.theme;
        self.card(content)
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .px_2p5()
            .py_2()
            .items_center()
            .gap_2p5()
            .child(icon_badge(content, 34.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .whitespace_nowrap()
                                    .child(content.title()),
                            )
                            .when_some(self.shown_elsewhere(content), |row, other| {
                                row.child(slot_badge(other, theme.accent))
                            }),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.5))
                            .text_color(theme.gutter_foreground)
                            .truncate()
                            .child(content.description()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(render_icon(
                        Icon::ChevronRight,
                        12.0,
                        theme.gutter_foreground.alpha(0.6),
                    )),
            )
    }

    fn render_grid(&self, grid: Grid) -> Div {
        let mut rows = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(aera_ui::rem_px(grid.gap));
        for chunk in PanelContent::ALL.chunks(grid.columns) {
            let cards = chunk.iter().map(|content| self.grid_card(*content, grid));
            rows = rows.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .gap(aera_ui::rem_px(grid.gap))
                    .children(cards),
            );
        }
        rows
    }

    fn render_list(&self) -> Div {
        div()
            .w_full()
            .max_w(aera_ui::rem_px(LIST_MAX_WIDTH))
            .flex_shrink_0()
            .px_2p5()
            .flex()
            .flex_col()
            .gap_2()
            .children(PanelContent::ALL.map(|content| self.list_row(content)))
    }
}

/// The "pick what this panel should show" screen.
#[derive(IntoElement)]
pub struct EmptyPanel {
    slot: PanelId,
    available_width: f32,
    theme: &'static Theme,
    occupancy: Occupancy,
    on_event: EventHandler,
}

impl EmptyPanel {
    pub fn new(
        slot: PanelId,
        available_width: f32,
        theme: &'static Theme,
        occupancy: Occupancy,
        on_event: EventHandler,
    ) -> Self {
        Self {
            slot,
            available_width,
            theme,
            occupancy,
            on_event,
        }
    }
}

impl RenderOnce for EmptyPanel {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let scale = aera_ui::rem_scale(window);
        let cards = CardContext {
            slot: self.slot,
            theme: self.theme,
            occupancy: self.occupancy,
            on_event: &self.on_event,
        };
        let body = match CardLayout::for_scaled_width(self.available_width, scale) {
            CardLayout::Grid(grid) => cards.render_grid(grid),
            CardLayout::List => cards.render_list(),
        };

        div()
            .id(("empty-panel", self.slot.index()))
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .bg(self.theme.panel_bg())
            .flex()
            .flex_col()
            .items_center()
            .px_3()
            .py_4()
            .child(body.my_auto())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_depends_on_available_width() {
        assert_eq!(CardLayout::for_width(1000.0), CardLayout::Grid(WIDE_GRID));
        assert_eq!(
            CardLayout::for_width(WIDE_BREAKPOINT),
            CardLayout::Grid(WIDE_GRID)
        );
        assert_eq!(
            CardLayout::for_width(WIDE_BREAKPOINT - 0.5),
            CardLayout::Grid(MEDIUM_GRID)
        );
        assert_eq!(
            CardLayout::for_width(MEDIUM_BREAKPOINT),
            CardLayout::Grid(MEDIUM_GRID)
        );
        assert_eq!(
            CardLayout::for_width(MEDIUM_BREAKPOINT - 0.5),
            CardLayout::List
        );
        assert_eq!(CardLayout::for_width(0.0), CardLayout::List);
    }

    #[test]
    fn grids_fit_inside_their_breakpoint() {
        for (grid, breakpoint) in [
            (WIDE_GRID, WIDE_BREAKPOINT),
            (MEDIUM_GRID, MEDIUM_BREAKPOINT),
        ] {
            let columns = f32::from(u8::try_from(grid.columns).expect("small column count"));
            let needed = columns * CARD_WIDTH + (columns - 1.0) * grid.gap;
            assert!(needed <= breakpoint, "{needed} > {breakpoint}");
        }
    }

    #[test]
    fn scaled_width_collapses_columns_under_zoom() {
        // At 200% zoom, a 600px panel has 300px of effective unscaled width -> List instead of 3-col Grid.
        assert_eq!(CardLayout::for_scaled_width(600.0, 2.0), CardLayout::List);
        assert_eq!(
            CardLayout::for_scaled_width(700.0, 2.0),
            CardLayout::Grid(MEDIUM_GRID)
        );
        assert_eq!(
            CardLayout::for_scaled_width(1000.0, 2.0),
            CardLayout::Grid(WIDE_GRID)
        );
    }

    #[test]
    fn every_content_lands_in_exactly_one_grid_cell() {
        for grid in [WIDE_GRID, MEDIUM_GRID] {
            let cells: usize = PanelContent::ALL.chunks(grid.columns).map(<[_]>::len).sum();
            assert_eq!(cells, PanelContent::COUNT);
        }
    }
}
