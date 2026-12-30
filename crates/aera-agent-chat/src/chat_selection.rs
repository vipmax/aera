use std::time::Duration;

use gpui::{
    Anchor, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Focusable as _,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled, Window,
    anchored, deferred, div, point, prelude::FluentBuilder as _, px, size,
};
use smallvec::SmallVec;

use crate::chat_view::{
    ActivateFocused, ActivateFocusedSecondary, ChatView, ClearSelection, CopySelection, Find,
    MoveDown, MoveLeft, MoveRight, MoveToDocEnd, MoveToDocStart, MoveToLineEnd, MoveToLineStart,
    MoveToNextTurn, MoveToNextWord, MoveToPrevTurn, MoveToPrevWord, MoveUp, OpenFileRequested,
    PageDown, PageUp, QuoteSelection, RevertEditedFiles, SelectAll, SelectDown, SelectLeft,
    SelectPageDown, SelectPageUp, SelectRight, SelectToDocEnd, SelectToDocStart, SelectToLineEnd,
    SelectToLineStart, SelectToNextWord, SelectToPrevWord, SelectUp,
};
use crate::model::{BlockKind, ChatBlockItem};
use crate::selection::{
    ChatSelection, RenderedTextBlock, TextAnchor, clamp_char_boundary, for_each_text_range_rect,
    hit_test_blocks, hit_test_direct, hit_test_link, plain_text_for_item, word_range_at,
};

const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);

#[derive(Clone, Copy)]
struct CompactToolRowHit {
    item_id: u64,
    idx: usize,
    is_review: bool,
}

#[derive(Clone, Copy)]
enum ComposerFocusTarget {
    FirstLineAtX(Option<Pixels>),
    End,
}

struct VerticalStepOrigin {
    item_ix: usize,
    head: TextAnchor,
    plain: SharedString,
    min_off: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditedFilesFocusTarget {
    Revert,
    Review,
    File(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerStackStop {
    Permission,
    QueuedPrompt(u64),
    ComposerInlineQuote(u64),
    MainInput,
}

#[derive(Clone, Copy)]
pub(crate) enum SelectionMode {
    Char,
    Word {
        base_start: TextAnchor,
        base_end: TextAnchor,
    },
    Block {
        base_item_id: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChatLinkTarget {
    File { path: String, line: Option<usize> },
    External(String),
}

pub(crate) fn classify_chat_link(url: &str) -> Option<ChatLinkTarget> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let raw = rest
            .strip_prefix("localhost")
            .filter(|s| s.starts_with('/'))
            .unwrap_or(rest);
        // On Windows, `file:///C:/Users/...` leaves a leading `/` before the drive letter.
        let raw = strip_leading_slash_before_windows_drive(raw);
        return parse_file_target(raw).map(|(path, line)| ChatLinkTarget::File { path, line });
    }
    if has_external_scheme(trimmed) {
        return Some(ChatLinkTarget::External(trimmed.to_string()));
    }
    parse_file_target(trimmed).map(|(path, line)| ChatLinkTarget::File { path, line })
}

fn strip_leading_slash_before_windows_drive(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes[3] == b'/' || bytes[3] == b'\\')
    {
        &raw[1..]
    } else {
        raw
    }
}

fn parse_file_target(raw: &str) -> Option<(String, Option<usize>)> {
    let (path_part, fragment) = match raw.split_once('#') {
        Some((p, frag)) => (p, Some(frag)),
        None => (raw, None),
    };
    let (path_part, colon_line) = split_colon_line_suffix(path_part);
    let line = colon_line.or_else(|| fragment.and_then(parse_line_fragment));
    let decoded = percent_decode(path_part);
    if decoded.is_empty() {
        None
    } else {
        Some((decoded, line))
    }
}

fn has_external_scheme(s: &str) -> bool {
    if s.contains("://") {
        return true;
    }
    let Some((prefix, rest)) = s.split_once(':') else {
        return false;
    };
    if prefix.len() < 2
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    let before_frag = rest.split_once('#').map_or(rest, |(p, _)| p);
    !is_line_col_suffix(before_frag)
}

fn is_line_col_suffix(s: &str) -> bool {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let Some((line, col)) = s.split_once(':') else {
        return false;
    };
    !line.is_empty()
        && !col.is_empty()
        && line.bytes().all(|b| b.is_ascii_digit())
        && col.bytes().all(|b| b.is_ascii_digit())
}

fn split_colon_line_suffix(path: &str) -> (&str, Option<usize>) {
    let Some((prefix, tail)) = path.rsplit_once(':') else {
        return (path, None);
    };
    if prefix.is_empty() {
        return (path, None);
    }
    if let Some((prefix2, line_str)) = prefix.rsplit_once(':')
        && !prefix2.is_empty()
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
        && let Ok(line) = line_str.parse::<usize>()
        && line > 0
    {
        return (prefix2, Some(line));
    }
    if let Ok(line) = tail.parse::<usize>()
        && line > 0
    {
        return (prefix, Some(line));
    }
    (path, None)
}

fn parse_line_fragment(frag: &str) -> Option<usize> {
    let first = frag.split('-').next()?.trim();
    let digits = first
        .strip_prefix('L')
        .or_else(|| first.strip_prefix('l'))
        .unwrap_or(first);
    digits.parse::<usize>().ok().filter(|&n| n > 0)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

impl ChatView {
    #[inline]
    pub(crate) fn has_non_empty_selection(&self) -> bool {
        self.selection_state
            .selection
            .filter(|sel| !sel.is_empty())
            .is_some_and(|sel| sel.text_flags(&self.model.items).0)
    }

    #[inline]
    pub(crate) fn close_selection_menu(&mut self, cx: &mut Context<Self>) {
        if self.overlays.selection_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn is_point_in_selection(&self, pos: Point<Pixels>) -> bool {
        let Some(sel) = self.selection_state.selection.filter(|s| !s.is_empty()) else {
            return false;
        };
        let Some((resolved, hint)) = sel.resolve_with_hint(
            &self.model.items,
            self.selection_state.resolved_index_hint.get(),
        ) else {
            return false;
        };
        self.selection_state.resolved_index_hint.set(Some(hint));

        let blocks = self.selection_state.rendered_texts.borrow();
        let mut inside = false;
        for blk in blocks.iter() {
            if blk.idx < resolved.start_ix || blk.idx > resolved.end_ix {
                continue;
            }
            let sel_s = if blk.idx == resolved.start_ix {
                resolved.start_offset
            } else {
                0
            };
            let sel_e = if blk.idx == resolved.end_ix {
                resolved.end_offset
            } else {
                usize::MAX
            };
            let seg_s = sel_s.saturating_sub(blk.base_offset).min(blk.plain.len());
            let seg_e = sel_e.saturating_sub(blk.base_offset).min(blk.plain.len());
            if seg_s >= seg_e {
                continue;
            }
            if pos.y < blk.bounds.top() - px(2.) || pos.y > blk.bounds.bottom() + px(2.) {
                continue;
            }
            for_each_text_range_rect(&blk.layout, blk.bounds, &(seg_s..seg_e), |rect| {
                if pos.x >= rect.left() - px(2.)
                    && pos.x <= rect.right() + px(2.)
                    && pos.y >= rect.top() - px(2.)
                    && pos.y <= rect.bottom() + px(2.)
                {
                    inside = true;
                }
            });
            if inside {
                return true;
            }
            // Also treat right-margin padding on a row selected up to its block end as inside.
            if (blk.idx < resolved.end_ix || sel_e >= blk.base_offset + blk.plain.len())
                && pos.x >= blk.bounds.left()
            {
                return true;
            }
        }
        false
    }

    fn copy_chat_selection_to_clipboard(&self, cx: &mut Context<Self>) {
        let Some(sel) = self.selection_state.selection else {
            return;
        };
        let text = sel.extract_text(&self.model.items);
        if !text.is_empty() {
            cx.write_clipboard(
                gpui::ClipboardKind::Standard,
                ClipboardItem::new_string(text),
            );
        }
    }

    pub fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_chat_selection_to_clipboard(cx);
        self.close_selection_menu(cx);
    }

    pub fn clear_selection(
        &mut self,
        _: &ClearSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlays.image_viewer.is_some() {
            self.overlays.last_escape_at = None;
            self.close_image_viewer(Some(window), cx);
            return;
        }
        if self.search.open {
            self.overlays.last_escape_at = None;
            self.close_find(window, cx);
            return;
        }
        if self.overlays.selection_menu.is_some() {
            self.overlays.last_escape_at = None;
            self.close_selection_menu(cx);
            return;
        }
        if self.overlays.link_menu.is_some() {
            self.overlays.last_escape_at = None;
            self.close_link_context_menu(cx);
            return;
        }
        if self.overlays.checkpoint_menu.is_some() {
            self.overlays.last_escape_at = None;
            self.close_checkpoint_menu_with_focus(window, cx);
            return;
        }
        if let Some(menu) = &self.overlays.config_menu {
            self.overlays.last_escape_at = None;
            if menu.search_open {
                self.close_config_search(Some(window), cx);
            } else {
                self.close_config_menu_with_focus(window, cx);
            }
            return;
        }
        if self.avatars.popover.is_some() {
            self.overlays.last_escape_at = None;
            self.handle_avatar_popover_escape(Some(window), cx);
            return;
        }
        if self.selection_state.selection.is_some() || self.selection_state.is_selecting {
            self.overlays.last_escape_at = None;
            self.selection_state.selection = None;
            self.selection_state.is_selecting = false;
            self.selection_state.drag_pos = None;
            self.selection_state.goal_x = None;
            self.scroll.pending_reveal_caret = None;
            self.pause_caret_blink_if_active();
            cx.notify();
            return;
        }
        if !self.model.is_streaming {
            self.overlays.last_escape_at = None;
            return;
        }
        self.overlays.last_escape_at = None;
        if let Some(ref role) = self.subagent_role {
            if role.can_cancel && role.state.is_active() {
                let sid = role.session_id.clone();
                let root = role.root_chat.clone();
                cx.defer(move |cx| {
                    let _ = root.update(cx, |root_view, cx| {
                        root_view.cancel_subagent(&sid, cx);
                    });
                });
            }
            return;
        }
        self.cancel_turn(cx);
    }

    pub fn on_chat_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.overlays.selection_menu = None;
        let hit = {
            let blocks = self.selection_state.rendered_texts.borrow();
            if ev.click_count >= 2 {
                hit_test_direct(&blocks, ev.position)
            } else {
                hit_test_blocks(&blocks, ev.position)
            }
        };
        let Some(hit) = hit else {
            self.selection_state.selection = None;
            self.selection_state.is_selecting = false;
            self.selection_state.goal_x = None;
            self.pause_caret_blink_if_active();
            cx.notify();
            return;
        };

        self.selection_state.goal_x = None;
        self.reset_caret_blink();

        if ev.click_count >= 3 {
            let block_len = self
                .model
                .items
                .iter()
                .find(|b| b.id == hit.item_id)
                .and_then(plain_text_for_item)
                .map_or(hit.offset, |p| p.len());
            self.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: hit.item_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: hit.item_id,
                    offset: block_len,
                },
            });
            self.selection_state.mode = SelectionMode::Block {
                base_item_id: hit.item_id,
            };
            self.selection_state.is_selecting = true;
            self.selection_state.drag_pos = Some(ev.position);
            cx.notify();
            return;
        }

        if ev.click_count == 2 {
            let word = self
                .model
                .items
                .iter()
                .find(|b| b.id == hit.item_id)
                .and_then(plain_text_for_item)
                .map(|p| word_range_at(&p, hit.offset))
                .unwrap_or(hit.offset..hit.offset);
            let base_start = TextAnchor {
                item_id: hit.item_id,
                offset: word.start,
            };
            let base_end = TextAnchor {
                item_id: hit.item_id,
                offset: word.end,
            };
            self.selection_state.selection = Some(ChatSelection {
                anchor: base_start,
                focus: base_end,
            });
            self.selection_state.mode = SelectionMode::Word {
                base_start,
                base_end,
            };
            self.selection_state.is_selecting = true;
            self.selection_state.drag_pos = Some(ev.position);
            cx.notify();
            return;
        }

