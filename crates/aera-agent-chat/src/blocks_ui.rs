use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, FontWeight, HighlightStyle,
    Image, ImageFormat, MouseButton, StyledText, div, font, img, prelude::*, pulsating_between,
    px, rgb,
};

use crate::aura::render_agent_aura_with_fade;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuraState {
    Hidden,
    Active,
    Fading,
}
use crate::avatar_settings::AvatarPopoverTab;
use crate::chat_view::{ChatView, ReviewDiffsRequested, StickyAvatarState};
use crate::model::{AuthorRole, BlockKind, ChatBlockItem, ToolDiff};
use crate::selection::{
    ResolvedSelection, SelectableText, TrackRowBounds, parse_markdown_inline_with_links,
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
        let enforce_avatar_min_h = item.is_first_in_turn && !next_is_same_turn;

        let bottom_pad = if item.is_last_in_turn {
            px(16.)
        } else {
            match item.kind {
                BlockKind::ToolCall | BlockKind::ToolGroup => {
                    if next_is_tool {
                        px(2.)
                    } else if enforce_avatar_min_h {
                        px(0.)
                    } else {
                        px(8.)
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
        let styled = StyledText::new(plain.clone()).with_highlights(base_hl);
        let selectable = SelectableText::new(
            styled,
            item.id,
            idx,
            plain.into(),
            links,
            sel_range,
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
        let styled = StyledText::new(raw.clone()).with_highlights(base_hl);
        let selectable = SelectableText::new(
            styled,
            item.id,
            idx,
            raw.clone().into(),
            Vec::new(),
            sel_range,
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
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(5.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_expanded(idx, cx);
            }))
            .child(div().ml(px(-3.)).child(self.render_chevron(expanded)))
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
        let has_diffs = !item.tool_diffs.is_empty();
        let has_body = has_diffs || !item.tool_detail.is_empty();
        let (added_lines, deleted_lines) = if has_diffs {
            diff_stats(&item.tool_diffs)
        } else {
            (0, 0)
        };
        let header_title = if has_diffs {
            diff_header_label(&item.tool_diffs, &item.tool_title)
        } else {
            item.tool_title.clone()
        };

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
                                    .w(px(68.))
                                    .h(px(19.))
                                    .px(px(6.))
                                    .flex_shrink_0()
                                    .rounded(px(5.))
                                    .bg(v::c(badge_bg))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(img(pill_icon).w(px(11.)).h(px(11.)).flex_shrink_0())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(v::c(badge_fg))
                                            .truncate()
                                            .child(item.code_lang.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font(font("Menlo"))
                                    .text_size(px(12.))
                                    .when(has_diffs, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .text_color(v::c(if has_diffs { v::FG } else { v::MUTED }))
                                    .truncate()
                                    .child(header_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .when(added_lines > 0 || deleted_lines > 0, |d| {
                                        let diffs_for_review = item.tool_diffs.clone();
                                        d.child(
                                            div()
                                                .id(("tc-review", item.id))
                                                .px(px(4.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(v::c(v::HOVER)))
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.stop_propagation();
                                                    cx.emit(ReviewDiffsRequested {
                                                        diffs: diffs_for_review.clone(),
                                                    });
                                                }))
                                                .when(added_lines > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .font(font("Menlo"))
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(rgb(0x4ade80))
                                                            .child(format!("+{added_lines}")),
                                                    )
                                                })
                                                .when(deleted_lines > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .font(font("Menlo"))
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(rgb(0xf87171))
                                                            .child(format!("-{deleted_lines}")),
                                                    )
                                                }),
                                        )
                                    })
                                    .when(in_progress, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(v::c(v::RUN_PILL_FG))
                                                .child("⋯"),
                                        )
                                    })
                                    .when(has_body, |d| {
                                        d.child(self.render_chevron(expanded))
                                    }),
                            ),
                    )
                    .when(expanded && has_body, |d| {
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
        let text_top = (av * 0.5 - 10.25).max(0.0).round();
        let composer_pl = text_pl - 6.0;
        let composer_pt = (text_top - 6.0).max(0.0);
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
                        .mt(px(10.))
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
        let has_diffs = !item.tool_diffs.is_empty();
        let detail = if has_diffs {
            String::new()
        } else if item.code_lang == "Run" && !item.tool_title.trim().is_empty() {
            let cmd = item.tool_title.trim();
            let body = item.tool_detail.trim();
            let prefixed_cmd = format!("$ {cmd}");
            if body.is_empty() || body == cmd || body == prefixed_cmd {
                prefixed_cmd
            } else if let Some(rest) = body
                .strip_prefix(&prefixed_cmd)
                .or_else(|| body.strip_prefix(cmd))
                .map(str::trim_start)
                .filter(|r| !r.is_empty())
            {
                format!("{prefixed_cmd}\n{rest}")
            } else {
                format!("{prefixed_cmd}\n{body}")
            }
        } else {
            item.tool_detail.clone()
        };
        let cache_key_len = if has_diffs {
            item.tool_diffs
                .iter()
                .map(|d| d.path.len() + d.old_text.as_deref().map_or(0, str::len) + d.new_text.len())
                .sum::<usize>()
                + 1
        } else {
            detail.len()
        };
        let file_label = extract_file_label(&item.tool_title, &item.code_lang);

        let mut cache = self.tool_multibuffers.borrow_mut();
        let (view, total_display_lines) = if let Some((cached_len, entity)) = cache.get_mut(&item.id)
        {
            if *cached_len != cache_key_len {
                let dm = if has_diffs {
                    build_tool_diff_display_map(&item.tool_diffs)
                } else {
                    build_tool_display_map(&file_label, &detail)
                };
                let lines = dm.total_display_lines();
                entity.update(cx, |v, cx| v.set_display_map(dm, cx));
                *cached_len = cache_key_len;
                (entity.clone(), lines)
            } else {
                let lines = entity.read(cx).display_map.total_display_lines();
                (entity.clone(), lines)
            }
        } else {
            let dm = if has_diffs {
                build_tool_diff_display_map(&item.tool_diffs)
            } else {
                build_tool_display_map(&file_label, &detail)
            };
            let lines = dm.total_display_lines();
            let theme = self.tool_mb_theme.clone();
            let entity = cx.new(|cx| aera_multibuffer::MultiBufferView::new(dm, theme, cx));
            cache.insert(item.id, (cache_key_len, entity.clone()));
            (entity, lines)
        };

        let line_h = self.tool_mb_theme.line_height;
        let height = (total_display_lines as f32 * line_h).clamp(line_h, 320.0);

        div()
            .id(("tc-mb", item.id))
            .w_full()
            .h(px(height))
            .bg(v::c(v::BG))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(view)
            .into_any_element()
    }
}

