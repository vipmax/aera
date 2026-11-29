use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, CursorStyle, Focusable,
    FontWeight, HighlightStyle, Hsla, MouseButton, SharedString, StyledText, div, font, img,
    prelude::*, pulsating_between, px, svg,
};

use crate::aura::{AURA_BREATHE_DURATION_MS, render_agent_aura_with_fade};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuraState {
    Hidden,
    Active,
    Fading,
}
use crate::avatar_settings::AvatarPopoverTab;
use crate::chat_view::{
    CachedCodeBlock, CachedTableBlock, CachedTableCell, CachedTextBlock, ChatView, ClearSelection,
    ReviewDiffsRequested, StickyAvatarState,
};
use crate::image_viewer::OpenImageViewerRequested;
use crate::model::{AuthorRole, BlockKind, ChatBlockItem, ToolDiff};
use crate::quote::{
    InlineQuoteDraft, compute_text_split_plan, extract_focused_quote, slice_highlights_for_segment,
    slice_links_for_segment, slice_range_for_segment,
};
use crate::selection::{
    ResolvedSelection, SelectableText, TrackQuoteBounds, TrackRowBounds,
    parse_markdown_inline_with_links_streaming_themed,
};
use crate::text_input::{
    INLINE_IMAGE_FALLBACK_SIZE, INLINE_ZOOM_SNAP_CLICK, INLINE_ZOOM_SNAP_GESTURE, INLINE_ZOOM_STEP,
    build_inline_image_container, compute_inline_zoom_bounds, fit_inline_image_size,
    inline_zoom_factor_from_pinch, inline_zoom_factor_from_scroll, render_inline_image_zoom_pill,
    scaled_inline_image_size,
};
use crate::theme::{CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, ChatTheme};

const READ_PILL_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M4.5 2.5 H9.5 L12 5 V13.5 H4.5 Z M9 2.5 V5.5 H12 M6.2 8.2 H10.2 M6.2 10.8 H9.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const SEARCH_PILL_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="7" cy="7" r="4" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M10.2 10.2 L13.2 13.2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"##;
const EDIT_PILL_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M10.8 2.8 L13.2 5.2 L5.8 12.6 L2.8 13.2 L3.4 10.2 Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const RUN_PILL_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="2" y="3" width="12" height="10" rx="2" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M4.8 6.5 L7.2 8.3 L4.8 10.1 M8.4 10.2 H11" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;

fn normalize_code_language(lang: &str) -> &'static str {
    let trimmed = lang.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "rust" | "rs" => "rust",
        "swift" => "swift",
        "typescript" | "ts" | "tsx" => "typescript",
        "javascript" | "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "python" | "py" => "python",
        "go" | "golang" => "go",
        "c" => "c",
        "cpp" | "c++" | "cc" | "cxx" => "cpp",
        "java" => "java",
        "kotlin" | "kt" => "kotlin",
        "ruby" | "rb" => "ruby",
        "shell" | "sh" | "bash" | "zsh" => "shell",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" => "html",
        "css" | "scss" | "sass" | "less" => "css",
        "markdown" | "md" => "markdown",
        "diff" | "patch" => "diff",
        "" => "plaintext",
        _ => aera_multibuffer::SyntaxHighlighter::detect_language(&format!("code.{trimmed}")),
    }
}

fn token_highlight_style(token: aera_multibuffer::TokenType, theme: &ChatTheme) -> HighlightStyle {
    use aera_multibuffer::TokenType;
    let syntax = &theme.syntax;
    let color = match token {
        TokenType::Plain => theme.text,
        TokenType::Keyword => syntax.syn_keyword.into(),
        TokenType::Type => syntax.syn_type.into(),
        TokenType::Function => syntax.syn_function.into(),
        TokenType::String => syntax.syn_string.into(),
        TokenType::Number => syntax.syn_number.into(),
        TokenType::Comment => syntax.syn_comment.into(),
        TokenType::Property => syntax.syn_property.into(),
        TokenType::Operator => syntax.syn_operator.into(),
        TokenType::Punctuation => syntax.syn_punctuation.into(),
    };
    HighlightStyle {
        color: Some(color),
        ..Default::default()
    }
}

fn highlight_code_block(
    raw: &str,
    code_lang: &str,
    theme: &ChatTheme,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    if raw.is_empty() {
        return Vec::new();
    }
    let lang = normalize_code_language(code_lang);
    let default_style = HighlightStyle {
        color: Some(theme.text),
        ..Default::default()
    };

    let mut out = Vec::new();
    let mut line_start = 0;
    for line_with_nl in raw.split_inclusive('\n') {
        let line_content = line_with_nl.trim_end_matches(['\n', '\r']);
        let spans = aera_multibuffer::SyntaxHighlighter::tokenize(line_content, lang);
        let mut cursor = 0;
        for span in spans {
            let start = span.range.start.min(line_content.len());
            let end = span.range.end.min(line_content.len());
            if start > cursor {
                out.push((line_start + cursor..line_start + start, default_style));
            }
            if end > start {
                out.push((
                    line_start + start..line_start + end,
                    token_highlight_style(span.token_type, theme),
                ));
                cursor = end;
            }
        }
        if cursor < line_with_nl.len() {
            out.push((
                line_start + cursor..line_start + line_with_nl.len(),
                default_style,
            ));
        }
        line_start += line_with_nl.len();
    }
    out
}

