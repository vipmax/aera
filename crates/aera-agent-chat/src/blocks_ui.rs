use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, FontWeight, HighlightStyle,
    Image, ImageFormat, MouseButton, StyledText, div, font, img, prelude::*, pulsating_between,
    px,
};

use crate::aura::render_agent_aura_with_fade;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuraState {
    Hidden,
    Active,
    Fading,
}
use crate::avatar_settings::AvatarPopoverTab;
use crate::chat_view::{ChatView, StickyAvatarState};
use crate::model::{AuthorRole, BlockKind, ChatBlockItem};
use crate::selection::{
    ResolvedSelection, SelectableText, TrackRowBounds, merge_selection_highlights,
    parse_markdown_inline_with_links,
};
use crate::theme_vesper as v;

impl ChatView {
    pub fn render_avatar(&self, role: &AuthorRole, cx: &mut Context<Self>) -> AnyElement {
        self.render_avatar_with_aura(role, AuraState::Hidden, "avatar-static", cx)
    }

    pub fn render_avatar_with_aura(
        &self,
        role: &AuthorRole,
        aura_state: AuraState,
        aura_id: impl Into<gpui::SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let av = self.avatar_size;
        let tab = match role {
            AuthorRole::User => AvatarPopoverTab::UserAvatar,
            AuthorRole::Agent => AvatarPopoverTab::AgentAvatar,
        };
        let img_src = match role {
            AuthorRole::User => self.user_avatar.clone(),
            AuthorRole::Agent => self.agent_avatar.clone(),
        };
        let avatar_circle = div()
            .w(px(av))
            .h(px(av))
            .rounded_full()
            .overflow_hidden()
            .flex_shrink_0()
            .cursor(gpui::CursorStyle::PointingHand)
            .bg(v::c(v::SURFACE))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let anchor = gpui::Point::new(ev.position.x - px(24.), ev.position.y + px(18.));
                    this.open_avatar_popover(tab, anchor, cx);
                }),
            )
            .child(img(img_src).w(px(av)).h(px(av)).rounded_full());

        if aura_state != AuraState::Hidden && *role == AuthorRole::Agent {
            div()
                .relative()
                .w(px(av))
                .h(px(av))
                .flex_shrink_0()
                .child(render_agent_aura_with_fade(
                    aura_id,
                    av,
                    aura_state == AuraState::Fading,
                ))
                .child(avatar_circle)
                .into_any_element()
        } else {
            avatar_circle.into_any_element()
        }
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
        let av = self.avatar_size;
        let text_pl = av + 14.0;
        let hide_inline_avatar = sticky.is_sticking && sticky.active_turn_id == Some(item.turn_id);
        let show_inline_avatar = item.is_first_in_turn && !hide_inline_avatar;
        // Center the first line vertically against the avatar (center at av / 2).
        let text_top = (av * 0.5 - 10.25).max(0.0);
        let body_top_pad = if item.is_first_in_turn {
            match item.kind {
                BlockKind::Heading => px((av * 0.5 - 11.0).max(0.0)),
                BlockKind::ToolGroup | BlockKind::ToolCall | BlockKind::Thought => {
                    px((text_top - 2.0).max(0.0))
                }
                BlockKind::Code | BlockKind::Plan => px((text_top - 9.0).max(0.0)),
                _ => px(text_top.round()),
            }
        } else {
            px(0.)
        };

        let next_item = self.model.items.get(idx + 1);
        let next_is_same_turn = next_item.is_some_and(|next| next.turn_id == item.turn_id);
        let next_is_tool = next_is_same_turn
            && next_item.is_some_and(|next| {
                matches!(next.kind, BlockKind::ToolCall | BlockKind::ToolGroup)
            });
        let enforce_avatar_min_h = item.is_first_in_turn
            && (!next_is_same_turn || item.kind != BlockKind::ToolGroup || !item.expanded);

        let bottom_pad = if item.is_last_in_turn {
            px(16.)
        } else {
            match item.kind {
                BlockKind::ToolCall | BlockKind::ToolGroup => {
                    if next_is_tool {
                        px(2.)
                    } else if enforce_avatar_min_h && item.kind == BlockKind::ToolGroup {
                        px(0.)
                    } else {
                        px(10.)
                    }
                }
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
            BlockKind::Image => render_image_block(item),
            BlockKind::Loading => div()
                .text_size(px(13.5))
                .text_color(v::c(v::MUTED))
                .child("Thinking...")
                .with_animation(
                    ("agent-loading-pulse", item.id),
                    Animation::new(Duration::from_millis(1200))
                        .repeat_synced()
                        .with_easing(pulsating_between(0.45, 0.92)),
                    |el, alpha| el.opacity(alpha),
                )
                .into_any_element(),
        };

        let active_turn = self.model.active_streaming_turn_id();
        let aura_state = if item.author == AuthorRole::Agent && active_turn == Some(item.turn_id) {
            AuraState::Active
        } else if item.author == AuthorRole::Agent && self.fading_aura_turn == Some(item.turn_id) {
            AuraState::Fading
        } else {
            AuraState::Hidden
        };
        let row_div = div()
            .w_full()
            .min_w_0()
            .relative()
            .when(idx == 0, |d| d.pt(px(14.)))
            .pb(bottom_pad)
            .px(px(18.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .when(enforce_avatar_min_h, |d| d.min_h(px(av)))
                    .when(show_inline_avatar, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .child(self.render_avatar_with_aura(
                                    &item.author,
                                    aura_state,
                                    format!("chat-inline-aura-{}", item.turn_id),
                                    cx,
                                )),
                        )
                    })
                    .child(
                        div()
                            .pl(px(text_pl))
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
        let (plain, base_hl, links) =
            parse_markdown_inline_with_links(&item.markdown, base_color, v::c(v::FG));
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, plain.len()));
        let merged_hl = merge_selection_highlights(plain.len(), base_hl, sel_range);
        let styled = StyledText::new(plain.clone()).with_highlights(merged_hl);
        let selectable = SelectableText::new(
            styled,
            item.id,
            idx,
            plain.into(),
            links,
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
            Vec::new(),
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
                                    .when(!item.tool_detail.is_empty(), |d| {
                                        d.child(self.render_chevron(expanded))
                                    }),
                            ),
                    )
                    .when(expanded && !item.tool_detail.is_empty(), |d| {
                        d.child(self.render_tool_multibuffer(item, cx))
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
        let row_idx = self.model.items.len();
        let av = self.avatar_size;
        let text_pl = av + 14.0;
        let composer_pl = text_pl - 6.0;
        let composer_pt = (av * 0.5 - 16.0).max(0.0).round();
        let loading_pt = (av * 0.5 - 10.0).max(0.0).round();

        let connecting_dots = match self.connecting_tick {
            0 => "",
            1 => ".",
            2 => "..",
            _ => "...",
        };
        let connecting_label = format!("Loading{connecting_dots}");

        let composer_div = div()
            .id("composer-row")
            .w_full()
            .px(px(18.))
            .when(row_idx == 0, |d| d.pt(px(14.)))
            .pb(px(24.))
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .w_full()
                    .min_h(px(av))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .child(self.render_avatar(&AuthorRole::User, cx)),
                    )
                    .child(
                        div()
                            .pl(px(composer_pl))
                            .pr(px(12.))
                            .pt(px(composer_pt))
                            .flex()
                            .items_center()
                            .child(div().flex_1().min_w_0().child(self.input_state.clone())),
                    ),
            )
            .when(row_idx == 0 || self.is_connecting, |d| {
                let aura_state = if self.is_connecting {
                    AuraState::Active
                } else {
                    AuraState::Hidden
                };
                d.child(
                    div()
                        .mt(px(16.))
                        .relative()
                        .w_full()
                        .min_h(px(av))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .child(self.render_avatar_with_aura(
                                    &AuthorRole::Agent,
                                    aura_state,
                                    "chat-connecting-aura",
                                    cx,
                                )),
                        )
                        .when(self.is_connecting, |d| {
                            d.child(
                                div()
                                    .pl(px(text_pl))
                                    .pr(px(12.))
                                    .pt(px(loading_pt))
                                    .text_size(px(13.5))
                                    .text_color(v::c(v::MUTED))
                                    .child(connecting_label),
                            )
                        }),
                )
            });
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