        self.selection_state.mode = SelectionMode::Char;
        if ev.modifiers.shift {
            if let Some(sel) = &mut self.selection_state.selection {
                sel.focus = hit;
            } else {
                self.selection_state.selection = Some(ChatSelection {
                    anchor: hit,
                    focus: hit,
                });
            }
        } else {
            self.selection_state.selection = Some(ChatSelection {
                anchor: hit,
                focus: hit,
            });
        }
        self.selection_state.is_selecting = true;
        self.selection_state.drag_pos = Some(ev.position);
        cx.notify();
    }

    pub fn on_chat_right_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;
        self.overlays.config_menu = None;
        self.overlays.checkpoint_menu = None;
        self.overlays.link_menu = None;
        self.avatars.popover = None;
        if !self.is_point_in_selection(ev.position) {
            let clicked_link = {
                let blocks = self.selection_state.rendered_texts.borrow();
                hit_test_link(&blocks, ev.position)
            };
            if let Some(url) = clicked_link
                && self.open_link_context_menu_for_url(&url, ev.position, cx)
            {
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
                return;
            }
            if let Some(hit) = self.hit_test_compact_tool_row(ev.position)
                && let Some(item) = self
                    .model
                    .items
                    .get(hit.idx)
                    .filter(|b| b.id == hit.item_id)
                    .or_else(|| self.model.items.iter().find(|b| b.id == hit.item_id))
                && let Some(tool) = item.as_tool_call()
                && let Some(path) = tool.readable_media_path()
            {
                let toggle_tool = tool
                    .has_body()
                    .then_some((hit.item_id, hit.idx, item.expanded));
                let path = path.to_string();
                self.open_tool_image_context_menu(path, toggle_tool, ev.position, cx);
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
                return;
            }
        }
        if !self.has_non_empty_selection() {
            self.close_selection_menu(cx);
            return;
        }
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        self.clear_hover_state();
        self.overlays.selection_menu = Some(ev.position);
        cx.notify();
    }

    pub(super) fn render_selection_menu(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        let (can_copy, can_reply) = self
            .selection_state
            .selection
            .filter(|sel| !sel.is_empty())
            .map_or((false, false), |sel| sel.text_flags(&self.model.items));
        let can_find = can_copy;

        let menu_row =
            |id: &'static str, label: &'static str, shortcut: &'static str, enabled: bool| {
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .w_full()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .text_size(aera_ui::rem_px(12.))
                    .text_color(if enabled { t.fg } else { t.dim })
                    .when(enabled, |d| {
                        d.hover(move |s| s.bg(hover_bg))
                            .cursor(CursorStyle::PointingHand)
                    })
                    .child(label)
                    .when(!shortcut.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(aera_ui::rem_px(11.))
                                .text_color(if enabled { t.muted } else { t.dim })
                                .child(shortcut),
                        )
                    })
            };

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .position(anchor)
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("chat-selection-menu")
                        .debug_selector(|| "chat-selection-menu".to_string())
                        .w(px(216.))
                        .p(px(5.))
                        .rounded(px(10.))
                        .bg(t.surface_elevated)
                        .border_1()
                        .border_color(t.border_strong)
                        .shadow_md()
                        .occlude()
                        .cursor(CursorStyle::Arrow)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.close_selection_menu(cx);
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .child(
                            menu_row(
                                "chat-ctx-copy",
                                "Copy",
                                aera_ui::shortcut_label!("C"),
                                can_copy,
                            )
                            .when(can_copy, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_chat_selection_to_clipboard(cx);
                                    this.close_selection_menu(cx);
                                }))
                            }),
                        )
                        .child(
                            menu_row(
                                "chat-ctx-reply",
                                if self.is_subagent() {
                                    "Quote to Parent"
                                } else {
                                    "Reply to Selection"
                                },
                                "↵",
                                can_reply,
                            )
                            .when(can_reply, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.close_selection_menu(cx);
                                    this.open_inline_quote_from_selection(window, cx);
                                }))
                            }),
                        )
                        .child(
                            menu_row(
                                "chat-ctx-find",
                                "Find in Chat",
                                aera_ui::shortcut_label!("F"),
                                can_find,
                            )
                            .when(can_find, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.close_selection_menu(cx);
                                    this.find(&Find, window, cx);
                                }))
                            }),
                        )
                        .child(div().h(px(1.)).my(px(2.)).mx(px(4.)).bg(t.border_subtle))
                        .child(
                            menu_row("chat-ctx-clear", "Clear Selection", "Esc", true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.overlays.selection_menu = None;
                                    this.overlays.last_escape_at = None;
                                    this.selection_state.selection = None;
                                    this.selection_state.is_selecting = false;
                                    this.selection_state.drag_pos = None;
                                    this.selection_state.goal_x = None;
                                    this.pause_caret_blink_if_active();
                                    cx.notify();
                                }),
                            ),
                        ),
                ),
        )
        .into_any_element()
    }

    fn anchor_ord(&self, a: TextAnchor) -> Option<(usize, usize)> {
        self.model
            .items
            .iter()
            .position(|b| b.id == a.item_id)
            .map(|ix| (ix, a.offset))
    }

    fn autoscroll_delta(&self, pos: Point<Pixels>) -> Option<Pixels> {
        let vp = self.list_state.viewport_bounds();
        if vp.size.height <= px(1.) {
            return None;
        }
        let edge_zone = px(20.);
        let cur_y = self.current_scroll_y();
        let max_y = self.list_state.max_offset_for_scrollbar().y;

        if pos.y < vp.top() + edge_zone {
            if cur_y <= px(0.5) {
                return None;
            }
            let overshoot = (vp.top() + edge_zone) - pos.y;
            let step = (overshoot * 0.45).clamp(px(3.), px(36.));
            Some(-step.min(cur_y))
        } else if pos.y > vp.bottom() - edge_zone {
            let remaining = (max_y - cur_y).max(px(0.));
            if remaining <= px(0.5) {
                return None;
            }
            let overshoot = pos.y - (vp.bottom() - edge_zone);
            let step = (overshoot * 0.45).clamp(px(3.), px(36.));
            Some(step.min(remaining))
        } else {
            None
        }
    }

    fn update_drag_selection(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let vp = self.list_state.viewport_bounds();
        if let Some(delta) = self.autoscroll_delta(pos) {
            let cur_y = self.current_scroll_y();
            let raw_max = self.list_state.max_offset_for_scrollbar().y;
            let max_y = if f32::from(raw_max).is_finite() {
                raw_max.max(px(0.))
            } else {
                px(0.)
            };
            let sum_y = cur_y + delta;
            let target_y = if f32::from(sum_y).is_finite() {
                sum_y.clamp(px(0.), max_y)
            } else {
                px(0.)
            };
            self.list_state
                .set_offset_from_scrollbar(Point::new(px(0.), -target_y));
        }

        let hit_pos = Point::new(pos.x, clamp_hit_y(pos.y, vp.top(), vp.bottom()));
        let hit = {
            let blocks = self.selection_state.rendered_texts.borrow();
            hit_test_blocks(&blocks, hit_pos)
        };
        let Some(hit) = hit else {
            cx.notify();
            return;
        };

        match self.selection_state.mode {
            SelectionMode::Char => {
                if let Some(sel) = &mut self.selection_state.selection {
                    sel.focus = hit;
                }
            }
            SelectionMode::Word {
                base_start,
                base_end,
            } => {
                let word = self
                    .model
                    .items
                    .iter()
                    .find(|b| b.id == hit.item_id)
                    .and_then(plain_text_for_item)
                    .map(|p| word_range_at(&p, hit.offset))
                    .unwrap_or(hit.offset..hit.offset);

                if let (Some(h_ord), Some(s_ord), Some(e_ord)) = (
                    self.anchor_ord(hit),
                    self.anchor_ord(base_start),
                    self.anchor_ord(base_end),
                ) {
                    if h_ord < s_ord {
                        self.selection_state.selection = Some(ChatSelection {
                            anchor: base_end,
                            focus: TextAnchor {
                                item_id: hit.item_id,
                                offset: word.start,
                            },
                        });
                    } else if h_ord > e_ord {
                        self.selection_state.selection = Some(ChatSelection {
                            anchor: base_start,
                            focus: TextAnchor {
                                item_id: hit.item_id,
                                offset: word.end,
                            },
                        });
                    } else {
                        self.selection_state.selection = Some(ChatSelection {
                            anchor: base_start,
                            focus: base_end,
                        });
                    }
                }
            }
            SelectionMode::Block { base_item_id } => {
                let base_ix = self.model.items.iter().position(|b| b.id == base_item_id);
                let hit_ix = self.model.items.iter().position(|b| b.id == hit.item_id);
                if let (Some(bi), Some(hi)) = (base_ix, hit_ix) {
                    let base_len =
                        plain_text_for_item(&self.model.items[bi]).map_or(0, |p| p.len());
                    let hit_len = plain_text_for_item(&self.model.items[hi]).map_or(0, |p| p.len());
                    if hi < bi {
                        self.selection_state.selection = Some(ChatSelection {
                            anchor: TextAnchor {
                                item_id: base_item_id,
                                offset: base_len,
                            },
                            focus: TextAnchor {
                                item_id: hit.item_id,
                                offset: 0,
                            },
                        });
                    } else {
                        self.selection_state.selection = Some(ChatSelection {
                            anchor: TextAnchor {
                                item_id: base_item_id,
                                offset: 0,
                            },
                            focus: TextAnchor {
                                item_id: hit.item_id,
                                offset: hit_len,
                            },
                        });
                    }
                }
            }
        }
        cx.notify();
    }

    fn ensure_autoscroll_loop(&mut self, cx: &mut Context<Self>) {
        if self.scroll.autoscroll_active {
            return;
        }
        self.scroll.autoscroll_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_running = this
                    .update(cx, |view, cx| {
                        if !view.selection_state.is_selecting {
                            view.scroll.autoscroll_active = false;
                            return false;
                        }
                        let Some(pos) = view.selection_state.drag_pos else {
                            view.scroll.autoscroll_active = false;
                            return false;
                        };
                        if view.autoscroll_delta(pos).is_some() {
                            view.update_drag_selection(pos, cx);
                            true
                        } else {
                            view.scroll.autoscroll_active = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        })
        .detach();
    }

    fn compact_row_inner_bounds(
        &self,
        row_idx: usize,
        row_bounds: Bounds<Pixels>,
    ) -> Option<(u64, Pixels, Bounds<Pixels>, bool)> {
        let item = self.model.items.get(row_idx)?;
        let kind = item.kind();
        if !matches!(
            kind,
            BlockKind::ToolGroup | BlockKind::ToolCall | BlockKind::Thought
        ) {
            return None;
        }
        let av = self.effective_avatar_size();
        let zoom = self.theme.zoom();
        let text_pl = av + 14.0;
        let text_top = (av * 0.5 - 10.0 * zoom).max(0.0);
        let body_top_pad = if item.is_first_in_turn {
            px((text_top - 2.0).max(0.0))
        } else {
            px(0.)
        };
        let row_top_pad = if row_idx == 0 { px(14.) } else { px(0.) };
        let row_outer_inner_w = (row_bounds.size.width - px(36.)).max(px(0.));
        let wrapper_w = self
            .layout_widths
            .tool_max_width
            .map_or(row_outer_inner_w, |w| {
                row_outer_inner_w.min(px(w + text_pl + 12.0))
            });
        let left = row_bounds.origin.x + px(18.) + px(text_pl);
        let right = row_bounds.origin.x + px(18.) + wrapper_w - px(12.);
        if right <= left {
            return None;
        }
        let top = row_bounds.origin.y + row_top_pad + body_top_pad;
        let scale = self.theme.text_scale();
        let row_height = if kind == BlockKind::ToolGroup {
            px(22. * scale)
        } else {
            px(21. * scale)
        };
        let inner_bounds = Bounds::new(point(left, top), size(right - left, row_height));
        let has_review = item.as_tool_call().is_some_and(|tc| {
            tc.diffs
                .iter()
                .any(|d| d.added_lines > 0 || d.deleted_lines > 0)
        });
        Some((item.id, row_height, inner_bounds, has_review))
    }

    fn hit_test_compact_tool_row(&self, pos: Point<Pixels>) -> Option<CompactToolRowHit> {
        let rows = self.selection_state.rendered_row_bounds.borrow();
        for &(row_idx, row_bounds) in rows.iter() {
            if pos.y < row_bounds.top() || pos.y > row_bounds.bottom() {
                continue;
            }
            let Some((item_id, row_height, inner_bounds, has_review)) =
                self.compact_row_inner_bounds(row_idx, row_bounds)
            else {
                continue;
            };
            let hit_bounds = Bounds::new(
                point(
                    inner_bounds.origin.x - px(6.),
                    inner_bounds.origin.y - px(1.),
                ),
                size(
                    inner_bounds.size.width + px(8.),
                    inner_bounds.size.height + px(3.),
                ),
            );
            if !hit_bounds.contains(&pos) {
                continue;
            }
            let is_review = has_review
                && crate::blocks_ui::compute_review_chip_bounds(
                    inner_bounds,
                    row_height,
                    self.theme.text_scale(),
                    item_id,
                    &self.render_cache.tool_headers,
                )
                .is_some_and(|rb| rb.contains(&pos));
            return Some(CompactToolRowHit {
                item_id,
                idx: row_idx,
                is_review,
            });
        }
        None
    }

    pub(crate) fn clear_hover_state(&mut self) {
        self.selection_state.hovered_link = None;
        self.render_cache.hovered_tool_row.set(None);
        self.render_cache.hovered_review_item.set(None);
    }

    pub fn handle_tool_row_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_open_context_menu() || self.overlays.image_viewer.is_some() {
            return;
        }
        if self.list_state.has_hitbox() && !self.list_state.is_viewport_hovered(window) {
            return;
        }
        if let Some(hit) = self.hit_test_compact_tool_row(ev.position) {
            self.render_cache
                .pressed_tool_row
                .set(Some((hit.item_id, hit.is_review)));
            cx.stop_propagation();
        }
    }

    pub fn handle_tool_row_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((pressed_id, is_review)) = self.render_cache.pressed_tool_row.get() else {
            return;
        };
        self.render_cache.pressed_tool_row.set(None);
        if self.has_open_context_menu() || self.overlays.image_viewer.is_some() {
            return;
        }
        if self.list_state.has_hitbox() && !self.list_state.is_viewport_hovered(window) {
            return;
        }
        let Some(hit) = self.hit_test_compact_tool_row(ev.position) else {
            return;
        };
        if hit.item_id != pressed_id {
            return;
        }
        if is_review {
            if hit.is_review {
                cx.stop_propagation();
                self.request_review_diffs_for_item(pressed_id, cx);
            }
        } else if !hit.is_review {
            cx.stop_propagation();
            if !self.try_open_tool_media_by_id(pressed_id, cx) {
                self.toggle_expanded_by_id(pressed_id, hit.idx, cx);
            }
        }
    }

    pub fn handle_global_mouse_exit(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.selection_state.hovered_link.take().is_some() {
            changed = true;
        }
        if self.render_cache.hovered_tool_row.get().is_some() {
            self.render_cache.hovered_tool_row.set(None);
            changed = true;
        }
        if self.render_cache.hovered_review_item.get().is_some() {
            self.render_cache.hovered_review_item.set(None);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn handle_global_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selection_state.is_selecting {
            let vp = self.list_state.viewport_bounds();
            let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
            let in_viewport = !suppress_hover
                && !self.has_open_context_menu()
                && self.overlays.image_viewer.is_none()
                && if self.list_state.has_hitbox() {
                    self.list_state.is_viewport_hovered(window)
                } else {
                    f32::from(vp.size.height) <= 0.0 || vp.contains(&ev.position)
                };
            let hovered = if in_viewport {
                let blocks = self.selection_state.rendered_texts.borrow();
                hit_test_link(&blocks, ev.position)
            } else {
                None
            };
            let tool_hit = if in_viewport && hovered.is_none() {
                self.hit_test_compact_tool_row(ev.position)
            } else {
                None
            };
            let next_tool_row = tool_hit.map(|hit| hit.item_id);
            let next_review = tool_hit.filter(|hit| hit.is_review).map(|hit| hit.item_id);
            let mut changed = false;
            if self.selection_state.hovered_link != hovered {
                self.selection_state.hovered_link = hovered;
                changed = true;
            }
            if self.render_cache.hovered_tool_row.get() != next_tool_row {
                self.render_cache.hovered_tool_row.set(next_tool_row);
                changed = true;
            }
            if self.render_cache.hovered_review_item.get() != next_review {
                self.render_cache.hovered_review_item.set(next_review);
                changed = true;
            }
            if changed {
                cx.notify();
            }
            return;
        }
        if !ev.dragging() {
            self.finish_selection(cx);
            return;
        }
        self.selection_state.drag_pos = Some(ev.position);
        self.update_drag_selection(ev.position, cx);
        if self.autoscroll_delta(ev.position).is_some() {
            self.ensure_autoscroll_loop(cx);
        }
    }

    fn finish_selection(&mut self, cx: &mut Context<Self>) {
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn handle_global_mouse_up(&mut self, release_pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selection_state.is_selecting {
            return;
        }
        let clicked_url = self.selection_state.selection.and_then(|sel| {
            if !sel.is_empty() {
                return None;
            }
            let blocks = self.selection_state.rendered_texts.borrow();
            let release_hit = hit_test_direct(&blocks, release_pos)?;
            if release_hit != sel.anchor {
                return None;
            }
            hit_test_link(&blocks, release_pos)
        });
        self.finish_selection(cx);
        if let Some(url) = clicked_url {
            let _ = Self::open_chat_link_url(&url, cx);
        }
    }

    fn open_chat_link_url(url: &str, cx: &mut Context<Self>) -> bool {
        match classify_chat_link(url) {
            Some(ChatLinkTarget::File { path, line }) => {
                cx.emit(OpenFileRequested { path, line });
                true
            }
            Some(ChatLinkTarget::External(external_url)) => {
                cx.open_url(&external_url);
                true
            }
            None => false,
        }
    }

    fn link_url_at_selection(&self) -> Option<String> {
        let sel = self.selection_state.selection?;
        let blocks = self.selection_state.rendered_texts.borrow();
        if sel.is_empty() {
            let (blk, local_off) = find_rendered_block_for_anchor(&blocks, sel.focus)?;
            if let Some(link) = blk
                .links
                .iter()
                .find(|l| local_off >= l.range.start && local_off <= l.range.end)
            {
                return Some(link.url.clone());
            }
            return None;
        }
        let (_, _, start, end) = sel.ordered(&self.model.items)?;
        if start.item_id != end.item_id {
            return None;
        }
        for blk in blocks.iter().filter(|b| b.item_id == start.item_id) {
            let seg_start = blk.base_offset;
            let seg_end = seg_start + blk.plain.len();
            if end.offset <= seg_start || start.offset >= seg_end {
                continue;
            }
            let local_s = start.offset.saturating_sub(seg_start);
            let local_e = end.offset.saturating_sub(seg_start).min(blk.plain.len());
            if let Some(link) = blk
                .links
                .iter()
                .find(|l| l.range.start < local_e && l.range.end > local_s)
            {
                return Some(link.url.clone());
            }
        }
        None
    }

    pub(crate) fn reset_caret_blink(&mut self) {
        self.selection_state.caret_visible = true;
        self.selection_state.caret_activity_epoch =
            self.selection_state.caret_activity_epoch.wrapping_add(1);
    }

    pub(crate) fn pause_caret_blink_if_active(&mut self) {
        if self.selection_state.caret_blink_task.take().is_some() {
            self.selection_state.caret_visible = true;
        }
        self.selection_state.caret_last_blink_epoch = self.selection_state.caret_activity_epoch;
    }

    #[cfg(test)]
    pub(crate) fn has_caret_blink_task(&self) -> bool {
        self.selection_state.caret_blink_task.is_some()
    }

    #[cfg(test)]
    pub(crate) fn caret_screen_rect_for_test(&self) -> Option<Bounds<Pixels>> {
        self.caret_screen_rect()
    }

    fn spawn_caret_blink_task(&mut self, cx: &mut Context<Self>) {
        self.selection_state.caret_visible = true;
        self.selection_state.caret_last_blink_epoch = self.selection_state.caret_activity_epoch;
        self.selection_state.caret_blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CARET_BLINK_INTERVAL).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        if view.selection_state.selection.is_none()
                            || !view.selection_state.caret_in_viewport.get()
                        {
                            view.selection_state.caret_blink_task = None;
                            view.selection_state.caret_visible = true;
                            return false;
                        }
                        if view.selection_state.caret_activity_epoch
                            != view.selection_state.caret_last_blink_epoch
                        {
                            view.selection_state.caret_last_blink_epoch =
                                view.selection_state.caret_activity_epoch;
                            view.selection_state.caret_visible = true;
                            return true;
                        }
                        view.selection_state.caret_visible = !view.selection_state.caret_visible;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub(crate) fn ensure_caret_blink_subscriptions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let window_id = window.window_handle().window_id();
        if self.selection_state.caret_blink_window == Some(window_id)
            && !self.selection_state.caret_blink_subs.is_empty()
        {
            return;
        }
        self.selection_state.caret_blink_subs.clear();
        self.selection_state.caret_blink_window = Some(window_id);
        let focus = self.focus_handle.clone();
        self.selection_state.caret_blink_subs.extend([
            cx.on_focus(&focus, window, |this, window, cx| {
                this.reset_caret_blink();
                if window.is_window_active()
                    && this.selection_state.selection.is_some()
                    && this.selection_state.caret_in_viewport.get()
                    && this.selection_state.caret_blink_task.is_none()
                {
                    this.spawn_caret_blink_task(cx);
                }
                cx.notify();
            }),
            cx.on_focus_out(&focus, window, |this, _, _, cx| {
                this.pause_caret_blink_if_active();
                this.selection_state.caret_in_viewport.set(false);
                cx.notify();
            }),
            cx.on_focus_lost(window, |this, _, cx| {
                this.pause_caret_blink_if_active();
                this.selection_state.caret_in_viewport.set(false);
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.pause_caret_blink_if_active();
                    this.selection_state.caret_in_viewport.set(false);
                    cx.notify();
                } else if this.focus_handle.is_focused(window)
                    && this.selection_state.selection.is_some()
                {
                    this.reset_caret_blink();
                    if this.selection_state.caret_in_viewport.get()
                        && this.selection_state.caret_blink_task.is_none()
                    {
                        this.spawn_caret_blink_task(cx);
                    }
                    cx.notify();
                }
            }),
        ]);
    }

    /// O(1) lookup of a block index by ID using `resolved_index_hint`, falling back to
    /// a linear scan only on hint miss.
    #[inline]
    pub(crate) fn item_index_by_id(&self, item_id: u64) -> Option<usize> {
        if let Some((a_id, a_ix, f_id, f_ix)) = self.selection_state.resolved_index_hint.get() {
            if f_id == item_id && self.model.items.get(f_ix).is_some_and(|b| b.id == item_id) {
                return Some(f_ix);
            }
            if a_id == item_id && self.model.items.get(a_ix).is_some_and(|b| b.id == item_id) {
                return Some(a_ix);
            }
        }
        self.model.items.iter().position(|b| b.id == item_id)
    }

    pub(crate) fn caret_screen_rect(&self) -> Option<Bounds<Pixels>> {
        let sel = self.selection_state.selection?;
        self.caret_screen_rect_for(sel.focus)
    }

    pub(crate) fn caret_screen_rect_for(&self, anchor: TextAnchor) -> Option<Bounds<Pixels>> {
        let ix = self.item_index_by_id(anchor.item_id);
        let blocks = self.selection_state.rendered_texts.borrow();
        let slice: &[RenderedTextBlock] = if let Some(target_ix) = ix {
            let start = blocks.partition_point(|b| b.idx < target_ix);
            if blocks.get(start).is_some_and(|b| b.idx == target_ix) {
                let end = start + blocks[start..].partition_point(|b| b.idx == target_ix);
                &blocks[start..end]
            } else {
                &blocks[..]
            }
        } else {
            &blocks[..]
        };
        let mut fallback: Option<(&RenderedTextBlock, usize)> = None;
        for blk in slice {
            if blk.item_id != anchor.item_id {
                continue;
            }
            let seg_end = blk.base_offset + blk.plain.len();
            if anchor.offset >= blk.base_offset && anchor.offset <= seg_end {
                return blk
                    .layout
                    .caret_rect_for_index(anchor.offset - blk.base_offset);
            }
            if anchor.offset > seg_end {
                fallback = Some((blk, blk.plain.len()));
            } else if fallback.is_none() {
                fallback = Some((blk, 0));
            }
        }
        if let Some((blk, local_off)) = fallback {
            return blk.layout.caret_rect_for_index(local_off);
        }
        drop(blocks);
        let ix = ix?;
        if !self.is_interactive_block_nav_item(&self.model.items[ix]) {
            return None;
        }
        let row_bounds = self.row_bounds(ix)?;
        self.compact_row_inner_bounds(ix, row_bounds)
            .map(|(_, _, inner, _)| inner)
            .or(Some(row_bounds))
    }

    pub(crate) fn sync_caret_blink_after_prepaint(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let on_interactive = self.selection_state.selection.is_some_and(|sel| {
            self.item_index_by_id(sel.focus.item_id)
                .and_then(|ix| self.model.items.get(ix))
                .is_some_and(|item| self.is_interactive_block_nav_item(item))
        });
        let should_consider = window.is_window_active()
            && self.focus_handle.is_focused(window)
            && self.selection_state.selection.is_some()
            && !on_interactive;
        if !should_consider {
            self.selection_state.caret_in_viewport.set(false);
            self.pause_caret_blink_if_active();
            return;
        }
        let vp = self.list_state.viewport_bounds();
        let in_vp = vp.size.height > px(1.)
            && vp.size.width > px(1.)
            && self.caret_screen_rect().is_some_and(|r| {
                r.bottom() > vp.top()
                    && r.top() < vp.bottom()
                    && r.right() > vp.left()
                    && r.left() < vp.right()
            });
        self.selection_state.caret_in_viewport.set(in_vp);
        if in_vp {
            if self.selection_state.caret_blink_task.is_none() {
                self.spawn_caret_blink_task(cx);
            }
        } else {
            self.pause_caret_blink_if_active();
        }
    }

    fn can_handle_caret_navigation(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
            && !self.selection_state.is_selecting
            && self.overlays.config_menu.is_none()
            && self.overlays.checkpoint_menu.is_none()
            && self.overlays.selection_menu.is_none()
            && self.overlays.image_viewer.is_none()
            && self.avatars.popover.is_none()
    }

    fn is_mermaid_showing_code(&self, item_id: u64) -> bool {
        self.render_cache
            .mermaid_states
            .borrow()
            .get(&item_id)
            .is_some_and(|s| s.showing_code)
    }

    pub(crate) fn selectable_item_text(
        &self,
        item: &ChatBlockItem,
    ) -> Option<(SharedString, usize)> {
        if crate::blocks_ui::item_uses_mermaid(item) && !self.is_mermaid_showing_code(item.id) {
            return None;
        }
        if item.kind() == BlockKind::SessionMessage && !self.is_session_message_expanded(item) {
            return None;
        }
        match item.kind() {
            BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
                if let Some(entry) = self.render_cache.text.borrow().peek(item.id)
                    && !entry.is_focused_quote
                    && !entry.allow_incomplete_links
                    && entry.source == item.markdown()
                {
                    let min_off = entry
                        .list_body
                        .as_ref()
                        .map_or(0, |lb| lb.base_offset.min(entry.plain.len()));
                    return Some((entry.plain.clone(), min_off));
                }
            }
            BlockKind::Quote => {
                if let Some(entry) = self.render_cache.text.borrow().peek(item.id)
                    && !entry.allow_incomplete_links
                    && ((entry.is_focused_quote && entry.source == item.raw_text())
                        || (!entry.is_focused_quote && entry.source == item.markdown()))
                {
                    return Some((entry.plain.clone(), 0));
                }
            }
            BlockKind::Code => {
                if let Some(entry) = self.render_cache.code.borrow().peek(item.id)
                    && entry.raw_text.as_ref() == item.raw_text()
                {
                    return Some((entry.raw_text.clone(), 0));
                }
            }
            BlockKind::Table => {
                if let Some(entry) = self.render_cache.table.borrow().peek(item.id)
                    && !entry.allow_incomplete_links
                    && entry.source == item.markdown()
                {
                    return Some((entry.plain_text.clone(), 0));
                }
            }
            _ => {}
        }
        let plain = plain_text_for_item(item)?;
        let min_off = if item.kind() == BlockKind::ListItem {
            crate::markdown::split_list_marker_prefix(&plain)
                .map_or(0, |(_, body_off)| body_off.min(plain.len()))
        } else {
            0
        };
        Some((SharedString::from(plain), min_off))
    }

    fn first_selectable_item(&self) -> Option<(usize, u64, SharedString, usize)> {
        self.model.items.iter().enumerate().find_map(|(ix, item)| {
            let (plain, min_off) = self.selectable_item_text(item)?;
            Some((ix, item.id, plain, min_off))
        })
    }

    fn last_selectable_item(&self) -> Option<(usize, u64, SharedString, usize)> {
        self.model
            .items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ix, item)| {
                let (plain, min_off) = self.selectable_item_text(item)?;
                Some((ix, item.id, plain, min_off))
            })
    }

    fn prev_selectable_item(&self, from_ix: usize) -> Option<(usize, u64, SharedString, usize)> {
        (0..from_ix).rev().find_map(|ix| {
            let item = self.model.items.get(ix)?;
            let (plain, min_off) = self.selectable_item_text(item)?;
            Some((ix, item.id, plain, min_off))
        })
    }

    fn next_selectable_item(&self, from_ix: usize) -> Option<(usize, u64, SharedString, usize)> {
        ((from_ix + 1)..self.model.items.len()).find_map(|ix| {
            let item = self.model.items.get(ix)?;
            let (plain, min_off) = self.selectable_item_text(item)?;
            Some((ix, item.id, plain, min_off))
        })
    }

    pub(crate) fn is_interactive_block_nav_item(&self, item: &ChatBlockItem) -> bool {
        match item.kind() {
            BlockKind::ToolGroup
            | BlockKind::ToolCall
            | BlockKind::Thought
            | BlockKind::EditedFiles
            | BlockKind::SubagentCard
            | BlockKind::Image => true,
            BlockKind::SessionMessage => {
                !self.is_session_message_expanded(item)
                    && item
                        .as_session_message()
                        .is_some_and(|m| !m.markdown.trim().is_empty())
            }
            BlockKind::Code => {
                crate::blocks_ui::item_uses_mermaid(item) && !self.is_mermaid_showing_code(item.id)
            }
            _ => false,
        }
    }

    fn is_selectable_item(&self, item: &ChatBlockItem) -> bool {
        if item.kind() == BlockKind::Code
            && crate::blocks_ui::item_uses_mermaid(item)
            && !self.is_mermaid_showing_code(item.id)
        {
            return false;
        }
        match item.kind() {
            BlockKind::Text
            | BlockKind::Heading
            | BlockKind::ListItem
            | BlockKind::Quote
            | BlockKind::Code
            | BlockKind::Table => true,
            BlockKind::SessionMessage => {
                self.is_session_message_expanded(item)
                    && item
                        .as_session_message()
                        .is_some_and(|m| !m.markdown.trim().is_empty())
            }
            _ => false,
        }
    }

    fn is_navigable_item(&self, item: &ChatBlockItem, include_collapsible: bool) -> bool {
        (include_collapsible && self.is_interactive_block_nav_item(item))
            || self.is_selectable_item(item)
    }

    fn prev_navigable_item(
        &self,
        from_ix: usize,
        include_collapsible: bool,
    ) -> Option<(usize, u64)> {
        (0..from_ix).rev().find_map(|ix| {
            let item = self.model.items.get(ix)?;
            self.is_navigable_item(item, include_collapsible)
                .then_some((ix, item.id))
        })
    }

    fn next_navigable_item(
        &self,
        from_ix: usize,
        include_collapsible: bool,
    ) -> Option<(usize, u64)> {
        ((from_ix + 1)..self.model.items.len()).find_map(|ix| {
            let item = self.model.items.get(ix)?;
            self.is_navigable_item(item, include_collapsible)
                .then_some((ix, item.id))
        })
    }

    fn last_navigable_item(&self, include_collapsible: bool) -> Option<(usize, u64)> {
        self.model
            .items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ix, item)| {
                self.is_navigable_item(item, include_collapsible)
                    .then_some((ix, item.id))
            })
    }

    fn focused_collapsible_index(&self) -> Option<usize> {
        let sel = self
            .selection_state
            .selection
            .filter(ChatSelection::is_empty)?;
        let ix = self.item_index_by_id(sel.focus.item_id)?;
        self.is_interactive_block_nav_item(&self.model.items[ix])
            .then_some(ix)
    }

    /// Returns `(show_revert, show_review, file_count)` for an `EditedFiles` item
    /// without heap allocation.
    #[inline]
    fn edited_files_target_layout(&self, item: &ChatBlockItem) -> (bool, bool, usize) {
        let Some(summary) = item.as_edited_files() else {
            return (false, false, 0);
        };
        let is_live_streaming = self.model.active_streaming_turn_id() == Some(item.turn_id);
        let show_revert =
            self.turn_diff.backend.is_some() && !is_live_streaming && summary.can_undo_or_redo();
        let show_review = !summary.files.is_empty();
        (show_revert, show_review, summary.files.len())
    }

    #[inline]
    pub(crate) fn edited_files_sub_target_count(&self, item: &ChatBlockItem) -> usize {
        let (show_revert, show_review, file_count) = self.edited_files_target_layout(item);
        usize::from(show_revert) + usize::from(show_review) + file_count
    }

    #[inline]
    pub(crate) fn edited_files_focus_target(
        &self,
        item: &ChatBlockItem,
        offset: usize,
    ) -> Option<EditedFilesFocusTarget> {
        if offset == 0 {
            return None;
        }
        let (show_revert, show_review, file_count) = self.edited_files_target_layout(item);
        let mut idx = offset - 1;
        if show_revert {
            if idx == 0 {
                return Some(EditedFilesFocusTarget::Revert);
            }
            idx -= 1;
        }
        if show_review {
            if idx == 0 {
                return Some(EditedFilesFocusTarget::Review);
            }
            idx -= 1;
        }
        (idx < file_count).then_some(EditedFilesFocusTarget::File(idx))
    }

    pub(crate) fn step_edited_files_focus_tab(
        &mut self,
        forward: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(sel) = self
            .selection_state
            .selection
            .filter(ChatSelection::is_empty)
        else {
            return false;
        };
        let Some(ix) = self.item_index_by_id(sel.focus.item_id) else {
            return false;
        };
        let item = &self.model.items[ix];
        if item.kind() != BlockKind::EditedFiles {
            return false;
        }
        let count = self.edited_files_sub_target_count(item);
        if count == 0 {
            return false;
        }
        let cur = sel.focus.offset.min(count);
        let next = if forward {
            if cur >= count { 1 } else { cur + 1 }
        } else if cur <= 1 {
            count
        } else {
            cur - 1
        };
        self.set_caret_position(
            TextAnchor {
                item_id: item.id,
                offset: next,
            },
            false,
            true,
        );
        cx.notify();
        true
    }

    fn activate_edited_files_at_offset(
        &mut self,
        item_id: u64,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .model
            .items
            .iter()
            .find(|b| b.id == item_id)
            .and_then(|item| self.edited_files_focus_target(item, offset));
        match target {
            Some(EditedFilesFocusTarget::Revert) => {
                self.toggle_revert_edited_files(item_id, cx);
            }
            Some(EditedFilesFocusTarget::File(file_ix)) => {
                self.review_edited_file_at(item_id, file_ix, cx);
            }
            Some(EditedFilesFocusTarget::Review) | None => {
                self.review_edited_files(item_id, None, cx);
            }
        }
    }

    pub(crate) fn activate_interactive_at_anchor(
        &mut self,
        anchor: TextAnchor,
        from_space: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ix) = self.item_index_by_id(anchor.item_id) else {
            return false;
        };
        let item = &self.model.items[ix];
        let item_id = item.id;
        match item.kind() {
            BlockKind::ToolGroup | BlockKind::Thought => {
                if can_toggle_collapsible_item(item) {
                    self.toggle_expanded(ix, cx);
                }
                true
            }
            BlockKind::ToolCall => {
                let can_toggle = can_toggle_collapsible_item(item);
                if !from_space && self.try_open_tool_media_by_id(item_id, cx) {
                    return true;
                }
                if can_toggle {
                    self.toggle_expanded(ix, cx);
                }
                true
            }
            BlockKind::SessionMessage => {
                if !self.is_session_message_expanded(item) {
                    self.toggle_expanded(ix, cx);
                    self.selection_state.selection =
                        Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                    self.reset_caret_blink();
                    cx.notify();
                    true
                } else if from_space {
                    self.toggle_expanded(ix, cx);
                    self.selection_state.selection =
                        Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                    self.pause_caret_blink_if_active();
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            BlockKind::SubagentCard => {
                if let Some(sid) = item.as_subagent_card().map(|c| c.session_id.clone()) {
                    self.emit_subagent_navigate(Some(sid), false, cx);
                }
                true
            }
            BlockKind::EditedFiles => {
                self.activate_edited_files_at_offset(item_id, anchor.offset, cx);
                true
            }
            BlockKind::Image => {
                self.open_chat_image_viewer(item_id, Some(window), cx);
                true
            }
            BlockKind::Code if crate::blocks_ui::item_uses_mermaid(item) => {
                let showing_code = self.is_mermaid_showing_code(item_id);
                if !showing_code {
                    self.set_mermaid_showing_code(item_id, true, cx);
                    self.selection_state.selection =
                        Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                    self.reset_caret_blink();
                    cx.notify();
                    true
                } else if from_space {
                    self.set_mermaid_showing_code(item_id, false, cx);
                    self.selection_state.selection =
                        Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                    self.pause_caret_blink_if_active();
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(crate) fn try_revert_focused_edited_files(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.selection_state.selection else {
            return false;
        };
        let Some(ix) = self.item_index_by_id(sel.focus.item_id) else {
            return false;
        };
        let item = &self.model.items[ix];
        if item.kind() != BlockKind::EditedFiles {
            return false;
        }
        let is_live_streaming = self.model.active_streaming_turn_id() == Some(item.turn_id);
        let can_revert = self.turn_diff.backend.is_some()
            && !is_live_streaming
            && item
                .as_edited_files()
                .is_some_and(crate::turn_diff::EditedFilesSummary::can_undo_or_redo);
        if !can_revert {
            return false;
        }
        self.toggle_revert_edited_files(item.id, cx);
        true
    }

    fn anchor_entering_item(
        &self,
        ix: usize,
        from_above: bool,
        target_x: Option<Pixels>,
    ) -> Option<TextAnchor> {
        let item = self.model.items.get(ix)?;
        if self.is_interactive_block_nav_item(item) {
            return Some(TextAnchor {
                item_id: item.id,
                offset: 0,
            });
        }
        let (plain, min_off) = self.selectable_item_text(item)?;
        if let Some(x) = target_x {
            let blocks = self.selection_state.rendered_texts.borrow();
            let chosen = if from_above {
                blocks
                    .iter()
                    .filter(|b| b.item_id == item.id)
                    .min_by(|a, b| {
                        a.bounds
                            .top()
                            .partial_cmp(&b.bounds.top())
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| {
                                horizontal_dist_to_bounds(a.bounds, x)
                                    .partial_cmp(&horizontal_dist_to_bounds(b.bounds, x))
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                    })
            } else {
                blocks
                    .iter()
                    .filter(|b| b.item_id == item.id)
                    .max_by(|a, b| {
                        a.bounds
                            .bottom()
                            .partial_cmp(&b.bounds.bottom())
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| {
                                horizontal_dist_to_bounds(b.bounds, x)
                                    .partial_cmp(&horizontal_dist_to_bounds(a.bounds, x))
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                    })
            };
            if let Some(blk) = chosen {
                let edge_local = blk
                    .layout
                    .index_on_edge_visual_line(&blk.plain, from_above, x);
                return Some(TextAnchor {
                    item_id: item.id,
                    offset: (blk.base_offset + edge_local).clamp(min_off, plain.len()),
                });
            }
        }
        Some(TextAnchor {
            item_id: item.id,
            offset: if from_above {
                min_off
            } else if target_x.is_some() {
                plain[min_off..]
                    .rfind('\n')
                    .map_or(min_off, |rel| min_off + rel + 1)
            } else {
                plain.len()
            },
        })
    }

    fn initial_caret_anchor(&self, prefer_end: bool) -> Option<TextAnchor> {
        let vp = self.list_state.viewport_bounds();
        let blocks = self.selection_state.rendered_texts.borrow();
        if !blocks.is_empty() && vp.size.height > px(1.) {
            let candidate = if prefer_end {
                blocks
                    .iter()
                    .rev()
                    .find(|b| b.bounds.top() < vp.bottom() && b.bounds.bottom() > vp.top())
            } else {
                blocks
                    .iter()
                    .find(|b| b.bounds.bottom() > vp.top() && b.bounds.top() < vp.bottom())
            };
            if let Some(blk) = candidate {
                let offset = if prefer_end {
                    blk.base_offset + blk.plain.len()
                } else {
                    blk.base_offset
                };
                return Some(TextAnchor {
                    item_id: blk.item_id,
                    offset,
                });
            }
        }
        drop(blocks);
        if prefer_end {
            self.last_selectable_item()
                .map(|(_, id, plain, _)| TextAnchor {
                    item_id: id,
                    offset: plain.len(),
                })
        } else {
            self.first_selectable_item()
                .map(|(_, id, _, min_off)| TextAnchor {
                    item_id: id,
                    offset: min_off,
                })
        }
    }

    fn resolve_caret_head(
        &self,
        prefer_end: bool,
    ) -> Option<(usize, TextAnchor, SharedString, usize)> {
        if let Some(sel) = self.selection_state.selection
            && let Some(ix) = self.item_index_by_id(sel.focus.item_id)
            && let Some((plain, min_off)) = self.selectable_item_text(&self.model.items[ix])
        {
            let clamped = clamp_char_boundary(&plain, sel.focus.offset).max(min_off);
            return Some((
                ix,
                TextAnchor {
                    item_id: sel.focus.item_id,
                    offset: clamped,
                },
                plain,
                min_off,
            ));
        }
        let anchor = self.initial_caret_anchor(prefer_end)?;
        let ix = self.item_index_by_id(anchor.item_id)?;
        let (plain, min_off) = self.selectable_item_text(&self.model.items[ix])?;
        let clamped = clamp_char_boundary(&plain, anchor.offset).max(min_off);
        Some((
            ix,
            TextAnchor {
                item_id: anchor.item_id,
                offset: clamped,
            },
            plain,
            min_off,
        ))
    }

    pub(crate) fn ensure_caret_visible(&mut self, anchor: TextAnchor) {
        let vp = self.list_state.viewport_bounds();
        if vp.size.height > px(1.)
            && let Some(rect) = self.caret_screen_rect_for(anchor)
        {
            let pad = if vp.size.height > px(96.) {
                px(16.)
            } else {
                px(4.)
            };
            let prev_top = self.list_state.logical_scroll_top();
            let mut scrolled = false;
            if rect.top() < vp.top() + pad - px(0.5) {
                self.list_state.scroll_by(rect.top() - (vp.top() + pad));
                scrolled = self.list_state.logical_scroll_top() != prev_top;
            } else if rect.bottom() > vp.bottom() - pad + px(0.5) {
                let max_delta = (rect.top() - (vp.top() + pad)).max(px(0.));
                let needed = (rect.bottom() - (vp.bottom() - pad)).min(max_delta);
                if needed > px(0.5) {
                    self.list_state.scroll_by(needed);
                    scrolled = self.list_state.logical_scroll_top() != prev_top;
                }
            }
            self.scroll.pending_reveal_caret = scrolled.then_some((anchor, 2));
            return;
        }
        if let Some(ix) = self.item_index_by_id(anchor.item_id) {
            self.list_state.scroll_to_reveal_item(ix);
            self.scroll.pending_reveal_caret = Some((anchor, 4));
        }
    }

    fn set_caret_position(&mut self, target: TextAnchor, extend: bool, clear_goal: bool) {
        if clear_goal {
            self.selection_state.goal_x = None;
        }
        self.overlays.selection_menu = None;
        self.selection_state.selection = Some(match (extend, self.selection_state.selection) {
            (true, Some(prev)) => ChatSelection {
                anchor: prev.anchor,
                focus: target,
            },
            _ => ChatSelection::caret(target),
        });
        self.ensure_caret_visible(target);
        self.reset_caret_blink();
    }

    pub(crate) fn select_all(
        &mut self,
        _: &SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        let Some((_, first_id, _, first_min)) = self.first_selectable_item() else {
            return;
        };
        let Some((_, last_id, last_plain, _)) = self.last_selectable_item() else {
            return;
        };
        self.overlays.selection_menu = None;
        self.selection_state.goal_x = None;
        self.selection_state.selection = Some(ChatSelection {
            anchor: TextAnchor {
                item_id: first_id,
                offset: first_min,
            },
            focus: TextAnchor {
                item_id: last_id,
                offset: last_plain.len(),
            },
        });
        self.reset_caret_blink();
        cx.notify();
    }

    pub(crate) fn quote_selection(
        &mut self,
        _: &QuoteSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if let Some(sel) = self
            .selection_state
            .selection
            .filter(ChatSelection::is_empty)
            && self.activate_interactive_at_anchor(sel.focus, false, window, cx)
        {
            return;
        }
        if self
            .open_inline_quote_from_selection_inner(window, cx)
            .is_none()
        {
            cx.propagate();
        }
    }

    pub(crate) fn activate_focused(
        &mut self,
        _: &ActivateFocused,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if let Some(url) = self.link_url_at_selection()
            && Self::open_chat_link_url(&url, cx)
        {
            return;
        }
        let Some(sel) = self.selection_state.selection else {
            cx.propagate();
            return;
        };
        let Some(ix) = self
            .model
            .items
            .iter()
            .position(|b| b.id == sel.focus.item_id)
        else {
            cx.propagate();
            return;
        };
        let item = &self.model.items[ix];
        let item_id = item.id;
        match item.kind() {
            BlockKind::ToolCall if item.as_tool_call().is_some_and(|t| !t.diffs.is_empty()) => {
                self.request_review_diffs_for_item(item_id, cx);
            }
            BlockKind::ToolCall
                if item
                    .as_tool_call()
                    .and_then(crate::model::ToolCallBlock::openable_media_path)
                    .is_some() =>
            {
                self.try_open_tool_media_by_id(item_id, cx);
            }
            BlockKind::EditedFiles => {
                self.activate_edited_files_at_offset(item_id, sel.focus.offset, cx);
            }
            BlockKind::SubagentCard => {
                if let Some(sid) = item.as_subagent_card().map(|c| c.session_id.clone()) {
                    self.emit_subagent_navigate(Some(sid), false, cx);
                }
            }
            BlockKind::SessionMessage => {
                if let Some(target) = item
                    .as_session_message()
                    .and_then(|m| self.session_message_nav_target(m))
                {
                    self.emit_subagent_navigate(target.into_option(), false, cx);
                } else if !self.is_session_message_expanded(item) {
                    self.toggle_expanded(ix, cx);
                    self.selection_state.selection =
                        Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                    self.reset_caret_blink();
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }
            BlockKind::Image => {
                self.open_chat_image_viewer(item_id, Some(window), cx);
            }
            BlockKind::Code if crate::blocks_ui::item_uses_mermaid(item) => {
                let next_code = !self.is_mermaid_showing_code(item_id);
                self.set_mermaid_showing_code(item_id, next_code, cx);
                self.selection_state.selection =
                    Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                if next_code {
                    self.reset_caret_blink();
                } else {
                    self.pause_caret_blink_if_active();
                }
                cx.notify();
            }
            _ => cx.propagate(),
        }
    }

    pub(crate) fn activate_focused_secondary(
        &mut self,
        _: &ActivateFocusedSecondary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        let Some(sel) = self.selection_state.selection else {
            cx.propagate();
            return;
        };
        let Some(item) = self.model.items.iter().find(|b| b.id == sel.focus.item_id) else {
            cx.propagate();
            return;
        };
        match item.kind() {
            BlockKind::SubagentCard => {
                if let Some(sid) = item.as_subagent_card().map(|c| c.session_id.clone()) {
                    self.emit_subagent_navigate(Some(sid), true, cx);
                    return;
                }
            }
            BlockKind::SessionMessage => {
                if let Some(target) = item
                    .as_session_message()
                    .and_then(|m| self.session_message_nav_target(m))
                {
                    self.emit_subagent_navigate(target.into_option(), true, cx);
                    return;
                }
            }
            _ => {}
        }
        cx.propagate();
    }

    pub(crate) fn revert_edited_files_action(
        &mut self,
        _: &RevertEditedFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) || !self.try_revert_focused_edited_files(cx) {
            cx.propagate();
        }
    }

    fn focus_tool_multibuffer(
        &mut self,
        item_id: u64,
        at_end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mb = self
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&item_id)
            .map(|(_, ent)| ent.clone());
        let Some(mb) = mb else {
            return false;
        };
        let placed = mb.update(cx, |v, cx| {
            let target = if at_end {
                let row = v.last_code_line()?;
                let col = v.code_line_text(row).map_or(0, str::len);
                aera_multibuffer::DisplayPoint::new(row, col)
            } else {
                let row = v.first_code_line()?;
                aera_multibuffer::DisplayPoint::new(row, 0)
            };
            v.selection = Some(aera_multibuffer::Selection::caret(target));
            v.goal_char_col = None;
            v.ensure_cursor_visible();
            v.reset_cursor_blink();
            cx.notify();
            Some(())
        });
        if placed.is_none() {
            return false;
        }
        self.overlays.selection_menu = None;
        self.selection_state.selection = None;
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;
        self.selection_state.goal_x = None;
        self.scroll.pending_reveal_caret = None;
        self.pause_caret_blink_if_active();
        let focus = mb.focus_handle(cx);
        window.focus(&focus, cx);
        if let Some(ix) = self.model.items.iter().position(|b| b.id == item_id) {
            let vp = self.list_state.viewport_bounds();
            let needs_reveal = self.row_bounds(ix).is_none_or(|rb| {
                vp.size.height > px(1.) && (rb.top() < vp.top() || rb.bottom() > vp.bottom())
            });
            if needs_reveal {
                self.list_state.scroll_to_reveal_item(ix);
            }
        }
        cx.notify();
        true
    }

    fn item_has_live_tool_multibuffer(&self, item: &ChatBlockItem) -> bool {
        item.expanded
            && matches!(item.kind(), BlockKind::ToolCall | BlockKind::Thought)
            && self
                .render_cache
                .tool_multibuffers
                .borrow()
                .contains_key(&item.id)
    }

    pub(crate) fn focused_tool_multibuffer_entity(
        &self,
        item_id: u64,
        window: &Window,
        cx: &App,
    ) -> Option<gpui::Entity<aera_multibuffer::MultiBufferView>> {
        let mb = self
            .render_cache
            .tool_multibuffers
            .borrow()
            .get(&item_id)
            .map(|(_, ent)| ent.clone())?;
        if !mb.focus_handle(cx).is_focused(window) {
            return None;
        }
        Some(mb)
    }

    pub(crate) fn try_exit_tool_multibuffer_up(
        &mut self,
        item_id: u64,
        require_col_zero: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mb) = self.focused_tool_multibuffer_entity(item_id, window, cx) else {
            return false;
        };
        let at_top = {
            let v = mb.read(cx);
            if v.search.open {
                return false;
            }
            match v.selection {
                Some(sel) if sel.is_empty() => {
                    v.prev_code_line(sel.head.row).is_none()
                        && (!require_col_zero || sel.head.col == 0)
                }
                None => true,
                Some(_) => false,
            }
        };
        if !at_top {
            return false;
        }
        mb.update(cx, |v, cx| {
            v.selection = None;
            v.goal_char_col = None;
            cx.notify();
        });
        let anchor = TextAnchor { item_id, offset: 0 };
        self.selection_state.selection = Some(ChatSelection::caret(anchor));
        self.selection_state.goal_x = None;
        window.focus(&self.focus_handle, cx);
        self.ensure_caret_visible(anchor);
        self.reset_caret_blink();
        cx.notify();
        true
    }

    pub(crate) fn try_exit_tool_multibuffer_down(
        &mut self,
        item_id: u64,
        require_line_end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mb) = self.focused_tool_multibuffer_entity(item_id, window, cx) else {
            return false;
        };
        let at_bottom = {
            let v = mb.read(cx);
            if v.search.open {
                return false;
            }
            match v.selection {
                Some(sel) if sel.is_empty() => {
                    v.next_code_line(sel.head.row).is_none()
                        && (!require_line_end
                            || sel.head.col >= v.code_line_text(sel.head.row).map_or(0, str::len))
                }
                None => true,
                Some(_) => false,
            }
        };
        if !at_bottom {
            return false;
        }
        let Some(ix) = self.model.items.iter().position(|b| b.id == item_id) else {
            return false;
        };
        mb.update(cx, |v, cx| {
            v.selection = None;
            v.goal_char_col = None;
            cx.notify();
        });
        if let Some((next_ix, _)) = self.next_navigable_item(ix, true)
            && let Some(target) = self.anchor_entering_item(next_ix, true, None)
        {
            self.selection_state.selection = Some(ChatSelection::caret(target));
            self.selection_state.goal_x = None;
            window.focus(&self.focus_handle, cx);
            self.ensure_caret_visible(target);
            self.reset_caret_blink();
            cx.notify();
            return true;
        }
        if self.focus_composer_from_chat(ComposerFocusTarget::FirstLineAtX(None), window, cx) {
            return true;
        }
        let anchor = TextAnchor { item_id, offset: 0 };
        self.selection_state.selection = Some(ChatSelection::caret(anchor));
        window.focus(&self.focus_handle, cx);
        cx.notify();
        true
    }

    pub(crate) fn try_exit_tool_multibuffer_doc_end(
        &mut self,
        item_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_subagent() {
            return false;
        }
        let Some(mb) = self.focused_tool_multibuffer_entity(item_id, window, cx) else {
            return false;
        };
        let already_at_end = {
            let v = mb.read(cx);
            if v.search.open {
                return false;
            }
            match v.selection {
                Some(sel) if sel.is_empty() => {
                    v.next_code_line(sel.head.row).is_none()
                        && sel.head.col >= v.code_line_text(sel.head.row).map_or(0, str::len)
                }
                _ => false,
            }
        };
        if !already_at_end {
            return false;
        }
        mb.update(cx, |v, cx| {
            v.selection = None;
            v.goal_char_col = None;
            cx.notify();
        });
        self.focus_composer_from_chat(ComposerFocusTarget::End, window, cx)
    }

    pub(crate) fn try_exit_tool_multibuffer_escape(
        &mut self,
        item_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mb) = self.focused_tool_multibuffer_entity(item_id, window, cx) else {
            return false;
        };
        let can_exit = {
            let v = mb.read(cx);
            !v.search.open
                && v.selection
                    .as_ref()
                    .is_none_or(aera_multibuffer::Selection::is_empty)
        };
        if !can_exit {
            return false;
        }
        mb.update(cx, |v, cx| {
            v.selection = None;
            v.goal_char_col = None;
            cx.notify();
        });
        let anchor = TextAnchor { item_id, offset: 0 };
        self.selection_state.selection = Some(ChatSelection::caret(anchor));
        self.selection_state.goal_x = None;
        window.focus(&self.focus_handle, cx);
        self.ensure_caret_visible(anchor);
        self.reset_caret_blink();
        cx.notify();
        true
    }

    fn move_left_impl(&mut self, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if !extend && let Some(ix) = self.focused_collapsible_index() {
            let item = &self.model.items[ix];
            if item.kind() == BlockKind::EditedFiles {
                let cur_off = self.selection_state.selection.map_or(0, |s| s.focus.offset);
                let max_off = self.edited_files_sub_target_count(item);
                let clamped = cur_off.min(max_off);
                if clamped > 0 {
                    let item_id = item.id;
                    self.set_caret_position(
                        TextAnchor {
                            item_id,
                            offset: clamped - 1,
                        },
                        false,
                        true,
                    );
                    cx.notify();
                    return;
                }
            }
            if can_toggle_collapsible_item(item) && item.expanded {
                self.toggle_expanded(ix, cx);
                return;
            }
            if item.kind() == BlockKind::ToolCall && item.group_id != 0 {
                let gid = item.group_id;
                if let Some(parent_id) = (0..ix).rev().find_map(|p| {
                    let cand = &self.model.items[p];
                    (cand.kind() == BlockKind::ToolGroup && cand.group_id == gid).then_some(cand.id)
                }) {
                    self.set_caret_position(
                        TextAnchor {
                            item_id: parent_id,
                            offset: 0,
                        },
                        false,
                        true,
                    );
                    cx.notify();
                    return;
                }
            }
            if let Some((prev_ix, prev_id)) = self.prev_navigable_item(ix, true) {
                if self.item_has_live_tool_multibuffer(&self.model.items[prev_ix])
                    && self.focus_tool_multibuffer(prev_id, true, window, cx)
                {
                    return;
                }
                if let Some(target) = self.anchor_entering_item(prev_ix, false, None) {
                    self.set_caret_position(target, false, true);
                    cx.notify();
                }
            }
            return;
        }
        if extend && self.focused_collapsible_index().is_some() {
            return;
        }
        if !extend
            && let Some(sel) = self.selection_state.selection
            && !sel.is_empty()
            && let Some((_, _, start, _)) = sel.ordered(&self.model.items)
        {
            self.set_caret_position(start, false, true);
            cx.notify();
            return;
        }
        let had_selection = self.selection_state.selection.is_some();
        let Some((ix, head, plain, min_off)) = self.resolve_caret_head(true) else {
            return;
        };
        if !had_selection && !extend {
            self.set_caret_position(head, false, true);
            cx.notify();
            return;
        }
        let target = if head.offset > min_off {
            TextAnchor {
                item_id: head.item_id,
                offset: aera_text::prev_char_boundary(&plain, head.offset).max(min_off),
            }
        } else if !extend && let Some((prev_ix, prev_id)) = self.prev_navigable_item(ix, true) {
            if self.item_has_live_tool_multibuffer(&self.model.items[prev_ix])
                && self.focus_tool_multibuffer(prev_id, true, window, cx)
            {
                return;
            }
            if let Some(anchor) = self.anchor_entering_item(prev_ix, false, None) {
                anchor
            } else {
                head
            }
        } else if let Some((_, prev_id, prev_plain, _)) = self.prev_selectable_item(ix) {
            TextAnchor {
                item_id: prev_id,
                offset: prev_plain.len(),
            }
        } else {
            head
        };
        if !had_selection && extend {
            self.selection_state.selection = Some(ChatSelection::caret(head));
        }
        self.set_caret_position(target, extend, true);
        cx.notify();
    }

    fn composer_stack_stops(&self) -> SmallVec<[ComposerStackStop; 4]> {
        let mut stops = SmallVec::new();
        if self.queue.pending_permission.is_some() {
            stops.push(ComposerStackStop::Permission);
        }
        for item in &self.queue.queued_prompts {
            stops.push(ComposerStackStop::QueuedPrompt(item.id));
        }
        if !self.queue.inline_quote_drafts.is_empty() {
            for draft in self.ordered_inline_quote_drafts() {
                stops.push(ComposerStackStop::ComposerInlineQuote(draft.id));
            }
        }
        stops.push(ComposerStackStop::MainInput);
        stops
    }

    fn composer_stop_input(
        &self,
        stop: ComposerStackStop,
    ) -> Option<gpui::Entity<crate::text_input::PromptInput>> {
        match stop {
            ComposerStackStop::Permission => None,
            ComposerStackStop::QueuedPrompt(id) => self
                .queue
                .queued_prompts
                .iter()
                .find(|q| q.id == id)
                .map(|q| q.input.clone()),
            ComposerStackStop::ComposerInlineQuote(id) => self
                .queue
                .inline_quote_drafts
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.composer_input.clone()),
            ComposerStackStop::MainInput => Some(self.input_state.clone()),
        }
    }

    pub(crate) fn focus_composer_stack_stop(
        &mut self,
        stop: ComposerStackStop,
        from_above: bool,
        target_x: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_subagent() && !matches!(stop, ComposerStackStop::Permission) {
            return false;
        }
        let target_input = match stop {
            ComposerStackStop::Permission => {
                if self.queue.pending_permission.is_none() {
                    return false;
                }
                None
            }
            ComposerStackStop::QueuedPrompt(_)
            | ComposerStackStop::ComposerInlineQuote(_)
            | ComposerStackStop::MainInput => {
                let Some(input) = self.composer_stop_input(stop) else {
                    return false;
                };
                Some(input)
            }
        };
        let was_queued_focused = self
            .queue
            .queued_prompts
            .iter()
            .any(|q| q.input.focus_handle(cx).is_focused(window));
        self.overlays.selection_menu = None;
        self.selection_state.selection = None;
        self.selection_state.is_selecting = false;
        self.selection_state.drag_pos = None;
        self.selection_state.goal_x = None;
        self.scroll.pending_reveal_caret = None;
        self.pause_caret_blink_if_active();

        let entering_queued = matches!(stop, ComposerStackStop::QueuedPrompt(_));
        if let Some(input) = target_input {
            input.update(cx, |inp, cx| {
                if from_above {
                    inp.move_to_first_line_at_x(target_x, cx);
                } else if target_x.is_some() {
                    inp.move_to_last_line_at_x(target_x, cx);
                } else {
                    inp.move_to_end(cx);
                }
            });
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        } else if let Some(perm) = self.queue.pending_permission.as_ref() {
            if !perm.options.is_empty() {
                let stacked =
                    crate::chat_view::queue::should_stack_permission_options(&perm.options);
                let default_ix = if stacked {
                    if from_above {
                        0
                    } else {
                        perm.options.len() - 1
                    }
                } else {
                    crate::chat_view::queue::primary_allow_option_index(&perm.options).unwrap_or(0)
                };
                self.queue.permission_selected_idx = Some(default_ix);
            }
            let focus = self.queue.permission_focus_handle.clone();
            window.focus(&focus, cx);
        }
        if was_queued_focused || entering_queued {
            self.remeasure_composer_row();
        }
        if !self.is_subagent() {
            self.scroll.pending_reveal_composer = true;
            if self.row_bounds(self.model.items.len()).is_none() {
                self.scroll_to_end();
            }
        }
        cx.notify();
        true
    }

    fn focus_composer_from_chat(
        &mut self,
        target: ComposerFocusTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_subagent() {
            return false;
        }
        match target {
            ComposerFocusTarget::FirstLineAtX(target_x) => {
                let stops = self.composer_stack_stops();
                let first = stops
                    .first()
                    .copied()
                    .unwrap_or(ComposerStackStop::MainInput);
                self.focus_composer_stack_stop(first, true, target_x, window, cx)
            }
            ComposerFocusTarget::End => {
                let was_queued_focused = self
                    .queue
                    .queued_prompts
                    .iter()
                    .any(|q| q.input.focus_handle(cx).is_focused(window));
                self.overlays.selection_menu = None;
                self.selection_state.selection = None;
                self.selection_state.is_selecting = false;
                self.selection_state.drag_pos = None;
                self.selection_state.goal_x = None;
                self.scroll.pending_reveal_caret = None;
                self.pause_caret_blink_if_active();
                self.input_state.update(cx, |inp, cx| {
                    inp.move_to_end(cx);
                });
                let focus = self.input_state.focus_handle(cx);
                window.focus(&focus, cx);
                if was_queued_focused {
                    self.remeasure_composer_row();
                }
                self.scroll.pending_reveal_composer = true;
                self.scroll_to_end();
                cx.notify();
                true
            }
        }
    }

    fn can_navigate_composer_stack(&self, window: &Window) -> bool {
        let _ = window;
        !self.is_subagent()
            && self.is_composer_visible_in_viewport()
            && self.overlays.config_menu.is_none()
            && self.overlays.checkpoint_menu.is_none()
            && self.overlays.selection_menu.is_none()
            && self.overlays.image_viewer.is_none()
            && self.avatars.popover.is_none()
            && !self.search.open
    }

    pub(crate) fn step_composer_stack(
        &mut self,
        current: ComposerStackStop,
        down: bool,
        preserve_x: bool,
        target_x: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_navigate_composer_stack(window) {
            return false;
        }
        let stops = self.composer_stack_stops();
        let Some(pos) = stops.iter().position(|&s| s == current) else {
            return false;
        };
        let eff_x = if preserve_x { target_x } else { None };
        if down {
            if let Some(&next) = stops.get(pos + 1) {
                return self.focus_composer_stack_stop(next, true, eff_x, window, cx);
            }
            false
        } else if pos > 0 {
            self.focus_composer_stack_stop(stops[pos - 1], false, eff_x, window, cx)
        } else {
            let was_queued = matches!(current, ComposerStackStop::QueuedPrompt(_));
            let jumped = self.jump_from_composer_to_chat_tail(eff_x, window, cx);
            if jumped && was_queued {
                self.remeasure_composer_row();
            }
            jumped
        }
    }

    fn jump_from_composer_to_chat_tail(
        &mut self,
        target_x: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((last_ix, last_id)) = self.last_navigable_item(true) else {
            return false;
        };
        if self.item_has_live_tool_multibuffer(&self.model.items[last_ix])
            && self.focus_tool_multibuffer(last_id, true, window, cx)
        {
            return true;
        }
        let Some(target) = self.anchor_entering_item(last_ix, false, target_x) else {
            return false;
        };

        self.selection_state.goal_x = target_x;
        self.overlays.selection_menu = None;
        self.selection_state.selection = Some(ChatSelection::caret(target));
        window.focus(&self.focus_handle, cx);
        self.ensure_caret_visible(target);
        self.reset_caret_blink();
        cx.notify();
        true
    }

    pub(crate) fn try_step_composer_input_up(
        &mut self,
        stop: ComposerStackStop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_navigate_composer_stack(window) {
            return false;
        }
        let Some(input) = self.composer_stop_input(stop) else {
            return false;
        };
        if !input.focus_handle(cx).is_focused(window) {
            return false;
        }
        let (on_first, target_x) = {
            let inp = input.read(cx);
            (inp.is_caret_on_first_visual_line(), inp.caret_screen_x())
        };
        if !on_first {
            return false;
        }
        self.step_composer_stack(stop, false, true, target_x, window, cx)
    }

    pub(crate) fn try_step_composer_input_down(
        &mut self,
        stop: ComposerStackStop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_navigate_composer_stack(window) {
            return false;
        }
        let Some(input) = self.composer_stop_input(stop) else {
            return false;
        };
        if !input.focus_handle(cx).is_focused(window) {
            return false;
        }
        let (on_last, target_x) = {
            let inp = input.read(cx);
            (inp.is_caret_on_last_visual_line(), inp.caret_screen_x())
        };
        if !on_last {
            return false;
        }
        self.step_composer_stack(stop, true, true, target_x, window, cx)
    }

    pub(crate) fn try_step_composer_input_left(
        &mut self,
        stop: ComposerStackStop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_navigate_composer_stack(window) {
            return false;
        }
        let Some(input) = self.composer_stop_input(stop) else {
            return false;
        };
        if !input.focus_handle(cx).is_focused(window) || !input.read(cx).is_caret_at_start() {
            return false;
        }
        self.step_composer_stack(stop, false, false, None, window, cx)
    }

    pub(crate) fn try_step_composer_input_right(
        &mut self,
        stop: ComposerStackStop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_navigate_composer_stack(window) {
            return false;
        }
        let Some(input) = self.composer_stop_input(stop) else {
            return false;
        };
        if !input.focus_handle(cx).is_focused(window) || !input.read(cx).is_caret_at_end() {
            return false;
        }
        self.step_composer_stack(stop, true, false, None, window, cx)
    }

    pub(crate) fn jump_to_turn_from_composer(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overlays.config_menu.is_some()
            || self.overlays.checkpoint_menu.is_some()
            || self.overlays.selection_menu.is_some()
            || self.overlays.link_menu.is_some()
            || self.overlays.image_viewer.is_some()
            || self.avatars.popover.is_some()
            || self.search.open
        {
            return false;
        }
        if forward {
            return self.focus_composer_from_chat(ComposerFocusTarget::End, window, cx);
        }
        let Some(last_turn_ix) = self.last_navigable_turn_start() else {
            return false;
        };
        let Some(target) = self.anchor_entering_item(last_turn_ix, true, None) else {
            return false;
        };
        let was_queued_focused = self
            .queue
            .queued_prompts
            .iter()
            .any(|q| q.input.focus_handle(cx).is_focused(window));
        self.overlays.selection_menu = None;
        self.selection_state.goal_x = None;
        self.selection_state.selection = Some(ChatSelection::caret(target));
        window.focus(&self.focus_handle, cx);
        if was_queued_focused {
            self.remeasure_composer_row();
        }
        self.ensure_caret_visible(target);
        self.reset_caret_blink();
        cx.notify();
        true
    }

    fn first_navigable_turn_start(&self) -> Option<usize> {
        self.model
            .items
            .iter()
            .enumerate()
            .find_map(|(ix, item)| self.is_navigable_item(item, true).then_some(ix))
    }

    fn last_navigable_turn_start(&self) -> Option<usize> {
        let last_nav_ix = self
            .model
            .items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ix, item)| self.is_navigable_item(item, true).then_some(ix))?;
        let turn_id = self.model.items[last_nav_ix].turn_id;
        let mut start_ix = last_nav_ix;
        for ix in (0..last_nav_ix).rev() {
            let item = &self.model.items[ix];
            if item.turn_id != turn_id {
                break;
            }
            if self.is_navigable_item(item, true) {
                start_ix = ix;
            }
        }
        Some(start_ix)
    }

    fn next_navigable_turn_start(&self, cur_ix: usize) -> Option<usize> {
        let cur_turn_id = self.model.items[cur_ix].turn_id;
        ((cur_ix + 1)..self.model.items.len()).find(|&ix| {
            let item = &self.model.items[ix];
            item.turn_id != cur_turn_id && self.is_navigable_item(item, true)
        })
    }

    fn prev_navigable_turn_start(&self, cur_ix: usize) -> Option<usize> {
        let cur_turn_id = self.model.items[cur_ix].turn_id;
        let prev_nav_ix = (0..cur_ix).rev().find(|&ix| {
            let item = &self.model.items[ix];
            item.turn_id != cur_turn_id && self.is_navigable_item(item, true)
        });
        let Some(prev_nav_ix) = prev_nav_ix else {
            return self.first_navigable_turn_start();
        };
        let prev_turn_id = self.model.items[prev_nav_ix].turn_id;
        let mut start_ix = prev_nav_ix;
        for ix in (0..prev_nav_ix).rev() {
            let item = &self.model.items[ix];
            if item.turn_id != prev_turn_id {
                break;
            }
            if self.is_navigable_item(item, true) {
                start_ix = ix;
            }
        }
        Some(start_ix)
    }

    fn is_composer_stack_focused(&self, window: &Window, cx: &App) -> bool {
        if self.is_subagent() {
            return false;
        }
        self.input_state.focus_handle(cx).is_focused(window)
            || self.queue.permission_focus_handle.is_focused(window)
            || self
                .queue
                .queued_prompts
                .iter()
                .any(|q| q.input.focus_handle(cx).is_focused(window))
            || self
                .queue
                .inline_quote_drafts
                .iter()
                .any(|d| d.composer_input.focus_handle(cx).is_focused(window))
    }

    fn move_turn_impl(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composer_stack_focused(window, cx) {
            if !self.jump_to_turn_from_composer(forward, window, cx) {
                cx.propagate();
            }
            return;
        }
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        let cur_ix = self
            .selection_state
            .selection
            .and_then(|sel| self.item_index_by_id(sel.focus.item_id))
            .or_else(|| {
                self.initial_caret_anchor(!forward)
                    .and_then(|anchor| self.item_index_by_id(anchor.item_id))
            });

        let target_ix = if let Some(ix) = cur_ix {
            if forward {
                if let Some(next_ix) = self.next_navigable_turn_start(ix) {
                    Some(next_ix)
                } else {
                    let _ = self.focus_composer_from_chat(
                        ComposerFocusTarget::FirstLineAtX(None),
                        window,
                        cx,
                    );
                    return;
                }
            } else {
                self.prev_navigable_turn_start(ix)
            }
        } else if forward {
            self.first_navigable_turn_start()
        } else {
            self.last_navigable_turn_start()
        };

        let Some(target_ix) = target_ix else {
            if forward {
                let _ = self.focus_composer_from_chat(
                    ComposerFocusTarget::FirstLineAtX(None),
                    window,
                    cx,
                );
            }
            return;
        };

        if let Some(target) = self.anchor_entering_item(target_ix, true, None) {
            self.set_caret_position(target, false, true);
            cx.notify();
        }
    }

    fn move_right_impl(&mut self, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if !extend && let Some(ix) = self.focused_collapsible_index() {
            let item = &self.model.items[ix];
            if item.kind() == BlockKind::EditedFiles {
                let cur_off = self.selection_state.selection.map_or(0, |s| s.focus.offset);
                let max_off = self.edited_files_sub_target_count(item);
                if cur_off < max_off {
                    let item_id = item.id;
                    self.set_caret_position(
                        TextAnchor {
                            item_id,
                            offset: cur_off + 1,
                        },
                        false,
                        true,
                    );
                    cx.notify();
                    return;
                }
            }
            if item.kind() == BlockKind::SessionMessage && !self.is_session_message_expanded(item) {
                let item_id = item.id;
                self.toggle_expanded(ix, cx);
                self.selection_state.selection =
                    Some(ChatSelection::caret(TextAnchor { item_id, offset: 0 }));
                self.reset_caret_blink();
                cx.notify();
                return;
            }
            if can_toggle_collapsible_item(item) && !item.expanded {
                self.toggle_expanded(ix, cx);
                return;
            }
            let item_id = item.id;
            if self.item_has_live_tool_multibuffer(item)
                && self.focus_tool_multibuffer(item_id, false, window, cx)
            {
                return;
            }
            if let Some((next_ix, _)) = self.next_navigable_item(ix, true)
                && let Some(target) = self.anchor_entering_item(next_ix, true, None)
            {
                self.set_caret_position(target, false, true);
                cx.notify();
                return;
            }
            let _ =
                self.focus_composer_from_chat(ComposerFocusTarget::FirstLineAtX(None), window, cx);
            return;
        }
        if extend && self.focused_collapsible_index().is_some() {
            return;
        }
        if !extend
            && let Some(sel) = self.selection_state.selection
            && !sel.is_empty()
            && let Some((_, _, _, end)) = sel.ordered(&self.model.items)
        {
            self.set_caret_position(end, false, true);
            cx.notify();
            return;
        }
        let had_selection = self.selection_state.selection.is_some();
        let Some((ix, head, plain, _min_off)) = self.resolve_caret_head(false) else {
            return;
        };
        if !had_selection && !extend {
            self.set_caret_position(head, false, true);
            cx.notify();
            return;
        }
        let target = if head.offset < plain.len() {
            TextAnchor {
                item_id: head.item_id,
                offset: aera_text::next_char_boundary(&plain, head.offset),
            }
        } else if !extend
            && let Some((next_ix, _)) = self.next_navigable_item(ix, true)
            && let Some(anchor) = self.anchor_entering_item(next_ix, true, None)
        {
            anchor
        } else if let Some((_, next_id, _, next_min)) = self.next_selectable_item(ix) {
            TextAnchor {
                item_id: next_id,
                offset: next_min,
            }
        } else {
            if !extend
                && self.focus_composer_from_chat(
                    ComposerFocusTarget::FirstLineAtX(None),
                    window,
                    cx,
                )
            {
                return;
            }
            head
        };
        if !had_selection && extend {
            self.selection_state.selection = Some(ChatSelection::caret(head));
        }
        self.set_caret_position(target, extend, true);
        cx.notify();
    }

    fn move_word_impl(
        &mut self,
        forward: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if self.focused_collapsible_index().is_some() {
            return;
        }
        let had_selection = self.selection_state.selection.is_some();
        let Some((ix, head, plain, min_off)) = self.resolve_caret_head(!forward) else {
            return;
        };
        let target = if forward {
            if head.offset < plain.len() {
                TextAnchor {
                    item_id: head.item_id,
                    offset: aera_text::next_word_boundary(&plain, head.offset),
                }
            } else if let Some((_, next_id, _, next_min)) = self.next_selectable_item(ix) {
                TextAnchor {
                    item_id: next_id,
                    offset: next_min,
                }
            } else {
                head
            }
        } else if head.offset > min_off {
            TextAnchor {
                item_id: head.item_id,
                offset: aera_text::prev_word_boundary(&plain, head.offset).max(min_off),
            }
        } else if let Some((_, prev_id, prev_plain, _)) = self.prev_selectable_item(ix) {
            TextAnchor {
                item_id: prev_id,
                offset: prev_plain.len(),
            }
        } else {
            head
        };
        if !had_selection && extend {
            self.selection_state.selection = Some(ChatSelection::caret(head));
        }
        self.set_caret_position(target, extend, true);
        cx.notify();
    }

    fn move_line_edge_impl(
        &mut self,
        to_end: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if self.focused_collapsible_index().is_some() {
            return;
        }
        let had_selection = self.selection_state.selection.is_some();
        let Some((_ix, head, plain, min_off)) = self.resolve_caret_head(to_end) else {
            return;
        };

        let rendered_target = {
            let blocks = self.selection_state.rendered_texts.borrow();
            find_rendered_block_for_anchor(&blocks, head).and_then(|(blk, local_off)| {
                let info = blk.layout.visual_line_for_index(&blk.plain, local_off)?;
                let local_edge = if to_end {
                    if extend {
                        info.selection_end
                    } else {
                        info.byte_range.end
                    }
                } else {
                    info.byte_range.start
                };
                Some(TextAnchor {
                    item_id: blk.item_id,
                    offset: (blk.base_offset + local_edge).clamp(min_off, plain.len()),
                })
            })
        };

        let target = rendered_target.unwrap_or_else(|| {
            let off = clamp_char_boundary(&plain, head.offset).max(min_off);
            let edge = if to_end {
                plain[off..].find('\n').map_or(plain.len(), |rel| off + rel)
            } else {
                plain[min_off..off]
                    .rfind('\n')
                    .map_or(min_off, |rel| min_off + rel + 1)
            };
            TextAnchor {
                item_id: head.item_id,
                offset: edge,
            }
        });
        if !had_selection && extend {
            self.selection_state.selection = Some(ChatSelection::caret(head));
        }
        self.set_caret_position(target, extend, true);
        cx.notify();
    }

    fn move_doc_edge_impl(
        &mut self,
        to_end: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if to_end && !extend && self.focus_composer_from_chat(ComposerFocusTarget::End, window, cx)
        {
            return;
        }
        if extend && self.focused_collapsible_index().is_some() {
            return;
        }
        let had_selection = self.selection_state.selection.is_some();
        let initial = (!had_selection && extend)
            .then(|| self.initial_caret_anchor(!to_end))
            .flatten();
        let target = if to_end {
            let Some((_, id, plain, _)) = self.last_selectable_item() else {
                return;
            };
            TextAnchor {
                item_id: id,
                offset: plain.len(),
            }
        } else {
            let Some((_, id, _, min_off)) = self.first_selectable_item() else {
                return;
            };
            TextAnchor {
                item_id: id,
                offset: min_off,
            }
        };
        if let Some(init) = initial {
            self.selection_state.selection = Some(ChatSelection::caret(init));
        }
        self.set_caret_position(target, extend, true);
        cx.notify();
    }

    fn step_edited_files_vertical(
        &self,
        item: &crate::model::ChatBlockItem,
        cur_off: usize,
        down: bool,
    ) -> Option<usize> {
        if cur_off == 0 {
            return None;
        }
        let (show_revert, show_review, file_count) = self.edited_files_target_layout(item);
        let max_off = usize::from(show_revert) + usize::from(show_review) + file_count;
        let clamped = cur_off.min(max_off);
        let first_file_off =
            (file_count > 0).then_some(usize::from(show_revert) + usize::from(show_review) + 1);
        let cur_target = self.edited_files_focus_target(item, clamped);

        if down {
            match cur_target {
                Some(EditedFilesFocusTarget::Revert | EditedFilesFocusTarget::Review) => {
                    first_file_off
                }
                Some(EditedFilesFocusTarget::File(_)) if clamped < max_off => Some(clamped + 1),
                _ => None,
            }
        } else {
            match cur_target {
                Some(EditedFilesFocusTarget::File(file_ix)) if file_ix > 0 => Some(clamped - 1),
                Some(EditedFilesFocusTarget::File(0)) => first_file_off
                    .and_then(|f| f.checked_sub(1))
                    .filter(|&o| o > 0),
                _ => None,
            }
        }
    }

    fn move_vertical_from_collapsible(
        &mut self,
        ix: usize,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = &self.model.items[ix];
        let item_id = item.id;
        if item.kind() == BlockKind::EditedFiles {
            let cur_off = self.selection_state.selection.map_or(0, |s| s.focus.offset);
            if let Some(next_off) = self.step_edited_files_vertical(item, cur_off, down) {
                self.set_caret_position(
                    TextAnchor {
                        item_id,
                        offset: next_off,
                    },
                    false,
                    false,
                );
                cx.notify();
                return;
            }
        }
        if down
            && self.item_has_live_tool_multibuffer(&self.model.items[ix])
            && self.focus_tool_multibuffer(item_id, false, window, cx)
        {
            return;
        }
        let target_x = self.selection_state.goal_x;
        let adj = if down {
            self.next_navigable_item(ix, true)
        } else {
            self.prev_navigable_item(ix, true)
        };
        if let Some((adj_ix, adj_id)) = adj {
            if !down
                && self.item_has_live_tool_multibuffer(&self.model.items[adj_ix])
                && self.focus_tool_multibuffer(adj_id, true, window, cx)
            {
                return;
            }
            if let Some(target) = self.anchor_entering_item(adj_ix, down, target_x) {
                self.set_caret_position(target, false, false);
                cx.notify();
            }
        } else if down {
            let _ = self.focus_composer_from_chat(
                ComposerFocusTarget::FirstLineAtX(target_x),
                window,
                cx,
            );
        }
    }

    fn resolve_vertical_start(&self, down: bool, extend: bool) -> Option<VerticalStepOrigin> {
        let base_anchor = if !extend
            && let Some(sel) = self.selection_state.selection
            && !sel.is_empty()
            && let Some((_, _, start, end)) = sel.ordered(&self.model.items)
        {
            Some(if down { end } else { start })
        } else {
            None
        };
        let (item_ix, head, plain, min_off) = base_anchor
            .and_then(|anchor| {
                let item_ix = self.item_index_by_id(anchor.item_id)?;
                let (plain, min_off) = self.selectable_item_text(&self.model.items[item_ix])?;
                let off = clamp_char_boundary(&plain, anchor.offset).max(min_off);
                Some((
                    item_ix,
                    TextAnchor {
                        item_id: anchor.item_id,
                        offset: off,
                    },
                    plain,
                    min_off,
                ))
            })
            .or_else(|| self.resolve_caret_head(!down))?;
        Some(VerticalStepOrigin {
            item_ix,
            head,
            plain,
            min_off,
        })
    }

    fn step_vertical_in_rendered_blocks(
        &self,
        ix: usize,
        head: TextAnchor,
        down: bool,
        extend: bool,
    ) -> Option<(TextAnchor, Pixels)> {
        let blocks = self.selection_state.rendered_texts.borrow();
        let (cur_blk, local_off) = find_rendered_block_for_anchor(&blocks, head)?;
        let info = cur_blk
            .layout
            .visual_line_for_index(&cur_blk.plain, local_off)?;
        let target_x = self.selection_state.goal_x.unwrap_or(info.caret_x);

        // 1. Try stepping within the same RenderedTextBlock (wrapped or multiline).
        if let Some(next_local) =
            cur_blk
                .layout
                .index_on_adjacent_visual_line(&cur_blk.plain, local_off, down, target_x)
        {
            return Some((
                TextAnchor {
                    item_id: cur_blk.item_id,
                    offset: cur_blk.base_offset + next_local,
                },
                target_x,
            ));
        }

        // 2. Otherwise step to the nearest rendered text block strictly below/above
        //    (preferring same horizontal column for multi-column tables), unless an
        //    intervening collapsible ToolGroup / ToolCall / Thought row comes first.
        let next_blk = find_adjacent_vertical_block(
            &blocks,
            cur_blk,
            info.y_top,
            info.line_height,
            down,
            target_x,
        );
        if !extend
            && let Some((nav_ix, nav_id)) = if down {
                self.next_navigable_item(ix, true)
            } else {
                self.prev_navigable_item(ix, true)
            }
            && self.is_interactive_block_nav_item(&self.model.items[nav_ix])
        {
            let comes_before_next_blk = match next_blk {
                None => true,
                Some(other) if down => nav_ix < other.idx,
                Some(other) => nav_ix > other.idx,
            };
            if comes_before_next_blk {
                return Some((
                    TextAnchor {
                        item_id: nav_id,
                        offset: 0,
                    },
                    target_x,
                ));
            }
        }
        let other = next_blk?;
        let edge_local = other
            .layout
            .index_on_edge_visual_line(&other.plain, down, target_x);
        Some((
            TextAnchor {
                item_id: other.item_id,
                offset: other.base_offset + edge_local,
            },
            target_x,
        ))
    }

    fn step_vertical_logical_fallback(
        &mut self,
        origin: &VerticalStepOrigin,
        down: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TextAnchor> {
        let ix = origin.item_ix;
        let head = origin.head;
        let plain = origin.plain.as_str();
        let min_off = origin.min_off;
        let cur_off = clamp_char_boundary(plain, head.offset).max(min_off);
        let line_start = plain[min_off..cur_off]
            .rfind('\n')
            .map_or(min_off, |rel| min_off + rel + 1);
        let line_end = plain[cur_off..]
            .find('\n')
            .map_or(plain.len(), |rel| cur_off + rel);
        let char_col = plain[line_start..cur_off].chars().count();

        if down {
            if line_end < plain.len() {
                let next_line_start = line_end + 1;
                let next_line_end = plain[next_line_start..]
                    .find('\n')
                    .map_or(plain.len(), |rel| next_line_start + rel);
                let off = next_line_start
                    + char_col_to_byte_offset(&plain[next_line_start..next_line_end], char_col);
                return Some(TextAnchor {
                    item_id: head.item_id,
                    offset: off,
                });
            }
            if !extend
                && let Some((nav_ix, nav_id)) = self.next_navigable_item(ix, true)
                && self.is_interactive_block_nav_item(&self.model.items[nav_ix])
            {
                return Some(TextAnchor {
                    item_id: nav_id,
                    offset: 0,
                });
            }
            if let Some((_, next_id, next_plain, next_min)) = self.next_selectable_item(ix) {
                let first_end = next_plain[next_min..]
                    .find('\n')
                    .map_or(next_plain.len(), |rel| next_min + rel);
                let off =
                    next_min + char_col_to_byte_offset(&next_plain[next_min..first_end], char_col);
                return Some(TextAnchor {
                    item_id: next_id,
                    offset: off,
                });
            }
            if !extend {
                let target_x = self
                    .selection_state
                    .goal_x
                    .or_else(|| self.caret_screen_rect_for(head).map(|r| r.left()));
                if self.focus_composer_from_chat(
                    ComposerFocusTarget::FirstLineAtX(target_x),
                    window,
                    cx,
                ) {
                    return None;
                }
            }
            return Some(TextAnchor {
                item_id: head.item_id,
                offset: plain.len(),
            });
        }

        if line_start > min_off {
            let prev_line_end = line_start.saturating_sub(1);
            let prev_line_start = plain[min_off..prev_line_end]
                .rfind('\n')
                .map_or(min_off, |rel| min_off + rel + 1);
            let off = prev_line_start
                + char_col_to_byte_offset(&plain[prev_line_start..prev_line_end], char_col);
            return Some(TextAnchor {
                item_id: head.item_id,
                offset: off,
            });
        }
        if !extend
            && let Some((nav_ix, nav_id)) = self.prev_navigable_item(ix, true)
            && self.is_interactive_block_nav_item(&self.model.items[nav_ix])
        {
            if self.item_has_live_tool_multibuffer(&self.model.items[nav_ix])
                && self.focus_tool_multibuffer(nav_id, true, window, cx)
            {
                return None;
            }
            return Some(TextAnchor {
                item_id: nav_id,
                offset: 0,
            });
        }
        if let Some((_, prev_id, prev_plain, prev_min)) = self.prev_selectable_item(ix) {
            let last_start = prev_plain[prev_min..]
                .rfind('\n')
                .map_or(prev_min, |rel| prev_min + rel + 1);
            let off = last_start + char_col_to_byte_offset(&prev_plain[last_start..], char_col);
            return Some(TextAnchor {
                item_id: prev_id,
                offset: off,
            });
        }
        Some(TextAnchor {
            item_id: head.item_id,
            offset: min_off,
        })
    }

    fn move_vertical_impl(
        &mut self,
        down: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if let Some(ix) = self.focused_collapsible_index() {
            if !extend {
                self.move_vertical_from_collapsible(ix, down, window, cx);
            }
            return;
        }

        let had_selection = self.selection_state.selection.is_some();
        let Some(origin) = self.resolve_vertical_start(down, extend) else {
            return;
        };
        if !had_selection && !extend {
            self.set_caret_position(origin.head, false, true);
            cx.notify();
            return;
        }

        let target = if let Some((next_anchor, target_x)) =
            self.step_vertical_in_rendered_blocks(origin.item_ix, origin.head, down, extend)
        {
            if !extend
                && !down
                && let Some(next_ix) = self
                    .model
                    .items
                    .iter()
                    .position(|b| b.id == next_anchor.item_id)
                && self.item_has_live_tool_multibuffer(&self.model.items[next_ix])
                && self.focus_tool_multibuffer(next_anchor.item_id, true, window, cx)
            {
                return;
            }
            self.selection_state.goal_x = Some(target_x);
            next_anchor
        } else {
            let Some(anchor) =
                self.step_vertical_logical_fallback(&origin, down, extend, window, cx)
            else {
                return;
            };
            anchor
        };

        if !had_selection && extend {
            self.selection_state.selection = Some(ChatSelection::caret(origin.head));
        }
        self.set_caret_position(target, extend, false);
        cx.notify();
    }

    fn move_page_impl(
        &mut self,
        down: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_handle_caret_navigation(window) {
            cx.propagate();
            return;
        }
        if let Some(ix) = self.focused_collapsible_index() {
            if extend {
                return;
            }
            let vp = self.list_state.viewport_bounds();
            let page_h = if vp.size.height > px(1.) {
                (vp.size.height * 0.85).max(px(60.))
            } else {
                px(300.)
            };
            let target = {
                let blocks = self.selection_state.rendered_texts.borrow();
                let first_vis_ix = blocks.iter().map(|b| b.idx).min().unwrap_or(ix);
                let last_vis_ix = blocks.iter().map(|b| b.idx).max().unwrap_or(ix);
                let vis_span = (last_vis_ix.saturating_sub(first_vis_ix)).max(4);
                if let Some(row_b) = self.row_bounds(ix) {
                    let target_x = self.selection_state.goal_x.unwrap_or(row_b.left());
                    let target_y = if down {
                        row_b.top() + page_h
                    } else {
                        row_b.top() - page_h
                    };
                    let min_y = blocks
                        .iter()
                        .map(|b| b.bounds.top())
                        .fold(Pixels::MAX, Pixels::min);
                    let max_y = blocks
                        .iter()
                        .map(|b| b.bounds.bottom())
                        .fold(Pixels::MIN, Pixels::max);
                    if (down && target_y <= max_y) || (!down && target_y >= min_y) {
                        hit_test_blocks(&blocks, point(target_x, target_y))
                            .or_else(|| self.step_selectable_item_index(ix, vis_span, down))
                    } else {
                        self.step_selectable_item_index(ix, vis_span, down)
                    }
                } else {
                    self.step_selectable_item_index(ix, vis_span, down)
                }
            };
            if let Some(t) = target {
                self.set_caret_position(t, false, false);
                cx.notify();
            }
            return;
        }
        let had_selection = self.selection_state.selection.is_some();
        let Some((ix, head, plain, min_off)) = self.resolve_caret_head(!down) else {
            return;
        };

        let vp = self.list_state.viewport_bounds();
        let page_h = if vp.size.height > px(1.) {
            (vp.size.height * 0.85).max(px(60.))
        } else {
            px(300.)
        };

        let page_target = {
            let blocks = self.selection_state.rendered_texts.borrow();
            if let Some((cur_blk, local_off)) = find_rendered_block_for_anchor(&blocks, head)
                && let Some(info) = cur_blk
                    .layout
                    .visual_line_for_index(&cur_blk.plain, local_off)
            {
                let target_x = self.selection_state.goal_x.unwrap_or(info.caret_x);
                let target_y = if down {
                    info.y_top + page_h
                } else {
                    info.y_top - page_h
                };
                let first_vis_ix = blocks.iter().map(|b| b.idx).min().unwrap_or(ix);
                let last_vis_ix = blocks.iter().map(|b| b.idx).max().unwrap_or(ix);
                let vis_span = (last_vis_ix.saturating_sub(first_vis_ix)).max(4);
                let min_y = blocks
                    .iter()
                    .map(|b| b.bounds.top())
                    .fold(Pixels::MAX, Pixels::min);
                let max_y = blocks
                    .iter()
                    .map(|b| b.bounds.bottom())
                    .fold(Pixels::MIN, Pixels::max);

                if (down && target_y <= max_y) || (!down && target_y >= min_y) {
                    hit_test_blocks(&blocks, point(target_x, target_y))
                        .filter(|&hit| hit != head)
                        .map(|hit| (hit, Some(target_x)))
                } else {
                    Some((
                        self.step_selectable_items(ix, vis_span, down, head, &plain, min_off),
                        Some(target_x),
                    ))
                }
            } else {
                None
            }
        };

        let target = if let Some((t, goal)) = page_target {
            if let Some(gx) = goal {
                self.selection_state.goal_x = Some(gx);
            }
            t
        } else {
            self.step_selectable_items(ix, 8, down, head, &plain, min_off)
        };

        if !had_selection && extend {
            self.selection_state.selection = Some(ChatSelection::caret(head));
        }
        self.set_caret_position(target, extend, false);
        cx.notify();
    }

    fn step_selectable_item_index(
        &self,
        from_ix: usize,
        steps: usize,
        down: bool,
    ) -> Option<TextAnchor> {
        let mut cur_ix = from_ix;
        let mut last_found_ix: Option<usize> = None;
        for _ in 0..steps.max(1) {
            let next_ix = if down {
                ((cur_ix + 1)..self.model.items.len())
                    .find(|&ix| self.is_selectable_item(&self.model.items[ix]))
            } else {
                (0..cur_ix)
                    .rev()
                    .find(|&ix| self.is_selectable_item(&self.model.items[ix]))
            };
            let Some(next_ix) = next_ix else {
                break;
            };
            cur_ix = next_ix;
            last_found_ix = Some(next_ix);
        }
        let landed_ix = last_found_ix?;
        let item = self.model.items.get(landed_ix)?;
        let (plain, min_off) = self.selectable_item_text(item)?;
        Some(TextAnchor {
            item_id: item.id,
            offset: if down { plain.len() } else { min_off },
        })
    }

    fn step_selectable_items(
        &self,
        from_ix: usize,
        steps: usize,
        down: bool,
        fallback_head: TextAnchor,
        fallback_plain: &str,
        fallback_min: usize,
    ) -> TextAnchor {
        self.step_selectable_item_index(from_ix, steps, down)
            .unwrap_or(TextAnchor {
                item_id: fallback_head.item_id,
                offset: if down {
                    fallback_plain.len()
                } else {
                    fallback_min
                },
            })
    }

    pub(crate) fn move_left(&mut self, _: &MoveLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_left_impl(false, window, cx);
    }
    pub(crate) fn move_right(
        &mut self,
        _: &MoveRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_right_impl(false, window, cx);
    }
    pub(crate) fn move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(false, false, window, cx);
    }
    pub(crate) fn move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(true, false, window, cx);
    }
    pub(crate) fn select_left(
        &mut self,
        _: &SelectLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_left_impl(true, window, cx);
    }
    pub(crate) fn select_right(
        &mut self,
        _: &SelectRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_right_impl(true, window, cx);
    }
    pub(crate) fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical_impl(false, true, window, cx);
    }
    pub(crate) fn select_down(
        &mut self,
        _: &SelectDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_vertical_impl(true, true, window, cx);
    }
    pub(crate) fn move_to_prev_word(
        &mut self,
        _: &MoveToPrevWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(false, false, window, cx);
    }
    pub(crate) fn move_to_next_word(
        &mut self,
        _: &MoveToNextWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(true, false, window, cx);
    }
    pub(crate) fn select_to_prev_word(
        &mut self,
        _: &SelectToPrevWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(false, true, window, cx);
    }
    pub(crate) fn select_to_next_word(
        &mut self,
        _: &SelectToNextWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_impl(true, true, window, cx);
    }
    pub(crate) fn move_to_line_start(
        &mut self,
        _: &MoveToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(false, false, window, cx);
    }
    pub(crate) fn move_to_line_end(
        &mut self,
        _: &MoveToLineEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(true, false, window, cx);
    }
    pub(crate) fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(false, true, window, cx);
    }
    pub(crate) fn select_to_line_end(
        &mut self,
        _: &SelectToLineEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_line_edge_impl(true, true, window, cx);
    }
    pub(crate) fn move_to_doc_start(
        &mut self,
        _: &MoveToDocStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(false, false, window, cx);
    }
    pub(crate) fn move_to_doc_end(
        &mut self,
        _: &MoveToDocEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(true, false, window, cx);
    }
    pub(crate) fn select_to_doc_start(
        &mut self,
        _: &SelectToDocStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(false, true, window, cx);
    }
    pub(crate) fn select_to_doc_end(
        &mut self,
        _: &SelectToDocEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_doc_edge_impl(true, true, window, cx);
    }
    pub(crate) fn page_up(&mut self, _: &PageUp, window: &mut Window, cx: &mut Context<Self>) {
        self.move_page_impl(false, false, window, cx);
    }
    pub(crate) fn page_down(&mut self, _: &PageDown, window: &mut Window, cx: &mut Context<Self>) {
        self.move_page_impl(true, false, window, cx);
    }
    pub(crate) fn select_page_up(
        &mut self,
        _: &SelectPageUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_page_impl(false, true, window, cx);
    }
    pub(crate) fn select_page_down(
        &mut self,
        _: &SelectPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_page_impl(true, true, window, cx);
    }
    pub(crate) fn move_to_prev_turn(
        &mut self,
        _: &MoveToPrevTurn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_turn_impl(false, window, cx);
    }
    pub(crate) fn move_to_next_turn(
        &mut self,
        _: &MoveToNextTurn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_turn_impl(true, window, cx);
    }
}