type CachedTextRender = (
    SharedString,
    Vec<(std::ops::Range<usize>, HighlightStyle)>,
    Vec<crate::selection::MarkdownLink>,
);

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
            .bg(self.theme.surface)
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
                    &self.theme,
                ))
                .child(avatar_circle)
                .into_any_element()
        } else {
            avatar_circle.into_any_element()
        }
    }

    fn render_chevron(&self, expanded: bool) -> AnyElement {
        let bytes = if expanded {
            CHEVRON_DOWN_SVG
        } else {
            CHEVRON_RIGHT_SVG
        };
        svg()
            .data(bytes)
            .size(px(12.))
            .flex_shrink_0()
            .text_color(self.theme.dim)
            .into_any_element()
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
        let text_top = (av * 0.5 - 10.0).max(0.0);
        let body_top_pad = if item.is_first_in_turn {
            match item.kind {
                BlockKind::Heading => px((av * 0.5 - 11.0).max(0.0)),
                BlockKind::ToolGroup | BlockKind::ToolCall | BlockKind::Thought => {
                    px((text_top - 2.0).max(0.0))
                }
                BlockKind::EditedFiles => px((text_top - 4.0).max(0.0)),
                BlockKind::Code | BlockKind::Table | BlockKind::Plan => {
                    px((text_top - 9.0).max(0.0))
                }
                _ => px(text_top.round()),
            }
        } else if item.kind == BlockKind::EditedFiles {
            px(4.)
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
                BlockKind::Code | BlockKind::Table | BlockKind::Plan => px(8.),
                _ => px(6.),
            }
        };

        let body: AnyElement = match item.kind {
            BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
                self.render_text_block(idx, item, resolved_sel, cx)
            }
            BlockKind::Quote => self.render_quote_block(idx, item, resolved_sel, cx),
            BlockKind::Code => self.render_code_block(idx, item, resolved_sel, cx),
            BlockKind::Table => self.render_table_block(idx, item, resolved_sel, cx),
            BlockKind::ToolGroup => self.render_tool_group(idx, item, cx),
            BlockKind::ToolCall => self.render_tool_call(idx, item, cx),
            BlockKind::Thought => self.render_thought(idx, item, cx),
            BlockKind::Plan => self.render_plan_block(item),
            BlockKind::Image => self.render_image_block(item, cx),
            BlockKind::EditedFiles => self.render_edited_files_card(item, cx),
            BlockKind::Loading => div()
                .text_size(px(13.5))
                .text_color(self.theme.muted)
                .child("Thinking...")
                .with_animation(
                    ("agent-loading-pulse", item.id),
                    Animation::new(Duration::from_millis(AURA_BREATHE_DURATION_MS))
                        .repeat_synced()
                        .with_easing(pulsating_between(0.0, 1.0)),
                    |el, t| el.opacity(0.35 + 0.60 * t),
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
        let has_user_checkpoint = item.author == AuthorRole::User
            && self.turn_diff_backend.is_some()
            && self.model.checkpoint_for_turn(item.turn_id).is_some();
        let max_content_width = match item.kind {
            BlockKind::ToolCall
            | BlockKind::ToolGroup
            | BlockKind::Code
            | BlockKind::Table
            | BlockKind::EditedFiles
            | BlockKind::Thought => self.layout_widths.tool_max_width,
            BlockKind::Text
            | BlockKind::Heading
            | BlockKind::ListItem
            | BlockKind::Quote
            | BlockKind::Plan
            | BlockKind::Image
            | BlockKind::Loading => self.layout_widths.text_max_width,
        };
        let user_turn_id = item.turn_id;
        let row_div = div()
            .w_full()
            .min_w_0()
            .relative()
            .when(has_user_checkpoint, |d| {
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.open_checkpoint_menu(user_turn_id, ev.position, cx);
                    }),
                )
            })
            .when(idx == 0, |d| d.pt(px(14.)))
            .pb(bottom_pad)
            .px(px(18.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .when(enforce_avatar_min_h, |d| d.min_h(px(av)))
                    .when(show_inline_avatar, |d| {
                        d.child(div().absolute().left_0().top_0().child(
                            self.render_avatar_with_aura(
                                &item.author,
                                aura_state,
                                format!("chat-inline-aura-{}", item.turn_id),
                                cx,
                            ),
                        ))
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl(px(text_pl))
                            .pr(px(12.))
                            .pt(body_top_pad)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .when_some(max_content_width, |d, w| d.max_w(px(w)))
                                    .flex()
                                    .flex_col()
                                    .child(body),
                            ),
                    ),
            );
        TrackRowBounds::new(idx, self.rendered_row_bounds.clone(), row_div).into_any_element()
    }

    fn cached_text_render(
        &self,
        item: &ChatBlockItem,
        is_heading: bool,
        allow_incomplete_links: bool,
        base_color: Hsla,
        bold_color: Hsla,
    ) -> CachedTextRender {
        let mut cache = self.text_render_cache.borrow_mut();
        if let Some(entry) = cache.get(&item.id)
            && entry.is_heading == is_heading
            && entry.allow_incomplete_links == allow_incomplete_links
            && entry.base_color == base_color
            && entry.bold_color == bold_color
            && entry.source == item.markdown
        {
            return (
                entry.plain.clone(),
                entry.highlights.clone(),
                entry.links.clone(),
            );
        }
        if cache.len() > self.model.items.len() + 64 {
            cache.clear();
        }
        let (plain_str, highlights, links) = parse_markdown_inline_with_links_streaming_themed(
            &item.markdown,
            base_color,
            bold_color,
            self.theme.info,
            self.theme.success,
            self.theme.control,
            allow_incomplete_links,
        );
        let plain: SharedString = plain_str.into();
        cache.insert(
            item.id,
            CachedTextBlock {
                source: item.markdown.clone(),
                is_heading,
                allow_incomplete_links,
                base_color,
                bold_color,
                plain: plain.clone(),
                highlights: highlights.clone(),
                links: links.clone(),
            },
        );
        (plain, highlights, links)
    }

    fn cached_code_render(
        &self,
        item: &ChatBlockItem,
    ) -> (
        SharedString,
        SharedString,
        Vec<(std::ops::Range<usize>, HighlightStyle)>,
    ) {
        let mut cache = self.code_render_cache.borrow_mut();
        if let Some(entry) = cache.get(&item.id)
            && entry.code_lang == item.code_lang
            && entry.raw_text.as_ref() == item.raw_text
        {
            return (
                entry.raw_text.clone(),
                entry.lang_upper.clone(),
                entry.highlights.clone(),
            );
        }
        if cache.len() > self.model.items.len() + 64 {
            cache.clear();
        }
        let raw_text: SharedString = item.raw_text.clone().into();
        let lang_upper: SharedString = item.code_lang.to_uppercase().into();
        let highlights = highlight_code_block(&item.raw_text, &item.code_lang, &self.theme);
        cache.insert(
            item.id,
            CachedCodeBlock {
                raw_text: raw_text.clone(),
                code_lang: item.code_lang.clone(),
                lang_upper: lang_upper.clone(),
                highlights: highlights.clone(),
            },
        );
        (raw_text, lang_upper, highlights)
    }

    fn cached_table_render(
        &self,
        item: &ChatBlockItem,
        allow_incomplete_links: bool,
    ) -> Option<Rc<CachedTableBlock>> {
        let header_color = self.theme.fg;
        let body_color = self.theme.text;
        let bold_color = self.theme.fg;
        {
            let cache = self.table_render_cache.borrow();
            if let Some(entry) = cache.get(&item.id)
                && entry.allow_incomplete_links == allow_incomplete_links
                && entry.header_color == header_color
                && entry.body_color == body_color
                && entry.bold_color == bold_color
                && entry.source == item.markdown
            {
                return Some(entry.clone());
            }
        }

        let layout = crate::selection::build_table_layout(
            &item.markdown,
            header_color,
            body_color,
            bold_color,
            self.theme.info,
            self.theme.success,
            self.theme.control,
            allow_incomplete_links,
        )?;

        let to_cached = |cells: Vec<crate::selection::TableCellLayout>| -> Vec<CachedTableCell> {
            cells
                .into_iter()
                .map(|c| CachedTableCell {
                    plain: c.plain.into(),
                    highlights: c.highlights,
                    links: c.links,
                    base_offset: c.base_offset,
                })
                .collect()
        };

        let cached = Rc::new(CachedTableBlock {
            source: item.markdown.clone(),
            allow_incomplete_links,
            header_color,
            body_color,
            bold_color,
            alignments: layout.alignments,
            header_cells: to_cached(layout.header_cells),
            body_rows: layout.body_rows.into_iter().map(to_cached).collect(),
            plain_len: layout.plain_text.len(),
        });

        let mut cache = self.table_render_cache.borrow_mut();
        if cache.len() > self.model.items.len() + 64 {
            cache.clear();
        }
        cache.insert(item.id, cached.clone());
        Some(cached)
    }

    fn inline_drafts_for_item(&self, item_id: u64) -> Vec<&InlineQuoteDraft> {
        self.inline_quote_drafts
            .iter()
            .filter(|d| d.multibuffer.is_none() && d.terminal.is_none() && d.item_id == item_id)
            .collect()
    }

    fn render_inline_quote_composer(
        &self,
        draft: &InlineQuoteDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let draft_id = draft.id;
        let disconnected = self.is_acp_session && self.acp_cmd_tx.is_none();
        let will_queue = self.is_connecting
            || self.model.is_streaming
            || self.pending_replay_clear
            || self.pending_permission.is_some();
        let can_submit = !disconnected
            && (!draft.input.read(cx).parts().is_empty()
                || !self.input_state.read(cx).parts().is_empty()
                || self.has_sendable_inline_quotes(cx));
        let send_label = if will_queue { "Queue" } else { "Send" };

        let preview_raw = draft
            .selected_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let hint_text: SharedString = if preview_raw.is_empty() {
            "Reply to selection".into()
        } else {
            format!("Reply to \"{preview_raw}\"").into()
        };

        let send_hover_bg = t.accent_tint_hover_bg;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;

        let card = div()
            .id(("inline-quote-card", draft_id))
            .w_full()
            .my(px(8.))
            .pl(px(6.))
            .pr(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(t.surface)
            .flex()
            .flex_row()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drop({
                let input = draft.input.clone();
                cx.listener(move |_, paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    input.update(cx, |inp, cx| {
                        inp.insert_image_paths(paths, window, cx);
                    });
                })
            })
            .capture_action(cx.listener(move |this, _: &ClearSelection, window, cx| {
                this.dismiss_inline_quote(draft_id, Some(window), cx);
                cx.stop_propagation();
            }))
            .capture_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                div()
                    .w(px(3.))
                    .self_stretch()
                    .my(px(2.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(t.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        img(self.user_avatar.clone())
                                            .w(px(16.))
                                            .h(px(16.))
                                            .rounded_full()
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.muted)
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(hint_text),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .id(("iq-send", draft_id))
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded(px(5.))
                                            .bg(if can_submit {
                                                t.accent_tint_bg
                                            } else {
                                                t.control
                                            })
                                            .border_1()
                                            .border_color(if can_submit {
                                                t.accent_tint_border
                                            } else {
                                                t.border
                                            })
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if can_submit { t.accent } else { t.dim })
                                            .when(can_submit, |d| {
                                                d.cursor_pointer()
                                                    .hover(move |s| s.bg(send_hover_bg))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.submit_inline_quotes(cx);
                                                        }),
                                                    )
                                            })
                                            .child(send_label),
                                    )
                                    .child(
                                        div()
                                            .id(("iq-cancel", draft_id))
                                            .px(px(5.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .text_size(px(12.))
                                            .text_color(t.dim)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.dismiss_inline_quote(
                                                        draft_id,
                                                        Some(window),
                                                        cx,
                                                    );
                                                }),
                                            )
                                            .child("×"),
                                    ),
                            ),
                    )
                    .child(div().w_full().min_w_0().child(draft.input.clone())),
            );
        TrackQuoteBounds::new(draft_id, self.rendered_inline_quote_bounds.clone(), card)
            .into_any_element()
    }

    fn render_split_text_body(
        &self,
        idx: usize,
        item_id: u64,
        content: CachedTextRender,
        extra_quote_ranges: Vec<std::ops::Range<usize>>,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (plain, base_hl, links) = content;
        let drafts = self.inline_drafts_for_item(item_id);
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, plain.len()));

        if drafts.is_empty() {
            let styled = StyledText::new(plain.clone()).with_highlights(base_hl);
            return SelectableText::new(
                styled,
                item_id,
                idx,
                plain,
                links,
                sel_range,
                self.rendered_texts.clone(),
            )
            .with_quote_ranges(extra_quote_ranges)
            .with_search_results(self.active_search_results())
            .into_any_element();
        }

        let draft_ranges: Vec<(u64, std::ops::Range<usize>)> = drafts
            .iter()
            .map(|d| (d.id, d.selected_range.clone()))
            .collect();
        let plan = compute_text_split_plan(plain.as_ref(), &draft_ranges);
        let search_results = self.active_search_results();

        let mut children: Vec<AnyElement> = Vec::with_capacity(plan.len() * 2);
        for seg in plan {
            if let Some(seg_range) = seg.text_range {
                let seg_plain: SharedString = plain[seg_range.clone()].to_string().into();
                let seg_hl = slice_highlights_for_segment(&base_hl, &seg_range);
                let seg_links = slice_links_for_segment(&links, &seg_range);
                let seg_sel = slice_range_for_segment(sel_range.clone(), &seg_range);
                let mut seg_quotes: Vec<std::ops::Range<usize>> = extra_quote_ranges
                    .iter()
                    .filter_map(|r| slice_range_for_segment(Some(r.clone()), &seg_range))
                    .collect();
                seg_quotes.extend(drafts.iter().filter_map(|d| {
                    slice_range_for_segment(Some(d.selected_range.clone()), &seg_range)
                }));

                let styled = StyledText::new(seg_plain.clone()).with_highlights(seg_hl);
                let selectable = SelectableText::new(
                    styled,
                    item_id,
                    idx,
                    seg_plain,
                    seg_links,
                    seg_sel,
                    self.rendered_texts.clone(),
                )
                .with_base_offset(seg_range.start)
                .with_quote_ranges(seg_quotes)
                .with_search_results(search_results.clone());

                children.push(div().w_full().child(selectable).into_any_element());
            }

            for draft_id in seg.draft_ids_after {
                if let Some(draft) = drafts.iter().copied().find(|d| d.id == draft_id) {
                    children.push(self.render_inline_quote_composer(draft, cx));
                }
            }
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .children(children)
            .into_any_element()
    }

    fn render_text_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_heading = item.kind == BlockKind::Heading;
        let (text_size, line_h, weight, base_color) = if is_heading {
            (px(15.5), px(22.), FontWeight::SEMIBOLD, self.theme.fg)
        } else {
            (px(13.5), px(20.), FontWeight::NORMAL, self.theme.text)
        };
        let allow_incomplete_links = self.model.is_streaming && idx + 1 == self.model.items.len();
        let rendered = self.cached_text_render(
            item,
            is_heading,
            allow_incomplete_links,
            base_color,
            self.theme.fg,
        );
        let body =
            self.render_split_text_body(idx, item.id, rendered, Vec::new(), resolved_sel, cx);
        div()
            .id(("txt-row", item.id))
            .w_full()
            .when(is_heading && !item.is_first_in_turn, |d| d.pt(px(4.)))
            .text_size(text_size)
            .line_height(line_h)
            .font_weight(weight)
            .text_color(base_color)
            .child(body)
            .into_any_element()
    }

    fn render_quote_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let (content, extra_quote_ranges) =
            if let Some(focused) = extract_focused_quote(&item.raw_text) {
                let text: SharedString = focused.context_text.into();
                let mut hl = Vec::new();
                let mut quotes = Vec::new();
                if let Some(r) = focused.highlight_range {
                    if r.start > 0 {
                        hl.push((
                            0..r.start,
                            HighlightStyle {
                                color: Some(t.muted),
                                ..Default::default()
                            },
                        ));
                    }
                    hl.push((
                        r.clone(),
                        HighlightStyle {
                            color: Some(t.fg),
                            font_weight: Some(FontWeight::MEDIUM),
                            ..Default::default()
                        },
                    ));
                    if r.end < text.len() {
                        hl.push((
                            r.end..text.len(),
                            HighlightStyle {
                                color: Some(t.muted),
                                ..Default::default()
                            },
                        ));
                    }
                    quotes.push(r);
                } else if !text.is_empty() {
                    hl.push((
                        0..text.len(),
                        HighlightStyle {
                            color: Some(t.text),
                            ..Default::default()
                        },
                    ));
                }
                ((text, hl, Vec::new()), quotes)
            } else {
                (
                    self.cached_text_render(item, false, false, t.muted, t.text),
                    Vec::new(),
                )
            };

        let quote_content = self.render_split_text_body(
            idx,
            item.id,
            content,
            extra_quote_ranges,
            resolved_sel,
            cx,
        );

        div()
            .id(("quote-row", item.id))
            .w_full()
            .pl(px(6.))
            .pr(px(10.))
            .py(px(6.))
            .rounded(px(7.))
            .bg(t.surface)
            .flex()
            .flex_row()
            .gap(px(8.))
            .child(
                div()
                    .w(px(3.))
                    .self_stretch()
                    .my(px(2.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(t.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(px(19.5))
                    .text_color(t.muted)
                    .child(quote_content),
            )
            .into_any_element()
    }

    fn render_code_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let accent = t.accent;
        let (raw, lang, base_hl) = self.cached_code_render(item);
        let raw_for_copy = raw.clone();
        let drafts = self.inline_drafts_for_item(item.id);
        let quote_ranges: Vec<std::ops::Range<usize>> =
            drafts.iter().map(|d| d.selected_range.clone()).collect();
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, raw.len()));
        let styled = StyledText::new(raw.clone()).with_highlights(base_hl);
        let selectable = SelectableText::new(
            styled,
            item.id,
            idx,
            raw,
            Vec::new(),
            sel_range,
            self.rendered_texts.clone(),
        )
        .with_quote_ranges(quote_ranges)
        .with_search_results(self.active_search_results());

        let code_card = div()
            .w_full()
            .rounded(px(10.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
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
                    .child(div().text_xs().text_color(t.dim).child(lang))
                    .child(
                        div()
                            .id(("copy-code", item.id))
                            .text_xs()
                            .text_color(t.muted)
                            .hover(move |s| s.text_color(accent))
                            .cursor_pointer()
                            .child("Copy")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    raw_for_copy.to_string(),
                                ));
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
                    .text_color(t.text)
                    .child(selectable),
            );

        if drafts.is_empty() {
            return code_card.into_any_element();
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(code_card)
            .children(
                drafts
                    .into_iter()
                    .map(|draft| self.render_inline_quote_composer(draft, cx)),
            )
            .into_any_element()
    }

    fn render_table_block(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let allow_incomplete_links = self.model.is_streaming && idx + 1 == self.model.items.len();
        let Some(table) = self.cached_table_render(item, allow_incomplete_links) else {
            return self.render_text_block(idx, item, resolved_sel, cx);
        };
        let col_count = table.alignments.len();
        if col_count == 0 {
            return self.render_text_block(idx, item, resolved_sel, cx);
        }

        let t = &self.theme;
        let drafts = self.inline_drafts_for_item(item.id);
        let search_results = self.active_search_results();
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, table.plain_len));

        let header_bg = t.surface;
        let zebra_bg = t.bg.blend(t.fg.alpha(0.025));
        let border_color = t.border;

        let make_cell =
            |row_ix: usize, col_ix: usize, is_header: bool, cell: &CachedTableCell| -> AnyElement {
                let align = table
                    .alignments
                    .get(col_ix)
                    .copied()
                    .unwrap_or(crate::markdown::TableAlign::None);
                let cell_end = cell.base_offset + cell.plain.len();
                let cell_range = cell.base_offset..cell_end;
                let cell_sel = slice_range_for_segment(sel_range.clone(), &cell_range);
                let cell_quotes: Vec<std::ops::Range<usize>> = drafts
                    .iter()
                    .filter_map(|d| {
                        slice_range_for_segment(Some(d.selected_range.clone()), &cell_range)
                    })
                    .collect();

                let styled =
                    StyledText::new(cell.plain.clone()).with_highlights(cell.highlights.clone());
                let selectable = SelectableText::new(
                    styled,
                    item.id,
                    idx,
                    cell.plain.clone(),
                    cell.links.clone(),
                    cell_sel,
                    self.rendered_texts.clone(),
                )
                .with_base_offset(cell.base_offset)
                .with_quote_ranges(cell_quotes)
                .with_search_results(search_results.clone());

                let inner = div()
                    .w_full()
                    .min_w_0()
                    .max_w(px(420.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .when(align == crate::markdown::TableAlign::Center, |d| {
                        d.text_center()
                    })
                    .when(align == crate::markdown::TableAlign::Right, |d| {
                        d.text_right()
                    })
                    .child(selectable);

                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(6.))
                    .when(col_ix > 0, |d| d.border_l_1())
                    .when(row_ix > 0, |d| d.border_t_1())
                    .border_color(border_color)
                    .when(is_header, |d| d.bg(header_bg))
                    .when(!is_header && row_ix.is_multiple_of(2), |d| d.bg(zebra_bg))
                    .when(align == crate::markdown::TableAlign::Center, |d| {
                        d.items_center()
                    })
                    .when(align == crate::markdown::TableAlign::Right, |d| {
                        d.items_end()
                    })
                    .text_size(px(13.))
                    .line_height(px(18.5))
                    .font_weight(if is_header {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_header { t.fg } else { t.text })
                    .child(inner)
                    .into_any_element()
            };

        let mut grid = div()
            .flex_none()
            .grid()
            .grid_cols_max_content(col_count as u16);

        for (col_ix, cell) in table.header_cells.iter().enumerate() {
            grid = grid.child(make_cell(0, col_ix, true, cell));
        }
        for (body_ix, row) in table.body_rows.iter().enumerate() {
            let row_ix = body_ix + 1;
            for (col_ix, cell) in row.iter().enumerate() {
                grid = grid.child(make_cell(row_ix, col_ix, false, cell));
            }
        }

        let table_card = div().w_full().min_w_0().flex().child(
            div()
                .id(("tbl-frame", item.id))
                .max_w_full()
                .min_w_0()
                .rounded(px(8.))
                .border_1()
                .border_color(border_color)
                .bg(t.bg)
                .overflow_hidden()
                .child(
                    div()
                        .id(("tbl-scroll", item.id))
                        .flex()
                        .max_w_full()
                        .min_w_0()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .child(grid),
                ),
        );

        if drafts.is_empty() {
            return table_card.into_any_element();
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(table_card)
            .children(
                drafts
                    .into_iter()
                    .map(|draft| self.render_inline_quote_composer(draft, cx)),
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
        let is_active = self.model.is_tool_group_active(item.group_id);
        let display_title = tool_group_display_title(&item.tool_title, is_active);
        let header_content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .ml(px(-3.))
                    .flex_shrink_0()
                    .child(self.render_chevron(expanded)),
            )
            .child(
                div()
                    .min_w_0()
                    .font(font("Menlo"))
                    .text_size(px(12.))
                    .text_color(if is_active {
                        self.theme.muted
                    } else {
                        self.theme.dim
                    })
                    .truncate()
                    .child(display_title),
            );
        let header_el: AnyElement = if is_active {
            header_content
                .with_animation(
                    ("tool-group-pulse", item.id),
                    Animation::new(Duration::from_millis(AURA_BREATHE_DURATION_MS))
                        .repeat_synced()
                        .with_easing(pulsating_between(0.0, 1.0)),
                    |el, t| el.opacity(0.35 + 0.60 * t),
                )
                .into_any_element()
        } else {
            header_content.into_any_element()
        };
        div()
            .id(("tg", item.id))
            .w_full()
            .h(px(22.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_expanded(idx, cx);
            }))
            .child(header_el)
            .into_any_element()
    }

    fn render_tool_call(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let expanded = item.expanded;
        let indented = item.group_id > 0;
        let (badge_bg, badge_fg) = match item.code_lang.as_str() {
            "Read" => (t.success_bg, t.success),
            "Search" => (t.info_bg, t.info),
            "Edit" => (t.accent_tint_bg, t.accent),
            _ => (t.purple_bg, t.purple),
        };
        let hover_bg = t.hover;
        let pill_icon_svg = tool_pill_icon_svg(&item.code_lang);
        let has_diffs = !item.tool_diffs.is_empty();
        let has_body = has_diffs || !item.tool_detail.is_empty();
        let (added_lines, deleted_lines) = item
            .tool_diffs
            .iter()
            .fold((0usize, 0usize), |(a, d), diff| {
                (a + diff.added_lines, d + diff.deleted_lines)
            });
        let header_title = single_line_header(&if has_diffs {
            diff_header_label(&item.tool_diffs, &item.tool_title)
        } else {
            item.tool_title.clone()
        });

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
                                    .bg(badge_bg)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        svg()
                                            .data(pill_icon_svg)
                                            .size(px(11.))
                                            .flex_shrink_0()
                                            .text_color(badge_fg),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(badge_fg)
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
                                    .text_color(if has_diffs { t.fg } else { t.muted })
                                    .whitespace_nowrap()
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
                                        let tool_turn_id = item.turn_id;
                                        d.child(
                                            div()
                                                .id(("tc-review", item.id))
                                                .px(px(4.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg))
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let turn_label = this
                                                        .model
                                                        .preceding_user_turn_text(tool_turn_id);
                                                    cx.emit(ReviewDiffsRequested {
                                                        diffs: diffs_for_review.clone(),
                                                        raw_patch: None,
                                                        focus_path: None,
                                                        turn_label,
                                                        turn_key: None,
                                                        is_live_update: false,
                                                    });
                                                }))
                                                .when(added_lines > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .font(font("Menlo"))
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(self.tool_mb_theme.fg_added)
                                                            .child(format!("+{added_lines}")),
                                                    )
                                                })
                                                .when(deleted_lines > 0, |el| {
                                                    el.child(
                                                        div()
                                                            .font(font("Menlo"))
                                                            .text_size(px(11.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(
                                                                self.tool_mb_theme.fg_deleted,
                                                            )
                                                            .child(format!("-{deleted_lines}")),
                                                    )
                                                }),
                                        )
                                    })
                                    .when(has_body, |d| d.child(self.render_chevron(expanded))),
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
        let t = &self.theme;
        let surface = t.surface;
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
                    .hover(move |s| s.bg(surface))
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
                            .bg(t.control)
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.muted)
                                    .child("Thought"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.muted)
                            .whitespace_nowrap()
                            .truncate()
                            .child(single_line_header(&item.tool_title)),
                    )
                    .child(self.render_chevron(expanded)),
            )
            .when(expanded && !item.tool_detail.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .rounded(px(7.))
                        .bg(t.surface)
                        .border_1()
                        .border_color(t.border)
                        .p(px(8.))
                        .text_size(px(12.))
                        .text_color(t.muted)
                        .child(item.tool_detail.clone()),
                )
            })
            .into_any_element()
    }

    fn render_edited_files_card(&self, item: &ChatBlockItem, cx: &mut Context<Self>) -> AnyElement {
        let Some(summary) = item.edited_files.as_ref() else {
            return div().into_any_element();
        };
        let t = &self.theme;
        let item_id = item.id;
        let is_live_streaming = self.model.active_streaming_turn_id() == Some(item.turn_id);
        let is_reverting = self.reverting_item_ids.contains(&item_id);
        let is_reverted = summary.is_reverted || summary.checkpoint_reverted;
        let show_revert_btn =
            self.turn_diff_backend.is_some() && !is_live_streaming && summary.can_undo_or_redo();
        let show_review_btn = !summary.files.is_empty();
        let total_additions = summary.total_additions();
        let total_deletions = summary.total_deletions();
        let show_header_stats = !is_reverted && (total_additions > 0 || total_deletions > 0);

        let card_bg = t.bg.blend(t.accent.alpha(0.06));
        let card_border = t.bg.blend(t.accent.alpha(0.24));
        let btn_bg = t.bg.blend(t.fg.alpha(0.06));
        let btn_hover = t.bg.blend(t.fg.alpha(0.12));
        let btn_border = t.fg.alpha(0.08);
        let row_hover = t.fg.alpha(0.05);
        let divider_bg = t.fg.alpha(0.08);

        let fg_added: Hsla = self.tool_mb_theme.fg_added.into();
        let fg_deleted: Hsla = self.tool_mb_theme.fg_deleted.into();
        let revert_label = if is_reverting {
            if is_reverted {
                "Redoing..."
            } else {
                "Undoing..."
            }
        } else if is_reverted {
            "Redo"
        } else {
            "Undo"
        };
        let revert_color = if is_reverting {
            t.muted
        } else if is_reverted {
            t.info
        } else {
            fg_deleted
        };

        let mut card = div()
            .id(("edited-files-card", item_id))
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(card_border)
            .bg(card_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_reverted { t.muted } else { t.fg })
                            .truncate()
                            .child(summary.display_title()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(show_revert_btn, |d| {
                                d.child(
                                    div()
                                        .id(("ef-revert", item_id))
                                        .h(px(24.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .bg(btn_bg)
                                        .border_1()
                                        .border_color(btn_border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(!is_reverting, |btn| {
                                            btn.cursor_pointer().hover(move |s| s.bg(btn_hover))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_revert_edited_files(item_id, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(revert_color)
                                                .child(revert_label),
                                        ),
                                )
                            })
                            .when(show_review_btn, |d| {
                                d.child(
                                    div()
                                        .id(("ef-review", item_id))
                                        .h(px(24.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .bg(btn_bg)
                                        .border_1()
                                        .border_color(btn_border)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(btn_hover))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.review_edited_files(item_id, None, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.fg)
                                                .child("Review"),
                                        ),
                                )
                            })
                            .when(show_header_stats, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .when(total_additions > 0, |el| {
                                            el.child(
                                                div()
                                                    .font(font("Menlo"))
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(fg_added)
                                                    .child(format!("+{total_additions}")),
                                            )
                                        })
                                        .when(total_deletions > 0, |el| {
                                            el.child(
                                                div()
                                                    .font(font("Menlo"))
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(fg_deleted)
                                                    .child(format!("-{total_deletions}")),
                                            )
                                        }),
                                )
                            }),
                    ),
            );

        if !summary.files.is_empty() {
            card = card.child(div().h(px(1.)).mx(px(10.)).bg(divider_bg));
            let mut rows = div()
                .w_full()
                .px(px(4.))
                .py(px(4.))
                .flex()
                .flex_col()
                .gap(px(2.));
            for (file_ix, file) in summary.files.iter().enumerate() {
                let filename = file.filename().to_string();
                let dir = file.directory();
                let file_path = file.path.clone();
                let file_icon = self.file_icon_renderer.as_ref().map(|render_icon| {
                    render_icon(
                        &file.path,
                        13.0,
                        if is_reverted { t.muted } else { t.dim }.into(),
                    )
                });
                let show_row_stats = !is_reverted && (file.additions > 0 || file.deletions > 0);
                let row_id = SharedString::from(format!("ef-row-{item_id}-{file_ix}"));

                rows = rows.child(
                    div()
                        .id(row_id)
                        .w_full()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(row_hover))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.review_edited_files(item_id, Some(file_path.clone()), cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .when_some(file_icon, |d, icon| d.child(icon))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font(font("Menlo"))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_reverted { t.muted } else { t.fg })
                                        .whitespace_nowrap()
                                        .child(filename),
                                )
                                .when(!dir.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font(font("Menlo"))
                                            .text_size(px(11.5))
                                            .text_color(t.muted)
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(dir),
                                    )
                                }),
                        )
                        .when(show_row_stats, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .when(file.additions > 0, |el| {
                                        el.child(
                                            div()
                                                .font(font("Menlo"))
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg_added)
                                                .child(format!("+{}", file.additions)),
                                        )
                                    })
                                    .when(file.deletions > 0, |el| {
                                        el.child(
                                            div()
                                                .font(font("Menlo"))
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg_deleted)
                                                .child(format!("-{}", file.deletions)),
                                        )
                                    }),
                            )
                        }),
                );
            }
            card = card.child(rows);
        }

        card.into_any_element()
    }

    pub fn render_composer_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let row_idx = self.model.items.len();
        let av = self.avatar_size;
        let text_pl = av + 14.0;
        let text_top = (av * 0.5 - 10.0).max(0.0).round();
        let composer_pl = text_pl - 6.0;
        let composer_pt = (text_top - 6.0).max(0.0);
        let text_max_width = self.layout_widths.text_max_width;

        let ordered_drafts = self.ordered_inline_quote_drafts();
        let has_inline_drafts = !ordered_drafts.is_empty();
        let has_main_input_content = !self.input_state.read(cx).value().trim().is_empty()
            || !self.input_state.read(cx).images().is_empty();

        let mut composer_blocks: Vec<AnyElement> = Vec::new();
        for draft in ordered_drafts {
            let draft_id = draft.id;
            let composer_input = draft.composer_input.clone();
            composer_blocks.push(self.render_composer_quote_badge(draft, cx));
            composer_blocks.push(
                div()
                    .id(("composer-iq-input", draft_id))
                    .w_full()
                    .min_w_0()
                    .on_drop({
                        let input = composer_input.clone();
                        cx.listener(move |_, paths: &gpui::ExternalPaths, window, cx| {
                            cx.stop_propagation();
                            input.update(cx, |inp, cx| {
                                inp.insert_image_paths(paths, window, cx);
                            });
                        })
                    })
                    .capture_action(cx.listener(move |this, _: &ClearSelection, window, cx| {
                        this.dismiss_inline_quote(draft_id, Some(window), cx);
                        cx.stop_propagation();
                    }))
                    .capture_key_down(cx.listener(
                        move |this, ev: &gpui::KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                this.dismiss_inline_quote(draft_id, Some(window), cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(composer_input)
                    .into_any_element(),
            );
        }
        if !has_inline_drafts || has_main_input_content {
            composer_blocks.push(
                div()
                    .w_full()
                    .min_w_0()
                    .child(self.input_state.clone())
                    .into_any_element(),
            );
        }

        let composer_div = div()
            .id("composer-row")
            .w_full()
            .px(px(18.))
            .when(row_idx == 0, |d| d.pt(px(14.)))
            .pb(px(24.))
            .flex()
            .flex_col()
            .when_some(self.pending_permission.as_ref(), |d, perm| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pt(px(4.))
                        .pb(
                            if self.queued_prompts.is_empty() && self.stashed_input_draft.is_none()
                            {
                                px(14.)
                            } else {
                                px(8.)
                            },
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_permission_card(perm, cx)),
                        ),
                )
            })
            .when(!self.queued_prompts.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pt(px(4.))
                        .pb(if self.stashed_input_draft.is_none() {
                            px(14.)
                        } else {
                            px(8.)
                        })
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_queued_prompts_card(cx)),
                        ),
                )
            })
            .when_some(self.stashed_input_draft.as_ref(), |d, draft| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pt(px(2.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_stashed_draft_bar(draft, cx)),
                        ),
                )
            })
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
                            .w_full()
                            .min_w_0()
                            .pl(px(composer_pl))
                            .pr(px(6.))
                            .pt(px(if has_inline_drafts {
                                (text_top - 4.0).max(0.0)
                            } else {
                                composer_pt
                            }))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .when_some(text_max_width, |d, w| d.max_w(px(w + 12.0)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(composer_blocks),
                            ),
                    ),
            );
        TrackRowBounds::new(row_idx, self.rendered_row_bounds.clone(), composer_div)
            .into_any_element()
    }

    fn render_composer_quote_badge(
        &self,
        draft: &InlineQuoteDraft,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let badge_hover = t.user_bubble_hover_bg;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let draft_id = draft.id;
        let snippet_raw = if draft.selected_text.trim().is_empty() {
            draft.context_text.as_str()
        } else {
            draft.selected_text.as_str()
        };
        let snippet: SharedString = snippet_raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .into();
        let composer_input = draft.composer_input.clone();
        let group_name: SharedString = format!("composer-iq-badge-grp-{draft_id}").into();

        div()
            .id(("composer-iq-badge", draft_id))
            .group(group_name.clone())
            .mx(px(6.))
            .pl(px(6.))
            .pr(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(t.user_bubble_bg)
            .hover(move |s| s.bg(badge_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    cx.stop_propagation();
                    let focus = composer_input.focus_handle(cx);
                    window.focus(&focus, cx);
                }),
            )
            .child(
                div()
                    .w(px(3.))
                    .self_stretch()
                    .my(px(2.))
                    .flex_shrink_0()
                    .rounded(px(1.5))
                    .bg(t.accent),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.accent)
                    .child("❝"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .whitespace_nowrap()
                            .truncate()
                            .child(draft.source_label.clone()),
                    )
                    .child(
                        div()
                            .font(font("Menlo"))
                            .text_size(px(11.))
                            .text_color(t.muted)
                            .whitespace_nowrap()
                            .truncate()
                            .child(snippet),
                    ),
            )
            .child(
                div()
                    .id(("composer-iq-remove", draft_id))
                    .flex_shrink_0()
                    .w(px(18.))
                    .h(px(18.))
                    .rounded_full()
                    .bg(t.control)
                    .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(t.muted)
                    .cursor_pointer()
                    .opacity(0.65)
                    .group_hover(group_name, |s| s.opacity(1.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.dismiss_inline_quote(draft_id, Some(window), cx);
                            if this.inline_quote_drafts.is_empty() {
                                let focus = this.input_state.focus_handle(cx);
                                window.focus(&focus, cx);
                            }
                        }),
                    )
                    .child("×"),
            )
            .into_any_element()
    }
}

