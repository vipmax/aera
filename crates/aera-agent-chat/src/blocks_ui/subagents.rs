use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, CursorStyle, Entity, FontWeight, MouseButton, SharedString, div,
    pulsating_between, px, svg,
};

use super::*;
use crate::chat_view::{PendingPermission, SubagentRoleState};
use crate::markdown::{ParsedBlockKind, parse_markdown_inline_plain, split_markdown_blocks};
use crate::model::{SessionMessageBlock, SubagentWorkState};
use crate::quote::slice_range_for_segment;
use crate::selection::{RenderedTextBlock, ResolvedSelection, SelectableText};

pub(crate) enum CachedSessionMessagePart {
    Heading {
        plain: SharedString,
        highlights: SharedHighlights,
        links: SharedLinks,
        base_offset: usize,
    },
    Body {
        plain: SharedString,
        highlights: SharedHighlights,
        links: SharedLinks,
        base_offset: usize,
    },
    Quote {
        plain: SharedString,
        highlights: SharedHighlights,
        links: SharedLinks,
        base_offset: usize,
    },
    Code {
        lang_label: SharedString,
        raw: SharedString,
        highlights: SharedHighlights,
        base_offset: usize,
    },
    Image {
        label: SharedString,
        base_offset: usize,
    },
    ThematicBreak,
}

pub(crate) struct CachedSessionMessage {
    source: Box<str>,
    preview: Option<SharedString>,
    plain_len: usize,
    parts: Vec<CachedSessionMessagePart>,
}

/// Minimalist outline robot SVG used for subagents in both `ChatView` and `ProjectsPanel`.
pub const SUBAGENT_ROBOT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M8 2.2v2.1"/><circle cx="8" cy="1.8" r="0.6" fill="currentColor" stroke="none"/><rect x="2.75" y="4.5" width="10.5" height="8.25" rx="2.4"/><path d="M6.2 8.2v1.3"/><path d="M9.8 8.2v1.3"/><path d="M1.5 8.5h1.25"/><path d="M13.25 8.5h1.25"/></svg>"#;

const ARROW_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8h9"/><path d="M8.5 4l4 4-4 4"/></svg>"#;
const SPLIT_PANEL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M8.5 2.5v11"/></svg>"#;

fn short_cwd_label(raw: &str) -> String {
    let p = Path::new(raw);
    p.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map_or_else(|| raw.to_string(), ToString::to_string)
}

pub(crate) fn subagent_state_colors(
    state: &SubagentWorkState,
    has_pending_approval: bool,
    theme: &ChatTheme,
) -> (Hsla, &'static str) {
    if has_pending_approval || state.is_requires_action() {
        return (theme.accent, "Needs approval");
    }
    match state {
        SubagentWorkState::Running => (theme.accent, "Running"),
        SubagentWorkState::Idle {
            stop_reason: Some(r),
            ..
        } if r == "error" => (theme.danger, "Error"),
        SubagentWorkState::Idle {
            stop_reason: Some(r),
            ..
        } if r == "cancelled" => (theme.muted, "Cancelled"),
        SubagentWorkState::Idle { .. } => (theme.success, "Done"),
        SubagentWorkState::Unknown => (theme.muted, "Unknown"),
        SubagentWorkState::Disconnected => (theme.muted, "Disconnected"),
        SubagentWorkState::Unconfirmed => (theme.dim, "Inactive"),
        SubagentWorkState::Other { .. } => (theme.info, "Active"),
        SubagentWorkState::RequiresAction => (theme.accent, "Needs approval"),
    }
}

