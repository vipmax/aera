use gpui::{
    Context, CursorStyle, Div, InteractiveElement, IntoElement, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, div, prelude::*, px, rgb,
};

use crate::icons::{Icon, render_icon};
use crate::panel::PanelId;
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelContent {
    Changes,
    Files,
    History,
    Editor,
    Agent,
    Terminal,
}

impl PanelContent {
    pub const ALL: [PanelContent; 6] = [
        PanelContent::Changes,
        PanelContent::Files,
        PanelContent::History,
        PanelContent::Editor,
        PanelContent::Agent,
        PanelContent::Terminal,
    ];

    pub fn title(self) -> &'static str {
        match self {
            PanelContent::Changes => "Changes",
            PanelContent::Files => "Files",
            PanelContent::History => "History",
            PanelContent::Editor => "Editor",
            PanelContent::Agent => "Agent",
            PanelContent::Terminal => "Terminal",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PanelContent::Changes => "Git modified files & diff status",
            PanelContent::Files => "Project file tree & workspace explorer",
            PanelContent::History => "Git commit history & visual graph",
            PanelContent::Editor => "Multi-buffer unified & split diff viewer",
            PanelContent::Agent => "AI coding sessions & chat",
            PanelContent::Terminal => "Integrated interactive shell terminal",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            PanelContent::Changes => Icon::Changes,
            PanelContent::Files => Icon::Files,
            PanelContent::History => Icon::History,
            PanelContent::Editor => Icon::Editor,
            PanelContent::Agent => Icon::Agent,
            PanelContent::Terminal => Icon::Terminal,
        }
    }

    pub fn accent_color(self) -> Rgba {
        match self {
            PanelContent::Changes => rgb(0xf97316),
            PanelContent::Files => rgb(0x14b8a6),
            PanelContent::History => rgb(0x6366f1),
            PanelContent::Editor => rgb(0x3b82f6),
            PanelContent::Agent => rgb(0xa855f7),
            PanelContent::Terminal => rgb(0x22c55e),
        }
    }
}

fn slot_badge(slot: PanelId, accent: Rgba) -> impl IntoElement {
    div()
        .px_1p5()
        .py(px(1.5))
        .rounded_sm()
        .bg(accent.alpha(0.14))
        .text_color(accent)
        .text_size(px(9.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(slot.in_slot_label())
}

fn icon_badge(content: PanelContent, box_size: f32) -> impl IntoElement {
    let color = content.accent_color();
    div()
        .size(px(box_size))
        .rounded(px(if box_size > 32.0 { 10.0 } else { 7.0 }))
        .bg(color.alpha(0.14))
        .flex()
        .items_center()
        .justify_center()
        .child(render_icon(content.icon(), box_size * 0.56, color))
}

fn render_wide_card<T: 'static>(
    slot: PanelId,
    content: PanelContent,
    card_height: f32,
    occupant: Option<PanelId>,
    theme: &Theme,
    on_select: fn(&mut T, PanelId, PanelContent, &mut Context<T>),
    cx: &mut Context<T>,
) -> impl IntoElement {
    let entity = cx.entity().clone();
    let accent = content.accent_color();
    let card_bg = theme.gutter_background.blend(theme.foreground.alpha(0.025));
    let card_hover_bg = theme.gutter_background.blend(theme.foreground.alpha(0.06));
    let border_default = theme.gutter_foreground.alpha(0.18);
    let border_hover = accent.alpha(0.65);

    div()
        .id(("empty-card-wide", (slot as usize) * 16 + content as usize))
        .w(px(144.))
        .h(px(card_height))
        .px_3()
        .py_2p5()
        .rounded_lg()
        .bg(card_bg)
        .border_1()
        .border_color(border_default)
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .cursor(CursorStyle::PointingHand)
        .hover(move |style| style.bg(card_hover_bg).border_color(border_hover))
        .child(
            div()
                .h(px(15.))
                .flex()
                .items_center()
                .justify_center()
                .when_some(occupant.filter(|other| *other != slot), |el, other| {
                    el.child(slot_badge(other, theme.accent))
                }),
        )
        .child(icon_badge(content, if card_height >= 150.0 { 42.0 } else { 36.0 }))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(content.title()),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.gutter_foreground)
                        .text_center()
                        .line_height(px(13.))
                        .child(content.description()),
                ),
        )
        .on_click(move |_, _, cx| {
            entity.update(cx, |this, cx| on_select(this, slot, content, cx));
        })
}