fn single_line_header(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(256));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.len() >= 256 {
            break;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn tool_group_display_title(tool_title: &str, is_active: bool) -> String {
    if is_active {
        if let Some(rest) = tool_title.strip_prefix("worked ") {
            return format!("working {rest}");
        }
        if tool_title == "worked" {
            return "working".to_string();
        }
    } else if let Some(rest) = tool_title.strip_prefix("working ") {
        return format!("worked {rest}");
    } else if tool_title == "working" {
        return "worked".to_string();
    }
    tool_title.to_string()
}

fn tool_pill_icon_svg(kind: &str) -> &'static [u8] {
    match kind {
        "Read" => READ_PILL_ICON_SVG,
        "Search" => SEARCH_PILL_ICON_SVG,
        "Edit" => EDIT_PILL_ICON_SVG,
        _ => RUN_PILL_ICON_SVG,
    }
}

impl ChatView {
    fn render_image_block(&self, item: &ChatBlockItem, cx: &mut Context<Self>) -> AnyElement {
        let Some(image) = &item.image else {
            return div().into_any_element();
        };
        let item_id = item.id;
        let (w, h) = item.image_size.unwrap_or(INLINE_IMAGE_FALLBACK_SIZE);
        let (base_w, base_h) = fit_inline_image_size(w, h);
        let avail_w = self.inline_image_avail_width();
        let (min_z, max_z) = compute_inline_zoom_bounds(base_w, base_h, w, h, avail_w);
        let zoom = self.inline_image_zoom(item_id).clamp(min_z, max_z);
        let (disp_w, disp_h) = scaled_inline_image_size(w, h, zoom, avail_w);
        let can_zoom_out = zoom > min_z + 0.01;
        let can_zoom_in = zoom < max_z - 0.01;
        let show_pill = self.inline_image_zoom_pill_visible(item_id);
        let click_img = image.clone();
        let (raw_w, raw_h) = item.image_size.unwrap_or((0, 0));
        let title = match item.author {
            AuthorRole::User => "User image",
            AuthorRole::Agent => "Agent image",
        };

        build_inline_image_container(
            image.clone(),
            disp_w,
            disp_h,
            self.theme.border,
            self.theme.surface,
        )
        .id(("chat-img", item_id))
        .on_pinch(cx.listener(move |this, ev: &gpui::PinchEvent, _, cx| {
            if let Some(factor) = inline_zoom_factor_from_pinch(ev) {
                cx.stop_propagation();
                this.zoom_inline_image_by(item_id, factor, INLINE_ZOOM_SNAP_GESTURE, cx);
            }
        }))
        .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
            if let Some(factor) = inline_zoom_factor_from_scroll(ev) {
                cx.stop_propagation();
                this.zoom_inline_image_by(item_id, factor, INLINE_ZOOM_SNAP_GESTURE, cx);
            }
        }))
        .child(
            div()
                .id(("chat-img-open", item_id))
                .absolute()
                .inset_0()
                .cursor(CursorStyle::PointingHand)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_image_viewer(
                        OpenImageViewerRequested {
                            image: click_img.clone(),
                            width: raw_w,
                            height: raw_h,
                            title: Some(title.to_string()),
                        },
                        Some(window),
                        cx,
                    );
                })),
        )
        .when(disp_w >= 84.0, |d| {
            d.child(render_inline_image_zoom_pill(
                "chat-img-zoom-pill",
                item_id,
                show_pill,
                zoom,
                can_zoom_out,
                can_zoom_in,
                &self.theme,
                cx.listener(move |this, _, _, cx| {
                    this.zoom_inline_image_by(
                        item_id,
                        1.0 / INLINE_ZOOM_STEP,
                        INLINE_ZOOM_SNAP_CLICK,
                        cx,
                    );
                }),
                cx.listener(move |this, _, _, cx| {
                    this.reset_inline_image_zoom(item_id, cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    this.zoom_inline_image_by(
                        item_id,
                        INLINE_ZOOM_STEP,
                        INLINE_ZOOM_SNAP_CLICK,
                        cx,
                    );
                }),
            ))
        })
        .into_any_element()
    }

    fn render_plan_block(&self, item: &ChatBlockItem) -> AnyElement {
        let t = &self.theme;
        let done = item.tool_status == "completed";
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(10.))
            .bg(t.surface)
            .border_1()
            .border_color(if done { t.success_border } else { t.border })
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
                            .text_color(t.success)
                            .child("ACP Plan"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if done { t.success } else { t.accent })
                            .child(if done { "Done" } else { "Running" }),
                    ),
            )
            .children(item.plan_lines.iter().map(|line| {
                let color = if line.done {
                    t.success
                } else if line.in_progress {
                    t.accent
                } else {
                    t.dim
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
                            .text_color(t.text)
                            .child(line.text.clone()),
                    )
            }))
            .into_any_element()
    }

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
                .map(|d| {
                    d.path.len() + d.old_text.as_deref().map_or(0, str::len) + d.new_text.len()
                })
                .sum::<usize>()
                + 1
        } else {
            detail.len()
        };
        let file_label = extract_file_label(&item.tool_title, &item.code_lang);

        let mut cache = self.tool_multibuffers.borrow_mut();
        let (view, total_display_lines, inline_quote_lines) =
            if let Some((cached_len, entity)) = cache.get_mut(&item.id) {
                if *cached_len != cache_key_len {
                    let dm = if has_diffs {
                        build_tool_diff_display_map(&item.tool_diffs)
                    } else {
                        build_tool_display_map(&file_label, &detail)
                    };
                    entity.update(cx, |v, cx| v.set_display_map(dm, cx));
                    *cached_len = cache_key_len;
                }
                let r = entity.read(cx);
                let lines = r.display_map.total_display_lines();
                let iq_lines = r.inline_quote_total_lines();
                (entity.clone(), lines, iq_lines)
            } else {
                let dm = if has_diffs {
                    build_tool_diff_display_map(&item.tool_diffs)
                } else {
                    build_tool_display_map(&file_label, &detail)
                };
                let theme = self.tool_mb_theme.clone();
                let line_h = theme.line_height;
                let weak_chat = cx.weak_entity();
                let matching_drafts: Vec<_> = self
                    .inline_quote_drafts
                    .iter()
                    .filter_map(|d| {
                        let mb = d.multibuffer.as_ref()?;
                        (!mb.detached && mb.item_id == Some(item.id)).then(|| {
                            let explicit_lines = d.input.read(cx).value().matches('\n').count() + 1;
                            (
                                d.id,
                                d.input.clone(),
                                explicit_lines,
                                mb.start_excerpt_index,
                                mb.start_code_offset,
                                mb.start_col,
                                mb.end_excerpt_index,
                                mb.end_code_offset,
                                mb.end_col,
                            )
                        })
                    })
                    .collect();
                let file_icon_painter = self.file_icon_painter.clone();
                let entity = cx.new(|cx| {
                    let mut view = aera_multibuffer::MultiBufferView::new(dm, theme, cx)
                        .with_inline_quote_enabled(true)
                        .with_file_icon_painter(file_icon_painter);
                    for (
                        draft_id,
                        slot_input,
                        height_in_lines,
                        start_excerpt_index,
                        start_code_offset,
                        start_col,
                        end_excerpt_index,
                        end_code_offset,
                        end_col,
                    ) in &matching_drafts
                    {
                        let render_fn = Self::make_multibuffer_inline_quote_render(
                            weak_chat.clone(),
                            *draft_id,
                            slot_input.clone(),
                            line_h,
                        );
                        let slot = aera_multibuffer::InlineQuoteSlot {
                            block: aera_multibuffer::InlineQuoteBlock {
                                id: *draft_id,
                                excerpt_index: *end_excerpt_index,
                                after_code_offset: *end_code_offset,
                                height_in_lines: *height_in_lines,
                            },
                            highlight: aera_multibuffer::QuoteHighlightRange {
                                block_id: *draft_id,
                                start_excerpt_index: *start_excerpt_index,
                                start_code_offset: *start_code_offset,
                                start_col: *start_col,
                                end_excerpt_index: *end_excerpt_index,
                                end_code_offset: *end_code_offset,
                                end_col: *end_col,
                            },
                            render: render_fn,
                        };
                        view.insert_inline_quote_slot(slot, cx);
                    }
                    view
                });
                if !matching_drafts.is_empty() {
                    let weak_mb = entity.downgrade();
                    let draft_ids: Vec<u64> = matching_drafts.iter().map(|t| t.0).collect();
                    cx.defer(move |cx| {
                        let _ = weak_chat.update(cx, |this, _| {
                            for id in draft_ids {
                                this.update_inline_quote_mb_view(id, weak_mb.clone());
                            }
                        });
                    });
                }
                let (lines, iq_lines) = {
                    let r = entity.read(cx);
                    (
                        r.display_map.total_display_lines(),
                        r.inline_quote_total_lines(),
                    )
                };
                let item_id = item.id;
                let sub_ev = cx.subscribe(&entity, move |this, mb_ent, ev, cx| match ev {
                    aera_multibuffer::MultiBufferEvent::InlineQuoteRequested { .. } => {
                        let _ = this.open_inline_quote_from_multibuffer_event(
                            &mb_ent,
                            Some(item_id),
                            ev,
                            cx,
                        );
                    }
                    aera_multibuffer::MultiBufferEvent::InlineQuoteSlotsRemoved(ids) => {
                        for &id in ids {
                            this.detach_or_dismiss_inline_quote(id, cx);
                        }
                    }
                    aera_multibuffer::MultiBufferEvent::InlineQuoteSlotsRemapped(remapped) => {
                        this.remap_inline_quotes(remapped, cx);
                    }
                    aera_multibuffer::MultiBufferEvent::CloseFileRequested(_)
                    | aera_multibuffer::MultiBufferEvent::Edited { .. }
                    | aera_multibuffer::MultiBufferEvent::ExcerptExpanded
                    | aera_multibuffer::MultiBufferEvent::SaveRequested => {}
                    aera_multibuffer::MultiBufferEvent::PreviewMarkdownRequested(path) => {
                        cx.emit(crate::chat_view::PreviewMarkdownRequested { path: path.clone() });
                    }
                });
                let prev_lines = std::cell::Cell::new(lines);
                let sub_obs = cx.observe(&entity, move |this, mb_ent, cx| {
                    let cur_lines = mb_ent.read(cx).display_map.total_display_lines();
                    if cur_lines != prev_lines.get() {
                        prev_lines.set(cur_lines);
                        this.remeasure_item_by_id(item_id);
                        cx.notify();
                    }
                });
                self.tool_multibuffer_subs
                    .borrow_mut()
                    .insert(item.id, vec![sub_ev, sub_obs]);
                cache.insert(item.id, (cache_key_len, entity.clone()));
                (entity, lines, iq_lines)
            };

        let line_h = self.tool_mb_theme.line_height;
        let max_height = 320.0 + inline_quote_lines as f32 * line_h;
        let height = if line_h.is_finite() && max_height.is_finite() {
            let lo = line_h.min(max_height);
            (total_display_lines as f32 * line_h).clamp(lo, max_height)
        } else {
            320.0
        };

        div()
            .id(("tc-mb", item.id))
            .w_full()
            .h(px(height))
            .bg(self.theme.bg)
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