impl ChatView {
    /// Renders an in-stream subagent card inside a parent chat.
    ///
    /// - While `Running`, `RequiresAction`, or `Error`: compact 2-line card showing
    ///   live status, latest child activity (or error), tool count, optional `Stop`, and `→`.
    /// - Once `Idle` / `Cancelled` / `Unknown`: collapses cleanly into a 1-line row aligned
    ///   with `CompactToolRow` pills.
    pub(super) fn render_subagent_card(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        active_caret: Option<crate::selection::ActiveCaret>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(card) = item.as_subagent_card() else {
            return div().into_any_element();
        };
        let focused = active_caret.is_some_and(|c| c.item_idx == idx);
        let t = &self.theme;
        let is_active = card.state.is_active() || card.has_pending_approval;
        let is_error = card.state.is_error();
        let show_two_lines = is_active || is_error;
        let (status_color, status_label) =
            subagent_state_colors(&card.state, card.has_pending_approval, t);
        let sid_open = card.session_id.clone();
        let sid_split = card.session_id.clone();
        let sid_cancel = card.session_id.clone();
        let can_cancel = card.can_cancel && card.state.is_active();
        let hover_bg = t.hover;
        let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
        let scale = t.text_scale();
        let cwd_chip = card.cwd.as_deref().map(short_cwd_label);
        let tool_count_text = (card.tool_count > 0).then(|| {
            if card.tool_count == 1 {
                "1 tool".to_string()
            } else {
                format!("{} tools", card.tool_count)
            }
        });

        let pill = div()
            .w(px(68. * scale))
            .h(px(19. * scale))
            .px(px(6.))
            .rounded(px(4.))
            .bg(t.purple_bg)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .flex_shrink_0()
            .child(
                svg()
                    .data(SUBAGENT_ROBOT_SVG)
                    .size(px(11. * scale))
                    .flex_shrink_0()
                    .text_color(t.purple),
            )
            .child(
                div()
                    .text_size(aera_ui::rem_px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.purple)
                    .child("Agent"),
            );

        let status_dot: AnyElement = if card.state.is_running() && !card.has_pending_approval {
            synced_pulse_element(
                ("subagent-card-dot", item.id),
                div().size(px(6.)).rounded_full().bg(status_color),
                Duration::from_millis(AURA_BREATHE_DURATION_MS),
                |el, delta| {
                    let v = pulsating_between(0.0, 1.0)(delta);
                    el.opacity(0.35 + 0.65 * v)
                },
            )
            .into_any_element()
        } else {
            div()
                .size(px(6.))
                .rounded_full()
                .bg(status_color)
                .flex_shrink_0()
                .into_any_element()
        };

        let stop_btn = can_cancel.then(|| {
            let danger = t.danger;
            div()
                .id(("subagent-card-stop", item.id))
                .px(px(6.))
                .py(px(1.5))
                .rounded(px(4.))
                .bg(danger.opacity(0.14))
                .when(!suppress_hover, |d| {
                    d.hover(move |s| s.bg(danger.opacity(0.24)))
                })
                .cursor(CursorStyle::PointingHand)
                .text_size(aera_ui::rem_px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(danger)
                .child("Stop")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.cancel_subagent(&sid_cancel, cx);
                }))
        });

        let second_line: Option<AnyElement> = if is_error {
            let msg = card
                .state
                .error_message()
                .unwrap_or("Subagent failed")
                .to_string();
            Some(
                div()
                    .w_full()
                    .min_w_0()
                    .pl(px(76. * scale))
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(t.danger)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(msg)
                    .into_any_element(),
            )
        } else if show_two_lines {
            let preview = card
                .latest_activity
                .as_deref()
                .or(card.description.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            preview.map(|line| {
                div()
                    .w_full()
                    .min_w_0()
                    .pl(px(76. * scale))
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(t.muted)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(line)
                    .into_any_element()
            })
        } else {
            None
        };

        let split_btn_hover_bg = t.control;
        let split_btn = div()
            .id(("subagent-card-split", item.id))
            .w(px(20.))
            .h(px(20.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .when(!suppress_hover, |d| {
                d.hover(move |s| s.bg(split_btn_hover_bg))
            })
            .tooltip(|_, cx| crate::agent_panel::HeaderTooltip::new("Open in new panel", cx))
            .child(
                svg()
                    .data(SPLIT_PANEL_SVG)
                    .size(px(11.5))
                    .flex_shrink_0()
                    .text_color(t.dim),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.emit_subagent_navigate(Some(sid_split.clone()), true, cx);
            }));

        let top_row = div()
            .w_full()
            .min_w_0()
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
                    .gap(px(8.))
                    .child(pill)
                    .child(
                        div()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(if is_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active { t.fg } else { t.text })
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(card.title.clone()),
                    )
                    .when_some(cwd_chip, |d, cwd_name| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(t.control)
                                .text_size(aera_ui::rem_px(10.))
                                .text_color(t.dim)
                                .child(cwd_name),
                        )
                    })
                    .when_some(
                        card.model_label
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string),
                        |d, model_name| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(t.muted)
                                    .child(format!("· {model_name}")),
                            )
                        },
                    )
                    .when(!show_two_lines, |d| {
                        d.when_some(tool_count_text.clone(), |d, tc| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(aera_ui::rem_px(11.))
                                    .text_color(t.dim)
                                    .child(format!("· {tc}")),
                            )
                        })
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(status_dot)
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.))
                                    .font_weight(if is_active || is_error {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_active || is_error {
                                        status_color
                                    } else {
                                        t.dim
                                    })
                                    .child(if show_two_lines {
                                        if let Some(ref tc) = tool_count_text {
                                            format!("{status_label} · {tc}")
                                        } else {
                                            status_label.to_string()
                                        }
                                    } else {
                                        status_label.to_string()
                                    }),
                            ),
                    )
                    .when_some(stop_btn, gpui::ParentElement::child)
                    .child(split_btn)
                    .child(
                        svg()
                            .data(ARROW_RIGHT_SVG)
                            .size(px(12.))
                            .flex_shrink_0()
                            .text_color(t.dim),
                    ),
            );

        div()
            .id(("subagent-card", item.id))
            .w_full()
            .min_w_0()
            .pl(px(if show_two_lines { 6. } else { 2. }))
            .pr(px(if show_two_lines { 8. } else { 4. }))
            .py(px(if show_two_lines { 6. } else { 3. }))
            .rounded(px(if show_two_lines { 7. } else { 5. }))
            .border_l_2()
            .border_color(if focused {
                t.accent
            } else {
                gpui::transparent_black()
            })
            .when(show_two_lines && !focused, |d| d.bg(t.surface))
            .when(focused, |d| d.bg(hover_bg))
            .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(top_row)
            .when_some(second_line, gpui::ParentElement::child)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                this.emit_subagent_navigate(Some(sid_open.clone()), ev.modifiers().shift, cx);
            }))
            .into_any_element()
    }

    /// Whether a `SessionMessage` block should currently render expanded.
    ///
    /// - Inside a child subagent view, incoming instructions from its immediate parent
    ///   start expanded (and collapse when toggled).
    /// - Inside a parent view (or for outgoing / child-reply messages), messages start
    ///   collapsed into a compact 1-line row and expand on click.
    pub(crate) fn is_session_message_expanded(&self, item: &ChatBlockItem) -> bool {
        let Some(msg) = item.as_session_message() else {
            return false;
        };
        let default_expanded = self.subagent_role.as_ref().is_some_and(|role| {
            !msg.is_outgoing
                && msg.sender_session_id.as_deref() == Some(role.parent_session_id.as_str())
        });
        if default_expanded {
            !item.expanded
        } else {
            item.expanded
        }
    }

    fn cached_session_message(&self, item_id: u64, markdown: &str) -> Rc<CachedSessionMessage> {
        {
            let cache = self.render_cache.session_messages.borrow();
            if let Some(entry) = cache.get(item_id)
                && entry.source.as_ref() == markdown
            {
                return Rc::clone(entry);
            }
        }
        let t = &self.theme;
        let preview = session_message_preview(markdown).map(SharedString::from);
        let blocks = split_markdown_blocks(markdown);
        let mut parts = Vec::with_capacity(blocks.len());
        let mut offset = 0usize;
        let mut has_any_text = false;
        for block in blocks {
            match block.kind {
                ParsedBlockKind::Heading => {
                    if has_any_text {
                        offset += 1;
                    }
                    let (plain, highlights, links) =
                        parse_markdown_inline_with_links_streaming_themed(
                            &block.markdown,
                            t.fg,
                            t.fg,
                            t.info,
                            t.success,
                            None,
                            false,
                        );
                    let len = plain.len();
                    parts.push(CachedSessionMessagePart::Heading {
                        plain: SharedString::from(plain),
                        highlights: self.render_cache.intern_highlights(highlights),
                        links: self.render_cache.intern_links(links),
                        base_offset: offset,
                    });
                    offset += len;
                    has_any_text = true;
                }
                ParsedBlockKind::Paragraph | ParsedBlockKind::ListItem | ParsedBlockKind::Table => {
                    if has_any_text {
                        offset += 1;
                    }
                    let (plain, highlights, links) =
                        parse_markdown_inline_with_links_streaming_themed(
                            &block.markdown,
                            t.text,
                            t.fg,
                            t.info,
                            t.success,
                            None,
                            false,
                        );
                    let len = plain.len();
                    parts.push(CachedSessionMessagePart::Body {
                        plain: SharedString::from(plain),
                        highlights: self.render_cache.intern_highlights(highlights),
                        links: self.render_cache.intern_links(links),
                        base_offset: offset,
                    });
                    offset += len;
                    has_any_text = true;
                }
                ParsedBlockKind::Quote => {
                    if has_any_text {
                        offset += 1;
                    }
                    let (plain, highlights, links) =
                        parse_markdown_inline_with_links_streaming_themed(
                            &block.markdown,
                            t.muted,
                            t.fg,
                            t.info,
                            t.success,
                            None,
                            false,
                        );
                    let len = plain.len();
                    parts.push(CachedSessionMessagePart::Quote {
                        plain: SharedString::from(plain),
                        highlights: self.render_cache.intern_highlights(highlights),
                        links: self.render_cache.intern_links(links),
                        base_offset: offset,
                    });
                    offset += len;
                    has_any_text = true;
                }
                ParsedBlockKind::Code => {
                    if has_any_text {
                        offset += 1;
                    }
                    let lang_label = SharedString::from(block.code_lang.trim().to_uppercase());
                    let highlights = highlight_code_block(&block.raw_text, &block.code_lang, t);
                    let len = block.raw_text.len();
                    parts.push(CachedSessionMessagePart::Code {
                        lang_label,
                        raw: SharedString::from(block.raw_text),
                        highlights: self.render_cache.intern_highlights(highlights),
                        base_offset: offset,
                    });
                    offset += len;
                    has_any_text = true;
                }
                ParsedBlockKind::ThematicBreak => {
                    parts.push(CachedSessionMessagePart::ThematicBreak);
                }
                ParsedBlockKind::Image { alt, url } => {
                    if has_any_text {
                        offset += 1;
                    }
                    let label = if alt.trim().is_empty() { url } else { alt };
                    let len = label.len();
                    parts.push(CachedSessionMessagePart::Image {
                        label: SharedString::from(label),
                        base_offset: offset,
                    });
                    offset += len;
                    has_any_text = true;
                }
            }
        }
        let cached = Rc::new(CachedSessionMessage {
            source: markdown.into(),
            preview,
            plain_len: offset,
            parts,
        });
        self.render_cache
            .session_messages
            .borrow_mut()
            .insert_bounded(item_id, Rc::clone(&cached), 64);
        cached
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SessionMessageNavTarget {
    Root,
    Subagent(String),
}

impl SessionMessageNavTarget {
    pub(crate) fn into_option(self) -> Option<String> {
        match self {
            Self::Root => None,
            Self::Subagent(sid) => Some(sid),
        }
    }
}

impl ChatView {
    pub(crate) fn session_message_nav_target(
        &self,
        msg: &SessionMessageBlock,
    ) -> Option<SessionMessageNavTarget> {
        let root_sid = self
            .subagent_role
            .as_ref()
            .map(|r| r.root_session_id.as_str());
        if msg.is_outgoing {
            msg.recipient_session_id.as_ref().map(|sid| {
                if root_sid == Some(sid.as_str()) {
                    SessionMessageNavTarget::Root
                } else {
                    SessionMessageNavTarget::Subagent(sid.clone())
                }
            })
        } else if let Some(root_id) = root_sid {
            msg.sender_session_id.as_ref().map(|sid| {
                if sid == root_id {
                    SessionMessageNavTarget::Root
                } else {
                    SessionMessageNavTarget::Subagent(sid.clone())
                }
            })
        } else {
            msg.sender_session_id
                .as_ref()
                .map(|sid| SessionMessageNavTarget::Subagent(sid.clone()))
        }
    }

    /// Renders an inter-session `session_message` block (e.g. instructions from a parent
    /// agent to a child subagent, or a subagent's report back to the parent). Never rendered
    /// with the human user's avatar.
    pub(super) fn render_session_message(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        resolved_sel: Option<ResolvedSelection>,
        active_caret: Option<crate::selection::ActiveCaret>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(msg) = item.as_session_message() else {
            return div().into_any_element();
        };
        if msg.markdown.trim().is_empty() {
            return div().into_any_element();
        }
        let t = &self.theme;
        let hover_bg = t.hover;
        let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
        let item_id = item.id;
        let header_label = session_message_header_label(msg);
        let is_expanded = self.is_session_message_expanded(item);
        let nav_target = self.session_message_nav_target(msg);

        let cached = self.cached_session_message(item_id, &msg.markdown);

        if !is_expanded {
            let focused = active_caret.is_some_and(|c| c.item_idx == idx);
            let preview = cached.preview.clone();
            let jump_btn = nav_target.map(|target| {
                div()
                    .id(("session-msg-jump", item_id))
                    .p(px(2.))
                    .rounded(px(4.))
                    .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
                    .cursor(CursorStyle::PointingHand)
                    .flex_shrink_0()
                    .child(svg().data(ARROW_RIGHT_SVG).size(px(12.)).text_color(t.dim))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.emit_subagent_navigate(
                            target.clone().into_option(),
                            ev.modifiers().shift,
                            cx,
                        );
                    }))
            });

            return div()
                .id(("session-msg-collapsed", item_id))
                .w_full()
                .min_w_0()
                .pl(px(2.))
                .pr(px(4.))
                .py(px(3.))
                .rounded(px(5.))
                .border_l_2()
                .border_color(if focused {
                    t.accent
                } else {
                    gpui::transparent_black()
                })
                .when(focused, |d| d.bg(hover_bg))
                .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
                .cursor(CursorStyle::PointingHand)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_expanded_by_id(item_id, idx, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            svg()
                                .data(SUBAGENT_ROBOT_SVG)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(t.accent),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(aera_ui::rem_px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.muted)
                                .child(header_label),
                        )
                        .when_some(preview, |d, line| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(aera_ui::rem_px(12.))
                                    .text_color(t.dim)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(line),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when_some(jump_btn, gpui::ParentElement::child)
                        .child(
                            svg()
                                .data(CHEVRON_RIGHT_SVG)
                                .size(px(12.))
                                .flex_shrink_0()
                                .text_color(t.dim),
                        ),
                )
                .into_any_element();
        }

        let nav_btn = nav_target.map(|target| {
            div()
                .id(("session-msg-nav", item_id))
                .px(px(5.))
                .py(px(1.5))
                .rounded(px(4.))
                .when(!suppress_hover, |d| d.hover(move |s| s.bg(hover_bg)))
                .cursor(CursorStyle::PointingHand)
                .flex()
                .items_center()
                .gap(px(3.))
                .text_size(aera_ui::rem_px(11.))
                .text_color(t.dim)
                .child("Open")
                .child(
                    svg()
                        .data(ARROW_RIGHT_SVG)
                        .size(px(11.))
                        .flex_shrink_0()
                        .text_color(t.dim),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.emit_subagent_navigate(
                        target.clone().into_option(),
                        ev.modifiers().shift,
                        cx,
                    );
                }))
        });

        let header_row = div()
            .id(("session-msg-header", item_id))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_expanded_by_id(item_id, idx, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        svg()
                            .data(SUBAGENT_ROBOT_SVG)
                            .size(px(12.))
                            .flex_shrink_0()
                            .text_color(t.accent),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(header_label),
                    )
                    .child(
                        svg()
                            .data(CHEVRON_DOWN_SVG)
                            .size(px(11.))
                            .flex_shrink_0()
                            .text_color(t.dim),
                    ),
            )
            .when_some(nav_btn, gpui::ParentElement::child);

        let drafts = self.inline_drafts_for_item(item_id, cx);
        let card = div()
            .id(("session-msg-block", item_id))
            .w_full()
            .min_w_0()
            .px(px(11.))
            .py(px(8.))
            .rounded(px(7.))
            .bg(t.surface)
            .border_l_2()
            .border_color(t.accent.opacity(0.55))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(header_row)
            .child(self.render_session_message_markdown(
                idx,
                item_id,
                &cached,
                &drafts,
                resolved_sel,
                text_registry,
                cx,
            ));

        if drafts.is_empty() {
            card.into_any_element()
        } else {
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(card)
                .children(
                    drafts
                        .iter()
                        .map(|draft| self.render_inline_quote_composer(draft, cx)),
                )
                .into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_session_message_markdown(
        &self,
        idx: usize,
        item_id: u64,
        cached: &CachedSessionMessage,
        drafts: &[RenderableInlineDraft],
        resolved_sel: Option<ResolvedSelection>,
        text_registry: &Rc<RefCell<Vec<RenderedTextBlock>>>,
        cx: &gpui::App,
    ) -> AnyElement {
        let t = &self.theme;
        if cached.parts.is_empty() {
            return div().into_any_element();
        }
        let extra_quote_ranges = self.extra_quote_highlights_for_item(item_id, cx);
        let search_results = self.active_search_results();
        let item_sel = resolved_sel.and_then(|s| s.range_for_index(idx, cached.plain_len));
        let mut children: Vec<AnyElement> = Vec::with_capacity(cached.parts.len());

        let make_selectable = |part_ix: usize,
                               plain: &SharedString,
                               highlights: &SharedHighlights,
                               links: &SharedLinks,
                               base_offset: usize| {
            let part_end = base_offset + plain.len();
            let part_range = base_offset..part_end;
            let part_sel = slice_range_for_segment(item_sel.clone(), &part_range);
            let mut part_quotes: Vec<Range<usize>> = drafts
                .iter()
                .filter_map(|d| {
                    slice_range_for_segment(Some(d.selected_range.clone()), &part_range)
                })
                .collect();
            part_quotes.extend(
                extra_quote_ranges
                    .iter()
                    .filter_map(|r| slice_range_for_segment(Some(r.clone()), &part_range)),
            );
            SelectableText::new(
                item_id,
                idx,
                plain.clone(),
                Rc::clone(links),
                part_sel,
                Rc::clone(text_registry),
            )
            .with_highlights(Rc::clone(highlights))
            .with_shaped_cache(Rc::clone(&self.render_cache.shaped_texts), part_ix)
            .with_base_offset(base_offset)
            .with_quote_ranges(part_quotes)
            .with_search_results(search_results.clone())
        };

        for (part_ix, part) in cached.parts.iter().enumerate() {
            match part {
                CachedSessionMessagePart::Heading {
                    plain,
                    highlights,
                    links,
                    base_offset,
                } => {
                    children.push(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(t.scaled_px(14.))
                            .line_height(t.scaled_px(20.))
                            .font_weight(t.bold_weight())
                            .text_color(t.fg)
                            .child(make_selectable(
                                part_ix,
                                plain,
                                highlights,
                                links,
                                *base_offset,
                            ))
                            .into_any_element(),
                    );
                }
                CachedSessionMessagePart::Body {
                    plain,
                    highlights,
                    links,
                    base_offset,
                } => {
                    children.push(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(t.scaled_px(13.))
                            .line_height(t.scaled_px(19.5))
                            .font_weight(t.font_weight)
                            .text_color(t.text)
                            .child(make_selectable(
                                part_ix,
                                plain,
                                highlights,
                                links,
                                *base_offset,
                            ))
                            .into_any_element(),
                    );
                }
                CachedSessionMessagePart::Quote {
                    plain,
                    highlights,
                    links,
                    base_offset,
                } => {
                    children.push(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl(px(8.))
                            .border_l_2()
                            .border_color(t.border)
                            .text_size(t.scaled_px(12.5))
                            .line_height(t.scaled_px(18.5))
                            .text_color(t.muted)
                            .child(make_selectable(
                                part_ix,
                                plain,
                                highlights,
                                links,
                                *base_offset,
                            ))
                            .into_any_element(),
                    );
                }
                CachedSessionMessagePart::Code {
                    lang_label,
                    raw,
                    highlights,
                    base_offset,
                } => {
                    children.push(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(9.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(t.bg)
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .when(!lang_label.is_empty(), |d| {
                                d.child(div().text_xs().text_color(t.dim).child(lang_label.clone()))
                            })
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .font(aera_ui::monospace_font())
                                    .text_size(t.scaled_px(12.))
                                    .line_height(t.scaled_px(17.5))
                                    .font_weight(t.font_weight)
                                    .text_color(t.text)
                                    .child(make_selectable(
                                        part_ix,
                                        raw,
                                        highlights,
                                        &self.render_cache.empty_links,
                                        *base_offset,
                                    )),
                            )
                            .into_any_element(),
                    );
                }
                CachedSessionMessagePart::ThematicBreak => {
                    children.push(
                        div()
                            .w_full()
                            .py(px(3.))
                            .child(div().w_full().h(px(1.)).bg(t.border))
                            .into_any_element(),
                    );
                }
                CachedSessionMessagePart::Image { label, base_offset } => {
                    children.push(
                        div()
                            .text_size(t.scaled_px(12.))
                            .text_color(t.muted)
                            .child(make_selectable(
                                part_ix,
                                label,
                                &self.render_cache.empty_highlights,
                                &self.render_cache.empty_links,
                                *base_offset,
                            ))
                            .into_any_element(),
                    );
                }
            }
        }
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .children(children)
            .into_any_element()
    }

    /// Renders the read-only bottom footer that replaces the prompt composer in a child subagent view.
    pub(super) fn render_subagent_readonly_footer(
        &self,
        role: &SubagentRoleState,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let av = self.effective_avatar_size();
        let text_pl = av + 14.0;
        let text_max_width = self.layout_widths.text_max_width;
        let has_approval =
            self.queue.pending_permission.is_some() || self.queue.pending_elicitation.is_some();
        let (status_color, status_label) = subagent_state_colors(&role.state, has_approval, t);

        let dir_detail = if role.differs_from_parent_cwd {
            role.effective_cwd.as_ref().map_or_else(
                || "separate directory".to_string(),
                |p| format!("worktree: {}", short_cwd_label(&p.to_string_lossy())),
            )
        } else {
            format!("same directory as \"{}\"", role.parent_title)
        };

        let summary_line = if let Some(err) = role.state.error_message() {
            format!("Error: {err} · Subagent of \"{}\"", role.parent_title)
        } else {
            format!(
                "{status_label} · Subagent of \"{}\" · {dir_detail}",
                role.parent_title
            )
        };

        let back_target: Option<String> = if role.parent_session_id == role.root_session_id
            || role.parent_session_id.is_empty()
        {
            None
        } else {
            Some(role.parent_session_id.clone())
        };
        let can_cancel = role.can_cancel && role.state.is_active();
        let cancel_sid = role.session_id.clone();
        let root_for_cancel = role.root_chat.clone();
        let hover_bg = t.hover;

        div()
            .id("subagent-readonly-footer")
            .w_full()
            .px(px(18.))
            .pb(px(18.))
            .pt(px(6.))
            .flex()
            .flex_col()
            .when_some(self.queue.pending_permission.as_ref(), |d, perm| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_permission_card(perm, window, cx)),
                        ),
                )
            })
            .when_some(self.queue.pending_elicitation.as_ref(), |d, elicit| {
                d.child(
                    div()
                        .w_full()
                        .pl(px(text_pl))
                        .pr(px(12.))
                        .pb(px(10.))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .when_some(text_max_width, |d, w| d.max_w(px(w)))
                                .child(self.render_elicitation_card(elicit, cx)),
                        ),
                )
            })
            .child(
                div().w_full().pl(px(text_pl)).pr(px(12.)).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .when_some(text_max_width, |d, w| d.max_w(px(w)))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(t.surface)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(
                                    div()
                                        .size(px(6.5))
                                        .rounded_full()
                                        .bg(status_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(if role.state.is_error() {
                                            t.danger
                                        } else {
                                            t.muted
                                        })
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(summary_line),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(can_cancel, |d| {
                                    let danger = t.danger;
                                    d.child(
                                        div()
                                            .id("subagent-footer-stop")
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(5.))
                                            .bg(danger.opacity(0.14))
                                            .hover(move |s| s.bg(danger.opacity(0.24)))
                                            .cursor(CursorStyle::PointingHand)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(danger)
                                            .child("Stop")
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.stop_propagation();
                                                let root = root_for_cancel.clone();
                                                let sid = cancel_sid.clone();
                                                cx.defer(move |cx| {
                                                    let _ = root.update(cx, |root, cx| {
                                                        root.cancel_subagent(&sid, cx);
                                                    });
                                                });
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("subagent-footer-back")
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(5.))
                                        .bg(t.control)
                                        .hover(move |s| s.bg(hover_bg))
                                        .cursor(CursorStyle::PointingHand)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.fg)
                                        .child("← Parent")
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.emit_subagent_navigate(
                                                back_target.clone(),
                                                false,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                ),
            )
            .into_any_element()
    }

    /// Renders a compact 1-line strip of currently running / waiting subagents above the parent
    /// composer so background subagents remain visible even after the parent turn completes.
    pub(super) fn render_running_subagents_strip(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mut active_iter = self
            .subagents
            .tree
            .iter()
            .filter(|rec| rec.state.is_active() || rec.has_pending_approval)
            .peekable();
        active_iter.peek()?;
        let t = &self.theme;
        let hover_bg = t.hover;

        let mut pills_row = div().flex().flex_wrap().items_center().gap(px(5.)).child(
            div()
                .text_size(aera_ui::rem_px(11.))
                .text_color(t.dim)
                .child("Active subagents:"),
        );

        for rec in active_iter {
            let (dot_color, _) = subagent_state_colors(&rec.state, rec.has_pending_approval, t);
            let sid_click = rec.session_id.clone();
            let title = rec.display_title();
            pills_row = pills_row.child(
                div()
                    .id(("active-subagent-pill", rec.order))
                    .px(px(7.))
                    .py(px(2.5))
                    .rounded(px(5.))
                    .bg(t.surface)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .size(px(5.5))
                            .rounded_full()
                            .bg(dot_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        svg()
                            .data(SUBAGENT_ROBOT_SVG)
                            .size(px(11.))
                            .flex_shrink_0()
                            .text_color(t.purple),
                    )
                    .child(
                        div()
                            .max_w(px(180.))
                            .text_size(aera_ui::rem_px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.emit_subagent_navigate(
                            Some(sid_click.clone()),
                            ev.modifiers().shift,
                            cx,
                        );
                    })),
            );
        }

        Some(pills_row.into_any_element())
    }

    /// Renders a mirrored permission approval card on the parent view when a subagent awaits
    /// user permission, forwarding decisions directly to the child so only one response is sent.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_mirrored_subagent_permission_card(
        &self,
        child_session_id: String,
        child_order: usize,
        child_title: &str,
        child_chat: Entity<ChatView>,
        perm: &PendingPermission,
        weak_self: gpui::WeakEntity<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let open_sid = child_session_id;

        let mut buttons = div().flex().flex_wrap().items_center().gap(px(6.));
        for (ix, opt) in perm.options.iter().enumerate() {
            let opt_id = opt.option_id.clone();
            let child_for_btn = child_chat.clone();
            let is_primary = matches!(
                opt.kind,
                crate::acp_client::PermissionKind::AllowOnce
                    | crate::acp_client::PermissionKind::AllowAlways
            );
            let is_reject = matches!(
                opt.kind,
                crate::acp_client::PermissionKind::RejectOnce
                    | crate::acp_client::PermissionKind::RejectAlways
            );
            let (bg, fg) = if is_primary {
                (t.accent, t.accent_fg)
            } else if is_reject {
                (t.danger.opacity(0.14), t.danger)
            } else {
                (t.control, t.fg)
            };
            buttons = buttons.child(
                div()
                    .id((
                        "mirrored-perm-opt",
                        child_order.wrapping_mul(32).wrapping_add(ix),
                    ))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .bg(bg)
                    .hover(|s| s.opacity(0.88))
                    .cursor(CursorStyle::PointingHand)
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(opt.name.clone())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        child_for_btn.update(cx, |cv, cx| {
                            cv.respond_permission(Some(opt_id.clone()), cx);
                        });
                    }),
            );
        }

        let child_for_cancel = child_chat;
        buttons = buttons.child(
            div()
                .id("mirrored-perm-cancel")
                .px(px(8.))
                .py(px(4.))
                .rounded(px(5.))
                .hover(move |s| s.bg(hover_bg))
                .cursor(CursorStyle::PointingHand)
                .text_xs()
                .text_color(t.muted)
                .child("Cancel")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    child_for_cancel.update(cx, |cv, cx| {
                        cv.respond_permission(None, cx);
                    });
                }),
        );

        div()
            .id("mirrored-subagent-permission-card")
            .w_full()
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.surface)
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                svg()
                                    .data(SUBAGENT_ROBOT_SVG)
                                    .size(px(12.))
                                    .text_color(t.accent),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.accent)
                                    .child(format!("Subagent: {child_title}")),
                            ),
                    )
                    .child(
                        div()
                            .id("mirrored-perm-open-subagent")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .text_color(t.muted)
                            .child("Open →")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |ev: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                let open_in_new_panel = ev.modifiers().shift;
                                let target = Some(open_sid.clone());
                                let _ = weak_self.update(cx, |this, cx| {
                                    this.emit_subagent_navigate(target, open_in_new_panel, cx);
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.fg)
                    .child(perm.title.clone()),
            )
            .when_some(perm.detail.clone(), |d, detail| {
                d.child(
                    div()
                        .text_size(aera_ui::rem_px(11.5))
                        .text_color(t.muted)
                        .child(detail),
                )
            })
            .child(buttons)
            .into_any_element()
    }

    /// Renders a compact attention card on the parent view when a subagent awaits elicitation input.
    pub(super) fn render_mirrored_subagent_elicitation_card(
        &self,
        child_session_id: String,
        child_title: &str,
        message: String,
        child_chat: Entity<ChatView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let open_sid = child_session_id;

        div()
            .id("mirrored-subagent-elicitation-card")
            .w_full()
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.surface)
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        svg()
                            .data(SUBAGENT_ROBOT_SVG)
                            .size(px(12.))
                            .text_color(t.accent),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent)
                            .child(format!("Subagent \"{child_title}\" needs input")),
                    ),
            )
            .child(div().text_xs().text_color(t.text).child(message))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("mirrored-elicit-respond")
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .bg(t.accent)
                            .hover(|s| s.opacity(0.88))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.accent_fg)
                            .child("Respond in subagent →")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.emit_subagent_navigate(
                                    Some(open_sid.clone()),
                                    ev.modifiers().shift,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        div()
                            .id("mirrored-elicit-cancel")
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                            .text_xs()
                            .text_color(t.muted)
                            .child("Cancel")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                child_chat.update(cx, |cv, cx| {
                                    cv.respond_elicitation(
                                        crate::elicitation::ElicitationDecision::Cancel,
                                        cx,
                                    );
                                });
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn session_message_preview(markdown: &str) -> Option<String> {
    let line = markdown
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))?;
    let plain = parse_markdown_inline_plain(line, false);
    let trimmed = plain.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn session_message_header_label(msg: &SessionMessageBlock) -> SharedString {
    if msg.is_outgoing {
        if let Some(ref lbl) = msg.recipient_label {
            SharedString::from(format!("To {lbl}"))
        } else if msg.recipient_session_id.is_some() {
            SharedString::from("To subagent")
        } else {
            SharedString::from("To another session")
        }
    } else if let Some(ref lbl) = msg.sender_label {
        SharedString::from(format!("From {lbl}"))
    } else if msg.sender_session_id.is_some() {
        SharedString::from("From parent session")
    } else {
        SharedString::from("From another session")
    }
}