fn can_toggle_collapsible_item(item: &ChatBlockItem) -> bool {
    match item.kind() {
        BlockKind::ToolGroup => true,
        BlockKind::ToolCall => item
            .as_tool_call()
            .is_some_and(crate::model::ToolCallBlock::has_body),
        BlockKind::Thought => item.as_thought().is_some_and(|t| !t.detail.is_empty()),
        _ => false,
    }
}

fn char_col_to_byte_offset(s: &str, char_col: usize) -> usize {
    s.char_indices()
        .nth(char_col)
        .map_or(s.len(), |(byte_ix, _)| byte_ix)
}

fn find_rendered_block_for_anchor(
    blocks: &[RenderedTextBlock],
    anchor: TextAnchor,
) -> Option<(&RenderedTextBlock, usize)> {
    let mut fallback: Option<(&RenderedTextBlock, usize)> = None;
    for blk in blocks {
        if blk.item_id != anchor.item_id {
            continue;
        }
        let seg_end = blk.base_offset + blk.plain.len();
        if anchor.offset >= blk.base_offset && anchor.offset <= seg_end {
            return Some((blk, anchor.offset - blk.base_offset));
        }
        if anchor.offset > seg_end {
            fallback = Some((blk, blk.plain.len()));
        } else if fallback.is_none() {
            fallback = Some((blk, 0));
        }
    }
    fallback
}

