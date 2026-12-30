use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, ClipboardItem, Context, CursorStyle, Focusable, FontWeight, HighlightStyle, Hsla,
    MouseButton, SharedString, div, img, prelude::*, pulsating_between, px, svg,
};

use crate::aura::{AURA_BREATHE_DURATION_MS, render_agent_aura_with_fade, synced_pulse_element};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuraState {
    Hidden,
    Active,
    Fading,
}
use crate::chat_view::{
    CachedCodeBlock, CachedListBody, CachedTableBlock, CachedTableCell, CachedTextBlock, ChatView,
    ClearSelection, ReviewDiffsRequested, TableScrollEntry, TrackQuoteBounds, TrackRowBounds,
};
use crate::inline_image::{
    INLINE_IMAGE_FALLBACK_SIZE, INLINE_ZOOM_SNAP_CLICK, INLINE_ZOOM_SNAP_GESTURE, INLINE_ZOOM_STEP,
    compute_inline_zoom_bounds, fit_inline_image_size, inline_zoom_factor_from_pinch,
    inline_zoom_factor_from_scroll, render_inline_image_zoom_pill, scaled_inline_image_size,
};
use crate::markdown::{
    TableCellLayout, build_table_layout, parse_markdown_inline_with_links_streaming_themed,
    split_list_marker_prefix,
};
use crate::model::{AuthorRole, BlockKind, ChatBlockItem, ToolBadge, ToolDiff, ToolStatus};
use crate::quote::{
    InlineQuoteDraft, compute_text_split_plan, extract_focused_quote, slice_highlights_for_segment,
    slice_links_for_segment, slice_range_for_segment,
};
use crate::selection::{
    ActiveCaret, HighlightRun, RenderedTextBlock, ResolvedSelection, SelectableText,
    SharedHighlights, SharedLinks, clamp_char_boundary,
};
use crate::theme::{CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, COPY_SVG, ChatTheme};

pub(super) const READ_PILL_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M4.5 2.5 H9.5 L12 5 V13.5 H4.5 Z M9 2.5 V5.5 H12 M6.2 8.2 H10.2 M6.2 10.8 H9.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
pub(super) const SEARCH_PILL_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="7" cy="7" r="4" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M10.2 10.2 L13.2 13.2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#;
pub(super) const EDIT_PILL_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M10.8 2.8 L13.2 5.2 L5.8 12.6 L2.8 13.2 L3.4 10.2 Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
pub(super) const RUN_PILL_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="2" y="3" width="12" height="10" rx="2" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M4.8 6.5 L7.2 8.3 L4.8 10.1 M8.4 10.2 H11" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
pub(super) const THINK_PILL_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M6 11.2 V12.4 H10 V11.2 C11.5 10.3 12.5 8.7 12.5 6.8 A4.5 4.5 0 1 0 3.5 6.8 C3.5 8.7 4.5 10.3 6 11.2 Z M6.2 14.1 H9.8" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