fn build_diff_multibuffer(diffs: &[ToolDiff]) -> (aera_multibuffer::MultiBuffer, usize, usize) {
    let mut mb = aera_multibuffer::MultiBuffer::new();
    let mut total_added = 0usize;
    let mut total_deleted = 0usize;
    for diff in diffs {
        let (hunk, added, deleted) =
            aera_multibuffer::compute_diff_hunk(diff.old_text.as_deref(), &diff.new_text);
        total_added += added;
        total_deleted += deleted;
        let line_count = hunk.line_count();
        if line_count == 0 {
            continue;
        }
        let mut text = String::with_capacity(hunk.text().len() + line_count);
        for (idx, l) in hunk.lines().enumerate() {
            if idx > 0 {
                text.push('\n');
            }
            text.push_str(l.text);
        }
        let mut buf = aera_multibuffer::Buffer::from_text(diff.path.as_str(), &text);
        buf.total_additions = added;
        buf.total_deletions = deleted;
        let buf_id = mb.add_buffer(buf);
        mb.add_excerpt(aera_multibuffer::Excerpt::new(
            buf_id,
            diff.path.as_str(),
            aera_multibuffer::FileDiffStatus::Modified,
            0..line_count,
            Some(Arc::new(hunk)),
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
    (
        Arc::new(aera_multibuffer::DisplayMap::new(mb)),
        added,
        deleted,
    )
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

fn build_tool_display_map(file_label: &str, detail: &str) -> Arc<aera_multibuffer::DisplayMap> {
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

#[cfg(test)]
mod tests {
    use super::{single_line_header, tool_group_display_title};

    #[test]
    fn single_line_header_collapses_newlines_and_whitespace() {
        assert_eq!(
            single_line_header(
                "python3 - <<'PY'\nfrom pathlib import Path\n\nroot = Path(\"/a\")\nPY"
            ),
            "python3 - <<'PY' from pathlib import Path root = Path(\"/a\") PY"
        );
        assert_eq!(single_line_header("  \n\t  ls -la \r\n "), "ls -la");
    }

    #[test]
    fn tool_group_title_switches_between_working_and_worked() {
        assert_eq!(
            tool_group_display_title("worked (1 shell, 2 reads)", true),
            "working (1 shell, 2 reads)"
        );
        assert_eq!(
            tool_group_display_title("worked (1 shell, 2 reads)", false),
            "worked (1 shell, 2 reads)"
        );
        assert_eq!(
            tool_group_display_title("working (9 shells)", false),
            "worked (9 shells)"
        );
    }
}