fn render_compact_row<T: 'static>(
    slot: PanelId,
    content: PanelContent,
    occupant: Option<PanelId>,
    theme: &Theme,
    on_select: fn(&mut T, PanelId, PanelContent, &mut Context<T>),
    cx: &mut Context<T>,
) -> impl IntoElement {
    let entity = cx.entity().clone();
    let accent = content.accent_color();
    let card_bg = theme.gutter_background.blend(theme.foreground.alpha(0.025));
    let card_hover_bg = theme.gutter_background.blend(theme.foreground.alpha(0.06));
    let border_default = theme.gutter_foreground.alpha(0.18);
    let border_hover = accent.alpha(0.65);

    div()
        .id(("empty-card-row", (slot as usize) * 16 + content as usize))
        .w_full()
        .px_2p5()
        .py_2()
        .rounded_lg()
        .bg(card_bg)
        .border_1()
        .border_color(border_default)
        .flex()
        .items_center()
        .gap_2p5()
        .cursor(CursorStyle::PointingHand)
        .hover(move |style| style.bg(card_hover_bg).border_color(border_hover))
        .child(icon_badge(content, 30.0))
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
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(content.title()),
                        )
                        .when_some(occupant.filter(|other| *other != slot), |el, other| {
                            el.child(slot_badge(other, theme.accent))
                        }),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.gutter_foreground)
                        .truncate()
                        .child(content.description()),
                ),
        )
        .child(render_icon(
            Icon::ChevronRight,
            12.0,
            theme.gutter_foreground.alpha(0.6),
        ))
        .on_click(move |_, _, cx| {
            entity.update(cx, |this, cx| on_select(this, slot, content, cx));
        })
}

pub fn render_empty_panel<T: 'static>(
    slot: PanelId,
    available_width: f32,
    theme: &Theme,
    occupant_lookup: impl Fn(PanelContent) -> Option<PanelId>,
    on_select: fn(&mut T, PanelId, PanelContent, &mut Context<T>),
    cx: &mut Context<T>,
) -> Div {
    let cards = if available_width >= 488.0 {
        let mut grid = div().flex().flex_col().items_center().gap_3();
        for chunk in PanelContent::ALL.chunks(3) {
            let mut row = div().flex().flex_row().gap_3();
            for &content in chunk {
                row = row.child(render_wide_card(
                    slot,
                    content,
                    156.0,
                    occupant_lookup(content),
                    theme,
                    on_select,
                    cx,
                ));
            }
            grid = grid.child(row);
        }
        grid
    } else if available_width >= 336.0 {
        let mut grid = div().flex().flex_col().items_center().gap_2p5();
        for chunk in PanelContent::ALL.chunks(2) {
            let mut row = div().flex().flex_row().gap_2p5();
            for &content in chunk {
                row = row.child(render_wide_card(
                    slot,
                    content,
                    134.0,
                    occupant_lookup(content),
                    theme,
                    on_select,
                    cx,
                ));
            }
            grid = grid.child(row);
        }
        grid
    } else {
        let mut col = div()
            .w_full()
            .max_w(px(320.))
            .px_2p5()
            .flex()
            .flex_col()
            .gap_2();
        for &content in &PanelContent::ALL {
            col = col.child(render_compact_row(
                slot,
                content,
                occupant_lookup(content),
                theme,
                on_select,
                cx,
            ));
        }
        col
    };

    div()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .bg(theme.panel_bg())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .px_3()
        .py_4()
        .child(cards)
}
