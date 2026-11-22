use std::sync::{Arc, OnceLock};

use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, HighlightStyle, Image, ImageFormat,
    MouseButton, StyledText, div, font, img, prelude::*, px,
};

use crate::chat_view::{ChatView, StickyAvatarState};
use crate::model::{AuthorRole, BlockKind, ChatBlockItem};
use crate::selection::{
    ResolvedSelection, SelectableText, TrackRowBounds, merge_selection_highlights,
    parse_markdown_inline,
};
use crate::theme_vesper as v;

impl ChatView {
    pub fn render_avatar(&self, role: &AuthorRole) -> AnyElement {
        let img_src = match role {
            AuthorRole::User => self.user_avatar.clone(),
            AuthorRole::Agent => self.agent_avatar.clone(),
        };
        div()
            .w(px(42.))
            .h(px(42.))
            .rounded_full()
            .overflow_hidden()
            .flex_shrink_0()
            .bg(v::c(v::SURFACE))
            .child(img(img_src).w(px(42.)).h(px(42.)))
            .into_any_element()
    }

    fn render_chevron(&self, expanded: bool) -> AnyElement {
        let src = if expanded {
            self.chevron_down.clone()
        } else {
            self.chevron_right.clone()
        };
        img(src).w(px(12.)).h(px(12.)).into_any_element()
    }

    pub(crate) fn render_row(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        sticky: &StickyAvatarState,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_inline_avatar = sticky.is_sticking && sticky.active_turn_id == Some(item.turn_id);
        let show_inline_avatar = item.is_first_in_turn && !hide_inline_avatar;
        // Center the first line vertically against the 42px avatar (center at 21px).
        let body_top_pad = if item.is_first_in_turn {
            match item.kind {
                BlockKind::Heading => px(10.),
                BlockKind::ToolGroup | BlockKind::ToolCall | BlockKind::Thought => px(9.),
                BlockKind::Code | BlockKind::Plan => px(2.),
                _ => px(11.),
            }
        } else {
            px(0.)
        };

        let bottom_pad = if item.is_last_in_turn {
            px(16.)
        } else {
            match item.kind {
                BlockKind::ToolCall | BlockKind::ToolGroup => px(1.),
                BlockKind::Code | BlockKind::Plan => px(8.),
                _ => px(6.),
            }
        };

        let body: AnyElement = match item.kind {
            BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
                self.render_text_block(idx, item, resolved_sel)
            }
            BlockKind::Code => self.render_code_block(idx, item, resolved_sel, cx),
            BlockKind::ToolGroup => self.render_tool_group(idx, item, cx),
            BlockKind::ToolCall => self.render_tool_call(idx, item, cx),
            BlockKind::Thought => self.render_thought(idx, item, cx),
            BlockKind::Plan => render_plan_block(item),
        };

