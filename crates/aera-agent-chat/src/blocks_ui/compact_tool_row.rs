use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    App, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId,
    Entity, Font, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    LayoutId, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ShapedLine, SharedString, Style, TextAlign, TextRun, TransformationMatrix, Window, point, px,
    quad, relative, size, transparent_black,
};

use super::tools::{
    diff_header_label, single_line_header, tool_group_display_title, tool_pill_icon_svg,
};
use super::{
    CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, ChatView, THINK_PILL_ICON_SVG, ToolBadge,
    clamp_char_boundary,
};
use crate::chat_view::{BoundedBlockCache, CachedToolHeader, CachedToolHeaderKind};

const PILL_WIDTH: Pixels = px(68.);
const PILL_HEIGHT: Pixels = px(19.);
const PILL_ICON_SIZE: Pixels = px(11.);
const CHEVRON_SIZE: Pixels = px(12.);
const REVIEW_CHIP_HEIGHT: Pixels = px(18.);
const HEADER_PREFIX_LIMIT: usize = 512;

#[derive(Clone, Copy)]
pub(super) enum CompactToolRowKind {
    Group {
        is_active: bool,
        expanded: bool,
        text_color: Hsla,
        chevron_color: Hsla,
    },
    ToolCall {
        badge: ToolBadge,
        badge_bg: Hsla,
        badge_fg: Hsla,
        title_color: Hsla,
        chevron_color: Hsla,
        added_color: Hsla,
        deleted_color: Hsla,
        hover_bg: Hsla,
        expanded: bool,
        has_body: bool,
        has_diffs: bool,
        added_lines: usize,
        deleted_lines: usize,
    },
    Thought {
        badge_bg: Hsla,
        badge_fg: Hsla,
        title_color: Hsla,
        chevron_color: Hsla,
        expanded: bool,
        has_body: bool,
    },
}

pub(super) struct CompactToolRow {
    pub(super) chat_view: Entity<ChatView>,
    pub(super) item_id: u64,
    pub(super) idx: usize,
    pub(super) left_indent: Pixels,
    pub(super) row_height: Pixels,
    pub(super) header_cache: Rc<RefCell<BoundedBlockCache<CachedToolHeader>>>,
    pub(super) badge_cache: Rc<RefCell<Vec<(ToolBadge, Hsla, ShapedLine)>>>,
    pub(super) pressed_row: Rc<Cell<Option<(u64, bool)>>>,
    pub(super) kind: CompactToolRowKind,
}

pub(super) struct CompactToolRowPrepaint {
    inner_bounds: Bounds<Pixels>,
    row_hitbox: Hitbox,
    review_hitbox: Option<Hitbox>,
    review_bounds: Option<Bounds<Pixels>>,
}

impl Element for CompactToolRow {
    type RequestLayoutState = ();
    type PrepaintState = CompactToolRowPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = self.row_height.into();
        style.min_size.width = px(0.).into();
        style.min_size.height = self.row_height.into();
        style.flex_shrink = 0.0;
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let inner_bounds = Bounds::new(
            point(bounds.origin.x + self.left_indent, bounds.origin.y),
            size(
                (bounds.size.width - self.left_indent).max(px(0.)),
                bounds.size.height,
            ),
        );

        self.ensure_header_cached(window, cx);
        self.ensure_badge_cached(window);

        let row_hitbox = window.insert_hitbox(inner_bounds, HitboxBehavior::Normal);

        let (review_bounds, review_hitbox) = if let CompactToolRowKind::ToolCall {
            has_body,
            added_lines,
            deleted_lines,
            ..
        } = self.kind
            && (added_lines > 0 || deleted_lines > 0)
        {
            let rb = self.compute_review_bounds(inner_bounds, has_body);
            let hb = rb.map(|b| window.insert_hitbox(b, HitboxBehavior::Normal));
            (rb, hb)
        } else {
            (None, None)
        };