fn diff_header_label(diffs: &[ToolDiff], fallback: &str) -> String {
    let first = diffs
        .first()
        .and_then(|d| std::path::Path::new(&d.path).file_name())
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());
    match (first, diffs.len()) {
        (Some(name), 1) => name,
        (Some(name), n) => format!("{name} (+{})", n - 1),
        _ => fallback.to_string(),
    }
}

fn diff_stats(diffs: &[ToolDiff]) -> (usize, usize) {
    let mut added = 0usize;
    let mut deleted = 0usize;
    for d in diffs {
        let (_, a, del) = compute_diff_hunk(d.old_text.as_deref(), &d.new_text);
        added += a;
        deleted += del;
    }
    (added, deleted)
}

fn split_lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    s.lines().collect()
}

fn compute_diff_hunk(
    old_text: Option<&str>,
    new_text: &str,
) -> (aera_multibuffer::DiffHunk, usize, usize) {
    use aera_multibuffer::{DiffHunk, DiffLine, DiffLineKind};

    let new_lines = split_lines(new_text);
    let Some(old_str) = old_text else {
        let lines: Vec<DiffLine> = new_lines
            .iter()
            .enumerate()
            .map(|(i, t)| DiffLine {
                kind: DiffLineKind::Added,
                text: (*t).to_string(),
                old_lineno: None,
                new_lineno: Some(i + 1),
                word_diff_ranges: None,
            })
            .collect();
        let added = lines.len();
        return (
            DiffHunk {
                old_range: 1..1,
                new_range: 1..(added + 1),
                lines,
            },
            added,
            0,
        );
    };

    let old_lines = split_lines(old_str);
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let ctx = 3usize;
    let ctx_start = prefix.saturating_sub(ctx);
    let old_mid_end = old_lines.len() - suffix;
    let new_mid_end = new_lines.len() - suffix;
    let ctx_end_old = (old_mid_end + ctx).min(old_lines.len());

    let mut lines = Vec::new();
    let mut added = 0usize;
    let mut deleted = 0usize;

    for (i, &t) in old_lines[ctx_start..prefix].iter().enumerate() {
        let ln = ctx_start + i + 1;
        lines.push(DiffLine {
            kind: DiffLineKind::Unchanged,
            text: t.to_string(),
            old_lineno: Some(ln),
            new_lineno: Some(ln),
            word_diff_ranges: None,
        });
    }

    let old_mid = &old_lines[prefix..old_mid_end];
    let new_mid = &new_lines[prefix..new_mid_end];

    if old_mid.len() * new_mid.len() <= 250_000 {
        let m = old_mid.len();
        let n = new_mid.len();
        let mut dp = vec![0u32; (m + 1) * (n + 1)];
        let w = n + 1;
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * w + j] = if old_mid[i] == new_mid[j] {
                    dp[(i + 1) * w + (j + 1)] + 1
                } else {
                    dp[(i + 1) * w + j].max(dp[i * w + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < m && j < n {
            if old_mid[i] == new_mid[j] {
                lines.push(DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: old_mid[i].to_string(),
                    old_lineno: Some(prefix + i + 1),
                    new_lineno: Some(prefix + j + 1),
                    word_diff_ranges: None,
                });
                i += 1;
                j += 1;
            } else if dp[(i + 1) * w + j] >= dp[i * w + (j + 1)] {
                lines.push(DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: old_mid[i].to_string(),
                    old_lineno: Some(prefix + i + 1),
                    new_lineno: None,
                    word_diff_ranges: None,
                });
                deleted += 1;
                i += 1;
            } else {
                lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    text: new_mid[j].to_string(),
                    old_lineno: None,
                    new_lineno: Some(prefix + j + 1),
                    word_diff_ranges: None,
                });
                added += 1;
                j += 1;
            }
        }
        while i < m {
            lines.push(DiffLine {
                kind: DiffLineKind::Deleted,
                text: old_mid[i].to_string(),
                old_lineno: Some(prefix + i + 1),
                new_lineno: None,
                word_diff_ranges: None,
            });
            deleted += 1;
            i += 1;
        }
        while j < n {
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                text: new_mid[j].to_string(),
                old_lineno: None,
                new_lineno: Some(prefix + j + 1),
                word_diff_ranges: None,
            });
            added += 1;
            j += 1;
        }
    } else {
        for (i, &t) in old_mid.iter().enumerate() {
            lines.push(DiffLine {
                kind: DiffLineKind::Deleted,
                text: t.to_string(),
                old_lineno: Some(prefix + i + 1),
                new_lineno: None,
                word_diff_ranges: None,
            });
            deleted += 1;
        }
        for (j, &t) in new_mid.iter().enumerate() {
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                text: t.to_string(),
                old_lineno: None,
                new_lineno: Some(prefix + j + 1),
                word_diff_ranges: None,
            });
            added += 1;
        }
    }

    let suffix_ctx = ctx_end_old - old_mid_end;
    for k in 0..suffix_ctx {
        lines.push(DiffLine {
            kind: DiffLineKind::Unchanged,
            text: old_lines[old_mid_end + k].to_string(),
            old_lineno: Some(old_mid_end + k + 1),
            new_lineno: Some(new_mid_end + k + 1),
            word_diff_ranges: None,
        });
    }

    aera_multibuffer::process_word_diffs(&mut lines);
    let hunk = DiffHunk {
        old_range: (ctx_start + 1)..(ctx_end_old + 1),
        new_range: (ctx_start + 1)..(new_mid_end + suffix_ctx + 1),
        lines,
    };
    (hunk, added, deleted)
}