pub(super) fn token_highlight_style(
    token: aera_syntax::TokenType,
    theme: &ChatTheme,
) -> HighlightStyle {
    use aera_syntax::TokenType;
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

fn highlight_code_lines(
    slice: &str,
    base_offset: usize,
    lang: &'static str,
    mut lex_state: aera_syntax::LexerState,
    theme: &ChatTheme,
    out: &mut Vec<HighlightRun>,
) -> (usize, usize, aera_syntax::LexerState) {
    let default_style = HighlightStyle {
        color: Some(theme.text),
        ..Default::default()
    };

    let mut line_start = base_offset;
    let mut stable_bytes = base_offset;
    let mut stable_runs_len = out.len();
    let mut stable_lexer_state = lex_state;

    for line_with_nl in slice.split_inclusive('\n') {
        let line_content = line_with_nl.trim_end_matches(['\n', '\r']);
        let line_len = line_content.len();
        let mut cursor = 0;
        lex_state = aera_syntax::SyntaxHighlighter::for_each_token(
            line_content,
            lang,
            lex_state,
            |range, token_type| {
                let start = range.start.min(line_len);
                let end = range.end.min(line_len);
                if start > cursor {
                    out.push((line_start + cursor..line_start + start, default_style));
                }
                if end > start {
                    out.push((
                        line_start + start..line_start + end,
                        token_highlight_style(token_type, theme),
                    ));
                    cursor = end;
                }
            },
        );
        if cursor < line_with_nl.len() {
            out.push((
                line_start + cursor..line_start + line_with_nl.len(),
                default_style,
            ));
        }
        line_start += line_with_nl.len();
        if line_with_nl.ends_with('\n') {
            stable_bytes = line_start;
            stable_runs_len = out.len();
            stable_lexer_state = lex_state;
        }
    }
    (stable_bytes, stable_runs_len, stable_lexer_state)
}

pub(super) fn highlight_code_block(
    raw: &str,
    code_lang: &str,
    theme: &ChatTheme,
) -> Vec<HighlightRun> {
    if raw.is_empty() {
        return Vec::new();
    }
    let lang = aera_syntax::normalize_code_language(code_lang);
    let mut out = Vec::new();
    let _ = highlight_code_lines(
        raw,
        0,
        lang,
        aera_syntax::LexerState::Normal,
        theme,
        &mut out,
    );
    out
}

struct CachedTextRender {
    plain: SharedString,
    highlights: SharedHighlights,
    links: SharedLinks,
    list_marker: Option<SharedString>,
    base_offset: usize,
}

struct CachedCodeRender {
    raw: SharedString,
    lang: SharedString,
    highlights: SharedHighlights,
}

mod compact_tool_row;
pub(crate) mod composer;
mod markdown_image;
mod mermaid;
mod subagents;
#[cfg(test)]
mod tests;
mod tools;

pub use subagents::SUBAGENT_ROBOT_SVG;
pub(crate) use subagents::{CachedSessionMessage, subagent_state_colors};

pub(crate) use compact_tool_row::compute_review_chip_bounds;
pub(crate) use markdown_image::MarkdownImageCache;
pub(crate) use mermaid::{MermaidBlockViewState, mermaid_theme_from_chat};
pub use tools::build_review_display_map;

pub(crate) fn item_uses_mermaid(item: &ChatBlockItem) -> bool {
    item.as_code()
        .is_some_and(|cb| cb.fence_closed && mermaid::is_mermaid_code_block(cb).is_some())
}

impl ChatView {
    pub fn render_avatar(&self, role: &AuthorRole, cx: &mut Context<Self>) -> AnyElement {
        self.render_avatar_with_aura_for_turn(*role, None, AuraState::Hidden, "avatar-static", cx)
    }

    pub fn render_avatar_with_aura(
        &self,
        role: &AuthorRole,
        aura_state: AuraState,
        aura_id: impl Into<gpui::SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_avatar_with_aura_for_turn(*role, None, aura_state, aura_id, cx)
    }

    pub(crate) fn render_avatar_with_aura_for_turn(
        &self,
        role: AuthorRole,
        turn_id: Option<i32>,
        aura_state: AuraState,
        aura_id: impl Into<gpui::SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let av = self.effective_avatar_size();
        let avatar_content: AnyElement = match role {
            AuthorRole::User => match &self.avatars.user_avatar {
                Some(img_src) => img(img_src.clone())
                    .w(px(av))
                    .h(px(av))
                    .rounded_full()
                    .into_any_element(),
                None => crate::avatar_settings::render_default_user_avatar(av, &self.theme),
            },
            AuthorRole::Agent => match &self.avatars.agent_avatar {
                Some(img_src) => img(img_src.clone())
                    .w(px(av))
                    .h(px(av))
                    .rounded_full()
                    .into_any_element(),
                None => crate::avatar_settings::render_default_agent_avatar(av, &self.theme),
            },
        };
        let avatar_circle = div()
            .w(px(av))
            .h(px(av))
            .rounded_full()
            .overflow_hidden()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .bg(self.theme.surface)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.open_avatar_context_menu(turn_id, role, ev.position, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.open_avatar_context_menu(turn_id, role, ev.position, cx);
                }),
            )
            .child(avatar_content);

        if aura_state != AuraState::Hidden && role == AuthorRole::Agent {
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_row_body(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        active_caret: Option<ActiveCaret>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let av = self.effective_avatar_size();
        let text_scale = self.theme.text_scale();
        let text_pl = av + 14.0;
        // Center the first line vertically against the avatar (center at av / 2).
        let text_top = (av * 0.5 - 10.0 * text_scale).max(0.0);
        let item_kind = item.kind();
        let body_top_pad = if item.is_first_in_turn {
            match item_kind {
                BlockKind::Heading => px((av * 0.5 - 11.0 * text_scale).max(0.0)),
                BlockKind::ToolGroup | BlockKind::ToolCall | BlockKind::Thought => {
                    px((text_top - 2.0).max(0.0))
                }
                BlockKind::EditedFiles => px((text_top - 4.0).max(0.0)),
                BlockKind::Code | BlockKind::Table | BlockKind::Plan => {
                    px((text_top - 9.0).max(0.0))
                }
                _ => px(text_top.round()),
            }
        } else if item_kind == BlockKind::EditedFiles {
            px(4.)
        } else {
            px(0.)
        };

        let next_item = self.model.items.get(idx + 1);
        let next_is_same_turn = next_item.is_some_and(|next| next.turn_id == item.turn_id);
        let next_is_tool = next_is_same_turn
            && next_item.is_some_and(|next| {
                matches!(next.kind(), BlockKind::ToolCall | BlockKind::ToolGroup)
            });
        let followed_by_permission = next_item.is_none()
            && (self.queue.pending_permission.is_some()
                || self.queue.pending_elicitation.is_some()
                || self.has_any_subagent_needs_approval())
            && item.author == AuthorRole::Agent;
        let enforce_avatar_min_h =
            item.is_first_in_turn && !next_is_same_turn && !followed_by_permission;

        let bottom_pad = if item.is_last_in_turn && !followed_by_permission {
            px(16.)
        } else {
            match item_kind {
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

        let body: AnyElement = match item_kind {
            BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
                self.render_text_block_with_registry(idx, item, resolved_sel, text_registry, cx)
            }
            BlockKind::Quote => {
                self.render_quote_block_with_registry(idx, item, resolved_sel, text_registry, cx)
            }
            BlockKind::Code => self.render_code_block_with_registry(
                idx,
                item,
                resolved_sel,
                active_caret,
                text_registry,
                cx,
            ),
            BlockKind::Table => {
                self.render_table_block_with_registry(idx, item, resolved_sel, text_registry, cx)
            }
            BlockKind::ToolGroup => self.render_tool_group(idx, item, active_caret, cx),
            BlockKind::ToolCall => self.render_tool_call(idx, item, active_caret, cx),
            BlockKind::Thought => self.render_thought(idx, item, active_caret, cx),
            BlockKind::Plan => self.render_plan_block(item),
            BlockKind::Image => self.render_image_block(idx, item, active_caret, cx),
            BlockKind::Files => self.render_files_block(item, cx),
            BlockKind::EditedFiles => self.render_edited_files_card(idx, item, active_caret, cx),
            BlockKind::SubagentCard => self.render_subagent_card(idx, item, active_caret, cx),
            BlockKind::SessionMessage => self.render_session_message(
                idx,
                item,
                resolved_sel,
                active_caret,
                text_registry,
                cx,
            ),
            BlockKind::ThematicBreak => div()
                .w_full()
                .py(px(4.))
                .child(div().w_full().h(px(1.)).bg(self.theme.border))
                .into_any_element(),
            BlockKind::Loading => synced_pulse_element(
                ("agent-loading-pulse", item.id),
                div()
                    .text_size(self.theme.scaled_px(13.5))
                    .font_weight(self.theme.font_weight)
                    .text_color(self.theme.muted)
                    .child(if self.acp.cancel_cleanup_task.is_some() {
                        "Stopping..."
                    } else {
                        "Thinking..."
                    }),
                Duration::from_millis(AURA_BREATHE_DURATION_MS),
                |el, delta| {
                    let t = pulsating_between(0.0, 1.0)(delta);
                    el.opacity(0.35 + 0.60 * t)
                },
            )
            .into_any_element(),
        };

        let has_user_checkpoint = item.author == AuthorRole::User
            && self.turn_diff.backend.is_some()
            && self.model.checkpoint_for_turn(item.turn_id).is_some();
        let max_content_width = match item_kind {
            BlockKind::ToolCall
            | BlockKind::ToolGroup
            | BlockKind::Code
            | BlockKind::Table
            | BlockKind::EditedFiles
            | BlockKind::SubagentCard
            | BlockKind::Thought => self.layout_widths.tool_max_width,
            BlockKind::SessionMessage => {
                if self.is_session_message_expanded(item) {
                    self.layout_widths.text_max_width
                } else {
                    self.layout_widths.tool_max_width
                }
            }
            BlockKind::Text
            | BlockKind::Heading
            | BlockKind::ListItem
            | BlockKind::Quote
            | BlockKind::Plan
            | BlockKind::Image
            | BlockKind::Files
            | BlockKind::ThematicBreak
            | BlockKind::Loading => self.layout_widths.text_max_width,
        };
        let user_turn_id = item.turn_id;
        let row_top_pad = if idx == 0 { 14.0 } else { 0.0 };
        let min_row_h = av + row_top_pad + f32::from(bottom_pad);
        let row_div = div()
            .w_full()
            .min_w_0()
            .relative()
            .when(has_user_checkpoint, |d| {
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        if this.is_point_in_selection(ev.position) {
                            return;
                        }
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.open_checkpoint_menu(user_turn_id, ev.position, cx);
                    }),
                )
            })
            .when(enforce_avatar_min_h, |d| d.min_h(px(min_row_h)))
            .when(idx == 0, |d| d.pt(px(14.)))
            .pb(bottom_pad)
            .px(px(18.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .when_some(max_content_width, |d, w| d.max_w(px(w + text_pl + 12.0)))
                    .pl(px(text_pl))
                    .pr(px(12.))
                    .pt(body_top_pad)
                    .flex()
                    .flex_col()
                    .child(body),
            );
        row_div.into_any_element()
    }

    fn cached_text_render(
        &self,
        item: &ChatBlockItem,
        is_heading: bool,
        is_list_item: bool,
        allow_incomplete_links: bool,
        base_color: Hsla,
        bold_color: Hsla,
    ) -> CachedTextRender {
        let markdown = item.markdown();
        {
            let cache = self.render_cache.text.borrow();
            if let Some(entry) = cache.get(item.id)
                && !entry.is_focused_quote
                && entry.is_heading == is_heading
                && entry.is_list_item == is_list_item
                && entry.allow_incomplete_links == allow_incomplete_links
                && entry.base_color == base_color
                && entry.bold_color == bold_color
                && entry.source == markdown
            {
                if let Some(ref lb) = entry.list_body {
                    return CachedTextRender {
                        plain: lb.plain.clone(),
                        highlights: Rc::clone(&lb.highlights),
                        links: Rc::clone(&lb.links),
                        list_marker: Some(lb.marker.clone()),
                        base_offset: lb.base_offset,
                    };
                }
                return CachedTextRender {
                    plain: entry.plain.clone(),
                    highlights: Rc::clone(&entry.highlights),
                    links: Rc::clone(&entry.links),
                    list_marker: None,
                    base_offset: 0,
                };
            }
        }
        let (plain_str, highlights, links) = parse_markdown_inline_with_links_streaming_themed(
            markdown,
            base_color,
            bold_color,
            self.theme.info,
            self.theme.success,
            None,
            allow_incomplete_links,
        );
        let list_body = if is_list_item
            && let Some((marker, body_offset)) = split_list_marker_prefix(&plain_str)
            && body_offset <= plain_str.len()
        {
            let body_range = body_offset..plain_str.len();
            let body_plain: SharedString = plain_str[body_range.clone()].to_string().into();
            let body_highlights = self
                .render_cache
                .intern_highlights(slice_highlights_for_segment(&highlights, &body_range));
            let body_links = self
                .render_cache
                .intern_links(slice_links_for_segment(&links, &body_range));
            let display_marker = if marker == "-" || marker == "•" {
                SharedString::new_static("•")
            } else {
                SharedString::from(marker.to_string())
            };
            Some(Box::new(CachedListBody {
                marker: display_marker,
                base_offset: body_offset,
                plain: body_plain,
                highlights: body_highlights,
                links: body_links,
            }))
        } else {
            None
        };
        let plain: SharedString = plain_str.into();
        let highlights = self.render_cache.intern_highlights(highlights);
        let links = self.render_cache.intern_links(links);
        let render_out = if let Some(ref lb) = list_body {
            CachedTextRender {
                plain: lb.plain.clone(),
                highlights: Rc::clone(&lb.highlights),
                links: Rc::clone(&lb.links),
                list_marker: Some(lb.marker.clone()),
                base_offset: lb.base_offset,
            }
        } else {
            CachedTextRender {
                plain: plain.clone(),
                highlights: Rc::clone(&highlights),
                links: Rc::clone(&links),
                list_marker: None,
                base_offset: 0,
            }
        };
        let limit = self.model.items.len().saturating_add(64).max(64);
        self.render_cache.text.borrow_mut().insert_bounded(
            item.id,
            CachedTextBlock {
                source: markdown.to_string(),
                is_heading,
                is_list_item,
                allow_incomplete_links,
                is_focused_quote: false,
                quote_highlight: None,
                base_color,
                bold_color,
                plain,
                highlights,
                links,
                list_body,
            },
            limit,
        );
        render_out
    }

    fn cached_code_render(&self, item: &ChatBlockItem) -> CachedCodeRender {
        let Some(code_blk) = item.as_code() else {
            return CachedCodeRender {
                raw: "".into(),
                lang: "".into(),
                highlights: Rc::clone(&self.render_cache.empty_highlights),
            };
        };
        let mut cache = self.render_cache.code.borrow_mut();
        if let Some(entry) = cache.get_mut(item.id)
            && entry.code_lang == code_blk.lang.as_ref()
        {
            if entry.raw_text.as_ref() == code_blk.code.as_str() {
                return CachedCodeRender {
                    raw: entry.raw_text.clone(),
                    lang: entry.lang_upper.clone(),
                    highlights: Rc::clone(&entry.highlights),
                };
            }
            if entry.stable_bytes > 0
                && code_blk.code.len() >= entry.stable_bytes
                && code_blk.code.as_bytes()[..entry.stable_bytes]
                    == entry.raw_text.as_bytes()[..entry.stable_bytes]
            {
                let lang_enum = aera_syntax::normalize_code_language(&code_blk.lang);
                let mut runs = Vec::with_capacity(entry.stable_runs_len + 16);
                runs.extend_from_slice(&entry.highlights[..entry.stable_runs_len]);
                let (stable_bytes, stable_runs_len, stable_lexer_state) = highlight_code_lines(
                    &code_blk.code[entry.stable_bytes..],
                    entry.stable_bytes,
                    lang_enum,
                    entry.stable_lexer_state,
                    &self.theme,
                    &mut runs,
                );
                let raw: SharedString = code_blk.code.clone().into();
                let highlights = self.render_cache.intern_highlights(runs);
                entry.raw_text = raw.clone();
                entry.highlights = Rc::clone(&highlights);
                entry.stable_bytes = stable_bytes;
                entry.stable_runs_len = stable_runs_len;
                entry.stable_lexer_state = stable_lexer_state;
                return CachedCodeRender {
                    raw,
                    lang: entry.lang_upper.clone(),
                    highlights,
                };
            }
        }
        let raw: SharedString = code_blk.code.clone().into();
        let lang: SharedString = code_blk.lang.to_uppercase().into();
        let mut runs = Vec::new();
        let (stable_bytes, stable_runs_len, stable_lexer_state) = if code_blk.code.is_empty() {
            (0, 0, aera_syntax::LexerState::Normal)
        } else {
            highlight_code_lines(
                &code_blk.code,
                0,
                aera_syntax::normalize_code_language(&code_blk.lang),
                aera_syntax::LexerState::Normal,
                &self.theme,
                &mut runs,
            )
        };
        let highlights = self.render_cache.intern_highlights(runs);
        let limit = self.model.items.len().saturating_add(64).max(64);
        cache.insert_bounded(
            item.id,
            CachedCodeBlock {
                raw_text: raw.clone(),
                code_lang: code_blk.lang.to_string(),
                lang_upper: lang.clone(),
                highlights: Rc::clone(&highlights),
                stable_bytes,
                stable_runs_len,
                stable_lexer_state,
            },
            limit,
        );
        CachedCodeRender {
            raw,
            lang,
            highlights,
        }
    }

    fn cached_table_render(
        &self,
        item: &ChatBlockItem,
        allow_incomplete_links: bool,
    ) -> Option<Rc<CachedTableBlock>> {
        let markdown = item.markdown();
        let header_color = self.theme.fg;
        let body_color = self.theme.text;
        let bold_color = self.theme.fg;
        {
            let cache = self.render_cache.table.borrow();
            if let Some(entry) = cache.get(item.id)
                && entry.allow_incomplete_links == allow_incomplete_links
                && entry.header_color == header_color
                && entry.body_color == body_color
                && entry.bold_color == bold_color
                && entry.source == markdown
            {
                return Some(entry.clone());
            }
        }

        let layout = build_table_layout(
            markdown,
            header_color,
            body_color,
            bold_color,
            self.theme.info,
            self.theme.success,
            None,
            allow_incomplete_links,
        )?;

        let to_cached = |cells: Vec<TableCellLayout>| -> Vec<CachedTableCell> {
            cells
                .into_iter()
                .map(|c| CachedTableCell {
                    plain: c.plain.into(),
                    highlights: self.render_cache.intern_highlights(c.highlights),
                    links: self.render_cache.intern_links(c.links),
                    base_offset: c.base_offset,
                })
                .collect()
        };

        let cached = Rc::new(CachedTableBlock {
            source: markdown.to_string(),
            allow_incomplete_links,
            header_color,
            body_color,
            bold_color,
            alignments: layout.alignments,
            header_cells: to_cached(layout.header_cells),
            body_rows: layout.body_rows.into_iter().map(to_cached).collect(),
            plain_text: layout.plain_text.into(),
        });

        let limit = self.model.items.len().saturating_add(64).max(64);
        self.render_cache
            .table
            .borrow_mut()
            .insert_bounded(item.id, cached.clone(), limit);
        Some(cached)
    }
}