fn render_image_block(item: &ChatBlockItem) -> AnyElement {
    let Some(image) = &item.image else {
        return div().into_any_element();
    };
    let (w, h) = item.image_size.unwrap_or((320, 180));
    let max_w = 320.0_f32;
    let max_h = 200.0_f32;
    let scale = (max_w / w.max(1) as f32)
        .min(max_h / h.max(1) as f32)
        .min(1.0);
    let disp_w = (w.max(1) as f32 * scale).round();
    let disp_h = (h.max(1) as f32 * scale).round();

    div()
        .w(px(disp_w))
        .h(px(disp_h))
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(v::c(v::BORDER))
        .bg(v::c(v::SURFACE))
        .child(img(image.clone()).w(px(disp_w)).h(px(disp_h)))
        .into_any_element()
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

impl ChatView {
    fn render_tool_multibuffer(&self, item: &ChatBlockItem, cx: &mut Context<Self>) -> AnyElement {
        let detail_len = item.tool_detail.len();
        let file_label = extract_file_label(&item.tool_title, &item.code_lang);

        let mut cache = self.tool_multibuffers.borrow_mut();
        let (view, total_display_lines) = if let Some((cached_len, entity)) = cache.get_mut(&item.id)
        {
            if *cached_len != detail_len {
                let dm = build_tool_display_map(&file_label, &item.tool_detail);
                let lines = dm.total_display_lines();
                entity.update(cx, |v, cx| v.set_display_map(dm, cx));
                *cached_len = detail_len;
                (entity.clone(), lines)
            } else {
                let lines = entity.read(cx).display_map.total_display_lines();
                (entity.clone(), lines)
            }
        } else {
            let dm = build_tool_display_map(&file_label, &item.tool_detail);
            let lines = dm.total_display_lines();
            let theme = self.tool_mb_theme.clone();
            let entity = cx.new(|cx| aera_multibuffer::MultiBufferView::new(dm, theme, cx));
            cache.insert(item.id, (detail_len, entity.clone()));
            (entity, lines)
        };

        let height = (total_display_lines as f32 * aera_multibuffer::element::LINE_HEIGHT)
            .clamp(44.0, 320.0);

        div()
            .id(("tc-mb", item.id))
            .w_full()
            .h(px(height))
            .rounded(px(7.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(view)
            .into_any_element()
    }
}

fn extract_file_label(tool_title: &str, code_lang: &str) -> String {
    let trimmed = tool_title.trim();
    for token in trimmed.split_whitespace().rev() {
        let clean = token.trim_matches(|c| c == '`' || c == '\'' || c == '"' || c == ',');
        if clean.contains('.') || clean.contains('/') {
            return clean.to_string();
        }
    }
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else if code_lang == "Run" {
        "output.sh".to_string()
    } else {
        "output.txt".to_string()
    }
}

fn build_tool_display_map(
    file_label: &str,
    detail: &str,
) -> Arc<aera_multibuffer::DisplayMap> {
    let mut mb = aera_multibuffer::MultiBuffer::new();
    let buf = aera_multibuffer::Buffer::from_text(file_label, detail);
    let line_count = buf.line_count();
    let buf_id = mb.add_buffer(buf);
    if line_count > 0 {
        mb.add_excerpt(aera_multibuffer::Excerpt::new(
            buf_id,
            file_label,
            aera_multibuffer::FileDiffStatus::Modified,
            0..line_count,
            None,
            true,
        ));
    }
    Arc::new(aera_multibuffer::DisplayMap::new(mb))
}