fn horizontal_dist_to_bounds(bounds: Bounds<Pixels>, x: Pixels) -> Pixels {
    if x < bounds.left() {
        bounds.left() - x
    } else if x > bounds.right() {
        x - bounds.right()
    } else {
        px(0.)
    }
}

fn find_adjacent_vertical_block<'a>(
    blocks: &'a [RenderedTextBlock],
    cur_blk: &RenderedTextBlock,
    cur_line_top: Pixels,
    cur_line_h: Pixels,
    down: bool,
    target_x: Pixels,
) -> Option<&'a RenderedTextBlock> {
    let cur_line_bottom = cur_line_top + cur_line_h;
    let mut best_edge: Option<(Pixels, &RenderedTextBlock)> = None;

    let is_candidate = |other: &RenderedTextBlock| -> bool {
        if std::ptr::eq(other, cur_blk) {
            return false;
        }
        // Skip sibling cells in the same table row (sharing vertical extent within the same item).
        if other.item_id == cur_blk.item_id
            && other.bounds.top() < cur_blk.bounds.bottom() - px(2.)
            && other.bounds.bottom() > cur_blk.bounds.top() + px(2.)
        {
            return false;
        }
        if down {
            other.bounds.top() >= cur_line_bottom - px(2.)
        } else {
            other.bounds.bottom() <= cur_line_top + px(2.)
        }
    };

    for other in blocks {
        if !is_candidate(other) {
            continue;
        }
        let edge = if down {
            other.bounds.top()
        } else {
            other.bounds.bottom()
        };
        let is_closer = match best_edge {
            None => true,
            Some((prev, _)) => {
                if down {
                    edge < prev
                } else {
                    edge > prev
                }
            }
        };
        if is_closer {
            best_edge = Some((edge, other));
        }
    }

    let (target_edge, anchor_blk) = best_edge?;
    let mut best: Option<(&RenderedTextBlock, Pixels)> = None;
    for other in blocks {
        if !is_candidate(other) {
            continue;
        }
        let edge = if down {
            other.bounds.top()
        } else {
            other.bounds.bottom()
        };
        let same_row_sibling = other.item_id == anchor_blk.item_id
            && other.bounds.top() < anchor_blk.bounds.bottom() - px(2.)
            && other.bounds.bottom() > anchor_blk.bounds.top() + px(2.);
        if (edge - target_edge).abs() <= px(6.) || same_row_sibling {
            let dx = horizontal_dist_to_bounds(other.bounds, target_x);
            if best.is_none_or(|(_, best_dx)| dx < best_dx) {
                best = Some((other, dx));
            }
        }
    }
    best.map(|(blk, _)| blk)
}

