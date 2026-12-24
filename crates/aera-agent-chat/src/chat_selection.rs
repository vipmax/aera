use std::time::Duration;

use gpui::{
    Anchor, AnyElement, Bounds, ClipboardItem, Context, CursorStyle, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point,
    prelude::FluentBuilder as _, px, size,
};

use crate::chat_view::{ChatView, ClearSelection, CopySelection, Find, OpenFileRequested};
use crate::model::BlockKind;
use crate::selection::{
    ChatSelection, TextAnchor, for_each_text_range_rect, hit_test_blocks, hit_test_direct,
    hit_test_link, plain_text_for_item, word_range_at,
};

#[derive(Clone, Copy)]
struct CompactToolRowHit {
    item_id: u64,
    idx: usize,
    is_review: bool,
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
        if self.overlays.checkpoint_menu.is_some() {
            self.overlays.last_escape_at = None;
            self.close_checkpoint_menu(cx);
            return;
        }
        if let Some(menu) = &self.overlays.config_menu {
            self.overlays.last_escape_at = None;
            if menu.search_open {
                self.close_config_search(Some(window), cx);
            } else {
                self.close_config_menu(cx);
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
            cx.notify();
            return;
        }
        if !self.model.is_streaming {
            self.overlays.last_escape_at = None;
            return;
        }
        self.overlays.last_escape_at = None;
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
            cx.notify();
            return;
        };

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
        self.avatars.popover = None;
        if !self.has_non_empty_selection() {
            self.close_selection_menu(cx);
            return;
        }
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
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
                                "",
                                can_reply,
                            )
                            .when(can_reply, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.close_selection_menu(cx);
                                    if this.is_subagent() {
                                        if let Some(text) = this
                                            .selection_state
                                            .selection
                                            .map(|sel| sel.extract_text(&this.model.items))
                                            .filter(|s| !s.is_empty())
                                        {
                                            this.forward_quote_to_root_parent(&text, cx);
                                        }
                                    } else {
                                        this.open_inline_quote_from_selection(window, cx);
                                    }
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
            if !inner_bounds.contains(&pos) {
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

    pub fn handle_tool_row_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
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
            self.toggle_expanded_by_id(pressed_id, hit.idx, cx);
        }
    }

    pub fn handle_global_mouse_exit(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.selection_state.hovered_link.take().is_some() {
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
            let in_viewport = if self.list_state.has_hitbox() {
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
            let next_review = if in_viewport && hovered.is_none() {
                self.hit_test_compact_tool_row(ev.position)
                    .filter(|hit| hit.is_review)
                    .map(|hit| hit.item_id)
            } else {
                None
            };
            let mut changed = false;
            if self.selection_state.hovered_link != hovered {
                self.selection_state.hovered_link = hovered;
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
        if self
            .selection_state
            .selection
            .as_ref()
            .is_some_and(super::selection::ChatSelection::is_empty)
        {
            self.selection_state.selection = None;
        }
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
            match classify_chat_link(&url) {
                Some(ChatLinkTarget::File { path, line }) => {
                    cx.emit(OpenFileRequested { path, line });
                }
                Some(ChatLinkTarget::External(external_url)) => {
                    cx.open_url(&external_url);
                }
                None => {}
            }
        }
    }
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