pub(super) struct RenderableInlineDraft {
    pub(super) id: u64,
    pub(super) selected_range: Range<usize>,
    pub(super) selected_text: String,
    pub(super) input: gpui::Entity<crate::text_input::PromptInput>,
    pub(super) owner_chat: Option<gpui::WeakEntity<ChatView>>,
}

impl ChatView {
    pub(super) fn inline_drafts_for_item(
        &self,
        item_id: u64,
        cx: &gpui::App,
    ) -> Vec<RenderableInlineDraft> {
        if let Some(ref role) = self.subagent_role {
            let Some(root) = role.root_chat.upgrade() else {
                return Vec::new();
            };
            let root_weak = role.root_chat.clone();
            return root
                .read(cx)
                .queue
                .inline_quote_drafts
                .iter()
                .filter(|d| {
                    d.subagent.as_ref().is_some_and(|sub| {
                        !sub.detached
                            && sub.subagent_session_id == role.session_id
                            && sub.child_item_id == item_id
                    })
                })
                .map(|d| RenderableInlineDraft {
                    id: d.id,
                    selected_range: d.selected_range.clone(),
                    selected_text: d.selected_text.clone(),
                    input: d.input.clone(),
                    owner_chat: Some(root_weak.clone()),
                })
                .collect();
        }
        if self.queue.inline_quote_drafts.is_empty() {
            return Vec::new();
        }
        self.queue
            .inline_quote_drafts
            .iter()
            .filter(|d| {
                d.multibuffer.is_none()
                    && d.terminal.is_none()
                    && d.markdown.is_none()
                    && d.subagent.is_none()
                    && d.item_id == item_id
            })
            .map(|d| RenderableInlineDraft {
                id: d.id,
                selected_range: d.selected_range.clone(),
                selected_text: d.selected_text.clone(),
                input: d.input.clone(),
                owner_chat: None,
            })
            .collect()
    }