fn build_diff_multibuffer(diffs: &[ToolDiff]) -> (aera_multibuffer::MultiBuffer, usize, usize) {
    let mut mb = aera_multibuffer::MultiBuffer::new();
    let mut total_added = 0usize;
    let mut total_deleted = 0usize;
    for diff in diffs {
        let (hunk, added, deleted) = compute_diff_hunk(diff.old_text.as_deref(), &diff.new_text);
        total_added += added;
        total_deleted += deleted;
        let line_count = hunk.lines.len();
        if line_count == 0 {
            continue;
        }
        let text: String = hunk
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let mut buf = aera_multibuffer::Buffer::from_text(&diff.path, &text);
        buf.total_additions = added;
        buf.total_deletions = deleted;
        let buf_id = mb.add_buffer(buf);
        mb.add_excerpt(aera_multibuffer::Excerpt::new(
            buf_id,
            &diff.path,
            aera_multibuffer::FileDiffStatus::Modified,
            0..line_count,
            Some(hunk),
            true,
        ));
    }
    (mb, total_added, total_deleted)
}

fn build_tool_diff_display_map(diffs: &[ToolDiff]) -> Arc<aera_multibuffer::DisplayMap> {
    let (mb, _, _) = build_diff_multibuffer(diffs);
    Arc::new(aera_multibuffer::DisplayMap::new_headless(mb))
}

pub fn build_review_display_map(
    diffs: &[ToolDiff],
) -> (Arc<aera_multibuffer::DisplayMap>, usize, usize) {
    let (mb, added, deleted) = build_diff_multibuffer(diffs);
    (Arc::new(aera_multibuffer::DisplayMap::new(mb)), added, deleted)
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
    Arc::new(aera_multibuffer::DisplayMap::new_headless(mb))
}