        CompactToolRowPrepaint {
            inner_bounds,
            row_hitbox,
            review_hitbox,
            review_bounds,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let inner_bounds = prepaint.inner_bounds;
        match self.kind {
            CompactToolRowKind::Group {
                expanded,
                chevron_color,
                ..
            } => {
                let chevron_bounds = Bounds::new(
                    point(
                        inner_bounds.origin.x - px(3.),
                        inner_bounds.origin.y + (self.row_height - CHEVRON_SIZE) * 0.5,
                    ),
                    size(CHEVRON_SIZE, CHEVRON_SIZE),
                );
                let (chev_key, chev_bytes) = chevron_svg_spec(expanded);
                let _ = window.paint_svg(
                    chevron_bounds,
                    SharedString::from(chev_key),
                    Some(chev_bytes),
                    TransformationMatrix::default(),
                    chevron_color,
                    cx,
                );

                let title_x = inner_bounds.origin.x + px(14.);
                let avail_w = (inner_bounds.right() - title_x).max(px(0.));
                self.paint_cached_title(title_x, inner_bounds.origin.y, avail_w, window, cx);
            }
            CompactToolRowKind::ToolCall {
                badge,
                badge_bg,
                badge_fg,
                chevron_color,
                hover_bg,
                expanded,
                has_body,
                ..
            } => {
                self.paint_pill(inner_bounds, badge, badge_bg, badge_fg, window, cx);

                let title_x = inner_bounds.origin.x + px(2.) + PILL_WIDTH + px(8.);
                let chevron_x = inner_bounds.right() - px(2.) - CHEVRON_SIZE;
                let title_right = if let Some(rb) = prepaint.review_bounds {
                    rb.origin.x - px(8.)
                } else if has_body {
                    chevron_x - px(8.)
                } else {
                    inner_bounds.right() - px(2.)
                };
                let avail_w = (title_right - title_x).max(px(0.));
                self.paint_cached_title(title_x, inner_bounds.origin.y, avail_w, window, cx);

                if let (Some(rb), Some(hb)) =
                    (prepaint.review_bounds, prepaint.review_hitbox.as_ref())
                {
                    window.set_cursor_style(CursorStyle::PointingHand, hb);
                    let was_hovered = hb.is_hovered(window);
                    if was_hovered {
                        window.paint_quad(quad(
                            rb,
                            Corners::all(px(4.)),
                            hover_bg,
                            Edges::default(),
                            transparent_black(),
                            BorderStyle::default(),
                        ));
                    }
                    let review_hb_move = hb.clone();
                    window.on_mouse_event(move |_ev: &MouseMoveEvent, phase, window, _cx| {
                        if phase == DispatchPhase::Bubble
                            && review_hb_move.is_hovered(window) != was_hovered
                        {
                            window.refresh();
                        }
                    });
                    if was_hovered {
                        window.on_mouse_event(move |_ev: &MouseExitEvent, phase, window, _cx| {
                            if phase == DispatchPhase::Bubble {
                                window.refresh();
                            }
                        });
                    }
                    let headers = self.header_cache.borrow();
                    if let Some(cached) = headers.get(self.item_id) {
                        let mut cur_x = rb.origin.x + px(4.);
                        if let Some(ref added) = cached.added_shaped {
                            let _ = added.paint(
                                point(cur_x, rb.origin.y),
                                rb.size.height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            cur_x += added.width + px(6.);
                        }
                        if let Some(ref deleted) = cached.deleted_shaped {
                            let _ = deleted.paint(
                                point(cur_x, rb.origin.y),
                                rb.size.height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }
                }

                if has_body {
                    self.paint_right_chevron(inner_bounds, expanded, chevron_color, window, cx);
                }
            }
            CompactToolRowKind::Thought {
                badge_bg,
                badge_fg,
                chevron_color,
                expanded,
                has_body,
                ..
            } => {
                self.paint_pill(
                    inner_bounds,
                    ToolBadge::Think,
                    badge_bg,
                    badge_fg,
                    window,
                    cx,
                );

                let title_x = inner_bounds.origin.x + px(2.) + PILL_WIDTH + px(8.);
                let title_right = if has_body {
                    inner_bounds.right() - px(2.) - CHEVRON_SIZE - px(8.)
                } else {
                    inner_bounds.right() - px(2.)
                };
                let avail_w = (title_right - title_x).max(px(0.));
                self.paint_cached_title(title_x, inner_bounds.origin.y, avail_w, window, cx);

                if has_body {
                    self.paint_right_chevron(inner_bounds, expanded, chevron_color, window, cx);
                }
            }
        }

        let item_id = self.item_id;
        let idx = self.idx;
        let row_hb_down = prepaint.row_hitbox.clone();
        let review_hb_down = prepaint.review_hitbox.clone();
        let pressed_down = Rc::clone(&self.pressed_row);

        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                return;
            }
            if review_hb_down
                .as_ref()
                .is_some_and(|hb| hb.is_hovered(window))
            {
                pressed_down.set(Some((item_id, true)));
                cx.stop_propagation();
            } else if row_hb_down.is_hovered(window) {
                pressed_down.set(Some((item_id, false)));
                cx.stop_propagation();
            }
        });

        let row_hb_up = prepaint.row_hitbox.clone();
        let review_hb_up = prepaint.review_hitbox.clone();
        let pressed_up = Rc::clone(&self.pressed_row);
        let view_up = self.chat_view.clone();

        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                return;
            }
            let Some((pressed_id, is_review)) = pressed_up.get() else {
                return;
            };
            if pressed_id != item_id {
                return;
            }
            pressed_up.set(None);
            if is_review {
                if review_hb_up
                    .as_ref()
                    .is_some_and(|hb| hb.is_hovered(window))
                {
                    cx.stop_propagation();
                    view_up.update(cx, |this, cx| {
                        this.request_review_diffs_for_item(item_id, cx);
                    });
                }
            } else if row_hb_up.is_hovered(window)
                && !review_hb_up
                    .as_ref()
                    .is_some_and(|hb| hb.is_hovered(window))
            {
                cx.stop_propagation();
                view_up.update(cx, |this, cx| {
                    this.toggle_expanded_by_id(item_id, idx, cx);
                });
            }
        });
    }
}