fn clamp_hit_y(pos_y: Pixels, vp_top: Pixels, vp_bottom: Pixels) -> Pixels {
    let min_y = if f32::from(vp_top).is_finite() {
        vp_top + px(2.)
    } else {
        px(0.)
    };
    let max_y = if f32::from(vp_bottom).is_finite() {
        (vp_bottom - px(2.)).max(min_y)
    } else {
        min_y
    };
    if f32::from(pos_y).is_finite() {
        pos_y.clamp(min_y, max_y)
    } else {
        min_y
    }
}

#[cfg(test)]
mod tests {
    use super::{ChatLinkTarget, clamp_hit_y, classify_chat_link};
    use gpui::px;

    #[test]
    fn clamp_hit_y_handles_nan_and_small_viewport() {
        assert_eq!(clamp_hit_y(px(50.0), px(10.0), px(100.0)), px(50.0));
        assert_eq!(clamp_hit_y(px(50.0), px(10.0), px(11.0)), px(12.0));
        assert_eq!(clamp_hit_y(px(f32::NAN), px(10.0), px(100.0)), px(12.0));
        assert_eq!(clamp_hit_y(px(50.0), px(f32::NAN), px(f32::NAN)), px(0.0));
    }

    #[test]
    fn classify_chat_link_parses_windows_drive_paths_and_file_urls() {
        assert_eq!(
            classify_chat_link("file:///C:/Users/max/dev/aera/src/main.rs#L42"),
            Some(ChatLinkTarget::File {
                path: "C:/Users/max/dev/aera/src/main.rs".to_string(),
                line: Some(42),
            })
        );
        assert_eq!(
            classify_chat_link(r"C:\Users\max\dev\aera\src\main.rs:15:3"),
            Some(ChatLinkTarget::File {
                path: r"C:\Users\max\dev\aera\src\main.rs".to_string(),
                line: Some(15),
            })
        );
    }

