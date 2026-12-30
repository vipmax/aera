use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, BorderStyle, Bounds, Corners, Edges, Element, ElementId, Entity, Font, FontWeight,
    GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, Point, ShapedLine, SharedString,
    Style, TextRun, TransformationMatrix, Window, point, px, quad, relative, size,
    transparent_black,
};

use super::tools::{
    diff_header_label, single_line_header, tool_group_display_title_with_elapsed,
    tool_pill_icon_svg,
};
use super::{
    CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, ChatView, THINK_PILL_ICON_SVG, ToolBadge,
    clamp_char_boundary,
};
use crate::chat_view::{BoundedBlockCache, CachedToolHeader, CachedToolHeaderKind};
use crate::model::ToolCallBlock;

const PILL_WIDTH: Pixels = px(68.);
const PILL_HEIGHT: Pixels = px(19.);
const PILL_ICON_SIZE: Pixels = px(11.);
const FILE_ICON_SIZE: f32 = 13.;
const FILE_ICON_GAP: f32 = 5.;
const CHEVRON_SIZE: Pixels = px(12.);
const OPEN_LINK_ICON_SIZE: Pixels = px(11.);
const OPEN_LINK_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 11L11 5"/><path d="M6.2 5H11V9.8"/></svg>"#;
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
        added_color: Hsla,
        deleted_color: Hsla,
        hover_bg: Hsla,
        has_diffs: bool,
        added_lines: usize,
        deleted_lines: usize,
        hovered_review: bool,
        has_media_link: bool,
        link_icon_color: Hsla,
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
    pub(super) row_height: Pixels,
    pub(super) zoom: f32,
    pub(super) font_weight: FontWeight,
    pub(super) focused: bool,
    pub(super) hovered: bool,
    pub(super) focus_bg: Hsla,
    pub(super) focus_accent: Hsla,
    pub(super) header_cache: Rc<RefCell<BoundedBlockCache<CachedToolHeader>>>,
    pub(super) badge_cache: Rc<RefCell<Vec<(ToolBadge, Hsla, ShapedLine)>>>,
    pub(super) kind: CompactToolRowKind,
}

pub(super) struct CompactToolRowPrepaint {
    inner_bounds: Bounds<Pixels>,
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
        let inner_bounds = bounds;

        self.ensure_header_cached(window, cx);
        self.ensure_badge_cached(window);

        let review_bounds = if let CompactToolRowKind::ToolCall {
            added_lines,
            deleted_lines,
            ..
        } = self.kind
            && (added_lines > 0 || deleted_lines > 0)
        {
            compute_review_chip_bounds(
                inner_bounds,
                self.row_height,
                self.zoom,
                self.item_id,
                &self.header_cache,
            )
        } else {
            None
        };