impl CompactToolRow {
    fn ensure_badge_cached(&self, window: &Window) {
        let (badge, badge_fg) = match self.kind {
            CompactToolRowKind::Group { .. } => return,
            CompactToolRowKind::ToolCall {
                badge, badge_fg, ..
            } => (badge, badge_fg),
            CompactToolRowKind::Thought { badge_fg, .. } => (ToolBadge::Think, badge_fg),
        };
        let mut cache = self.badge_cache.borrow_mut();
        if cache.iter().any(|(b, c, _)| *b == badge && *c == badge_fg) {
            return;
        }
        let label = SharedString::from(badge.as_str());
        let font = Font {
            weight: FontWeight::SEMIBOLD,
            ..window.text_style().font()
        };
        let runs = [TextRun {
            len: label.len(),
            font,
            color: badge_fg,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let shaped = window.text_system().shape_line(label, px(11.), &runs, None);
        cache.push((badge, badge_fg, shaped));
    }

    fn ensure_header_cached(&self, window: &Window, cx: &App) {
        let view = self.chat_view.read(cx);
        let item = view
            .model
            .items
            .get(self.idx)
            .filter(|b| b.id == self.item_id)
            .or_else(|| view.model.items.iter().find(|b| b.id == self.item_id));
        let Some(item) = item else {
            return;
        };
        let model_len = view.model.items.len();

        let mut headers = self.header_cache.borrow_mut();
        match self.kind {
            CompactToolRowKind::Group {
                is_active,
                text_color,
                ..
            } => {
                let raw_src = item.tool_title();
                if let Some(entry) = headers.get(self.item_id)
                    && entry.kind == CachedToolHeaderKind::ToolGroup
                    && prefix_matches(entry, raw_src)
                    && entry.flag == is_active
                    && entry.title_color == text_color
                {
                    return;
                }
                let display = tool_group_display_title(raw_src, is_active);
                let title_text = SharedString::from(display.into_owned());
                let title_font = aera_ui::monospace_font();
                let full_title = shape_single_line(
                    window,
                    title_text.clone(),
                    px(12.),
                    title_font.clone(),
                    text_color,
                );
                headers.insert_bounded(
                    self.item_id,
                    CachedToolHeader {
                        kind: CachedToolHeaderKind::ToolGroup,
                        raw_len: raw_src.len(),
                        raw_prefix: slice_prefix(raw_src),
                        flag: is_active,
                        first_diff_path: Box::from(""),
                        diff_count: 0,
                        added_lines: 0,
                        deleted_lines: 0,
                        title_color: text_color,
                        added_color: text_color,
                        deleted_color: text_color,
                        title_text,
                        title_font,
                        full_title,
                        truncated_title: None,
                        added_shaped: None,
                        deleted_shaped: None,
                    },
                    model_len.saturating_add(64).max(64),
                );
            }
            CompactToolRowKind::ToolCall {
                title_color,
                added_color,
                deleted_color,
                has_diffs,
                added_lines,
                deleted_lines,
                ..
            } => {
                let Some(tool) = item.as_tool_call() else {
                    return;
                };
                let raw_src =
                    if !has_diffs && tool.title.trim().is_empty() && !tool.detail.trim().is_empty()
                    {
                        fallback_detail_header(&tool.detail)
                    } else {
                        tool.title.as_ref()
                    };
                let first_diff_path = tool.diffs.first().map_or("", |d| d.path.as_str());
                let diff_count = tool.diffs.len();
                if let Some(entry) = headers.get(self.item_id)
                    && entry.kind == CachedToolHeaderKind::ToolCall
                    && prefix_matches(entry, raw_src)
                    && entry.flag == has_diffs
                    && entry.first_diff_path.as_ref() == first_diff_path
                    && entry.diff_count == diff_count
                    && entry.added_lines == added_lines
                    && entry.deleted_lines == deleted_lines
                    && entry.title_color == title_color
                    && entry.added_color == added_color
                    && entry.deleted_color == deleted_color
                {
                    return;
                }
                let title_cow: Cow<'_, str> = if has_diffs {
                    let label = diff_header_label(&tool.diffs, raw_src);
                    Cow::Owned(single_line_header(&label).into_owned())
                } else {
                    single_line_header(raw_src)
                };
                let title_text = SharedString::from(title_cow.into_owned());
                let mut title_font = aera_ui::monospace_font();
                if has_diffs {
                    title_font.weight = FontWeight::SEMIBOLD;
                }
                let full_title = shape_single_line(
                    window,
                    title_text.clone(),
                    px(12.),
                    title_font.clone(),
                    title_color,
                );
                let mut stat_font = aera_ui::monospace_font();
                stat_font.weight = FontWeight::SEMIBOLD;
                let added_shaped = (added_lines > 0).then(|| {
                    shape_single_line(
                        window,
                        SharedString::from(format!("+{added_lines}")),
                        px(11.5),
                        stat_font.clone(),
                        added_color,
                    )
                });
                let deleted_shaped = (deleted_lines > 0).then(|| {
                    shape_single_line(
                        window,
                        SharedString::from(format!("-{deleted_lines}")),
                        px(11.5),
                        stat_font,
                        deleted_color,
                    )
                });
                headers.insert_bounded(
                    self.item_id,
                    CachedToolHeader {
                        kind: CachedToolHeaderKind::ToolCall,
                        raw_len: raw_src.len(),
                        raw_prefix: slice_prefix(raw_src),
                        flag: has_diffs,
                        first_diff_path: Box::from(first_diff_path),
                        diff_count,
                        added_lines,
                        deleted_lines,
                        title_color,
                        added_color,
                        deleted_color,
                        title_text,
                        title_font,
                        full_title,
                        truncated_title: None,
                        added_shaped,
                        deleted_shaped,
                    },
                    model_len.saturating_add(64).max(64),
                );
            }
            CompactToolRowKind::Thought {
                title_color,
                has_body,
                ..
            } => {
                let Some(thought) = item.as_thought() else {
                    return;
                };
                let raw_src = if thought.title.as_ref() == "Thought Process" && has_body {
                    thought.detail.as_ref()
                } else {
                    thought.title.as_ref()
                };
                if let Some(entry) = headers.get(self.item_id)
                    && entry.kind == CachedToolHeaderKind::Thought
                    && prefix_matches(entry, raw_src)
                    && entry.title_color == title_color
                {
                    return;
                }
                let title_text = SharedString::from(single_line_header(raw_src).into_owned());
                let title_font = aera_ui::monospace_font();
                let full_title = shape_single_line(
                    window,
                    title_text.clone(),
                    px(12.),
                    title_font.clone(),
                    title_color,
                );
                headers.insert_bounded(
                    self.item_id,
                    CachedToolHeader {
                        kind: CachedToolHeaderKind::Thought,
                        raw_len: raw_src.len(),
                        raw_prefix: slice_prefix(raw_src),
                        flag: false,
                        first_diff_path: Box::from(""),
                        diff_count: 0,
                        added_lines: 0,
                        deleted_lines: 0,
                        title_color,
                        added_color: title_color,
                        deleted_color: title_color,
                        title_text,
                        title_font,
                        full_title,
                        truncated_title: None,
                        added_shaped: None,
                        deleted_shaped: None,
                    },
                    model_len.saturating_add(64).max(64),
                );
            }
        }
    }

    fn compute_review_bounds(
        &self,
        inner_bounds: Bounds<Pixels>,
        has_body: bool,
    ) -> Option<Bounds<Pixels>> {
        let headers = self.header_cache.borrow();
        let cached = headers.get(self.item_id)?;
        let content_w = match (&cached.added_shaped, &cached.deleted_shaped) {
            (Some(a), Some(d)) => a.width + px(6.) + d.width,
            (Some(a), None) => a.width,
            (None, Some(d)) => d.width,
            (None, None) => return None,
        };
        let review_w = px(8.) + content_w;
        let review_right = if has_body {
            inner_bounds.right() - px(2.) - CHEVRON_SIZE - px(8.)
        } else {
            inner_bounds.right() - px(2.)
        };
        let review_left = review_right - review_w;
        if review_left < inner_bounds.origin.x + px(2.) + PILL_WIDTH + px(8.) {
            return None;
        }
        let review_y = inner_bounds.origin.y + (self.row_height - REVIEW_CHIP_HEIGHT) * 0.5;
        Some(Bounds::new(
            point(review_left, review_y),
            size(review_w, REVIEW_CHIP_HEIGHT),
        ))
    }

    fn paint_pill(
        &self,
        inner_bounds: Bounds<Pixels>,
        badge: ToolBadge,
        badge_bg: Hsla,
        badge_fg: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        let pill_bounds = Bounds::new(
            point(
                inner_bounds.origin.x + px(2.),
                inner_bounds.origin.y + (self.row_height - PILL_HEIGHT) * 0.5,
            ),
            size(PILL_WIDTH, PILL_HEIGHT),
        );
        window.paint_quad(quad(
            pill_bounds,
            Corners::all(px(5.)),
            badge_bg,
            Edges::default(),
            transparent_black(),
            BorderStyle::default(),
        ));

        let (icon_key, icon_bytes) = pill_svg_spec(badge);
        let icon_bounds = Bounds::new(
            point(pill_bounds.origin.x + px(6.), pill_bounds.origin.y + px(4.)),
            size(PILL_ICON_SIZE, PILL_ICON_SIZE),
        );
        let _ = window.paint_svg(
            icon_bounds,
            SharedString::from(icon_key),
            Some(icon_bytes),
            TransformationMatrix::default(),
            badge_fg,
            cx,
        );

        let badge_cache = self.badge_cache.borrow();
        if let Some((_, _, shaped)) = badge_cache
            .iter()
            .find(|(b, c, _)| *b == badge && *c == badge_fg)
        {
            let text_area_x = pill_bounds.origin.x + px(6.) + PILL_ICON_SIZE + px(4.);
            let text_area_w = PILL_WIDTH - px(6.) - PILL_ICON_SIZE - px(4.) - px(6.);
            let label_x = text_area_x + ((text_area_w - shaped.width) * 0.5).max(px(0.));
            let _ = shaped.paint(
                point(label_x, pill_bounds.origin.y),
                PILL_HEIGHT,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    fn paint_right_chevron(
        &self,
        inner_bounds: Bounds<Pixels>,
        expanded: bool,
        color: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        let chevron_bounds = Bounds::new(
            point(
                inner_bounds.right() - px(2.) - CHEVRON_SIZE,
                inner_bounds.origin.y + (self.row_height - CHEVRON_SIZE) * 0.5,
            ),
            size(CHEVRON_SIZE, CHEVRON_SIZE),
        );
        let (chev_key, chev_bytes) = chevron_svg_spec(expanded);
        let _ = window.paint_svg(
            chevron_bounds,
            SharedString::from(chev_key),
            Some(chev_bytes),
            TransformationMatrix::default(),
            color,
            cx,
        );
    }

    fn paint_cached_title(
        &self,
        title_x: Pixels,
        row_y: Pixels,
        avail_w: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        if avail_w <= px(6.) {
            return;
        }
        let mut headers = self.header_cache.borrow_mut();
        let Some(cached) = headers.get_mut(self.item_id) else {
            return;
        };
        if cached.title_text.is_empty() {
            return;
        }
        if cached.full_title.width <= avail_w {
            let _ = cached.full_title.paint(
                point(title_x, row_y),
                self.row_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            return;
        }

        let reuse_truncated = cached
            .truncated_title
            .as_ref()
            .is_some_and(|(w, _)| (*w - avail_w).abs() < px(0.5));
        if !reuse_truncated {
            let target_w = (avail_w - px(8.)).max(px(0.));
            let mut cut = clamp_char_boundary(
                &cached.title_text,
                cached.full_title.closest_index_for_x(target_w),
            );
            while cut > 0 && cached.full_title.x_for_index(cut) > target_w {
                cut = prev_char_boundary(&cached.title_text, cut);
            }
            let trunc_str = if cut == 0 {
                "…".to_string()
            } else {
                format!("{}…", &cached.title_text[..cut])
            };
            let mut shaped = shape_single_line(
                window,
                SharedString::from(trunc_str),
                px(12.),
                cached.title_font.clone(),
                cached.title_color,
            );
            while shaped.width > avail_w && cut > 0 {
                cut = prev_char_boundary(&cached.title_text, cut);
                let retry_str = if cut == 0 {
                    "…".to_string()
                } else {
                    format!("{}…", &cached.title_text[..cut])
                };
                shaped = shape_single_line(
                    window,
                    SharedString::from(retry_str),
                    px(12.),
                    cached.title_font.clone(),
                    cached.title_color,
                );
            }
            cached.truncated_title = Some((avail_w, shaped));
        }

        if let Some((_, ref shaped)) = cached.truncated_title {
            let _ = shaped.paint(
                point(title_x, row_y),
                self.row_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

fn shape_single_line(
    window: &Window,
    text: SharedString,
    font_size: Pixels,
    font: Font,
    color: Hsla,
) -> ShapedLine {
    if text.is_empty() {
        return window.text_system().shape_line(text, font_size, &[], None);
    }
    let runs = [TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }];
    window
        .text_system()
        .shape_line(text, font_size, &runs, None)
}

fn fallback_detail_header(detail: &str) -> &str {
    for line in detail.lines() {
        let trimmed = line.trim().trim_start_matches(['#', '*', '-', '>']).trim();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    detail
}

fn slice_prefix(raw: &str) -> Box<str> {
    let end = clamp_char_boundary(raw, raw.len().min(HEADER_PREFIX_LIMIT));
    raw[..end].into()
}

fn prefix_matches(cached: &CachedToolHeader, raw: &str) -> bool {
    cached.raw_len == raw.len()
        && if raw.len() <= HEADER_PREFIX_LIMIT {
            cached.raw_prefix.as_ref() == raw
        } else {
            raw.starts_with(cached.raw_prefix.as_ref())
        }
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn chevron_svg_spec(expanded: bool) -> (&'static str, &'static [u8]) {
    if expanded {
        ("aera-tool-chevron-down", CHEVRON_DOWN_SVG)
    } else {
        ("aera-tool-chevron-right", CHEVRON_RIGHT_SVG)
    }
}

fn pill_svg_spec(badge: ToolBadge) -> (&'static str, &'static [u8]) {
    match badge {
        ToolBadge::Read => ("aera-tool-pill-read", super::READ_PILL_ICON_SVG),
        ToolBadge::Search => ("aera-tool-pill-search", super::SEARCH_PILL_ICON_SVG),
        ToolBadge::Edit => ("aera-tool-pill-edit", super::EDIT_PILL_ICON_SVG),
        ToolBadge::Think => ("aera-tool-pill-think", THINK_PILL_ICON_SVG),
        _ => ("aera-tool-pill-run", tool_pill_icon_svg(badge)),
    }
}