    #[test]
    fn classify_chat_link_parses_file_urls_line_ranges_and_external_urls() {
        assert_eq!(
            classify_chat_link(
                "file:///Users/max/dev/aera/aera-rust/src/settings/theme_adapters.rs#L171-L192"
            ),
            Some(ChatLinkTarget::File {
                path: "/Users/max/dev/aera/aera-rust/src/settings/theme_adapters.rs".to_string(),
                line: Some(171),
            })
        );
        assert_eq!(
            classify_chat_link("file://localhost/tmp/my%20file.rs#L42"),
            Some(ChatLinkTarget::File {
                path: "/tmp/my file.rs".to_string(),
                line: Some(42),
            })
        );
        assert_eq!(
            classify_chat_link("file:///tmp/notes.rs:88:4"),
            Some(ChatLinkTarget::File {
                path: "/tmp/notes.rs".to_string(),
                line: Some(88),
            })
        );
        assert_eq!(
            classify_chat_link("src/app/editor.rs#12"),
            Some(ChatLinkTarget::File {
                path: "src/app/editor.rs".to_string(),
                line: Some(12),
            })
        );
        assert_eq!(
            classify_chat_link("Makefile:15"),
            Some(ChatLinkTarget::File {
                path: "Makefile".to_string(),
                line: Some(15),
            })
        );
        assert_eq!(
            classify_chat_link("https://example.com/docs#L10"),
            Some(ChatLinkTarget::External(
                "https://example.com/docs#L10".to_string()
            ))
        );
        assert_eq!(
            classify_chat_link("mailto:user@example.com"),
            Some(ChatLinkTarget::External(
                "mailto:user@example.com".to_string()
            ))
        );
        assert_eq!(
            classify_chat_link("conversation://1234"),
            Some(ChatLinkTarget::External("conversation://1234".to_string()))
        );
        assert_eq!(classify_chat_link("#section"), None);
    }
}