        let row_div = div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .relative()
            .when(idx == 0, |d| d.pt(px(14.)))
            .pb(bottom_pad)
            .px(px(18.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .when(item.is_first_in_turn, |d| d.min_h(px(42.)))
                    .when(show_inline_avatar, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .child(self.render_avatar(&item.author)),
                        )
                    })
                    .child(
                        div()
                            .pl(px(50.))
                            .pr(px(12.))
                            .pt(body_top_pad)
                            .flex()
                            .flex_col()
                            .child(body),
                    ),
            );
        TrackRowBounds::new(idx, self.rendered_row_bounds.clone(), row_div).into_any_element()
    }

    fn render_text_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
    ) -> AnyElement {
        let is_heading = item.kind == BlockKind::Heading;
        let (text_size, line_h, weight, base_color) = if is_heading {
            (px(15.5), px(22.), FontWeight::SEMIBOLD, v::c(v::FG))
        } else {
            (px(13.5), px(20.5), FontWeight::NORMAL, v::c(v::TEXT))
        };
        let (plain, base_hl) = parse_markdown_inline(&item.markdown, base_color, v::c(v::FG));
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, plain.len()));
        let merged_hl = merge_selection_highlights(plain.len(), base_hl, sel_range);
        let styled = StyledText::new(plain.clone()).with_highlights(merged_hl);
        let selectable = SelectableText::new(
            styled,
            item.id,
            idx,
            plain.into(),
            self.rendered_texts.clone(),
        );
        div()
            .id(("txt-row", item.id))
            .w_full()
            .when(is_heading && !item.is_first_in_turn, |d| d.pt(px(4.)))
            .text_size(text_size)
            .line_height(line_h)
            .font_weight(weight)
            .text_color(base_color)
            .child(selectable)
            .into_any_element()
    }

    fn render_code_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let raw = item.raw_text.clone();
        let lang = item.code_lang.to_uppercase();
        let base_hl = if raw.is_empty() {
            Vec::new()
        } else {
            vec![(
                0..raw.len(),
                HighlightStyle {
                    color: Some(v::c(v::TEXT)),
                    ..Default::default()
                },
            )]
        };
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, raw.len()));
        let merged_hl = merge_selection_highlights(raw.len(), base_hl, sel_range);
        let styled = StyledText::new(raw.clone()).with_highlights(merged_hl);
        let selectable = SelectableText::new(
            styled,
            item.id,
            idx,
            raw.clone().into(),
            self.rendered_texts.clone(),
        );
        div()
            .w_full()
            .rounded(px(10.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(v::c(v::DIM)).child(lang))
                    .child(
                        div()
                            .id(("copy-code", item.id))
                            .text_xs()
                            .text_color(v::c(v::MUTED))
                            .hover(|s| s.text_color(v::c(v::PEACH)))
                            .cursor_pointer()
                            .child("Copy")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()));
                                this.show_toast("Code copied", cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .font(font("Menlo"))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(v::c(v::TEXT))
                    .child(selectable),
            )
            .into_any_element()
    }

    fn render_tool_group(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = item.expanded;
        div()
            .id(("tg", item.id))
            .w_full()
            .h(px(22.))
            .px(px(2.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(7.))
            .hover(|s| s.bg(v::c(v::SURFACE)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_expanded(idx, cx);
            }))
            .child(self.render_chevron(expanded))
            .child(
                div()
                    .font(font("Menlo"))
                    .text_size(px(12.))
                    .text_color(v::c(v::DIM))
                    .truncate()
                    .child(item.tool_title.clone()),
            )
            .into_any_element()
    }

    fn render_tool_call(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = item.expanded;
        let in_progress = item.tool_status == "in_progress";
        let indented = item.group_id > 0;
        let (badge_bg, badge_fg) = match item.code_lang.as_str() {
            "Read" => (v::READ_PILL_BG, v::MINT),
            "Search" => (v::SEARCH_PILL_BG, v::SEARCH_PILL_FG),
            "Edit" => (v::EDIT_PILL_BG, v::PEACH),
            _ => (v::RUN_PILL_BG, v::RUN_PILL_FG),
        };
        let pill_icon = tool_pill_icon(&item.code_lang);

        div()
            .id(("tc", item.id))
            .w_full()
            .when(indented, |d| d.pl(px(10.)))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .id(("tc-hdr", item.id))
                            .w_full()
                            .rounded(px(6.))
                            .px(px(2.))
                            .py(px(1.))
                            .when(in_progress, |d| d.border_1().border_color(v::c(0x4A316E)))
                            .when(!in_progress, |d| d.hover(|s| s.bg(v::c(v::SURFACE))))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_expanded(idx, cx);
                            }))
                            .child(
                                div()
                                    .h(px(19.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .bg(v::c(badge_bg))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(img(pill_icon).w(px(11.)).h(px(11.)))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(v::c(badge_fg))
                                            .child(item.code_lang.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font(font("Menlo"))
                                    .text_size(px(12.))
                                    .text_color(v::c(v::MUTED))
                                    .truncate()
                                    .child(item.tool_title.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .when(in_progress, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(v::c(v::RUN_PILL_FG))
                                                .child("⋯"),
                                        )
                                    })
                                    .child(self.render_chevron(expanded)),
                            ),
                    )
                    .when(expanded && !item.tool_detail.is_empty(), |d| {
                        d.child(render_tool_detail(&item.tool_detail))
                    }),
            )
            .into_any_element()
    }

    fn render_thought(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = item.expanded;
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .id(("th-hdr", item.id))
                    .w_full()
                    .rounded(px(6.))
                    .px(px(2.))
                    .py(px(2.))
                    .hover(|s| s.bg(v::c(v::SURFACE)))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_expanded(idx, cx);
                    }))
                    .child(
                        div()
                            .h(px(20.))
                            .px(px(7.))
                            .rounded(px(5.))
                            .bg(v::c(v::CONTROL))
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::MUTED))
                                    .child("Thought"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(v::c(v::MUTED))
                            .truncate()
                            .child(item.tool_title.clone()),
                    )
                    .child(self.render_chevron(expanded)),
            )
            .when(expanded && !item.tool_detail.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .rounded(px(7.))
                        .bg(v::c(v::SURFACE))
                        .border_1()
                        .border_color(v::c(v::BORDER))
                        .p(px(8.))
                        .text_size(px(12.))
                        .text_color(v::c(v::MUTED))
                        .child(item.tool_detail.clone()),
                )
            })
            .into_any_element()
    }

    pub fn render_composer_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let is_streaming = self.model.is_streaming;
        let can_send = !is_streaming && !self.input_state.read(cx).value().trim().is_empty();
        let row_idx = self.model.items.len();

        let model_label = self.model.selected_model_label().to_string();
        let composer_div = div()
            .id("composer-row")
            .w_full()
            .px(px(18.))
            .pt(px(2.))
            .pb(px(24.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .min_h(px(42.))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .child(self.render_avatar(&AuthorRole::User)),
                    )
                    .child(
                        div()
                            .pl(px(50.))
                            .pr(px(12.))
                            .pt(px(5.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(div().flex_1().min_w_0().child(self.input_state.clone()))
                                    .when(can_send || is_streaming, |d| {
                                        d.child(
                                            div()
                                                .id("send-btn")
                                                .w(px(26.))
                                                .h(px(26.))
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .bg(if can_send {
                                                    v::c(v::PEACH)
                                                } else {
                                                    v::c(v::CONTROL)
                                                })
                                                .when(can_send, |d| {
                                                    d.cursor_pointer()
                                                        .hover(|s| s.bg(v::c(0xFFD8B8)))
                                                })
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(if can_send {
                                                    v::c(v::BG)
                                                } else {
                                                    v::c(v::DIM)
                                                })
                                                .child(if is_streaming { "⋯" } else { "↑" })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.submit_input(cx);
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                div().flex().items_center().child(
                                    div()
                                        .id("model-config-pill")
                                        .h(px(24.))
                                        .px(px(10.))
                                        .rounded_full()
                                        .bg(v::c(v::SURFACE))
                                        .border_1()
                                        .border_color(v::c(v::BORDER))
                                        .hover(|s| {
                                            s.bg(v::c(v::HOVER)).border_color(v::c(0x363636))
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .text_size(px(11.5))
                                        .text_color(v::c(v::FG))
                                        .child(model_label)
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(v::c(v::DIM))
                                                .child("▾"),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                |this, ev: &gpui::MouseDownEvent, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_config_menu(ev.position, cx);
                                                },
                                            ),
                                        ),
                                ),
                            ),
                    ),
            );
        TrackRowBounds::new(row_idx, self.rendered_row_bounds.clone(), composer_div)
            .into_any_element()
    }
}

fn tool_pill_icon(kind: &str) -> Arc<Image> {
    static RUN: OnceLock<Arc<Image>> = OnceLock::new();
    static READ: OnceLock<Arc<Image>> = OnceLock::new();
    static SEARCH: OnceLock<Arc<Image>> = OnceLock::new();
    static EDIT: OnceLock<Arc<Image>> = OnceLock::new();

    let svg = |bytes: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()));
    match kind {
        "Read" => READ
            .get_or_init(|| {
                svg(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M4.5 2.5 H9.5 L12 5 V13.5 H4.5 Z M9 2.5 V5.5 H12 M6.2 8.2 H10.2 M6.2 10.8 H9.2" fill="none" stroke="#99FFE4" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##)
            })
            .clone(),
        "Search" => SEARCH
            .get_or_init(|| {
                svg(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="7" cy="7" r="4" fill="none" stroke="#7DD3FC" stroke-width="1.5"/><path d="M10.2 10.2 L13.2 13.2" fill="none" stroke="#7DD3FC" stroke-width="1.5" stroke-linecap="round"/></svg>"##)
            })
            .clone(),
        "Edit" => EDIT
            .get_or_init(|| {
                svg(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M10.8 2.8 L13.2 5.2 L5.8 12.6 L2.8 13.2 L3.4 10.2 Z" fill="none" stroke="#FFC799" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##)
            })
            .clone(),
        _ => RUN
            .get_or_init(|| {
                svg(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="2" y="3" width="12" height="10" rx="2" fill="none" stroke="#C084FC" stroke-width="1.4"/><path d="M4.8 6.5 L7.2 8.3 L4.8 10.1 M8.4 10.2 H11" fill="none" stroke="#C084FC" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##)
            })
            .clone(),
    }
}

fn render_plan_block(item: &ChatBlockItem) -> AnyElement {
    let done = item.tool_status == "completed";
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(10.))
        .bg(v::c(v::SURFACE))
        .border_1()
        .border_color(if done {
            v::c(0x263B34)
        } else {
            v::c(v::BORDER)
        })
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(v::c(v::MINT))
                        .child("ACP Plan"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if done { v::c(v::MINT) } else { v::c(v::PEACH) })
                        .child(if done { "Done" } else { "Running" }),
                ),
        )
        .children(item.plan_lines.iter().map(|line| {
            let color = if line.done {
                v::c(v::MINT)
            } else if line.in_progress {
                v::c(v::PEACH)
            } else {
                v::c(v::DIM)
            };
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_start()
                .gap(px(8.))
                .text_size(px(13.))
                .child(div().flex_shrink_0().text_color(color).child(line.mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(v::c(v::TEXT))
                        .child(line.text.clone()),
                )
        }))
        .into_any_element()
}

fn render_tool_detail(detail: &str) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(7.))
        .bg(v::c(v::SURFACE))
        .border_1()
        .border_color(v::c(v::BORDER))
        .p(px(8.))
        .font(font("Menlo"))
        .text_size(px(11.5))
        .line_height(px(16.5))
        .flex()
        .flex_col()
        .gap(px(2.))
        .children(detail.lines().map(|line| {
            let color = if line.starts_with('+') && !line.starts_with("+++") {
                v::c(v::MINT)
            } else if line.starts_with('-') && !line.starts_with("---") {
                v::c(v::RED)
            } else if line.starts_with("diff ") || line.starts_with("@@") {
                v::c(v::PEACH)
            } else {
                v::c(v::TEXT)
            };
            div().text_color(color).child(line.to_string())
        }))
        .into_any_element()
}