        CompactToolRowPrepaint {
            inner_bounds,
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
        if self.focused || self.hovered {
            let highlight_bounds = Bounds::new(
                point(
                    inner_bounds.origin.x - px(6.),
                    inner_bounds.origin.y - px(1.),
                ),
                size(
                    inner_bounds.size.width + px(8.),
                    inner_bounds.size.height + px(2.),
                ),
            );
            window.paint_quad(quad(
                highlight_bounds,
                Corners::all(px(5.)),
                self.focus_bg,
                Edges::default(),
                transparent_black(),
                BorderStyle::default(),
            ));
        }
        if self.focused {
            let indicator_h = (inner_bounds.size.height - px(4.)).max(px(8.));
            let indicator_bounds = Bounds::new(
                point(
                    inner_bounds.origin.x - px(6.),
                    inner_bounds.origin.y + (inner_bounds.size.height - indicator_h) * 0.5,
                ),
                size(px(2.), indicator_h),
            );
            window.paint_quad(quad(
                indicator_bounds,
                Corners::all(px(1.)),
                self.focus_accent,
                Edges::default(),
                transparent_black(),
                BorderStyle::default(),
            ));
        }
        let scale = self.zoom;
        let pill_width = PILL_WIDTH * scale;
        let chevron_size = CHEVRON_SIZE * scale;
        match self.kind {
            CompactToolRowKind::Group {
                expanded,
                chevron_color,
                ..
            } => {
                let title_x = inner_bounds.origin.x;
                let chevron_gap = px(5.);
                let max_title_w =
                    (inner_bounds.right() - title_x - chevron_gap - chevron_size).max(px(0.));
                let painted_w = self.paint_cached_title(
                    title_x,
                    inner_bounds.origin.y,
                    max_title_w,
                    window,
                    cx,
                );
                let chevron_x = (title_x + painted_w + chevron_gap)
                    .min(inner_bounds.right() - chevron_size)
                    .max(title_x);
                let chevron_bounds = Bounds::new(
                    point(
                        chevron_x,
                        inner_bounds.origin.y + (self.row_height - chevron_size) * 0.5,
                    ),
                    size(chevron_size, chevron_size),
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
            }
            CompactToolRowKind::ToolCall {
                badge,
                badge_bg,
                badge_fg,
                hover_bg,
                hovered_review,
                has_media_link,
                link_icon_color,
                ..
            } => {
                self.paint_pill(inner_bounds, badge, badge_bg, badge_fg, window, cx);

                let content_x = inner_bounds.origin.x + pill_width + px(8.);
                let title_right = if let Some(rb) = prepaint.review_bounds {
                    rb.origin.x - px(8.)
                } else {
                    inner_bounds.right() - px(2.)
                };
                let file_icon_path = self
                    .header_cache
                    .borrow()
                    .get(self.item_id)
                    .and_then(|cached| cached.file_icon_path.clone());
                let title_x = if let Some(icon_path) = file_icon_path {
                    let file_icon_size = px((FILE_ICON_SIZE * scale)
                        .min(f32::from(self.row_height) - 4.0)
                        .max(8.0));
                    let file_icon_gap = px(FILE_ICON_GAP * scale);
                    let icon_bounds = Bounds::new(
                        point(
                            content_x,
                            inner_bounds.origin.y + (self.row_height - file_icon_size) * 0.5,
                        ),
                        size(file_icon_size, file_icon_size),
                    );
                    if icon_bounds.right() <= title_right {
                        aera_file_icons::paint_file_icon(
                            icon_path.as_ref(),
                            icon_bounds,
                            1.0,
                            link_icon_color.into(),
                            None,
                            window,
                            cx,
                        );
                    }
                    content_x + file_icon_size + file_icon_gap
                } else {
                    content_x
                };
                let icon_size = OPEN_LINK_ICON_SIZE * scale;
                let icon_gap = px(5. * scale);
                let avail_w = if has_media_link {
                    (title_right - title_x - icon_gap - icon_size).max(px(0.))
                } else {
                    (title_right - title_x).max(px(0.))
                };
                let painted_w =
                    self.paint_cached_title(title_x, inner_bounds.origin.y, avail_w, window, cx);
                if has_media_link && title_right - title_x >= icon_size {
                    let icon_x = (title_x + painted_w + icon_gap)
                        .min(title_right - icon_size)
                        .max(title_x);
                    let icon_bounds = Bounds::new(
                        point(
                            icon_x,
                            inner_bounds.origin.y + (self.row_height - icon_size) * 0.5,
                        ),
                        size(icon_size, icon_size),
                    );
                    let _ = window.paint_svg(
                        icon_bounds,
                        SharedString::new_static("aera-tool-open-link"),
                        Some(OPEN_LINK_ICON_SVG),
                        TransformationMatrix::default(),
                        link_icon_color,
                        cx,
                    );
                }

                if let Some(rb) = prepaint.review_bounds {
                    if hovered_review {
                        window.paint_quad(quad(
                            rb,
                            Corners::all(px(4.)),
                            hover_bg,
                            Edges::default(),
                            transparent_black(),
                            BorderStyle::default(),
                        ));
                    }
                    let headers = self.header_cache.borrow();
                    if let Some(cached) = headers.get(self.item_id) {
                        let mut cur_x = rb.origin.x + px(4.);
                        if let Some(ref added) = cached.added_shaped {
                            paint_single_color_line(
                                added,
                                point(cur_x, rb.origin.y),
                                rb.size.height,
                                cached.added_color,
                                window,
                                cx,
                            );
                            cur_x += added.width + px(6.);
                        }
                        if let Some(ref deleted) = cached.deleted_shaped {
                            paint_single_color_line(
                                deleted,
                                point(cur_x, rb.origin.y),
                                rb.size.height,
                                cached.deleted_color,
                                window,
                                cx,
                            );
                        }
                    }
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

                let title_x = inner_bounds.origin.x + pill_width + px(8.);
                let title_right = if has_body {
                    inner_bounds.right() - px(2.) - chevron_size - px(8.)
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
        let shaped = window
            .text_system()
            .shape_line(label, px(11. * self.zoom), &runs, None);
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
                let elapsed_secs = view.model.tool_group_display_elapsed_secs(item);
                if let Some(entry) = headers.get(self.item_id)
                    && entry.kind == CachedToolHeaderKind::ToolGroup
                    && prefix_matches(entry, raw_src)
                    && entry.flag == is_active
                    && entry.elapsed_secs == elapsed_secs
                    && entry.title_color == text_color
                {
                    return;
                }
                let display =
                    tool_group_display_title_with_elapsed(raw_src, is_active, elapsed_secs);
                let title_text = SharedString::from(display.into_owned());
                let mut title_font = aera_ui::monospace_font();
                title_font.weight = self.font_weight;
                let full_title = shape_single_line(
                    window,
                    title_text.clone(),
                    px(12. * self.zoom),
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
                        elapsed_secs,
                        first_diff_path: Box::from(""),
                        file_icon_path: None,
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
                let file_icon_path = resolve_tool_file_icon_path(tool, has_diffs);
                let diff_count = tool.diffs.len();
                if let Some(entry) = headers.get(self.item_id)
                    && entry.kind == CachedToolHeaderKind::ToolCall
                    && prefix_matches(entry, raw_src)
                    && entry.flag == has_diffs
                    && entry.first_diff_path.as_ref() == first_diff_path
                    && entry.file_icon_path.as_deref() == file_icon_path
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
                title_font.weight = if has_diffs {
                    if self.font_weight.0 >= FontWeight::BOLD.0 {
                        FontWeight::EXTRA_BOLD
                    } else if self.font_weight.0 >= FontWeight::SEMIBOLD.0 {
                        FontWeight::BOLD
                    } else {
                        FontWeight::SEMIBOLD
                    }
                } else {
                    self.font_weight
                };
                let full_title = shape_single_line(
                    window,
                    title_text.clone(),
                    px(12. * self.zoom),
                    title_font.clone(),
                    title_color,
                );
                let mut stat_font = aera_ui::monospace_font();
                stat_font.weight = FontWeight::SEMIBOLD;
                let added_shaped = (added_lines > 0).then(|| {
                    shape_single_line(
                        window,
                        SharedString::from(format!("+{added_lines}")),
                        px(11.5 * self.zoom),
                        stat_font.clone(),
                        added_color,
                    )
                });
                let deleted_shaped = (deleted_lines > 0).then(|| {
                    shape_single_line(
                        window,
                        SharedString::from(format!("-{deleted_lines}")),
                        px(11.5 * self.zoom),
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
                        elapsed_secs: None,
                        first_diff_path: Box::from(first_diff_path),
                        file_icon_path: file_icon_path.map(SharedString::new),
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
                let mut title_font = aera_ui::monospace_font();
                title_font.weight = self.font_weight;
                let full_title = shape_single_line(
                    window,
                    title_text.clone(),
                    px(12. * self.zoom),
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
                        elapsed_secs: None,
                        first_diff_path: Box::from(""),
                        file_icon_path: None,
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
}

pub(crate) fn compute_review_chip_bounds(
    inner_bounds: Bounds<Pixels>,
    row_height: Pixels,
    zoom: f32,
    item_id: u64,
    header_cache: &RefCell<BoundedBlockCache<CachedToolHeader>>,
) -> Option<Bounds<Pixels>> {
    let headers = header_cache.borrow();
    let cached = headers.peek(item_id)?;
    if cached.added_lines == 0 && cached.deleted_lines == 0 {
        return None;
    }
    let content_w = match (&cached.added_shaped, &cached.deleted_shaped) {
        (Some(a), Some(d)) => a.width + px(6.) + d.width,
        (Some(a), None) => a.width,
        (None, Some(d)) => d.width,
        (None, None) => return None,
    };
    let review_w = px(8.) + content_w;
    let review_right = inner_bounds.right() - px(2.);
    let review_left = review_right - review_w;
    let pill_width = PILL_WIDTH * zoom;
    let review_chip_height = REVIEW_CHIP_HEIGHT * zoom;
    if review_left < inner_bounds.origin.x + pill_width + px(8.) {
        return None;
    }
    let review_y = inner_bounds.origin.y + (row_height - review_chip_height) * 0.5;
    Some(Bounds::new(
        point(review_left, review_y),
        size(review_w, review_chip_height),
    ))
}

impl CompactToolRow {
    fn paint_pill(
        &self,
        inner_bounds: Bounds<Pixels>,
        badge: ToolBadge,
        badge_bg: Hsla,
        badge_fg: Hsla,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scale = self.zoom;
        let pill_width = PILL_WIDTH * scale;
        let pill_height = PILL_HEIGHT * scale;
        let pill_icon_size = PILL_ICON_SIZE * scale;
        let pill_bounds = Bounds::new(
            point(
                inner_bounds.origin.x,
                inner_bounds.origin.y + (self.row_height - pill_height) * 0.5,
            ),
            size(pill_width, pill_height),
        );
        window.paint_quad(quad(
            pill_bounds,
            Corners::all(px(5.)),
            badge_bg,
            Edges::default(),
            transparent_black(),
            BorderStyle::default(),
        ));

        let show_icon = badge != ToolBadge::Compact;
        if show_icon {
            let (icon_key, icon_bytes) = pill_svg_spec(badge);
            let icon_bounds = Bounds::new(
                point(
                    pill_bounds.origin.x + px(6. * scale),
                    pill_bounds.origin.y + (pill_height - pill_icon_size) * 0.5,
                ),
                size(pill_icon_size, pill_icon_size),
            );
            let _ = window.paint_svg(
                icon_bounds,
                SharedString::from(icon_key),
                Some(icon_bytes),
                TransformationMatrix::default(),
                badge_fg,
                cx,
            );
        }

        let badge_cache = self.badge_cache.borrow();
        if let Some((_, _, shaped)) = badge_cache
            .iter()
            .find(|(b, c, _)| *b == badge && *c == badge_fg)
        {
            let (text_area_x, text_area_w) = if show_icon {
                (
                    pill_bounds.origin.x + px(6. * scale) + pill_icon_size + px(4. * scale),
                    pill_width - px(6. * scale) - pill_icon_size - px(4. * scale) - px(6. * scale),
                )
            } else {
                (
                    pill_bounds.origin.x + px(6. * scale),
                    pill_width - px(12. * scale),
                )
            };
            let label_x = text_area_x + ((text_area_w - shaped.width) * 0.5).max(px(0.));
            paint_single_color_line(
                shaped,
                point(label_x, pill_bounds.origin.y),
                pill_height,
                badge_fg,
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
        let chevron_size = CHEVRON_SIZE * self.zoom;
        let chevron_bounds = Bounds::new(
            point(
                inner_bounds.right() - px(2.) - chevron_size,
                inner_bounds.origin.y + (self.row_height - chevron_size) * 0.5,
            ),
            size(chevron_size, chevron_size),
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
        cx: &App,
    ) -> Pixels {
        if avail_w <= px(6.) {
            return px(0.);
        }
        let mut headers = self.header_cache.borrow_mut();
        let Some(cached) = headers.get_mut(self.item_id) else {
            return px(0.);
        };
        if cached.title_text.is_empty() {
            return px(0.);
        }
        if cached.full_title.width <= avail_w {
            paint_single_color_line(
                &cached.full_title,
                point(title_x, row_y),
                self.row_height,
                cached.title_color,
                window,
                cx,
            );
            return cached.full_title.width;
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
                px(12. * self.zoom),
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
                    px(12. * self.zoom),
                    cached.title_font.clone(),
                    cached.title_color,
                );
            }
            cached.truncated_title = Some((avail_w, shaped));
        }

        if let Some((_, ref shaped)) = cached.truncated_title {
            paint_single_color_line(
                shaped,
                point(title_x, row_y),
                self.row_height,
                cached.title_color,
                window,
                cx,
            );
            shaped.width
        } else {
            px(0.)
        }
    }
}

/// Paint a single-color, unwrapped `ShapedLine` directly as glyphs without
/// allocating a GPUI `window.paint_layer(...)` per fragment.
fn paint_single_color_line(
    line: &ShapedLine,
    origin: Point<Pixels>,
    line_height: Pixels,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    if line.runs.is_empty() || line_height <= px(0.) {
        return;
    }
    let mask = window.content_mask().bounds;
    if origin.y + line_height <= mask.top() || origin.y >= mask.bottom() || origin.x >= mask.right()
    {
        return;
    }
    let padding_top = (line_height - line.ascent - line.descent) * 0.5;
    let baseline_offset = point(px(0.), padding_top + line.ascent);
    let text_system = cx.text_system();

    for run in &line.runs {
        let max_glyph_size = text_system.bounding_box(run.font_id, line.font_size).size;
        if origin.y + max_glyph_size.height.max(line_height) <= mask.top()
            || origin.y >= mask.bottom()
        {
            continue;
        }
        for glyph in &run.glyphs {
            let glyph_origin = point(origin.x + glyph.position.x, origin.y);
            if glyph_origin.x + max_glyph_size.width <= mask.left()
                || glyph_origin.x >= mask.right()
            {
                continue;
            }
            let pos = glyph_origin + baseline_offset + point(px(0.), glyph.position.y);
            let _ = if glyph.is_emoji {
                window.paint_emoji(pos, run.font_id, glyph.id, line.font_size)
            } else {
                window.paint_glyph(pos, run.font_id, glyph.id, line.font_size, color)
            };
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

pub(super) fn resolve_tool_file_icon_path(tool: &ToolCallBlock, has_diffs: bool) -> Option<&str> {
    if has_diffs
        && let Some(diff_path) = tool
            .diffs
            .first()
            .map(|d| strip_line_suffix(d.path.trim()))
            .filter(|p| is_file_icon_path(p, true))
    {
        return Some(diff_path);
    }
    if !matches!(
        tool.badge,
        ToolBadge::Read | ToolBadge::Edit | ToolBadge::Delete | ToolBadge::Move
    ) {
        return None;
    }
    if let Some(fp) = tool
        .file_path
        .as_deref()
        .map(|p| strip_line_suffix(p.trim()))
        .filter(|p| is_file_icon_path(p, false))
    {
        return Some(fp);
    }
    extract_title_file_icon_path(&tool.title)
}

fn is_file_icon_path(path: &str, allow_generic_without_ext: bool) -> bool {
    if path.is_empty() || path.ends_with('/') || path.ends_with('\\') {
        return false;
    }
    let leaf = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if leaf.is_empty() || leaf == "." || leaf == ".." {
        return false;
    }
    if allow_generic_without_ext {
        return true;
    }
    let has_ext = leaf
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty());
    if has_ext {
        return true;
    }
    !matches!(
        aera_file_icons::resolve_file_icon(leaf).kind,
        aera_file_icons::FileIconKind::Mono {
            icon: aera_file_icons::MonoIcon::File,
            color: None,
        }
    )
}

fn strip_line_suffix(path: &str) -> &str {
    let Some((prefix, tail)) = path.rsplit_once(':') else {
        return path;
    };
    if prefix.is_empty() || (prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic()) {
        return path;
    }
    if is_line_or_range_suffix(tail) {
        prefix
    } else {
        path
    }
}

fn is_line_or_range_suffix(tail: &str) -> bool {
    if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let Some((start, end)) = tail.split_once('-') else {
        return false;
    };
    !start.is_empty()
        && !end.is_empty()
        && start.bytes().all(|b| b.is_ascii_digit())
        && end.bytes().all(|b| b.is_ascii_digit())
}

fn extract_title_file_icon_path(raw_title: &str) -> Option<&str> {
    let mut s = raw_title.trim();
    for prefix in [
        "read ", "view ", "open ", "edit ", "write ", "delete ", "move ",
    ] {
        if s.len() >= prefix.len()
            && s.is_char_boundary(prefix.len())
            && s[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            s = s[prefix.len()..].trim();
            break;
        }
    }
    let s = strip_line_suffix(s.trim_matches(|c| matches!(c, '`' | '\'' | '"')));
    if s.chars().any(char::is_whitespace) {
        return None;
    }
    is_file_icon_path(s, false).then_some(s)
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