    pub(super) fn extra_quote_highlights_for_item(
        &self,
        item_id: u64,
        cx: &gpui::App,
    ) -> Vec<Range<usize>> {
        if let Some(ref role) = self.subagent_role {
            let Some(root) = role.root_chat.upgrade() else {
                return Vec::new();
            };
            return root
                .read(cx)
                .queue
                .inline_quote_drafts
                .iter()
                .filter(|d| {
                    d.subagent.as_ref().is_some_and(|sub| {
                        !sub.detached && sub.subagent_session_id == role.session_id
                    })
                })
                .flat_map(|d| d.extra_highlights.iter())
                .filter(|(id, _)| *id == item_id)
                .map(|(_, r)| r.clone())
                .collect();
        }
        if self.queue.inline_quote_drafts.is_empty() {
            return Vec::new();
        }
        self.queue
            .inline_quote_drafts
            .iter()
            .filter(|d| {
                d.multibuffer.is_none()
                    && d.terminal.is_none()
                    && d.markdown.is_none()
                    && d.subagent.is_none()
            })
            .flat_map(|d| d.extra_highlights.iter())
            .filter(|(id, _)| *id == item_id)
            .map(|(_, r)| r.clone())
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_split_text_body(
        &self,
        idx: usize,
        item_id: u64,
        content: CachedTextRender,
        extra_quote_ranges: Vec<Range<usize>>,
        resolved_sel: Option<ResolvedSelection>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let CachedTextRender {
            plain,
            highlights: base_hl,
            links,
            list_marker: _,
            base_offset,
        } = content;
        let drafts = self.inline_drafts_for_item(item_id, cx);
        let full_len = base_offset + plain.len();
        let full_sel = resolved_sel.and_then(|s| s.range_for_index(idx, full_len));
        let sel_range = if base_offset == 0 {
            full_sel
        } else {
            slice_range_for_segment(full_sel, &(base_offset..full_len))
        };
        let extra_quote_ranges = if base_offset == 0 {
            extra_quote_ranges
        } else {
            extra_quote_ranges
                .into_iter()
                .filter_map(|r| slice_range_for_segment(Some(r), &(base_offset..full_len)))
                .collect()
        };

        if drafts.is_empty() {
            return SelectableText::new(
                item_id,
                idx,
                plain,
                links,
                sel_range,
                Rc::clone(text_registry),
            )
            .with_highlights(base_hl)
            .with_shaped_cache(Rc::clone(&self.render_cache.shaped_texts), base_offset)
            .with_base_offset(base_offset)
            .with_quote_ranges(extra_quote_ranges)
            .with_search_results(self.active_search_results())
            .into_any_element();
        }

        let draft_ranges: Vec<(u64, Range<usize>)> = drafts
            .iter()
            .map(|d| {
                let local = if base_offset == 0 {
                    d.selected_range.clone()
                } else {
                    slice_range_for_segment(
                        Some(d.selected_range.clone()),
                        &(base_offset..full_len),
                    )
                    .unwrap_or(0..0)
                };
                (d.id, local)
            })
            .collect();
        let plan = compute_text_split_plan(plain.as_ref(), &draft_ranges);
        let search_results = self.active_search_results();

        let mut children: Vec<AnyElement> = Vec::with_capacity(plan.len() * 2);
        for seg in plan {
            if let Some(seg_range) = seg.text_range {
                let seg_plain: SharedString = plain[seg_range.clone()].to_string().into();
                let seg_hl = slice_highlights_for_segment(&base_hl, &seg_range);
                let seg_links = self
                    .render_cache
                    .intern_links(slice_links_for_segment(&links, &seg_range));
                let seg_sel = slice_range_for_segment(sel_range.clone(), &seg_range);
                let mut seg_quotes: Vec<Range<usize>> = extra_quote_ranges
                    .iter()
                    .filter_map(|r| slice_range_for_segment(Some(r.clone()), &seg_range))
                    .collect();
                seg_quotes.extend(
                    draft_ranges
                        .iter()
                        .filter_map(|(_, r)| slice_range_for_segment(Some(r.clone()), &seg_range)),
                );
                let global_offset = base_offset + seg_range.start;

                let selectable = SelectableText::new(
                    item_id,
                    idx,
                    seg_plain,
                    seg_links,
                    seg_sel,
                    Rc::clone(text_registry),
                )
                .with_highlights(Rc::from(seg_hl))
                .with_shaped_cache(Rc::clone(&self.render_cache.shaped_texts), global_offset)
                .with_base_offset(global_offset)
                .with_quote_ranges(seg_quotes)
                .with_search_results(search_results.clone());

                children.push(div().w_full().child(selectable).into_any_element());
            }

            for draft_id in seg.draft_ids_after {
                if let Some(draft) = drafts.iter().find(|d| d.id == draft_id) {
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

    fn render_text_block_with_registry(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_heading = item.kind() == BlockKind::Heading;
        let is_list_item = item.kind() == BlockKind::ListItem;
        let prev_is_thematic_break = idx > 0
            && self.model.items.get(idx - 1).is_some_and(|prev| {
                prev.turn_id == item.turn_id && prev.kind() == BlockKind::ThematicBreak
            });
        let (text_size, line_h, weight, base_color) = if is_heading {
            (
                self.theme.scaled_px(15.5),
                self.theme.scaled_px(22.),
                self.theme.bold_weight(),
                self.theme.fg,
            )
        } else {
            (
                self.theme.scaled_px(13.5),
                self.theme.scaled_px(20.),
                self.theme.font_weight,
                self.theme.text,
            )
        };
        let allow_incomplete_links = self.model.is_streaming && idx + 1 == self.model.items.len();
        let mut rendered = self.cached_text_render(
            item,
            is_heading,
            is_list_item,
            allow_incomplete_links,
            base_color,
            self.theme.fg,
        );
        let list_marker = rendered.list_marker.take();
        let body = self.render_split_text_body(
            idx,
            item.id,
            rendered,
            self.extra_quote_highlights_for_item(item.id, cx),
            resolved_sel,
            text_registry,
            cx,
        );
        if let Some(marker) = list_marker {
            let marker_el: AnyElement = if marker.as_ref() == "•" {
                let dot_size = self.theme.scaled_px(5.);
                // Align to lowercase x-height / em-dash optical center instead of the
                // geometric line-box center (ascent >> descent puts the visual center lower).
                let dot_top = (line_h - dot_size) * 0.5 + self.theme.scaled_px(1.5);
                div()
                    .flex_shrink_0()
                    .w(self.theme.scaled_px(10.))
                    .h(line_h)
                    .pt(dot_top)
                    .flex()
                    .items_start()
                    .justify_center()
                    .child(
                        div()
                            .w(dot_size)
                            .h(dot_size)
                            .rounded_full()
                            .bg(self.theme.muted),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_shrink_0()
                    .min_w(self.theme.scaled_px(16.))
                    .text_color(self.theme.muted)
                    .child(marker)
                    .into_any_element()
            };
            return div()
                .id(("txt-row", item.id))
                .w_full()
                .flex()
                .items_start()
                .gap(self.theme.scaled_px(6.))
                .text_size(text_size)
                .line_height(line_h)
                .font_weight(weight)
                .text_color(base_color)
                .child(marker_el)
                .child(div().flex_1().min_w_0().child(body))
                .into_any_element();
        }
        div()
            .id(("txt-row", item.id))
            .w_full()
            .when(
                is_heading && !item.is_first_in_turn && !prev_is_thematic_break,
                |d| d.pt(px(4.)),
            )
            .text_size(text_size)
            .line_height(line_h)
            .font_weight(weight)
            .text_color(base_color)
            .child(body)
            .into_any_element()
    }

    fn cached_focused_quote_render(
        &self,
        item: &ChatBlockItem,
    ) -> Option<(CachedTextRender, Vec<Range<usize>>)> {
        let t = &self.theme;
        let raw = item.raw_text();
        {
            let cache = self.render_cache.text.borrow();
            if let Some(entry) = cache.get(item.id)
                && entry.is_focused_quote
                && entry.base_color == t.muted
                && entry.bold_color == t.fg
                && entry.source == raw
            {
                let quotes = entry.quote_highlight.clone().into_iter().collect();
                return Some((
                    CachedTextRender {
                        plain: entry.plain.clone(),
                        highlights: Rc::clone(&entry.highlights),
                        links: Rc::clone(&entry.links),
                        list_marker: None,
                        base_offset: 0,
                    },
                    quotes,
                ));
            }
        }
        let focused = extract_focused_quote(raw)?;
        let text: SharedString = focused.context_text.into();
        let mut hl = Vec::new();
        let quote_highlight = focused.highlight_range;
        if let Some(ref r) = quote_highlight {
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
        } else if !text.is_empty() {
            hl.push((
                0..text.len(),
                HighlightStyle {
                    color: Some(t.text),
                    ..Default::default()
                },
            ));
        }
        let highlights = self.render_cache.intern_highlights(hl);
        let links = Rc::clone(&self.render_cache.empty_links);
        let quotes = quote_highlight.clone().into_iter().collect();
        let limit = self.model.items.len().saturating_add(64).max(64);
        self.render_cache.text.borrow_mut().insert_bounded(
            item.id,
            CachedTextBlock {
                source: raw.to_string(),
                is_heading: false,
                is_list_item: false,
                allow_incomplete_links: false,
                is_focused_quote: true,
                quote_highlight,
                base_color: t.muted,
                bold_color: t.fg,
                plain: text.clone(),
                highlights: Rc::clone(&highlights),
                links: Rc::clone(&links),
                list_body: None,
            },
            limit,
        );
        Some((
            CachedTextRender {
                plain: text,
                highlights,
                links,
                list_marker: None,
                base_offset: 0,
            },
            quotes,
        ))
    }

    fn render_quote_block_with_registry(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let (content, mut extra_quote_ranges) =
            if let Some(cached) = self.cached_focused_quote_render(item) {
                cached
            } else {
                (
                    self.cached_text_render(item, false, false, false, t.muted, t.text),
                    Vec::new(),
                )
            };
        extra_quote_ranges.extend(self.extra_quote_highlights_for_item(item.id, cx));

        let quote_content = self.render_split_text_body(
            idx,
            item.id,
            content,
            extra_quote_ranges,
            resolved_sel,
            text_registry,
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
                    .text_size(t.scaled_px(13.))
                    .line_height(t.scaled_px(19.5))
                    .font_weight(t.font_weight)
                    .text_color(t.muted)
                    .child(quote_content),
            )
            .into_any_element()
    }

    fn render_code_block_with_registry(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        active_caret: Option<ActiveCaret>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let code_blk = item.as_code();
        let streaming_mermaid_badge = code_blk.and_then(|cb| {
            if cb.fence_closed {
                None
            } else {
                aera_mermaid::parse_mermaid_info(&cb.lang).map(|_| {
                    if self.model.is_streaming {
                        "Streaming…"
                    } else {
                        "Incomplete"
                    }
                })
            }
        });
        if let Some(cb) = code_blk
            && cb.fence_closed
            && let Some(scale_pct) = mermaid::is_mermaid_code_block(cb)
        {
            return self.render_mermaid_block(
                idx,
                item,
                cb,
                scale_pct,
                resolved_sel,
                active_caret,
                cx,
            );
        }

        let t = &self.theme;
        let accent = t.accent;
        let hover_bg = t.hover;
        let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
        let CachedCodeRender {
            raw,
            lang,
            highlights: base_hl,
        } = self.cached_code_render(item);
        let raw_for_copy = raw.clone();
        let drafts = self.inline_drafts_for_item(item.id, cx);
        let mut quote_ranges: Vec<Range<usize>> =
            drafts.iter().map(|d| d.selected_range.clone()).collect();
        quote_ranges.extend(self.extra_quote_highlights_for_item(item.id, cx));
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, raw.len()));
        let selectable = SelectableText::new(
            item.id,
            idx,
            raw,
            Rc::clone(&self.render_cache.empty_links),
            sel_range,
            Rc::clone(text_registry),
        )
        .with_highlights(base_hl)
        .with_shaped_cache(Rc::clone(&self.render_cache.shaped_texts), 0)
        .with_quote_ranges(quote_ranges)
        .with_search_results(self.active_search_results());

        let code_card = div()
            .w_full()
            .rounded(px(10.))
            .bg(t.surface)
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
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_xs().text_color(t.dim).child(lang))
                            .when_some(streaming_mermaid_badge, |el, badge| {
                                el.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(t.control)
                                        .text_xs()
                                        .text_color(t.muted)
                                        .child(badge),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(("copy-code", item.id))
                            .group("copy-code-btn")
                            .p(px(4.))
                            .rounded(px(5.))
                            .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .data(COPY_SVG)
                                    .size(aera_ui::icon_px(13.))
                                    .text_color(t.muted)
                                    .when(!suppress_hover, |s| {
                                        s.group_hover("copy-code-btn", move |s| {
                                            s.text_color(accent)
                                        })
                                    }),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_clipboard(
                                    gpui::ClipboardKind::Standard,
                                    ClipboardItem::new_string(raw_for_copy.to_string()),
                                );
                                this.show_toast("Code copied", cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .font(aera_ui::monospace_font())
                    .text_size(t.scaled_px(12.5))
                    .line_height(t.scaled_px(18.))
                    .font_weight(t.font_weight)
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
                    .iter()
                    .map(|draft| self.render_inline_quote_composer(draft, cx)),
            )
            .into_any_element()
    }

    fn render_table_block_with_registry(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let allow_incomplete_links = self.model.is_streaming && idx + 1 == self.model.items.len();
        let Some(table) = self.cached_table_render(item, allow_incomplete_links) else {
            return self.render_text_block_with_registry(
                idx,
                item,
                resolved_sel,
                text_registry,
                cx,
            );
        };
        let col_count = table.alignments.len();
        if col_count == 0 {
            return self.render_text_block_with_registry(
                idx,
                item,
                resolved_sel,
                text_registry,
                cx,
            );
        }

        let t = &self.theme;
        let drafts = self.inline_drafts_for_item(item.id, cx);
        let extra_quote_ranges = self.extra_quote_highlights_for_item(item.id, cx);
        let search_results = self.active_search_results();
        let sel_range = resolved_sel.and_then(|s| s.range_for_index(idx, table.plain_text.len()));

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
                let mut cell_quotes: Vec<Range<usize>> = drafts
                    .iter()
                    .filter_map(|d| {
                        slice_range_for_segment(Some(d.selected_range.clone()), &cell_range)
                    })
                    .collect();
                cell_quotes.extend(
                    extra_quote_ranges
                        .iter()
                        .filter_map(|r| slice_range_for_segment(Some(r.clone()), &cell_range)),
                );
                let selectable = SelectableText::new(
                    item.id,
                    idx,
                    cell.plain.clone(),
                    Rc::clone(&cell.links),
                    cell_sel,
                    Rc::clone(text_registry),
                )
                .with_highlights(Rc::clone(&cell.highlights))
                .with_shaped_cache(
                    Rc::clone(&self.render_cache.shaped_texts),
                    row_ix * col_count + col_ix,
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
                    .when(col_ix > 0, gpui::Styled::border_l_1)
                    .when(row_ix > 0, gpui::Styled::border_t_1)
                    .border_color(border_color)
                    .when(is_header, |d| d.bg(header_bg))
                    .when(!is_header && row_ix.is_multiple_of(2), |d| d.bg(zebra_bg))
                    .when(align == crate::markdown::TableAlign::Center, |d| {
                        d.items_center()
                    })
                    .when(align == crate::markdown::TableAlign::Right, |d| {
                        d.items_end()
                    })
                    .text_size(t.scaled_px(13.))
                    .line_height(t.scaled_px(18.5))
                    .font_weight(if is_header {
                        t.bold_weight()
                    } else {
                        t.font_weight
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

        let table_scroll = self
            .render_cache
            .table_scrolls
            .borrow_mut()
            .entry(item.id)
            .or_insert_with(TableScrollEntry::new)
            .clone();
        let table_scroll_for_event = table_scroll.clone();

        let table_card = div().w_full().min_w_0().flex().child(
            div()
                .id(("tbl-frame", item.id))
                .relative()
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
                        .track_scroll(&table_scroll.handle)
                        .on_scroll(move |event, window, cx| {
                            if table_scroll_for_event
                                .should_stop_scroll_propagation(event, window.line_height())
                            {
                                cx.stop_propagation();
                            }
                        })
                        .child(grid),
                )
                .child(
                    aera_ui::OverlayScrollbar::scroll_x(
                        ("tbl-scrollbar", item.id),
                        table_scroll.handle,
                        t.scrollbar,
                    )
                    .thumb_width(4.0)
                    .inset_bottom(6.0)
                    .inset_horizontal(6.0)
                    .min_thumb(28.0),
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
                    .iter()
                    .map(|draft| self.render_inline_quote_composer(draft, cx)),
            )
            .into_any_element()
    }
}
